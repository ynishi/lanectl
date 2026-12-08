//! What a cleaning keeps in the store for a sweep: the one hold of every known
//! workspace (in the table of holds, with no change to it) and how each sweep
//! ended or why it did not run.

use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::Store;
use crate::domain::cleanup::{
    EntryRefusal, LeftBehind, LeftTally, LeftWhy, RemovalEnd, RemovalFailure, RemovalStop,
    StopCause, SweepEntry, SweepSkip, SweepSkipKind, ToolEnd,
};
use crate::domain::guard::{TableName, Unsure, Unsures};
use crate::domain::holding::{GuardedDir, OverlapWith, PlaceProblem};
use crate::domain::ids::{HoldingName, OwnerName, SweepName, WorkspaceKey};
use crate::domain::job::SpawnFailure;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{AllHold, InUse, Queue};
use crate::domain::time::Span;
use crate::domain::watch::{SkipRecord, SweepPath, WatchEvent};

const BUSY: Span = Span::from_secs(5);

fn sweep(raw: &str) -> SweepName {
    SweepName::new(raw).unwrap()
}

fn ran(at_secs: i64, end: ToolEnd) -> WatchEvent {
    WatchEvent::SweepRan {
        at: at(at_secs),
        name: sweep("caches"),
        path: SweepPath::Free,
        end,
    }
}

fn skipped(at_secs: i64, why: SkipRecord) -> WatchEvent {
    WatchEvent::SweepSkipped {
        at: at(at_secs),
        name: sweep("caches"),
        path: SweepPath::Free,
        why,
    }
}

fn command(pid: u32, started_secs: i64, name: &str) -> Unsure {
    Unsure::Command {
        process: ProcessIdentity::new(pid, at(started_secs)),
        name: TableName::of(name),
    }
}

fn builds_unknown(shown: Vec<Unsure>, more: usize) -> SkipRecord {
    SkipRecord::Known(SweepSkip::BuildsUnknown(
        Unsures::recorded(shown, more).unwrap(),
    ))
}

/// Every kind of reason that is recorded, with what each carries.
fn recorded() -> Vec<SkipRecord> {
    let known = SkipRecord::Known;
    vec![
        known(SweepSkip::DiscoveryIncomplete),
        known(SweepSkip::OtherVolume),
        known(SweepSkip::VolumeUnknown),
        known(SweepSkip::Unplaced(PlaceProblem::Missing)),
        known(SweepSkip::Unplaced(PlaceProblem::NotPlainDir)),
        known(SweepSkip::Unplaced(PlaceProblem::Unknown)),
        known(SweepSkip::Unplaced(PlaceProblem::Overlaps(
            OverlapWith::Holding(HoldingName::new("gradle-cache").unwrap()),
        ))),
        known(SweepSkip::Unplaced(PlaceProblem::Overlaps(
            OverlapWith::Workspace(WorkspaceKey::new("/work/agent-1").unwrap()),
        ))),
        known(SweepSkip::Unplaced(PlaceProblem::Overlaps(
            OverlapWith::Guarded(GuardedDir::Home),
        ))),
        known(SweepSkip::Unplaced(PlaceProblem::Overlaps(
            OverlapWith::Guarded(GuardedDir::Config),
        ))),
        known(SweepSkip::Unplaced(PlaceProblem::Overlaps(
            OverlapWith::Guarded(GuardedDir::State),
        ))),
        known(SweepSkip::OwnProcessUnreadable),
        known(SweepSkip::InUse(InUse::Leased)),
        known(SweepSkip::InUse(InUse::Waiting)),
        known(SweepSkip::InUse(InUse::AlreadyHeld)),
        known(SweepSkip::BuildsRunning(3)),
        builds_unknown(vec![command(9711, 3, "rustc"), command(9712, 4, "")], 2),
        builds_unknown(vec![Unsure::Listing], 0),
        SkipRecord::BuildsUnknownUnrecorded,
        known(SweepSkip::Stopped(StopCause::Budget)),
        known(SweepSkip::Stopped(StopCause::Cancelled)),
    ]
}

