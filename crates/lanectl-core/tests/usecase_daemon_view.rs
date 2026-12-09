//! What `status` shows of the daemon that answers it: the record it left when
//! it started (written in the write of its start), the settings its part of
//! the report is built with, and how its program compares with the files there
//! are now.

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
use common::{EARLIER, Failure, Harness, START, owner, secs, settings, sourced};
use lanectl_core::app::ports::Store;
use lanectl_core::app::settings::{PartialMemory, SourcedSettings};
use lanectl_core::app::{Boot, DaemonError, ProgramCheck, Record};
use lanectl_core::domain::guard::{
    ActiveMode, CommandSummary, GuardMode, Origin, Place, Sighting, SightingState, Subject,
};
use lanectl_core::domain::health::{Bytes, GaugeView};
use lanectl_core::domain::ids::RecipeName;
use lanectl_core::domain::job::Signal;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::watch::{DaemonBeat, DaemonRun, Mark, ProgramMatch, ProgramSeen};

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

/// The beat of the daemon that answers, and the record it left (or none).
async fn answering_daemon(h: &Harness, pid: u32, run: Option<DaemonRun>) -> DaemonBeat {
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
async fn the_daemon_records_what_it_started_as_and_the_record_names_its_beat() {
    let h = manual_daemon();
    let boot = Boot {
        version: "9.9.9".to_owned(),
        program: program(Mark::Read("7:7".to_owned())),
    };

    start_and_stop(&h, boot).await;

    let run = h.store.daemon_run().unwrap();
    assert_eq!(run.version, "9.9.9");
    assert_eq!(run.program, program(Mark::Read("7:7".to_owned())));
    let beat = h.store.daemon_beat().unwrap();
    assert_eq!(run.of.holder, *beat.holder());
    assert_eq!(run.of.started_at, beat.started_at());
}

#[tokio::test]
async fn the_record_is_written_in_the_write_that_records_the_start() {
    let h = manual_daemon();
    h.store.fail_write(1, Failure::Query);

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
    assert_eq!(second.version, "0.2.0");
    assert_ne!(second.of.started_at, first.of.started_at);
}

// -- the record in the report -------------------------------------------------

#[tokio::test]
async fn a_daemon_that_left_no_record_shows_none() {
    let h = Harness::new();
    let beat = answering_daemon(&h, 700, None).await;

    let status = h.status().await.unwrap();

    assert_eq!(status.daemon.beat, beat);
    assert_eq!(status.daemon.record, Record::None);
}

#[tokio::test]
async fn the_record_the_daemon_left_is_shown_as_it_was_written() {
    let h = Harness::new();
    let run = run_of(&beat(700));
    answering_daemon(&h, 700, Some(run.clone())).await;

    let status = h.status().await.unwrap();

    let Record::Found { run: shown, .. } = status.daemon.record else {
        panic!("no record was found");
    };
    assert_eq!(*shown, run);
}

// -- which settings the daemon's part of the report is built with -------------

#[tokio::test]
async fn the_guard_part_is_built_with_the_settings_of_the_daemon_that_answers() {
    let enforcing = Harness::with_settings(guarding(GuardMode::Enforce));
    enforcing.store.plant_sighting(stray(501));
    let off = Harness::with_settings(guarding(GuardMode::Off));
    off.store.plant_sighting(stray(501));

    let listed = enforcing.status().await.unwrap();
    let not_listed = off.status().await.unwrap();

    assert_eq!(listed.guard.mode, GuardMode::Enforce);
    assert_eq!(listed.guard.strays.len(), 1);
    assert_eq!(not_listed.guard.mode, GuardMode::Off);
    assert!(not_listed.guard.strays.is_empty());
}

#[tokio::test]
async fn the_health_part_is_built_with_the_rules_of_the_daemon_that_answers() {
    let watching = Harness::with_settings(watching_memory());
    let not_watching = Harness::new();

    let with_rule = watching.status().await.unwrap();
    let without = not_watching.status().await.unwrap();

    assert_eq!(
        with_rule.health.watched.len(),
        1,
        "the daemon's memory rule"
    );
    assert_eq!(with_rule.health.watched[0].gauge, GaugeView::NotRead);
    assert!(
        without.health.watched.is_empty(),
        "no rule: {:?}",
        without.health.watched
    );
}

// -- the program --------------------------------------------------------------

/// The program check `status` made for a daemon that started as `recorded`.
async fn program_check(h: &Harness, recorded: Mark) -> ProgramCheck {
    let run = DaemonRun::of_beat(&beat(700), "0.1.0".to_owned(), program(recorded));
    answering_daemon(h, 700, Some(run)).await;
    let status = h.status().await.unwrap();
    let Record::Found { program, .. } = status.daemon.record else {
        panic!("no record was found");
    };
    program
}

#[tokio::test]
async fn a_program_whose_file_is_as_it_was_is_the_same() {
    let h = Harness::new();
    let check = program_check(&h, Mark::Read(HERE_MARK.to_owned())).await;
    assert_eq!(check.matched, ProgramMatch::Same);
}

#[tokio::test]
async fn a_program_whose_file_was_replaced_since_the_daemon_started_is_replaced() {
    let h = Harness::new();
    let check = program_check(&h, Mark::Read("1:1".to_owned())).await;
    assert_eq!(check.matched, ProgramMatch::Replaced);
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
async fn status_still_writes_nothing_with_a_record_and_a_program_to_compare() {
    let h = Harness::new();
    answering_daemon(&h, 700, Some(run_of(&beat(700)))).await;
    let writes = h.store.writes();
    let before = (
        h.store.snapshot(),
        h.store.daemon_beat(),
        h.store.daemon_run(),
    );

    h.status().await.unwrap();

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
