//! What `status` shows of a running daemon: the record it left when it started
//! (written in the write of its start), the settings its part of the report is
//! built with, and how its program compares with the files there are now.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

#[allow(
    dead_code,
    unused_imports,
    reason = "each test crate uses a different part of the shared fakes"
)]
mod common;

use common::listing::identity;
use common::program::{HERE, HERE_MARK};
use common::{EARLIER, Failure, Harness, START, defaults, owner, secs, settings, sourced};
use lanectl_core::app::ports::Store;
use lanectl_core::app::settings::{PartialMemory, SettingsError, SourcedSettings};
use lanectl_core::app::{
    Boot, DaemonError, DaemonStatus, Effective, FileInput, Input, ProgramCheck, Record, Recorded,
    RecordedSettings, RunInput, RunRecord, SettingsFrom, Unreadable, Why,
};
use lanectl_core::domain::guard::{
    ActiveMode, CommandSummary, GuardMode, Origin, Place, Sighting, SightingState, Subject,
};
use lanectl_core::domain::health::{Bytes, GaugeView};
use lanectl_core::domain::ids::RecipeName;
use lanectl_core::domain::job::Signal;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::watch::{
    Caller, DaemonBeat, DaemonRun, Mark, ProgramMatch, ProgramSeen, Withheld,
};

const TICK: Span = Span::from_secs(5);
const GIB: u64 = 1 << 30;

fn beat(pid: u32) -> DaemonBeat {
    DaemonBeat::start(
        owner("lanectl-daemon"),
        ProcessIdentity::new(pid, EARLIER),
        START,
    )
}

fn program(mark: Mark) -> ProgramSeen {
    ProgramSeen {
        shown: HERE.to_owned(),
        mark,
    }
}

fn run_of(beat: &DaemonBeat) -> DaemonRun {
    DaemonRun::of_beat(
        beat,
        "0.1.0".to_owned(),
        program(Mark::Read(HERE_MARK.to_owned())),
    )
}

/// What a daemon of `beat` records, with `input`.
fn record_of(beat: &DaemonBeat, input: Input) -> RunRecord {
    RunRecord {
        run: run_of(beat),
        input,
    }
}