#[test]
fn every_reason_that_is_recorded_has_a_kind_the_events_below_cover() {
    let kinds: Vec<_> = recorded().iter().map(SkipRecord::kind).collect();
    for kind in SweepSkipKind::ALL {
        assert!(
            kind == SweepSkipKind::ModeOff || kinds.contains(&kind),
            "{kind:?} is not covered"
        );
    }
}

#[tokio::test]
async fn how_a_sweep_ended_and_why_it_did_not_run_read_back_as_written() {
    let store = opened(BUSY).await;
    let mut written = vec![
        ran(1, ToolEnd::Exited(0)),
        ran(2, ToolEnd::Exited(3)),
        ran(3, ToolEnd::Stopped(StopCause::Budget)),
        ran(4, ToolEnd::Stopped(StopCause::Cancelled)),
        ran(5, ToolEnd::NotStarted(SpawnFailure::NotFound)),
        ran(6, ToolEnd::DirectoryGone),
        ran(7, ToolEnd::EndUnknown),
    ];
    written.extend(
        recorded()
            .into_iter()
            .zip(10..)
            .map(|(why, secs)| skipped(secs, why)),
    );
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT at, kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    let read: Vec<WatchEvent> = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .unwrap()
        .map(|row| {
            let (at, kind, detail) = row.unwrap();
            watch_row::read::event_with_detail(at, &kind, detail.as_deref()).unwrap()
        })
        .collect();
    assert_eq!(read, written);
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_skip_is_written_with_the_name_of_its_kind_and_only_what_it_carries() {
    let row = |why| watch_row::WatchRow::from_event(&skipped(1, why)).unwrap();
    let known = SkipRecord::Known;
    assert_eq!(
        row(SkipRecord::BuildsUnknownUnrecorded).kind,
        "sweep_skipped"
    );
    assert_eq!(
        row(SkipRecord::BuildsUnknownUnrecorded).detail.unwrap(),
        r#"{"sweep":"caches","why":"builds_unknown"}"#,
        "the form an earlier version wrote"
    );
    assert_eq!(
        row(builds_unknown(
            vec![command(9711, 3, "rustc"), command(9712, 4, "")],
            2
        ))
        .detail
        .unwrap(),
        format!(
            r#"{{"sweep":"caches","why":"builds_unknown","unsure":[{{"why":"command","pid":9711,"started_at_micros":{},"name":"rustc"}},{{"why":"command","pid":9712,"started_at_micros":{},"name":null}}],"more":2}}"#,
            at(3).as_micros(),
            at(4).as_micros()
        )
    );
    assert_eq!(
        row(builds_unknown(vec![Unsure::Listing], 0))
            .detail
            .unwrap(),
        r#"{"sweep":"caches","why":"builds_unknown","unsure":[{"why":"listing"}]}"#
    );
    assert_eq!(
        row(known(SweepSkip::BuildsRunning(2))).detail.unwrap(),
        r#"{"sweep":"caches","why":"builds_running","builds":2}"#
    );
    assert_eq!(
        row(known(SweepSkip::InUse(InUse::Waiting))).detail.unwrap(),
        r#"{"sweep":"caches","why":"in_use","in_use":"waiting"}"#
    );
    assert_eq!(
        row(known(SweepSkip::Stopped(StopCause::Cancelled)))
            .detail
            .unwrap(),
        r#"{"sweep":"caches","why":"stopped","cause":"cancelled"}"#
    );
    assert_eq!(
        watch_row::WatchRow::from_event(&ran(1, ToolEnd::Exited(0)))
            .unwrap()
            .kind,
        "sweep_ran"
    );
}

#[test]
fn a_mode_that_is_off_has_no_row_because_it_is_not_recorded() {
    assert!(
        watch_row::WatchRow::from_event(&skipped(1, SkipRecord::Known(SweepSkip::ModeOff)))
            .is_err()
    );
}

fn read_detail(detail: &str) -> Result<WatchEvent, impl std::fmt::Debug> {
    watch_row::read::event_with_detail(at(1).as_micros(), "sweep_skipped", Some(detail))
}

#[test]
fn a_row_of_an_earlier_version_with_no_doubt_reads_as_one_that_was_not_recorded() {
    let event = read_detail(r#"{"sweep":"caches","why":"builds_unknown"}"#).unwrap();
    assert_eq!(
        event,
        skipped(1, SkipRecord::BuildsUnknownUnrecorded),
        "no field of the new form is needed"
    );
}

#[test]
fn a_row_that_counts_doubts_it_does_not_name_is_refused() {
    assert!(read_detail(r#"{"sweep":"caches","why":"builds_unknown","more":2}"#).is_err());
    assert!(
        read_detail(r#"{"sweep":"caches","why":"builds_unknown","unsure":[],"more":1}"#).is_err()
    );
}

#[test]
fn a_doubt_with_a_field_it_does_not_know_is_refused_in_every_kind() {
    let command = r#"{"sweep":"caches","why":"builds_unknown","unsure":[{"why":"command","pid":1,"started_at_micros":2,"name":null,"owner":"x"}]}"#;
    assert!(read_detail(command).is_err(), "command");
    let listing =
        r#"{"sweep":"caches","why":"builds_unknown","unsure":[{"why":"listing","pid":1}]}"#;
    assert!(read_detail(listing).is_err(), "listing");
    let unknown_kind = r#"{"sweep":"caches","why":"builds_unknown","unsure":[{"why":"owner"}]}"#;
    assert!(
        read_detail(unknown_kind).is_err(),
        "a kind of doubt it does not have"
    );
}

#[test]
fn the_words_of_a_doubt_are_fixed_by_the_store() {
    let detail = format!(
        r#"{{"sweep":"caches","why":"builds_unknown","unsure":[{{"why":"command","pid":7,"started_at_micros":{},"name":"rustc"}}],"more":4}}"#,
        at(5).as_micros()
    );
    let event = read_detail(&detail).unwrap();
    let expected = builds_unknown(
        vec![Unsure::Command {
            process: ProcessIdentity::new(7, at(5)),
            name: TableName::of("rustc"),
        }],
        4,
    );
    assert_eq!(event, skipped(1, expected));
}

#[test]
fn a_listing_that_is_mixed_with_other_doubts_or_counted_beside_is_a_broken_row() {
    let command = r#"{"why":"command","pid":7,"started_at_micros":1,"name":null}"#;
    let row = |unsure: &str, more: &str| {
        format!(r#"{{"sweep":"caches","why":"builds_unknown","unsure":[{unsure}]{more}}}"#)
    };
    let listing = r#"{"why":"listing"}"#;
    assert!(read_detail(&row(listing, "")).is_ok(), "alone");
    assert!(
        read_detail(&row(&format!("{command},{listing}"), "")).is_err(),
        "mixed with a command"
    );
    assert!(
        read_detail(&row(&format!("{listing},{listing}"), "")).is_err(),
        "two listings"
    );
    assert!(
        read_detail(&row(listing, r#","more":3"#)).is_err(),
        "a listing with more"
    );
}

// ── a sweep that removes itself ────────────────────────────────────────────

fn entry(raw: &str) -> SweepEntry {
    SweepEntry::parse(raw).unwrap()
}

fn removed(at_secs: i64, path: SweepPath, end: RemovalEnd) -> WatchEvent {
    WatchEvent::SweepRemoved {
        at: at(at_secs),
        name: sweep("caches"),
        path,
        end,
    }
}

fn behind(name: &str, why: LeftWhy) -> LeftBehind {
    LeftBehind {
        name: name.to_owned(),
        why,
    }
}

fn left(count: u32, first: Vec<LeftBehind>) -> LeftTally {
    LeftTally::recorded(count, first).unwrap()
}

/// One of every shape a removal ends in, and of every refusal, failure and stop.
fn removals() -> Vec<RemovalEnd> {
    let mut ends = vec![
        RemovalEnd::Done {
            removed: 2,
            absent: 0,
            left: LeftTally::default(),
            kept_mounts: 0,
        },
        RemovalEnd::Done {
            removed: 14,
            absent: 1,
            left: left(
                12,
                vec![
                    behind("current", LeftWhy::Link),
                    behind("sock", LeftWhy::Other),
                    behind("bad\u{fffd}name", LeftWhy::NotUtf8),
                    behind("a b", LeftWhy::NotPlainName),
                ],
            ),
            kept_mounts: 3,
        },
        RemovalEnd::Unlisted(EntryRefusal::NotADirectory),
        RemovalEnd::Refused {
            entry: entry("8.12/transforms"),
            why: EntryRefusal::Link {
                part: "8.12".to_owned(),
            },
            removed: 1,
        },
        RemovalEnd::Stopped {
            why: RemovalStop::Stopped(StopCause::Budget),
            removed: 4,
        },
        RemovalEnd::Stopped {
            why: RemovalStop::Stopped(StopCause::Cancelled),
            removed: 0,
        },
        RemovalEnd::Stopped {
            why: RemovalStop::NoRoom,
            removed: 0,
        },
    ];
    ends.extend(
        [
            EntryRefusal::Moved,
            EntryRefusal::NotADirectory,
            EntryRefusal::TooShallow,
            EntryRefusal::Link {
                part: "x".to_owned(),
            },
            EntryRefusal::OtherVolume {
                part: "mnt".to_owned(),
            },
            EntryRefusal::Unreadable,
        ]
        .into_iter()
        .flat_map(|why| {
            [
                RemovalEnd::Unlisted(why.clone()),
                RemovalEnd::Refused {
                    entry: entry("a"),
                    why,
                    removed: 0,
                },
            ]
        }),
    );
    ends.extend(
        RemovalFailure::ALL
            .into_iter()
            .map(|kind| RemovalEnd::Failed {
                entry: entry("b/c"),
                kind,
                removed: 2,
            }),
    );
    ends
}

#[tokio::test]
async fn how_a_sweep_removed_what_it_names_reads_back_as_written_by_either_path() {
    let store = opened(BUSY).await;
    let holding = SweepPath::Holding(HoldingName::new("gradle-cache").unwrap());
    let written: Vec<WatchEvent> = removals()
        .into_iter()
        .zip(1..)
        .map(|(end, secs)| {
            let path = if secs % 2 == 0 {
                holding.clone()
            } else {
                SweepPath::Free
            };
            removed(secs, path, end)
        })
        .collect();
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare(
            "SELECT at, kind, detail, sweep_path, sweep_holding FROM watch_events ORDER BY seq",
        )
        .unwrap();
    let read: Vec<WatchEvent> = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .unwrap()
        .map(|row| {
            let (at, kind, detail, path, holding) = row.unwrap();
            assert_eq!(kind, "sweep_removed");
            watch_row::read::event_of_row(
                at,
                &kind,
                detail.as_deref(),
                path.as_deref(),
                holding.as_deref(),
            )
            .unwrap()
        })
        .collect();
    assert_eq!(read, written);
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_removal_is_written_with_the_words_of_the_store_and_only_what_it_carries() {
    let row = |end| watch_row::WatchRow::from_event(&removed(1, SweepPath::Free, end)).unwrap();
    let done = row(RemovalEnd::Done {
        removed: 2,
        absent: 0,
        left: LeftTally::default(),
        kept_mounts: 0,
    });
    assert_eq!(done.kind, "sweep_removed");
    assert_eq!(
        done.detail.unwrap(),
        r#"{"sweep":"caches","end":{"how":"done","removed":2,"absent":0}}"#,
        "nothing left and no mount: neither is written"
    );
    assert_eq!(
        row(RemovalEnd::Done {
            removed: 14,
            absent: 1,
            left: left(11, vec![behind("current", LeftWhy::Link)]),
            kept_mounts: 1,
        })
        .detail
        .unwrap(),
        r#"{"sweep":"caches","end":{"how":"done","removed":14,"absent":1,"kept_mounts":1,"left":{"count":11,"first":[{"name":"current","why":"link"}]}}}"#
    );
    assert_eq!(
        row(RemovalEnd::Refused {
            entry: entry("8.12/transforms"),
            why: EntryRefusal::OtherVolume {
                part: "8.12".to_owned()
            },
            removed: 1,
        })
        .detail
        .unwrap(),
        r#"{"sweep":"caches","end":{"how":"refused","entry":"8.12/transforms","refusal":{"kind":"other_volume","part":"8.12"},"removed":1}}"#
    );
    assert_eq!(
        row(RemovalEnd::Unlisted(EntryRefusal::NotADirectory))
            .detail
            .unwrap(),
        r#"{"sweep":"caches","end":{"how":"unlisted","refusal":{"kind":"not_a_directory"}}}"#
    );
    assert_eq!(
        row(RemovalEnd::Failed {
            entry: entry("a"),
            kind: RemovalFailure::PermissionDenied,
            removed: 0,
        })
        .detail
        .unwrap(),
        r#"{"sweep":"caches","end":{"how":"failed","entry":"a","failure":"permission_denied","removed":0}}"#
    );
    assert_eq!(
        row(RemovalEnd::Stopped {
            why: RemovalStop::NoRoom,
            removed: 0,
        })
        .detail
        .unwrap(),
        r#"{"sweep":"caches","end":{"how":"stopped","stop":"no_room","removed":0}}"#
    );
    let held = watch_row::WatchRow::from_event(&removed(
        1,
        SweepPath::Holding(HoldingName::new("gradle-cache").unwrap()),
        RemovalEnd::Unlisted(EntryRefusal::Moved),
    ))
    .unwrap();
    assert_eq!(held.sweep_path, Some("holding"));
    assert_eq!(held.sweep_holding.as_deref(), Some("gradle-cache"));
}

fn read_removed(detail: &str) -> Result<WatchEvent, impl std::fmt::Debug> {
    watch_row::read::event_with_detail(at(1).as_micros(), "sweep_removed", Some(detail))
}

#[test]
fn a_removal_that_could_not_have_been_written_is_a_broken_row() {
    let ok = r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0}}"#;
    assert!(read_removed(ok).is_ok());
    for (what, detail) in [
        (
            "a field it does not have",
            r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0,"more":1}}"#,
        ),
        (
            "a field of the row it does not have",
            r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0},"x":1}"#,
        ),
        (
            "an end it does not know",
            r#"{"sweep":"caches","end":{"how":"vanished"}}"#,
        ),
        (
            "a refusal it does not know",
            r#"{"sweep":"caches","end":{"how":"unlisted","refusal":{"kind":"haunted"}}}"#,
        ),
        (
            "a failure it does not know",
            r#"{"sweep":"caches","end":{"how":"failed","entry":"a","failure":"sad","removed":0}}"#,
        ),
        (
            "a stop it does not know",
            r#"{"sweep":"caches","end":{"how":"stopped","stop":"tired","removed":0}}"#,
        ),
        (
            "a reason for leaving a name it does not know",
            r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0,"left":{"count":1,"first":[{"name":"a","why":"shy"}]}}}"#,
        ),
        (
            "more names kept than were counted",
            r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0,"left":{"count":1,"first":[{"name":"a","why":"link"},{"name":"b","why":"link"}]}}}"#,
        ),
        (
            "more names kept than the cap",
            r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0,"left":{"count":99,"first":[{"name":"1","why":"link"},{"name":"2","why":"link"},{"name":"3","why":"link"},{"name":"4","why":"link"},{"name":"5","why":"link"},{"name":"6","why":"link"},{"name":"7","why":"link"},{"name":"8","why":"link"},{"name":"9","why":"link"},{"name":"10","why":"link"},{"name":"11","why":"link"}]}}}"#,
        ),
        (
            "an entry that is not a plain relative path",
            r#"{"sweep":"caches","end":{"how":"refused","entry":"../a","refusal":{"kind":"moved"},"removed":0}}"#,
        ),
        (
            "a number out of range",
            r#"{"sweep":"caches","end":{"how":"done","removed":-1,"absent":0}}"#,
        ),
        ("no end", r#"{"sweep":"caches"}"#),
        (
            "a name that is not a name",
            r#"{"sweep":"not a name","end":{"how":"done","removed":1,"absent":0}}"#,
        ),
    ] {
        assert!(read_removed(detail).is_err(), "{what}");
    }
    assert!(
        watch_row::read::event_with_detail(at(1).as_micros(), "sweep_removed", None).is_err(),
        "a removal has a document"
    );
}

