//! More documents of the store: the events of the census and the path a sweep
//! ran by, the reaction events of a schedule, the events of the health check,
//! the origin and the place a sighting keeps and its events say, and the
//! events of a keep. Each is written with the words of the store, reads back
//! as written, and a record that could not have been written is refused; a
//! document an earlier version wrote still reads.

use std::collections::BTreeSet;

use uuid::Uuid;

use super::FileStore;
use super::sighting_row::SightingRow;
use super::test_fixtures::{at, first, main_disk, opened};
use super::tests_documents::{doc, event_with_detail, kinds, stored};
use super::watch_row::{self, WatchRow};
use crate::app::ports::{Store, StoreError};
use crate::domain::census::DirPath;
use crate::domain::cleanup::{KeepEnd, KeepPath, KeepReason, KeepRef, Kept, ToolEnd};
use crate::domain::guard::{
    ActiveMode, CommandSummary, Cwd, NoPlace, Origin, Place, Sighting, SightingEnd, SightingState,
    StopKind, Subject, Whereabouts,
};
use crate::domain::health::{
    Alarm, Bytes, DiskName, DiskSlot, GaugeId, GroupName, Level, ReactionOwner, ReactionWhat,
    ReadingNote, ScheduleName, SkipReason, VolumeName,
};
use crate::domain::holding::{SizeCap, WarnChange};
use crate::domain::ids::{HoldingName, KeepId, OwnerName, RecipeName, SweepName, WorkspaceKey};
use crate::domain::job::{ChildExit, CommandLine, RunOutcome, SpawnFailure, TerminationSignal};
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Span;
use crate::domain::watch::{Seq, SweepPath, WatchEvent};
use crate::domain::worktree::ProjectName;

/// The record of `event` as a line holds it, read back to an event.
fn record_event(event: &WatchEvent) -> WatchEvent {
    let row = WatchRow::from_event(event).unwrap();
    let line = serde_json::to_string(&row).unwrap();
    let row: WatchRow = serde_json::from_str(&line).unwrap();
    row.into_event().unwrap()
}

/// The document each of `events` is written with.
fn details(events: &[WatchEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| WatchRow::from_event(event).unwrap().detail.unwrap())
        .collect()
}

// --- the census and the path a sweep ran by --------------------------------

fn dir(raw: &str) -> DirPath {
    DirPath::new(raw).unwrap()
}

fn holding(raw: &str) -> HoldingName {
    HoldingName::new(raw).unwrap()
}

fn cap() -> SizeCap {
    SizeCap::new(Bytes::new(30 << 30), Bytes::new(20 << 30)).unwrap()
}