/// The beat of a daemon whose process is there, and the record it left (or
/// none).
async fn running_daemon(h: &Harness, pid: u32, run: Option<RunRecord>) -> DaemonBeat {
    let beat = beat(pid);
    let stored = beat.clone();
    h.store
        .write(move |tx| {
            tx.put_daemon_beat(&stored)?;
            if let Some(run) = &run {
                tx.put_daemon_run(run)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    h.processes.set_present(pid, EARLIER);
    beat
}

fn stray(pid: u32) -> Sighting {
    Sighting::from_parts(
        Subject {
            process: identity(pid),
            recipe: RecipeName::new("cargo").unwrap(),
            command: CommandSummary {
                program: "cargo".into(),
                args: vec!["build".into()],
            },
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        START,
        SightingState::Flagged {
            at: START.saturating_add(secs(15)),
            under: ActiveMode::Enforce,
        },
    )
}

/// Settings with the guard in `mode`.
fn guarding(mode: GuardMode) -> SourcedSettings {
    sourced(|args| args.guard.mode = Some(mode))
}

/// Settings that watch the memory.
fn watching_memory() -> SourcedSettings {
    sourced(|args| {
        args.health.memory = Some(PartialMemory {
            below: Some(Bytes::new(2 * GIB).into()),
            recover_above: Some(Bytes::new(3 * GIB).into()),
            hold: Some(secs(0)),
            on_alert: None,
            critical: None,
        });
    })
}

fn read(run: DaemonRun, sourced: SourcedSettings) -> Recorded {
    Recorded::Read {
        run: Box::new(run),
        sourced: Box::new(sourced),
    }
}

async fn until_sleeps(h: &Harness, n: usize) {
    for _ in 0..10_000 {
        if h.clock.sleeps().len() >= n {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!(
        "the daemon did not ask for {n} sleeps: {:?}",
        h.clock.sleeps()
    );
}

/// A harness whose daemon sleeps on a clock that only the test moves.
fn manual_daemon() -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(TICK);
        args.guard.mode = Some(GuardMode::Off);
    }));
    h.clock.set_auto(false);
    h
}

/// Runs the daemon `boot`ed until it has started, and then ends it.
async fn start_and_stop(h: &Harness, boot: Boot) {
    let driver = async {
        until_sleeps(h, 1).await;
        h.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(h.daemon_with(boot), driver);
    end.unwrap();
}

// -- what the daemon records when it starts ----------------------------------

#[tokio::test]
async fn the_daemon_records_what_it_started_with_and_the_record_is_its_own() {
    let h = manual_daemon();
    let input = RunInput {
        file: Some(FileInput {
            shown: "/abs/path/config.toml".to_owned(),
            text: "[guard]\nmode = \"enforce\"\n".to_owned(),
        }),
        env: vec![("LANECTL_TIMING_GUARD_TICK".to_owned(), "2".to_owned())],
    };
    let boot = Boot {
        version: "9.9.9".to_owned(),
        program: program(Mark::Read("7:7".to_owned())),
        input: Input::Recorded(input.clone()),
    };

    start_and_stop(&h, boot).await;

    let record = h.store.daemon_run().unwrap();
    assert_eq!(record.run.version, "9.9.9");
    assert_eq!(record.run.program, program(Mark::Read("7:7".to_owned())));
    assert_eq!(record.input, Input::Recorded(input));
    let beat = h.store.daemon_beat().unwrap();
    assert!(
        record.run.belongs_to(&beat),
        "the record names the daemon of the beat"
    );
}

#[tokio::test]
async fn the_record_is_written_in_the_write_that_records_the_start() {
    let h = manual_daemon();
    h.store.fail_write(1, Failure::Commit);

    let end = h.daemon().await;

    assert!(matches!(end, Err(DaemonError::Store(_))), "{end:?}");
    assert_eq!(h.store.daemon_run(), None);
    assert_eq!(h.store.daemon_beat(), None);
    assert!(h.store.watch_events().is_empty());
}

#[tokio::test]
async fn a_daemon_that_starts_again_replaces_the_record() {
    let h = manual_daemon();
    start_and_stop(&h, h.boot()).await;
    let first = h.store.daemon_run().unwrap();
    h.clock.advance(secs(60));
    let another = Boot {
        version: "0.2.0".to_owned(),
        ..h.boot()
    };

    start_and_stop(&h, another).await;

    let second = h.store.daemon_run().unwrap();
    assert_eq!(second.run.version, "0.2.0");
    assert_ne!(second.run.of.started_at, first.run.of.started_at);
}

#[tokio::test]
async fn a_daemon_that_was_given_an_input_that_is_withheld_starts_and_records_the_reason() {
    for reason in [Withheld::NotOwner, Withheld::CouldNotTighten] {
        let h = manual_daemon();
        let boot = Boot {
            input: Input::Withheld(reason),
            ..h.boot()
        };

        start_and_stop(&h, boot).await;

        let record = h.store.daemon_run().unwrap();
        assert_eq!(record.input, Input::Withheld(reason));
        assert_eq!(h.store.watch_events().len(), 2, "it started and it stopped");
    }
}

#[tokio::test]
async fn status_says_the_daemon_did_not_record_its_settings_for_that_reason() {
    for reason in [Withheld::NotOwner, Withheld::CouldNotTighten] {
        let h = Harness::new();
        let beat = beat(700);
        let record = record_of(&beat, Input::Withheld(reason));
        running_daemon(&h, 700, Some(record.clone())).await;

        let status = h
            .status_with(Recorded::Withheld {
                run: Box::new(record.run),
                reason,
            })
            .await
            .unwrap();

        let SettingsFrom::ThisCall(Why::Withheld(said)) = status.from else {
            panic!("{:?}", status.from);
        };
        assert_eq!(said, reason);
    }
}

#[tokio::test]
async fn the_record_of_the_daemon_is_read_back_only_when_the_beat_names_it() {
    let h = Harness::new();
    let beat = running_daemon(&h, 700, None).await;
    let own = record_of(&beat, Input::Recorded(RunInput::default()));
    let other_daemon = DaemonBeat::start(
        owner("lanectl-daemon"),
        ProcessIdentity::new(999, EARLIER),
        START,
    );
    let earlier = record_of(&other_daemon, Input::Recorded(RunInput::default()));

    h.store
        .write({
            let own = own.clone();
            move |tx| tx.put_daemon_run(&own)
        })
        .await
        .unwrap();
    assert_eq!(h.app.daemon_run().await.unwrap(), Some(own));

    h.store
        .write(move |tx| tx.put_daemon_run(&earlier))
        .await
        .unwrap();
    assert_eq!(
        h.app.daemon_run().await.unwrap(),
        None,
        "a record left by an earlier daemon is no record"
    );
}

#[tokio::test]
async fn a_store_that_never_held_a_beat_has_no_record_to_offer() {
    let h = Harness::new();
    assert_eq!(h.app.daemon_run().await.unwrap(), None);
    assert_eq!(h.app.running_daemon_run().await.unwrap(), None);
}

#[tokio::test]
async fn the_record_of_a_daemon_that_has_stopped_is_not_offered_as_the_running_daemons() {
    let h = Harness::new();
    let beat = running_daemon(&h, 700, None).await;
    let own = record_of(&beat, Input::Recorded(RunInput::default()));
    h.store
        .write({
            let own = own.clone();
            move |tx| tx.put_daemon_run(&own)
        })
        .await
        .unwrap();
    assert_eq!(h.app.running_daemon_run().await.unwrap(), Some(own));

    h.processes.set_absent(700);
    assert_eq!(
        h.app.running_daemon_run().await.unwrap(),
        None,
        "a daemon that has stopped leaves no record to show"
    );
}

// -- which settings the daemon's part of the report is built with -------------

fn running_with(record: Record) -> DaemonStatus {
    DaemonStatus::Running {
        beat: beat(700),
        record,
    }
}

fn found(settings: RecordedSettings) -> Record {
    Record::Found {
        run: Box::new(run_of(&beat(700))),
        program: ProgramCheck {
            matched: ProgramMatch::Same,
            caller: Caller::SameFile,
        },
        settings,
    }
}

#[test]
fn the_settings_of_the_daemon_part_are_this_calls_when_the_daemon_is_not_running() {
    let here = defaults().into_settings();
    for daemon in [
        DaemonStatus::NeverRan,
        DaemonStatus::NotRunning { beat: beat(700) },
        DaemonStatus::Unknown { beat: beat(700) },
    ] {
        let effective = Effective::of(&daemon, &here);
        assert!(
            matches!(effective.from, SettingsFrom::ThisCall(Why::NotRunning)),
            "{:?}",
            effective.from
        );
        assert!(std::ptr::eq(effective.settings, &here));
    }
}

#[test]
fn the_settings_of_the_daemon_part_are_this_calls_when_the_daemon_left_no_record() {
    let here = defaults().into_settings();
    let daemon = running_with(Record::None);
    let effective = Effective::of(&daemon, &here);
    assert!(matches!(
        effective.from,
        SettingsFrom::ThisCall(Why::NoRecord)
    ));
    assert!(std::ptr::eq(effective.settings, &here));
}

#[test]
fn the_settings_of_the_daemon_part_are_this_calls_when_the_daemon_did_not_record_them() {
    let here = defaults().into_settings();
    let daemon = running_with(found(RecordedSettings::Withheld(Withheld::NotOwner)));
    let effective = Effective::of(&daemon, &here);
    assert!(matches!(
        effective.from,
        SettingsFrom::ThisCall(Why::Withheld(Withheld::NotOwner))
    ));
    assert!(std::ptr::eq(effective.settings, &here));
}

#[test]
fn the_settings_of_the_daemon_part_are_this_calls_when_the_record_could_not_be_read() {
    let here = defaults().into_settings();
    let why = Unreadable::Settings(SettingsError::Invalid {
        key: "guard.mode".to_owned(),
        reason: "planted".to_owned(),
    });
    let daemon = running_with(found(RecordedSettings::Unreadable(std::sync::Arc::new(
        why,
    ))));
    let effective = Effective::of(&daemon, &here);
    let SettingsFrom::ThisCall(Why::Unreadable(why)) = &effective.from else {
        panic!("{:?}", effective.from);
    };
    assert!(why.to_string().contains("guard.mode"), "{why}");
    assert!(std::ptr::eq(effective.settings, &here));
}

#[test]
fn the_settings_of_the_daemon_part_are_the_daemons_when_its_record_was_read() {
    let here = defaults().into_settings();
    let daemons = guarding(GuardMode::Enforce).into_settings();
    let daemon = running_with(found(RecordedSettings::Read {
        settings: Box::new(daemons),
        drift: lanectl_core::app::Drift::default(),
    }));
    let effective = Effective::of(&daemon, &here);
    assert!(matches!(
        effective.from,
        SettingsFrom::Daemon {
            rebuilt_by: Caller::SameFile
        }
    ));
    assert_eq!(effective.settings.guard().mode(), GuardMode::Enforce);
}

#[tokio::test]
async fn a_stray_stays_listed_when_the_daemon_enforces_and_this_call_has_the_guard_off() {
    let h = Harness::with_settings(settings(|args| args.guard.mode = Some(GuardMode::Off)));
    h.store.plant_sighting(stray(501));
    let beat = running_daemon(&h, 700, None).await;
    let run = run_of(&beat);

    let daemons = h
        .status_with(read(run, guarding(GuardMode::Enforce)))
        .await
        .unwrap();
    let without = h.status().await.unwrap();

    assert_eq!(daemons.guard.mode, GuardMode::Enforce);
    assert_eq!(daemons.guard.strays.len(), 1);
    assert!(matches!(daemons.from, SettingsFrom::Daemon { .. }));
    assert_eq!(without.guard.mode, GuardMode::Off, "no record: this call's");
    assert!(without.guard.strays.is_empty());
    assert!(matches!(
        without.from,
        SettingsFrom::ThisCall(Why::NoRecord)
    ));
}

#[tokio::test]
async fn the_health_part_is_built_with_the_rules_of_the_daemon() {
    let h = Harness::new();
    let beat = running_daemon(&h, 700, None).await;
    let run = run_of(&beat);

    let daemons = h.status_with(read(run, watching_memory())).await.unwrap();
    let this_calls = h.status().await.unwrap();

    assert_eq!(daemons.health.watched.len(), 1, "the daemon's memory rule");
    assert_eq!(daemons.health.watched[0].gauge, GaugeView::NotRead);
    assert!(
        this_calls.health.watched.is_empty(),
        "this call has no rule: {:?}",
        this_calls.health.watched
    );
}

#[tokio::test]
async fn what_the_commands_do_is_still_built_with_the_settings_of_this_call() {
    let h = Harness::with_settings(sourced(|args| {
        args.timing.poll_interval = Some(secs(3));
    }));
    let beat = running_daemon(&h, 700, None).await;
    let run = run_of(&beat);
    h.occupy("holder", 3600).await;

    let status = h.status_with(read(run, watching_memory())).await.unwrap();

    assert_eq!(status.lanes.len(), 1, "the lanes are this call's");
    assert_eq!(status.lanes[0].leases.len(), 1);
}

#[tokio::test]
async fn a_record_that_the_beat_does_not_name_is_no_record() {
    let h = Harness::new();
    h.store.plant_sighting(stray(501));
    let beat = running_daemon(&h, 700, None).await;
    let other = DaemonBeat::start(
        owner("lanectl-daemon"),
        ProcessIdentity::new(700, EARLIER),
        START.saturating_add(secs(1)),
    );
    let not_this_daemons = run_of(&other);
    assert!(!not_this_daemons.belongs_to(&beat));

    let status = h
        .status_with(read(not_this_daemons, guarding(GuardMode::Enforce)))
        .await
        .unwrap();

    assert!(matches!(status.from, SettingsFrom::ThisCall(Why::NoRecord)));
    let DaemonStatus::Running { record, .. } = &status.daemon else {
        panic!("{:?}", status.daemon);
    };
    assert!(matches!(record, Record::None), "{record:?}");
    assert_eq!(status.guard.mode, GuardMode::Shadow, "this call's mode");
}

#[tokio::test]
async fn a_record_that_could_not_be_read_is_said_and_never_replaced_by_this_calls_settings() {
    let h = Harness::new();
    let beat = running_daemon(&h, 700, None).await;
    let run = run_of(&beat);
    let why = Unreadable::Settings(SettingsError::Invalid {
        key: "timing.poll_interval".to_owned(),
        reason: "planted".to_owned(),
    });

    let status = h
        .status_with(Recorded::Unreadable {
            run: Box::new(run),
            why,
        })
        .await
        .unwrap();

    let SettingsFrom::ThisCall(Why::Unreadable(why)) = &status.from else {
        panic!("{:?}", status.from);
    };
    assert!(why.to_string().contains("timing.poll_interval"), "{why}");
    let DaemonStatus::Running { record, .. } = &status.daemon else {
        panic!("{:?}", status.daemon);
    };
    assert!(
        matches!(
            record,
            Record::Found {
                settings: RecordedSettings::Unreadable(_),
                ..
            }
        ),
        "the record is kept, with its error: {record:?}"
    );
}

#[tokio::test]
async fn a_daemon_that_is_not_running_shows_no_record() {
    let h = Harness::new();
    let beat = running_daemon(&h, 700, None).await;
    h.processes.set_absent(700);
    let run = run_of(&beat);

    let status = h
        .status_with(read(run, guarding(GuardMode::Enforce)))
        .await
        .unwrap();

    assert!(matches!(status.daemon, DaemonStatus::NotRunning { .. }));
    assert!(matches!(
        status.from,
        SettingsFrom::ThisCall(Why::NotRunning)
    ));
}

// -- the settings that differ -------------------------------------------------

#[tokio::test]
async fn the_settings_that_differ_from_this_calls_are_listed_with_both_values() {
    let h = Harness::with_settings(sourced(|args| args.timing.guard_tick = Some(secs(2))));
    let beat = running_daemon(&h, 700, None).await;
    let run = run_of(&beat);
    let daemons = sourced(|args| {
        args.guard.mode = Some(GuardMode::Enforce);
        args.timing.guard_tick = Some(secs(5));
    });

    let status = h.status_with(read(run, daemons)).await.unwrap();

    let DaemonStatus::Running {
        record:
            Record::Found {
                settings: RecordedSettings::Read { drift, .. },
                ..
            },
        ..
    } = &status.daemon
    else {
        panic!("{:?}", status.daemon);
    };
    let keys: Vec<&str> = drift
        .changes
        .iter()
        .map(|change| change.key.as_str())
        .collect();
    assert_eq!(keys, ["guard.mode", "timing.guard_tick"]);
}

#[tokio::test]
async fn settings_that_are_the_same_do_not_differ() {
    let h = Harness::new();
    let beat = running_daemon(&h, 700, None).await;
    let run = run_of(&beat);

    let status = h.status_with(read(run, defaults())).await.unwrap();

    let DaemonStatus::Running {
        record:
            Record::Found {
                settings: RecordedSettings::Read { drift, .. },
                ..
            },
        ..
    } = &status.daemon
    else {
        panic!("{:?}", status.daemon);
    };
    assert!(drift.is_empty(), "{drift:?}");
}

// -- the program --------------------------------------------------------------

/// The program check `status` made for a daemon that started as `recorded`.
async fn program_check(h: &Harness, recorded: Mark) -> ProgramCheck {
    let beat = running_daemon(h, 700, None).await;
    let run = DaemonRun::of_beat(&beat, "0.1.0".to_owned(), program(recorded));
    let status = h.status_with(read(run, defaults())).await.unwrap();
    let DaemonStatus::Running {
        record: Record::Found { program, .. },
        ..
    } = status.daemon
    else {
        panic!("no record was found");
    };
    program
}

#[tokio::test]
async fn a_program_whose_file_is_as_it_was_is_the_same() {
    let h = Harness::new();
    let check = program_check(&h, Mark::Read(HERE_MARK.to_owned())).await;
    assert_eq!(check.matched, ProgramMatch::Same);
    assert_eq!(check.caller, Caller::SameFile);
    assert!(!check.defaults_may_differ());
}

#[tokio::test]
async fn a_program_whose_file_was_replaced_since_the_daemon_started_is_replaced() {
    let h = Harness::new();
    let check = program_check(&h, Mark::Read("1:1".to_owned())).await;
    assert_eq!(check.matched, ProgramMatch::Replaced);
    assert!(check.defaults_may_differ());
}

#[tokio::test]
async fn a_program_whose_file_is_gone_is_gone() {
    let h = Harness::new();
    h.programs.set(HERE, Mark::Missing);
    let check = program_check(&h, Mark::Read(HERE_MARK.to_owned())).await;
    assert_eq!(check.matched, ProgramMatch::Gone);
}

#[tokio::test]
async fn a_program_that_could_not_be_looked_at_is_unknown_and_so_is_one_that_was_missing() {
    let h = Harness::new();
    h.programs.set(HERE, Mark::Unread);
    assert_eq!(
        program_check(&h, Mark::Read(HERE_MARK.to_owned()))
            .await
            .matched,
        ProgramMatch::Unknown
    );
    let h = Harness::new();
    assert_eq!(
        program_check(&h, Mark::Missing).await.matched,
        ProgramMatch::Unknown,
        "a file that was not there when the daemon started is not one that is gone"
    );
}

#[tokio::test]
async fn a_lanectl_that_is_another_file_than_the_daemons_program_says_so() {
    let h = Harness::new();
    h.programs
        .ask_from("/abs/path/other/lanectl", Mark::Read("5:5".to_owned()));
    let check = program_check(&h, Mark::Read(HERE_MARK.to_owned())).await;
    assert_eq!(check.caller, Caller::Another);
    assert!(check.defaults_may_differ());
}

#[tokio::test]
async fn status_is_made_whole_when_the_program_that_asks_cannot_be_named() {
    let h = Harness::new();
    h.programs.cannot_name_the_caller();

    let check = program_check(&h, Mark::Read(HERE_MARK.to_owned())).await;

    assert_eq!(check.matched, ProgramMatch::Same);
    assert_eq!(check.caller, Caller::Unknown, "not another file");
    assert!(
        check.defaults_may_differ(),
        "this lanectl's defaults may be other than the daemon's"
    );
}

#[tokio::test]
async fn status_still_writes_nothing_with_a_record_and_a_program_to_compare() {
    let h = Harness::new();
    let beat = running_daemon(&h, 700, None).await;
    let run = run_of(&beat);
    let writes = h.store.writes();
    let before = (
        h.store.snapshot(),
        h.store.daemon_beat(),
        h.store.daemon_run(),
    );

    h.status_with(read(run, guarding(GuardMode::Enforce)))
        .await
        .unwrap();

    assert_eq!(h.store.writes(), writes);
    assert_eq!(
        (
            h.store.snapshot(),
            h.store.daemon_beat(),
            h.store.daemon_run()
        ),
        before
    );
}