#[test]
fn a_place_is_written_with_the_words_of_the_store() {
    let row = |problem| {
        watch_row::WatchRow::from_event(&skipped(
            1,
            SkipRecord::Known(SweepSkip::Unplaced(problem)),
        ))
        .unwrap()
        .detail
        .unwrap()
    };
    assert_eq!(
        row(PlaceProblem::Missing),
        r#"{"sweep":"caches","why":"unplaced","place":{"problem":"missing"}}"#
    );
    assert_eq!(
        row(PlaceProblem::Overlaps(OverlapWith::Holding(
            HoldingName::new("docker").unwrap()
        ))),
        r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps","other":{"kind":"holding","name":"docker"}}}"#
    );
    assert_eq!(
        row(PlaceProblem::Overlaps(OverlapWith::Workspace(
            WorkspaceKey::new("/work/agent-1").unwrap()
        ))),
        r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps","other":{"kind":"workspace","key":"/work/agent-1"}}}"#
    );
    assert_eq!(
        row(PlaceProblem::Overlaps(OverlapWith::Guarded(
            GuardedDir::State
        ))),
        r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps","other":{"kind":"guarded","dir":"state"}}}"#
    );
    assert_eq!(
        row(PlaceProblem::Unknown),
        r#"{"sweep":"caches","why":"unplaced","place":{"problem":"unknown"}}"#
    );
}