#[test]
fn an_unaccounted_directory_reads_back_with_and_without_the_residual_it_was_reported_at() {
    for reported_before in [None, Some(Bytes::new(2 << 30))] {
        let event = WatchEvent::DiskUnaccounted {
            at: at(4),
            dir: dir("/home/me/.cache"),
            residual: Bytes::new(3 << 30),
            reported_before,
        };
        assert_eq!(record_event(&event), event);
    }
    let row = WatchRow::from_event(&WatchEvent::DiskUnaccounted {
        at: at(4),
        dir: dir("/x"),
        residual: Bytes::new(3),
        reported_before: None,
    })
    .unwrap();
    assert_eq!(row.kind, "disk_unaccounted");
    assert_eq!(row.detail.unwrap(), r#"{"dir":"/x","residual":3}"#);
    assert_eq!((row.sweep_path, row.sweep_holding), (None, None));
}

#[test]
fn a_warning_that_entered_and_one_that_left_read_back_with_the_size_and_the_cap() {
    for change in [
        WarnChange::Entered {
            size: Bytes::new(31 << 30),
            cap: cap(),
        },
        WarnChange::Left {
            size: Bytes::new(19 << 30),
            cap: cap(),
        },
    ] {
        let event = WatchEvent::HoldingWarned {
            at: at(6),
            holding: holding("claude-transcripts"),
            change,
        };
        assert_eq!(record_event(&event), event);
    }
    let row = WatchRow::from_event(&WatchEvent::HoldingWarned {
        at: at(6),
        holding: holding("t"),
        change: WarnChange::Entered {
            size: Bytes::new(5),
            cap: SizeCap::new(Bytes::new(4), Bytes::new(2)).unwrap(),
        },
    })
    .unwrap();
    assert_eq!(row.kind, "holding_warned");
    assert_eq!(
        row.detail.unwrap(),
        r#"{"holding":"t","change":"entered","size":5,"high":4,"low":2}"#
    );
}

#[test]
fn a_document_with_a_field_it_does_not_know_or_marks_that_are_no_cap_is_refused() {
    let read = |kind: &str, detail: &str| event_with_detail(1, kind, Some(detail));
    assert!(read("disk_unaccounted", r#"{"dir":"/x","residual":3}"#).is_ok());
    assert!(
        read(
            "disk_unaccounted",
            r#"{"dir":"/x","residual":3,"owner":"a"}"#
        )
        .is_err()
    );
    assert!(read("disk_unaccounted", r#"{"dir":"","residual":3}"#).is_err());
    assert!(read("disk_unaccounted", r#"{"dir":"/x"}"#).is_err());
    let warned = |change: &str, high: u64, low: u64| {
        format!(r#"{{"holding":"t","change":"{change}","size":5,"high":{high},"low":{low}}}"#)
    };
    assert!(read("holding_warned", &warned("entered", 4, 2)).is_ok());
    assert!(
        read("holding_warned", &warned("entered", 2, 2)).is_err(),
        "marks"
    );
    assert!(
        read("holding_warned", &warned("stayed", 4, 2)).is_err(),
        "change"
    );
    assert!(
        read(
            "holding_warned",
            r#"{"holding":"t","change":"left","size":5,"high":4,"low":2,"extra":1}"#
        )
        .is_err()
    );
    assert!(event_with_detail(1, "disk_unaccounted", None).is_err());
}

fn sweep_ran(path: SweepPath) -> WatchEvent {
    WatchEvent::SweepRan {
        at: at(1),
        name: SweepName::new("docker-volumes").unwrap(),
        path,
        end: ToolEnd::Exited(0),
    }
}

#[test]
fn the_path_a_sweep_ran_by_is_written_in_two_fields_and_nothing_else_has_them() {
    let free = WatchRow::from_event(&sweep_ran(SweepPath::Free)).unwrap();
    assert_eq!(
        (free.sweep_path.as_deref(), free.sweep_holding),
        (Some("free"), None)
    );
    let held = WatchRow::from_event(&sweep_ran(SweepPath::Holding(holding("docker")))).unwrap();
    assert_eq!(
        (held.sweep_path.as_deref(), held.sweep_holding.as_deref()),
        (Some("holding"), Some("docker"))
    );
    let other = WatchRow::from_event(&WatchEvent::DaemonStarted { at: at(1) }).unwrap();
    assert_eq!((other.sweep_path, other.sweep_holding), (None, None));
}

#[test]
fn a_sweep_event_of_a_holding_reads_back_with_its_holding() {
    for path in [SweepPath::Free, SweepPath::Holding(holding("docker"))] {
        assert_eq!(record_event(&sweep_ran(path.clone())), sweep_ran(path));
    }
}

#[test]
fn a_pair_of_fields_that_no_sweep_writes_is_refused() {
    let detail = r#"{"sweep":"docker-volumes","end":{"kind":"exited","code":0}}"#;
    let read = |path: Option<&str>, holding: Option<&str>| {
        watch_row::read::event_of_row(1, "sweep_ran", Some(detail), path, holding)
    };
    assert!(read(Some("free"), None).is_ok());
    assert!(read(Some("holding"), Some("docker")).is_ok());
    assert!(
        read(None, None).is_ok(),
        "a record written before the fields"
    );
    assert!(
        read(Some("free"), Some("docker")).is_err(),
        "free with a name"
    );
    assert!(
        read(Some("holding"), None).is_err(),
        "holding without a name"
    );
    assert!(read(None, Some("docker")).is_err(), "a name with no path");
    assert!(read(Some("elsewhere"), None).is_err(), "no such path");
    assert!(
        read(Some("holding"), Some("not a name")).is_err(),
        "no such name"
    );
}

#[test]
fn a_record_that_is_not_about_a_sweep_has_neither_field() {
    assert!(watch_row::read::event_of_row(1, "daemon_started", None, None, None).is_ok());
    assert!(watch_row::read::event_of_row(1, "daemon_started", None, Some("free"), None).is_err());
    assert!(
        watch_row::read::event_of_row(1, "daemon_started", None, None, Some("docker")).is_err()
    );
}

#[tokio::test]
async fn the_events_of_the_census_and_of_a_sweep_by_a_holding_read_back_from_the_files() {
    let written = vec![
        sweep_ran(SweepPath::Free),
        sweep_ran(SweepPath::Holding(holding("docker"))),
        WatchEvent::DiskUnaccounted {
            at: at(2),
            dir: dir("/x"),
            residual: Bytes::new(9),
            reported_before: Some(Bytes::new(4)),
        },
        WatchEvent::HoldingWarned {
            at: at(3),
            holding: holding("claude"),
            change: WarnChange::Left {
                size: Bytes::new(1),
                cap: cap(),
            },
        },
    ];
    let (read, lines) = stored(written.clone()).await;
    assert_eq!(read, written);
    let fields: Vec<(Option<&str>, Option<&str>)> = lines
        .iter()
        .map(|line| {
            (
                line.get("sweep_path").and_then(|value| value.as_str()),
                line.get("sweep_holding").and_then(|value| value.as_str()),
            )
        })
        .collect();
    assert_eq!(
        fields,
        [
            (Some("free"), None),
            (Some("holding"), Some("docker")),
            (None, None),
            (None, None)
        ]
    );
}

#[tokio::test]
async fn a_line_with_a_pair_of_fields_no_sweep_writes_is_corrupt_when_the_store_reads_it() {
    let store = opened();
    store
        .handle
        .write(|tx| tx.append_watch_event(&sweep_ran(SweepPath::Free)).map(drop))
        .await
        .unwrap();
    super::test_fixtures::edit_line(&store.history_file("watch"), |line| {
        line["event"]["sweep_holding"] = "docker".into();
    })
    .await;
    let refused = FileStore::open(store.dir.path());
    assert!(
        matches!(refused, Err(StoreError::Corrupt(_))),
        "{refused:?}"
    );
}

// --- the reaction events of a schedule -------------------------------------

fn schedule(text: &str) -> ReactionOwner {
    ReactionOwner::Schedule(ScheduleName::new(text).unwrap())
}

fn owner_of(gauge: GaugeId) -> ReactionOwner {
    ReactionOwner::Gauge(first(gauge))
}

#[tokio::test]
async fn the_reaction_events_of_a_schedule_and_of_a_resource_read_back_as_written() {
    let command = CommandLine::new("free", vec!["--now".into(), "a b".into()]);
    let mut events = Vec::new();
    for owner in [schedule("free-disk"), owner_of(GaugeId::Memory)] {
        events.push(WatchEvent::ReactionRan {
            at: at(1),
            owner: owner.clone(),
            command: command.clone(),
            outcome: RunOutcome::Completed(ChildExit::Exited(0)),
        });
        events.push(WatchEvent::ReactionSkipped {
            at: at(2),
            owner: owner.clone(),
            reason: SkipReason::Busy,
        });
        events.push(WatchEvent::ReactionAbandoned {
            at: at(3),
            owner: owner.clone(),
        });
        events.push(WatchEvent::ReactionTimedOut {
            at: at(4),
            owner: owner.clone(),
            what: ReactionWhat::Command(command.clone()),
        });
        events.push(WatchEvent::ReactionTimedOut {
            at: at(5),
            owner,
            what: ReactionWhat::Clean,
        });
    }
    let (read, _) = stored(events.clone()).await;
    assert_eq!(read, events);
}

#[test]
fn the_document_of_a_schedule_has_a_schedule_and_no_resource_and_the_other_way_round() {
    let events = [
        WatchEvent::ReactionSkipped {
            at: at(1),
            owner: schedule("free-disk"),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionSkipped {
            at: at(2),
            owner: owner_of(main_disk()),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionAbandoned {
            at: at(3),
            owner: schedule("free-disk"),
        },
        WatchEvent::ReactionTimedOut {
            at: at(4),
            owner: schedule("free-disk"),
            what: ReactionWhat::Command(CommandLine::new("free", vec!["-x".into()])),
        },
        WatchEvent::ReactionTimedOut {
            at: at(5),
            owner: owner_of(main_disk()),
            what: ReactionWhat::Clean,
        },
    ];
    let written: Vec<(String, String)> = events
        .iter()
        .map(|event| {
            let row = WatchRow::from_event(event).unwrap();
            (row.kind, row.detail.unwrap())
        })
        .collect();
    let expected = [
        (
            "reaction_skipped",
            r#"{"schedule":"free-disk","reason":"busy"}"#,
        ),
        ("reaction_skipped", r#"{"resource":"disk","reason":"busy"}"#),
        ("reaction_abandoned", r#"{"schedule":"free-disk"}"#),
        (
            "reaction_timed_out",
            r#"{"schedule":"free-disk","do":"command","program":"free","args":["-x"]}"#,
        ),
        ("reaction_timed_out", r#"{"resource":"disk","do":"clean"}"#),
    ]
    .map(|(kind, detail)| (kind.to_owned(), detail.to_owned()));
    assert_eq!(written, expected);
}

#[test]
fn a_document_that_names_both_or_neither_or_a_bad_schedule_is_refused() {
    let skipped = |detail: &str| event_with_detail(1, "reaction_skipped", Some(detail)).is_err();
    assert!(skipped(
        r#"{"resource":"disk","schedule":"a","reason":"busy"}"#
    ));
    assert!(skipped(r#"{"reason":"busy"}"#));
    assert!(skipped(r#"{"schedule":"a:b","reason":"busy"}"#));
    assert!(skipped(r#"{"schedule":"","reason":"busy"}"#));
    assert!(skipped(r#"{"resource":"cpu","reason":"busy"}"#));
    let abandoned =
        |detail: &str| event_with_detail(1, "reaction_abandoned", Some(detail)).is_err();
    assert!(abandoned("{}"));
    assert!(abandoned(r#"{"resource":"disk","schedule":"a"}"#));
    let ran = r#"{"resource":"disk","schedule":"a","program":"x","args":[],"outcome":{"kind":"exited","code":0}}"#;
    assert!(event_with_detail(1, "reaction_ran", Some(ran)).is_err());
}

#[test]
fn a_time_out_document_needs_a_known_do_and_a_program_exactly_when_it_is_a_command() {
    let timed_out = |detail: &str| event_with_detail(1, "reaction_timed_out", Some(detail));
    assert!(timed_out(r#"{"schedule":"a","do":"command","program":"x"}"#).is_ok());
    assert!(timed_out(r#"{"schedule":"a","do":"clean"}"#).is_ok());
    for refused in [
        r#"{"schedule":"a","do":"command"}"#,
        r#"{"schedule":"a","do":"clean","program":"x"}"#,
        r#"{"schedule":"a","do":"reboot"}"#,
        r#"{"schedule":"a"}"#,
        r#"{"do":"clean"}"#,
        r#"{"schedule":"a","do":"clean","extra":1}"#,
    ] {
        assert!(timed_out(refused).is_err(), "{refused}");
    }
}

// --- the events of the health check ----------------------------------------

fn data() -> GaugeId {
    GaugeId::Disk(DiskSlot::Named(DiskName::new("data").unwrap()))
}

fn java() -> GaugeId {
    GaugeId::Processes(GroupName::new("java").unwrap())
}

fn volume(name: &str) -> VolumeName {
    VolumeName::new(name).unwrap()
}

fn critical(gauge: GaugeId) -> Alarm {
    Alarm {
        gauge,
        level: Level::Critical,
    }
}

fn health_events() -> Vec<WatchEvent> {
    let disk = ReadingNote::DiskFree {
        volume: volume("/System/Volumes/Data"),
        free: Bytes::new(9 * 1024 * 1024 * 1024),
    };
    let memory = ReadingNote::MemoryAvailable(Bytes::new(1_500_000_000));
    let swap = ReadingNote::SwapUsed(Bytes::new(u64::MAX));
    let group = ReadingNote::ProcessMemory {
        group: GroupName::new("java").unwrap(),
        resident: Bytes::new(3 * 1024 * 1024 * 1024),
        count: 4,
        unread: 1,
    };
    let ran = |outcome| WatchEvent::ReactionRan {
        at: at(40),
        owner: owner_of(main_disk()),
        command: CommandLine::new(
            "notify-send",
            vec!["disk is full".into(), "a b \"c\"".into()],
        ),
        outcome,
    };
    vec![
        WatchEvent::GaugeAlert {
            at: at(10),
            alarm: first(main_disk()),
            reading: disk.clone(),
            repeat: false,
        },
        WatchEvent::GaugeAlert {
            at: at(11),
            alarm: first(GaugeId::Memory),
            reading: memory,
            repeat: true,
        },
        WatchEvent::GaugeRecovered {
            at: at(12),
            alarm: first(GaugeId::Swap),
            reading: swap,
        },
        WatchEvent::GaugeRecovered {
            at: at(13),
            alarm: first(main_disk()),
            reading: disk.clone(),
        },
        WatchEvent::GaugeAlert {
            at: at(14),
            alarm: critical(main_disk()),
            reading: disk.clone(),
            repeat: false,
        },
        WatchEvent::GaugeAlert {
            at: at(15),
            alarm: critical(data()),
            reading: disk.clone(),
            repeat: true,
        },
        WatchEvent::GaugeRecovered {
            at: at(16),
            alarm: first(data()),
            reading: disk,
        },
        WatchEvent::GaugeAlert {
            at: at(17),
            alarm: first(java()),
            reading: group.clone(),
            repeat: false,
        },
        WatchEvent::GaugeRecovered {
            at: at(18),
            alarm: critical(java()),
            reading: group,
        },
        WatchEvent::ProbeFailing {
            at: at(20),
            gauge: GaugeId::Memory,
        },
        WatchEvent::ProbeBack {
            at: at(30),
            gauge: GaugeId::Memory,
        },
        WatchEvent::ProbeFailing {
            at: at(31),
            gauge: data(),
        },
        ran(RunOutcome::Completed(ChildExit::Exited(3))),
        ran(RunOutcome::Completed(ChildExit::Signaled(
            TerminationSignal::new(15).unwrap(),
        ))),
        ran(RunOutcome::NotStarted(SpawnFailure::NotFound)),
        ran(RunOutcome::NotStarted(SpawnFailure::NotExecutable)),
        ran(RunOutcome::NotStarted(SpawnFailure::Other)),
        WatchEvent::ReactionRan {
            at: at(41),
            owner: ReactionOwner::Gauge(critical(data())),
            command: CommandLine::new("free", vec![]),
            outcome: RunOutcome::Completed(ChildExit::Exited(0)),
        },
        WatchEvent::ReactionSkipped {
            at: at(50),
            owner: owner_of(GaugeId::Swap),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionSkipped {
            at: at(51),
            owner: owner_of(GaugeId::Swap),
            reason: SkipReason::ShuttingDown,
        },
        WatchEvent::ReactionSkipped {
            at: at(52),
            owner: ReactionOwner::Gauge(critical(main_disk())),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionAbandoned {
            at: at(53),
            owner: ReactionOwner::Gauge(critical(main_disk())),
        },
        WatchEvent::ReactionTimedOut {
            at: at(54),
            owner: ReactionOwner::Gauge(critical(data())),
            what: ReactionWhat::Clean,
        },
    ]
}

#[tokio::test]
async fn the_events_of_the_health_check_read_back_as_written_in_order_each_under_its_own_name() {
    let events = health_events();
    let (read, lines) = stored(events.clone()).await;
    assert_eq!(read, events);
    let names: BTreeSet<&str> = kinds(&lines).into_iter().collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "gauge_alert",
            "gauge_recovered",
            "probe_failing",
            "probe_back",
            "reaction_ran",
            "reaction_skipped",
            "reaction_abandoned",
            "reaction_timed_out",
        ])
    );
}

/// What an event of a rule written before levels and added disks existed is
/// written as: this text, byte for byte, as it always was.
#[test]
fn the_details_of_the_events_of_the_first_level_are_the_text_they_always_were() {
    let disk = ReadingNote::DiskFree {
        volume: volume("/"),
        free: Bytes::new(7),
    };
    let events = [
        WatchEvent::GaugeAlert {
            at: at(1),
            alarm: first(main_disk()),
            reading: disk,
            repeat: false,
        },
        WatchEvent::GaugeAlert {
            at: at(2),
            alarm: first(GaugeId::Memory),
            reading: ReadingNote::MemoryAvailable(Bytes::new(8)),
            repeat: true,
        },
        WatchEvent::GaugeRecovered {
            at: at(3),
            alarm: first(GaugeId::Swap),
            reading: ReadingNote::SwapUsed(Bytes::new(9)),
        },
        WatchEvent::ProbeFailing {
            at: at(4),
            gauge: main_disk(),
        },
        WatchEvent::ProbeBack {
            at: at(4),
            gauge: GaugeId::Swap,
        },
        WatchEvent::ReactionRan {
            at: at(5),
            owner: owner_of(main_disk()),
            command: CommandLine::new("notify", vec!["a b".into()]),
            outcome: RunOutcome::Completed(ChildExit::Exited(3)),
        },
        WatchEvent::ReactionSkipped {
            at: at(6),
            owner: owner_of(GaugeId::Memory),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionAbandoned {
            at: at(7),
            owner: owner_of(main_disk()),
        },
        WatchEvent::ReactionTimedOut {
            at: at(8),
            owner: owner_of(GaugeId::Swap),
            what: ReactionWhat::Clean,
        },
    ];
    assert_eq!(
        details(&events),
        [
            r#"{"resource":"disk","reading":{"kind":"disk_free","volume":"/","free":7},"repeat":false}"#,
            r#"{"resource":"memory","reading":{"kind":"memory_available","bytes":8},"repeat":true}"#,
            r#"{"resource":"swap","reading":{"kind":"swap_used","bytes":9}}"#,
            r#"{"resource":"disk"}"#,
            r#"{"resource":"swap"}"#,
            r#"{"resource":"disk","program":"notify","args":["a b"],"outcome":{"kind":"exited","code":3}}"#,
            r#"{"resource":"memory","reason":"busy"}"#,
            r#"{"resource":"disk"}"#,
            r#"{"resource":"swap","do":"clean"}"#,
        ]
    );
}

#[test]
fn the_note_of_a_group_is_written_with_its_name_count_and_unread_and_reads_back() {
    let note = ReadingNote::ProcessMemory {
        group: GroupName::new("java").unwrap(),
        resident: Bytes::new(1234),
        count: 3,
        unread: 2,
    };
    let events = [
        WatchEvent::GaugeAlert {
            at: at(1),
            alarm: critical(java()),
            reading: note.clone(),
            repeat: false,
        },
        WatchEvent::GaugeRecovered {
            at: at(2),
            alarm: first(java()),
            reading: note,
        },
    ];
    assert_eq!(
        details(&events),
        [
            r#"{"resource":"processes:java","level":"critical","reading":{"kind":"process_memory","group":"java","bytes":1234,"count":3,"unread":2},"repeat":false}"#,
            r#"{"resource":"processes:java","reading":{"kind":"process_memory","group":"java","bytes":1234,"count":3,"unread":2}}"#,
        ]
    );
    for event in &events {
        assert_eq!(&record_event(event), event);
    }
}

#[test]
fn a_detail_of_memory_written_with_the_bytes_only_still_reads() {
    let alert = event_with_detail(
        at(1).as_micros(),
        "gauge_alert",
        Some(r#"{"resource":"memory","reading":{"kind":"memory_available","bytes":8},"repeat":true}"#),
    )
    .unwrap();
    assert_eq!(
        alert,
        WatchEvent::GaugeAlert {
            at: at(1),
            alarm: first(GaugeId::Memory),
            reading: ReadingNote::MemoryAvailable(Bytes::new(8)),
            repeat: true,
        }
    );
}

#[test]
fn a_detail_of_a_group_with_a_name_no_group_has_is_refused_when_it_is_read() {
    for name in ["", "a b", "a:b"] {
        let detail = format!(
            r#"{{"resource":"processes:java","reading":{{"kind":"process_memory","group":"{name}","bytes":1,"count":1,"unread":0}}}}"#
        );
        assert!(
            event_with_detail(at(1).as_micros(), "gauge_recovered", Some(&detail)).is_err(),
            "{name:?}"
        );
    }
}

#[test]
fn the_details_name_the_added_disk_and_the_critical_level_only_when_there_are_such() {
    let disk = ReadingNote::DiskFree {
        volume: volume("/"),
        free: Bytes::new(7),
    };
    let events = [
        WatchEvent::GaugeAlert {
            at: at(1),
            alarm: critical(main_disk()),
            reading: disk.clone(),
            repeat: false,
        },
        WatchEvent::GaugeRecovered {
            at: at(2),
            alarm: first(data()),
            reading: disk,
        },
        WatchEvent::ProbeFailing {
            at: at(3),
            gauge: data(),
        },
        WatchEvent::ReactionSkipped {
            at: at(4),
            owner: ReactionOwner::Gauge(critical(data())),
            reason: SkipReason::Busy,
        },
    ];
    assert_eq!(
        details(&events),
        [
            r#"{"resource":"disk","level":"critical","reading":{"kind":"disk_free","volume":"/","free":7},"repeat":false}"#,
            r#"{"resource":"disk:data","reading":{"kind":"disk_free","volume":"/","free":7}}"#,
            r#"{"resource":"disk:data"}"#,
            r#"{"resource":"disk:data","level":"critical","reason":"busy"}"#,
        ]
    );
}

#[test]
fn a_record_of_an_event_that_names_no_thing_or_no_level_is_refused_when_it_is_read() {
    let cases = [
        (
            "gauge_alert",
            r#"{"resource":"cpu","reading":{"kind":"swap_used","bytes":1},"repeat":false}"#,
        ),
        (
            "gauge_alert",
            r#"{"resource":"disk","level":"severe","reading":{"kind":"swap_used","bytes":1},"repeat":false}"#,
        ),
        ("probe_back", r#"{"resource":"disk:a/b"}"#),
        (
            "reaction_skipped",
            r#"{"level":"critical","reason":"busy"}"#,
        ),
        (
            "reaction_skipped",
            r#"{"schedule":"s","level":"critical","reason":"busy"}"#,
        ),
    ];
    for (kind, detail) in cases {
        assert!(
            event_with_detail(1, kind, Some(detail)).is_err(),
            "{kind} {detail}"
        );
    }
}

// --- the origin and the place of what the guard finds ----------------------

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(1))
}

fn below_20() -> Origin {
    Origin::Below {
        root: process(20),
        since: at(100),
    }
}

fn not_read() -> Place {
    Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead))
}

fn found_in_a_workspace() -> Place {
    Place::Recorded(Whereabouts::At {
        cwd: Cwd::new("/opt/u/ws/crates").unwrap(),
        workspace: Some(WorkspaceKey::new("/opt/u/ws").unwrap()),
    })
}

fn found_outside() -> Place {
    Place::Recorded(Whereabouts::At {
        cwd: Cwd::new("/srv/u").unwrap(),
        workspace: None,
    })
}

/// A place of every kind.
fn every_place() -> [Place; 6] {
    [
        found_in_a_workspace(),
        found_outside(),
        Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable)),
        Place::Recorded(Whereabouts::Unknown(NoPlace::NotResolved)),
        Place::Recorded(Whereabouts::Unknown(NoPlace::Gone)),
        Place::NotRecorded,
    ]
}

fn flagged(pid: u32, place: Place, origin: Origin) -> Sighting {
    Sighting::from_parts(
        Subject {
            process: process(pid),
            recipe: RecipeName::new("cargo").unwrap(),
            command: CommandSummary {
                program: "cargo".into(),
                args: vec!["build".into()],
            },
            place,
            origin,
        },
        at(100),
        SightingState::Flagged {
            at: at(115),
            under: ActiveMode::Enforce,
        },
    )
}

fn record(sighting: &Sighting) -> SightingRow {
    SightingRow::from_sighting(sighting).unwrap()
}

#[test]
fn the_fields_say_the_origin_and_only_a_below_record_has_a_root() {
    let itself = record(&flagged(10, Place::NotRecorded, Origin::Itself));
    let below = record(&flagged(11, not_read(), below_20()));
    let fields = |row: &SightingRow| {
        (
            row.origin.clone(),
            row.root_pid,
            row.root_started_at,
            row.root_since,
            row.place.clone(),
        )
    };
    assert_eq!(
        fields(&itself),
        (
            "itself".to_owned(),
            None,
            None,
            None,
            "not_recorded".to_owned()
        )
    );
    assert_eq!(
        fields(&below),
        (
            "below".to_owned(),
            Some(20),
            Some(at(1).as_micros()),
            Some(at(100).as_micros()),
            "not_read".to_owned()
        )
    );
}

#[test]
fn a_record_whose_origin_fields_do_not_agree_is_corrupt() {
    let itself = || record(&flagged(10, Place::NotRecorded, Origin::Itself));
    let below = || record(&flagged(11, not_read(), below_20()));
    let broken: [(SightingRow, &str); 9] = [
        (
            SightingRow {
                origin: "above".to_owned(),
                ..itself()
            },
            "an origin no kind has",
        ),
        (
            SightingRow {
                root_pid: Some(20),
                ..itself()
            },
            "an itself record with a root",
        ),
        (
            SightingRow {
                root_started_at: Some(5),
                ..itself()
            },
            "an itself record with the start time of a root",
        ),
        (
            SightingRow {
                root_since: Some(5),
                ..itself()
            },
            "an itself record with the time of a root",
        ),
        (
            SightingRow {
                root_pid: None,
                ..below()
            },
            "a below record with no root",
        ),
        (
            SightingRow {
                root_started_at: None,
                ..below()
            },
            "a below record with no start time of its root",
        ),
        (
            SightingRow {
                root_since: None,
                ..below()
            },
            "a below record with no time of its root",
        ),
        (
            SightingRow {
                root_pid: Some(-1),
                ..below()
            },
            "a below record with a pid out of range",
        ),
        (
            SightingRow {
                origin: "itself".to_owned(),
                ..below()
            },
            "a below record that says itself",
        ),
    ];
    for (row, what) in broken {
        let read = row.into_sighting();
        assert!(read.is_err(), "{what}: {read:?}");
    }
}

#[test]
fn the_fields_say_the_place_and_only_an_at_record_has_a_directory() {
    let fields: Vec<(String, Option<String>, Option<String>)> = every_place()
        .into_iter()
        .zip(10..)
        .map(|(place, pid)| {
            let row = record(&flagged(pid, place, Origin::Itself));
            (row.place, row.cwd, row.workspace)
        })
        .collect();
    let text = |value: &str| Some(value.to_owned());
    assert_eq!(
        fields,
        [
            ("at".to_owned(), text("/opt/u/ws/crates"), text("/opt/u/ws")),
            ("at".to_owned(), text("/srv/u"), None),
            ("cwd_unreadable".to_owned(), None, None),
            ("not_resolved".to_owned(), None, None),
            ("gone".to_owned(), None, None),
            ("not_recorded".to_owned(), None, None),
        ]
    );
}

#[test]
fn a_record_whose_place_fields_do_not_agree_is_corrupt() {
    let at_place = || record(&flagged(10, found_in_a_workspace(), Origin::Itself));
    let unreadable = || {
        record(&flagged(
            12,
            Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable)),
            Origin::Itself,
        ))
    };
    let gone = || {
        record(&flagged(
            14,
            Place::Recorded(Whereabouts::Unknown(NoPlace::Gone)),
            Origin::Itself,
        ))
    };
    let broken: [(SightingRow, &str); 6] = [
        (
            SightingRow {
                place: "elsewhere".to_owned(),
                ..at_place()
            },
            "a place no kind has",
        ),
        (
            SightingRow {
                cwd: None,
                ..at_place()
            },
            "an at record with no directory",
        ),
        (
            SightingRow {
                cwd: Some("opt/u".to_owned()),
                ..at_place()
            },
            "an at record with a relative directory",
        ),
        (
            SightingRow {
                cwd: Some("/srv/u".to_owned()),
                ..unreadable()
            },
            "a record that could not read the directory but has one",
        ),
        (
            SightingRow {
                workspace: Some("/opt/u/ws".to_owned()),
                ..gone()
            },
            "a gone record with a workspace",
        ),
        (
            SightingRow {
                workspace: Some(String::new()),
                ..at_place()
            },
            "an at record with an empty workspace",
        ),
    ];
    for (row, what) in broken {
        let read = row.into_sighting();
        assert!(read.is_err(), "{what}: {read:?}");
    }
}

#[tokio::test]
async fn a_lost_place_is_kept_as_not_resolved_is_and_reads_back_as_it() {
    let lost = Place::Recorded(Whereabouts::Lost {
        nearest: Cwd::new("/opt/u/ws").unwrap(),
        workspace: Some(WorkspaceKey::new("/opt/u/ws").unwrap()),
    });
    let unresolved = Place::Recorded(Whereabouts::Unknown(NoPlace::NotResolved));
    let both = [
        flagged(10, lost, Origin::Itself),
        flagged(11, unresolved.clone(), Origin::Itself),
    ];
    let fields = |row: SightingRow| (row.place, row.cwd, row.workspace);
    assert_eq!(fields(record(&both[0])), fields(record(&both[1])));
    assert_eq!(
        fields(record(&both[0])),
        ("not_resolved".to_owned(), None, None)
    );
    let mut store = opened();
    store
        .handle
        .write(move |tx| both.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
    store.reopen();
    let mut read = store.handle.read(|tx| tx.live_sightings()).await.unwrap();
    read.sort_by_key(|s| s.process().pid());
    assert_eq!(read[0].place(), &unresolved, "read back as not resolved");
}

/// One event of each kind the guard writes about a process, at `place`, of
/// `origin`.
fn guard_events(origin: Origin, place: &Place) -> [WatchEvent; 5] {
    let pid = process(7);
    [
        WatchEvent::StraySeen {
            at: at(10),
            process: pid,
            recipe: RecipeName::new("cargo").unwrap(),
            place: place.clone(),
            origin,
        },
        WatchEvent::StopAsked {
            at: at(20),
            process: pid,
            kind: StopKind::Graceful,
            place: place.clone(),
            origin,
        },
        WatchEvent::StopDenied {
            at: at(30),
            process: pid,
            kind: StopKind::Forced,
            place: place.clone(),
            origin,
        },
        WatchEvent::ProcessStopped {
            at: at(40),
            process: pid,
            by: StopKind::Forced,
            place: place.clone(),
            origin,
        },
        WatchEvent::StrayCleared {
            at: at(50),
            process: pid,
            reason: SightingEnd::ExitedItself,
            place: place.clone(),
            origin,
        },
    ]
}

#[tokio::test]
async fn the_place_and_the_origin_of_each_guard_event_read_back_as_written() {
    let mut events = Vec::new();
    for place in every_place().into_iter().chain([not_read()]) {
        events.extend(guard_events(Origin::Itself, &place));
    }
    events.extend(guard_events(below_20(), &not_read()));
    let (read, _) = stored(events.clone()).await;
    assert_eq!(read, events);
}

#[test]
fn only_an_event_of_a_process_below_another_has_a_root_in_its_detail() {
    for place in [Place::NotRecorded, not_read()] {
        for detail in details(&guard_events(Origin::Itself, &place)) {
            assert!(
                !detail.contains("origin"),
                "a stray of its own writes the detail it always wrote: {detail}"
            );
        }
    }
    let root = format!(
        r#""origin":{{"kind":"below","root_pid":20,"root_started_at":{},"root_since":{}}}"#,
        at(1).as_micros(),
        at(100).as_micros()
    );
    for detail in details(&guard_events(below_20(), &not_read())) {
        assert!(detail.contains(&root), "{detail}");
    }
}

#[test]
fn the_detail_of_an_event_of_a_stray_of_its_own_is_what_it_was_before_the_origin() {
    let seen = guard_events(Origin::Itself, &Place::NotRecorded);
    assert_eq!(
        details(&seen[..1]),
        [format!(
            r#"{{"pid":7,"started_at":{},"recipe":"cargo"}}"#,
            at(1).as_micros()
        )]
    );
}

#[test]
fn a_detail_written_before_the_origin_reads_as_a_stray_of_its_own() {
    let before = [
        ("stray_seen", r#"{"pid":7,"started_at":1,"recipe":"cargo"}"#),
        (
            "stray_cleared",
            r#"{"pid":7,"started_at":1,"reason":"exited_itself"}"#,
        ),
        (
            "stop_asked",
            r#"{"pid":7,"started_at":1,"kind":"graceful"}"#,
        ),
        ("stop_denied", r#"{"pid":7,"started_at":1,"kind":"forced"}"#),
        (
            "process_stopped",
            r#"{"pid":7,"started_at":1,"by":"forced"}"#,
        ),
    ];
    for (kind, detail) in before {
        let event = event_with_detail(10, kind, Some(detail)).unwrap();
        assert_eq!(event.origin(), Some(Origin::Itself), "{kind}");
    }
}

#[test]
fn an_origin_document_that_does_not_fit_is_refused() {
    let broken = [
        (
            r#","origin":{"kind":"below","root_pid":20,"root_started_at":1,"root_since":2,"extra":1}"#,
            "a field it does not know",
        ),
        (
            r#","origin":{"kind":"above","root_pid":20,"root_started_at":1,"root_since":2}"#,
            "a kind no origin has",
        ),
        (
            r#","origin":{"kind":"itself","root_pid":20,"root_started_at":1,"root_since":2}"#,
            "a stray of its own with a root",
        ),
        (
            r#","origin":{"kind":"below","root_pid":20,"root_started_at":1}"#,
            "a root with no time",
        ),
        (r#","origin":{"kind":"below"}"#, "a below with no root"),
    ];
    for (origin, what) in broken {
        let detail = format!(r#"{{"pid":7,"started_at":1,"recipe":"cargo"{origin}}}"#);
        let read = event_with_detail(10, "stray_seen", Some(&detail));
        assert!(read.is_err(), "{what}: {read:?}");
    }
}

#[test]
fn an_event_that_has_no_place_to_say_writes_none_and_a_place_is_a_nested_document() {
    for detail in details(&guard_events(Origin::Itself, &Place::NotRecorded)) {
        assert!(!detail.contains("place"), "{detail}");
    }
    let in_workspace =
        details(&guard_events(Origin::Itself, &found_in_a_workspace())[..1]).remove(0);
    assert!(
        in_workspace
            .contains(r#""place":{"place":"at","cwd":"/opt/u/ws/crates","workspace":"/opt/u/ws"}"#),
        "{in_workspace}"
    );
    let outside = details(&guard_events(Origin::Itself, &found_outside())[..1]).remove(0);
    assert!(
        outside.contains(r#""place":{"place":"at","cwd":"/srv/u"}"#),
        "{outside}"
    );
}

#[test]
fn a_detail_with_a_place_that_no_kind_has_is_refused() {
    let detail = r#"{"pid":7,"started_at":1,"recipe":"cargo","place":{"place":"elsewhere"}}"#;
    let read = event_with_detail(10, "stray_seen", Some(detail));
    assert!(
        matches!(
            read,
            Err(super::codes::RowError::Tag {
                column: "detail",
                ..
            })
        ),
        "{read:?}"
    );
}

#[test]
fn a_detail_whose_place_does_not_fit_its_kind_is_a_shape_error_naming_the_field() {
    let head = r#""pid":7,"started_at":1,"recipe":"cargo""#;
    for (place, field) in [
        (r#"{"place":"at"}"#, "cwd"),
        (r#"{"place":"at","cwd":"relative"}"#, "cwd"),
        (r#"{"place":"gone","cwd":"/srv/u"}"#, "cwd"),
        (
            r#"{"place":"cwd_unreadable","workspace":"/opt/u/ws"}"#,
            "workspace",
        ),
    ] {
        let detail = format!("{{{head},\"place\":{place}}}");
        match event_with_detail(10, "stray_seen", Some(&detail)) {
            Err(super::codes::RowError::Shape {
                column: found,
                state,
            }) => {
                assert_eq!(found, field, "{place}");
                assert!(place.contains(&state), "{place}: {state}");
            }
            other => panic!("{place}: not a shape error: {other:?}"),
        }
    }
}

// --- keeps -----------------------------------------------------------------

fn keep_path() -> KeepPath {
    KeepPath::new("/w/a").unwrap()
}

fn alpha() -> OwnerName {
    OwnerName::new("alpha").unwrap()
}

#[tokio::test]
async fn the_events_of_declaring_a_keep_its_end_and_its_lapse_read_back_as_written() {
    let events = vec![
        WatchEvent::WorkspaceKept {
            at: at(1),
            path: keep_path(),
            by: alpha(),
            end: KeepEnd::At(at(900)),
        },
        WatchEvent::WorkspaceKept {
            at: at(2),
            path: keep_path(),
            by: alpha(),
            end: KeepEnd::Never,
        },
        WatchEvent::WorkspaceKept {
            at: at(3),
            path: keep_path(),
            by: alpha(),
            end: KeepEnd::Idle(Span::from_secs(3600)),
        },
        WatchEvent::WorkspaceUnkept {
            at: at(4),
            path: keep_path(),
            by: alpha(),
            lapsed: Some(Span::from_secs(3600)),
        },
        WatchEvent::WorkspaceUnkept {
            at: at(5),
            path: keep_path(),
            by: alpha(),
            lapsed: None,
        },
    ];
    let (read, _) = stored(events.clone()).await;
    assert_eq!(read, events);
    assert_eq!(
        details(&events[4..]),
        [r#"{"path":"/w/a","by":"alpha"}"#],
        "an owner's unkeep writes the document it always wrote"
    );
}

#[test]
fn an_event_written_before_idle_keeps_still_reads_and_a_misfit_is_refused() {
    let old_kept = event_with_detail(
        1,
        "workspace_kept",
        Some(r#"{"path":"/w/a","by":"alpha","until":null}"#),
    );
    assert!(
        matches!(
            old_kept,
            Ok(WatchEvent::WorkspaceKept {
                end: KeepEnd::Never,
                ..
            })
        ),
        "{old_kept:?}"
    );
    let old_until = event_with_detail(
        1,
        "workspace_kept",
        Some(r#"{"path":"/w/a","by":"alpha","until":5}"#),
    );
    assert!(
        matches!(
            old_until,
            Ok(WatchEvent::WorkspaceKept {
                end: KeepEnd::At(_),
                ..
            })
        ),
        "{old_until:?}"
    );
    let old_unkept = event_with_detail(
        1,
        "workspace_unkept",
        Some(r#"{"path":"/w/a","by":"alpha"}"#),
    );
    assert!(
        matches!(
            old_unkept,
            Ok(WatchEvent::WorkspaceUnkept { lapsed: None, .. })
        ),
        "{old_unkept:?}"
    );
    let both = event_with_detail(
        1,
        "workspace_kept",
        Some(r#"{"path":"/w/a","by":"alpha","until":5,"idle":7}"#),
    );
    assert!(both.is_err(), "{both:?}");
    let negative = event_with_detail(
        1,
        "workspace_unkept",
        Some(r#"{"path":"/w/a","by":"alpha","lapsed":-1}"#),
    );
    assert!(negative.is_err(), "{negative:?}");
}

#[tokio::test]
async fn a_workspace_kept_for_a_reason_the_record_does_not_keep_is_never_written() {
    let id = |n: u128| KeepId::new(Uuid::from_u128(n));
    let reasons = [
        KeepReason::ModeOff,
        KeepReason::RecentlyUsed,
        KeepReason::NotTracked,
        KeepReason::OtherVolume,
        KeepReason::Declared(KeepRef::Declared(id(1))),
        KeepReason::Declared(KeepRef::Settings(KeepPath::new("/w").unwrap())),
        KeepReason::KeepUnknown(KeepRef::Settings(KeepPath::new("/w/u").unwrap())),
        KeepReason::KeepUnknown(KeepRef::Declared(id(2))),
    ];
    let mut store = opened();
    for reason in reasons {
        let kept = Kept::Workspace(reason);
        assert!(!kept.is_recorded());
        let event = WatchEvent::ArtifactKept {
            at: at(1),
            workspace: WorkspaceKey::new("/w/a").unwrap(),
            reason: kept,
        };
        let written = store
            .handle
            .write(move |tx| tx.append_watch_event(&event))
            .await;
        assert!(written.is_err(), "{written:?}");
    }
    store.reopen();
    let kept = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::new(0), usize::MAX))
        .await
        .unwrap();
    assert!(kept.is_empty(), "{kept:?}");
}

// --- the kind of a record --------------------------------------------------

#[tokio::test]
async fn the_kind_of_a_written_record_is_the_name_of_the_kind_of_the_event() {
    let events = vec![
        WatchEvent::DaemonStarted { at: at(10) },
        WatchEvent::DaemonStopped { at: at(20) },
        WatchEvent::WorktreeRemoved {
            at: at(30),
            project: ProjectName::new("webapp").unwrap(),
            path: "/abs/path/trees/a".to_owned(),
            branch: None,
        },
    ];
    let (read, lines) = stored(events.clone()).await;
    assert_eq!(read, events);
    let named: Vec<&str> = events.iter().map(|event| event.kind().name()).collect();
    assert_eq!(kinds(&lines), named);
    assert_eq!(
        kinds(&lines),
        ["daemon_started", "daemon_stopped", "worktree_removed"]
    );
    assert!(
        lines[0]
            .get("detail")
            .is_none_or(serde_json::Value::is_null),
        "an event with no detail has none"
    );
    assert_eq!(
        lines[2]["detail"],
        doc(r#"{"project":"webapp","path":"/abs/path/trees/a"}"#)
    );
}