#[test]
fn a_place_that_is_not_one_the_store_writes_is_a_broken_row() {
    let ok = r#"{"sweep":"caches","why":"unplaced","place":{"problem":"not_plain_dir"}}"#;
    assert_eq!(
        read_detail(ok).unwrap(),
        skipped(
            1,
            SkipRecord::Known(SweepSkip::Unplaced(PlaceProblem::NotPlainDir))
        )
    );
    for (what, detail) in [
        (
            "a problem it does not know",
            r#"{"sweep":"caches","why":"unplaced","place":{"problem":"cursed"}}"#,
        ),
        ("no place", r#"{"sweep":"caches","why":"unplaced"}"#),
        (
            "a directory it does not guard",
            r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps","other":{"kind":"guarded","dir":"attic"}}}"#,
        ),
        (
            "a holding that is not a name",
            r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps","other":{"kind":"holding","name":"not a name"}}}"#,
        ),
        (
            "a workspace that is not a key",
            r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps","other":{"kind":"workspace","key":""}}}"#,
        ),
        (
            "an overlap with nothing",
            r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps"}}"#,
        ),
        (
            "a field of the place it does not have",
            r#"{"sweep":"caches","why":"unplaced","place":{"problem":"overlaps","other":{"kind":"holding","name":"docker","dir":"x"}}}"#,
        ),
    ] {
        assert!(read_detail(detail).is_err(), "{what}");
    }
}

#[tokio::test]
async fn the_one_hold_of_every_workspace_is_one_row_that_reads_back_whole() {
    let store = opened(BUSY).await;
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let all: Vec<WorkspaceKey> = ["/w/b", "/w/a/inner", "/w/a", "/w/c"]
        .iter()
        .map(|raw| WorkspaceKey::new(*raw).unwrap())
        .collect();
    let AllHold::AllHeld(holds) = queue.hold_all(
        &all,
        OwnerName::new("lanectl-clean").unwrap(),
        ProcessIdentity::new(11, at(1)),
        at(10),
        at(100),
    ) else {
        panic!("not held");
    };
    let to_write = holds.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|hold| tx.put_cleaning(hold)))
        .await
        .unwrap();
    let rows: i64 = raw(&store.db())
        .query_row("SELECT count(*) FROM cleanings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    let read = store.handle.read(|tx| tx.cleanings()).await.unwrap();
    assert_eq!(read, holds);
    let members: Vec<_> = read[0].group().members().map(|k| k.as_str()).collect();
    assert_eq!(members, ["/w/a", "/w/a/inner", "/w/b", "/w/c"]);
    let target = read[0].target().clone();
    store
        .handle
        .write(move |tx| tx.delete_cleaning(&target))
        .await
        .unwrap();
    assert!(
        store
            .handle
            .read(|tx| tx.cleanings())
            .await
            .unwrap()
            .is_empty()
    );
    store.driver.shutdown().await.unwrap();
}
