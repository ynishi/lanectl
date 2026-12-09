//! The documents the store writes for the events of a sweep, of a cleaning
//! tool, of the removal of a work copy or a worktree, of the guard and of the
//! reactions: each is written with the words of the store and only what it
//! carries, reads back as written from the files, and a document that could
//! not have been written (a field it does not know, a value no kind has, a
//! combination no writer makes) is a broken record. A document an earlier
//! version wrote (which the import of an old database still meets) reads as
//! that version meant it.

use serde_json::Value;

use super::codes::RowError;
use super::sighting_row::SightingRow;
use super::test_fixtures::{at, first, main_disk, opened};
use super::watch_row::{self, WatchRow};
use crate::app::ports::Store;
use crate::domain::cleanup::{
    EntryRefusal, Kept, LeftBehind, LeftTally, LeftWhy, PlaceDir, RemovalEnd, RemovalFailure,
    RemovalStop, StopCause, SweepEntry, SweepSkip, SweepSkipKind, ToolEnd, ToolProgram,
};
use crate::domain::guard::{
    ActiveMode, CommandSummary, Origin, Place, Sighting, SightingEnd, SightingState, StopKind,
    Subject, TableName, Unsure, Unsures,
};
use crate::domain::health::{
    Alarm, BusyWhy, Bytes, GaugeId, Level, ReactionOwner, ReactionWhat, ScheduleName, SkipReason,
};
use crate::domain::holding::{GuardedDir, HoldingRoot, OverlapWith, PlaceProblem};
use crate::domain::ids::{HoldingName, RecipeName, SweepName, WorkspaceKey};
use crate::domain::job::{CommandLine, SpawnFailure, TerminationSignal};
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::InUse;
use crate::domain::watch::{Seq, SkipRecord, SweepPath, WatchEvent};
use crate::domain::worktree::{BranchName, ProjectName};

/// Appends `events` in one write, opens the files again, and gives what the
/// port reads back and the `event` of each line of the watch history, oldest
/// first.
pub(super) async fn stored(events: Vec<WatchEvent>) -> (Vec<WatchEvent>, Vec<Value>) {
    let mut store = opened();
    store
        .handle
        .write(move |tx| {
            events
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();
    store.reopen();
    let read = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::new(0), usize::MAX))
        .await
        .unwrap()
        .into_iter()
        .map(|(_, event)| event)
        .collect();
    let text = tokio::fs::read_to_string(store.history_file("watch"))
        .await
        .unwrap();
    let lines = text
        .lines()
        .map(|line| {
            let mut line: Value = serde_json::from_str(line).unwrap();
            line["event"].take()
        })
        .collect();
    (read, lines)
}

/// A document as a JSON value, to compare with what a history line holds.
pub(super) fn doc(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// The kind each line of the history names.
pub(super) fn kinds(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["kind"].as_str().unwrap())
        .collect()
}

/// The event a record of `kind` with `detail` holds, for a record that is not
/// about a sweep by a holding.
pub(super) fn event_with_detail(
    at: i64,
    kind: &str,
    detail: Option<&str>,
) -> Result<WatchEvent, RowError> {
    watch_row::read::event_of_row(at, kind, detail, None, None)
}

// --- why a sweep did not run, and how it ended -----------------------------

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
async fn how_a_sweep_ended_and_why_it_did_not_run_read_back_as_written_from_the_files() {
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
    let (read, lines) = stored(written.clone()).await;
    assert_eq!(read, written);
    assert_eq!(kinds(&lines[..7]), ["sweep_ran"; 7]);
    assert!(
        kinds(&lines[7..])
            .iter()
            .all(|kind| *kind == "sweep_skipped")
    );
}

#[test]
fn a_skip_is_written_with_the_name_of_its_kind_and_only_what_it_carries() {
    let row = |why| WatchRow::from_event(&skipped(1, why)).unwrap();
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
        WatchRow::from_event(&ran(1, ToolEnd::Exited(0)))
            .unwrap()
            .kind,
        "sweep_ran"
    );
}

#[test]
fn a_mode_that_is_off_has_no_record_because_it_is_not_recorded() {
    assert!(WatchRow::from_event(&skipped(1, SkipRecord::Known(SweepSkip::ModeOff))).is_err());
}

fn read_detail(detail: &str) -> Result<WatchEvent, RowError> {
    event_with_detail(at(1).as_micros(), "sweep_skipped", Some(detail))
}

#[test]
fn a_record_of_an_earlier_version_with_no_doubt_reads_as_one_that_was_not_recorded() {
    let event = read_detail(r#"{"sweep":"caches","why":"builds_unknown"}"#).unwrap();
    assert_eq!(
        event,
        skipped(1, SkipRecord::BuildsUnknownUnrecorded),
        "no field of the new form is needed"
    );
}

#[test]
fn a_record_that_counts_doubts_it_does_not_name_is_refused() {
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
fn a_listing_that_is_mixed_with_other_doubts_or_counted_beside_is_a_broken_record() {
    let command = r#"{"why":"command","pid":7,"started_at_micros":1,"name":null}"#;
    let record = |unsure: &str, more: &str| {
        format!(r#"{{"sweep":"caches","why":"builds_unknown","unsure":[{unsure}]{more}}}"#)
    };
    let listing = r#"{"why":"listing"}"#;
    assert!(read_detail(&record(listing, "")).is_ok(), "alone");
    assert!(
        read_detail(&record(&format!("{command},{listing}"), "")).is_err(),
        "mixed with a command"
    );
    assert!(
        read_detail(&record(&format!("{listing},{listing}"), "")).is_err(),
        "two listings"
    );
    assert!(
        read_detail(&record(listing, r#","more":3"#)).is_err(),
        "a listing with more"
    );
}

// --- a sweep that removes what it names ------------------------------------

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
    let (read, lines) = stored(written.clone()).await;
    assert_eq!(read, written);
    assert!(kinds(&lines).iter().all(|kind| *kind == "sweep_removed"));
    assert_eq!(lines[0]["sweep_path"], "free");
    assert_eq!(
        lines[0].get("sweep_holding"),
        None,
        "a free sweep has no holding"
    );
    assert_eq!(lines[1]["sweep_path"], "holding");
    assert_eq!(lines[1]["sweep_holding"], "gradle-cache");
}

#[test]
fn a_removal_is_written_with_the_words_of_the_store_and_only_what_it_carries() {
    let row = |end| WatchRow::from_event(&removed(1, SweepPath::Free, end)).unwrap();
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
    let held = WatchRow::from_event(&removed(
        1,
        SweepPath::Holding(HoldingName::new("gradle-cache").unwrap()),
        RemovalEnd::Unlisted(EntryRefusal::Moved),
    ))
    .unwrap();
    assert_eq!(held.sweep_path.as_deref(), Some("holding"));
    assert_eq!(held.sweep_holding.as_deref(), Some("gradle-cache"));
}

fn read_removed(detail: &str) -> Result<WatchEvent, RowError> {
    event_with_detail(at(1).as_micros(), "sweep_removed", Some(detail))
}

#[test]
fn a_removal_that_could_not_have_been_written_is_a_broken_record() {
    let ok = r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0}}"#;
    assert!(read_removed(ok).is_ok());
    for (what, detail) in [
        (
            "a field it does not have",
            r#"{"sweep":"caches","end":{"how":"done","removed":1,"absent":0,"more":1}}"#,
        ),
        (
            "a field of the record it does not have",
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
        event_with_detail(at(1).as_micros(), "sweep_removed", None).is_err(),
        "a removal has a document"
    );
}

#[test]
fn a_place_is_written_with_the_words_of_the_store() {
    let row = |problem| {
        WatchRow::from_event(&skipped(1, SkipRecord::Known(SweepSkip::Unplaced(problem))))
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
fn a_place_that_is_not_one_the_store_writes_is_a_broken_record() {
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

// --- a cleaning tool -------------------------------------------------------

fn tool_ran(at_secs: i64, place: &str, end: ToolEnd) -> WatchEvent {
    WatchEvent::CleanToolRan {
        at: at(at_secs),
        workspace: WorkspaceKey::new("/w/a").unwrap(),
        place: PlaceDir::new(place).unwrap(),
        program: ToolProgram::new("/opt/tools/bin/cleaner").unwrap(),
        end,
    }
}

#[tokio::test]
async fn the_runs_of_a_tool_and_a_cut_short_workspace_read_back_as_written() {
    let kept = |secs, reason| WatchEvent::ArtifactKept {
        at: at(secs),
        workspace: WorkspaceKey::new("/w/a").unwrap(),
        reason,
    };
    let written = vec![
        tool_ran(1, "", ToolEnd::Exited(0)),
        tool_ran(2, "web", ToolEnd::Exited(3)),
        tool_ran(3, "", ToolEnd::Signaled(TerminationSignal::new(9).unwrap())),
        tool_ran(4, "", ToolEnd::Stopped(StopCause::Budget)),
        tool_ran(5, "", ToolEnd::Stopped(StopCause::Cancelled)),
        tool_ran(6, "", ToolEnd::NotStarted(SpawnFailure::NotFound)),
        tool_ran(7, "", ToolEnd::NotStarted(SpawnFailure::NotExecutable)),
        tool_ran(8, "", ToolEnd::NotStarted(SpawnFailure::Other)),
        tool_ran(9, "", ToolEnd::EndUnknown),
        tool_ran(10, "web", ToolEnd::DirectoryGone),
        kept(10, Kept::Stopped(StopCause::Budget)),
        kept(11, Kept::Stopped(StopCause::Cancelled)),
        kept(12, Kept::MeansUnknown),
    ];
    let (read, lines) = stored(written.clone()).await;
    assert_eq!(read, written);
    assert_eq!(kinds(&lines[..10]), ["clean_tool_ran"; 10]);
    assert_eq!(kinds(&lines[10..]), ["artifact_kept"; 3]);
}

#[test]
fn the_place_of_the_workspace_itself_is_left_out_of_the_document() {
    let row = WatchRow::from_event(&tool_ran(1, "", ToolEnd::Exited(0))).unwrap();
    assert_eq!(row.kind, "clean_tool_ran");
    let detail = row.detail.unwrap();
    assert!(!detail.contains("place"), "{detail}");
    let below = WatchRow::from_event(&tool_ran(1, "web", ToolEnd::Exited(0))).unwrap();
    assert!(below.detail.unwrap().contains("\"place\":\"web\""));
}

#[test]
fn a_tool_that_was_not_run_for_a_boundary_has_no_record() {
    let event = WatchEvent::ArtifactKept {
        at: at(1),
        workspace: WorkspaceKey::new("/w/a").unwrap(),
        reason: Kept::ToolWouldReach {
            place: PlaceDir::root(),
        },
    };
    assert!(
        WatchRow::from_event(&event).is_err(),
        "it is reported and not recorded: `Kept::is_recorded` keeps it out before a record is made"
    );
}

// --- the removal of a work copy --------------------------------------------

fn copy_removed(seconds: i64, holding: &str, root: &str, size: u64) -> WatchEvent {
    WatchEvent::WorkCopyRemoved {
        at: at(seconds),
        holding: HoldingName::new(holding).unwrap(),
        root: HoldingRoot::new(root).unwrap(),
        size: Bytes::new(size),
    }
}

#[tokio::test]
async fn a_removed_work_copy_reads_back_with_its_holding_root_and_size() {
    let events = vec![
        copy_removed(1, "agent-copy", "/work/copies/agent-1", 3 << 30),
        copy_removed(2, "empty-copy", "/work/copies/agent-2", 0),
    ];
    let (read, lines) = stored(events.clone()).await;
    assert_eq!(read, events);
    assert_eq!(kinds(&lines), ["work_copy_removed"; 2]);
    assert_eq!(
        lines[0]["detail"],
        doc(r#"{"holding":"agent-copy","root":"/work/copies/agent-1","size":3221225472}"#)
    );
    assert_eq!(
        lines[1]["detail"],
        doc(r#"{"holding":"empty-copy","root":"/work/copies/agent-2","size":0}"#)
    );
    assert_eq!(
        WatchRow::from_event(&events[0]).unwrap().detail.unwrap(),
        r#"{"holding":"agent-copy","root":"/work/copies/agent-1","size":3221225472}"#
    );
}

#[test]
fn a_record_with_a_field_it_does_not_know_or_a_root_that_is_empty_is_refused() {
    let read = |detail: &str| event_with_detail(1, "work_copy_removed", Some(detail));
    assert!(read(r#"{"holding":"c","root":"/r","size":1}"#).is_ok());
    assert!(read(r#"{"holding":"c","root":"/r","size":1,"extra":true}"#).is_err());
    assert!(read(r#"{"holding":"c","root":"","size":1}"#).is_err());
    assert!(read(r#"{"holding":"has space","root":"/r","size":1}"#).is_err());
    assert!(event_with_detail(1, "work_copy_removed", None).is_err());
}

#[test]
fn the_record_of_the_removal_of_a_work_copy_has_no_path_of_a_sweep() {
    let row = WatchRow::from_event(&copy_removed(3, "c", "/w/c", 7)).unwrap();
    assert_eq!(row.kind, "work_copy_removed");
    assert_eq!((row.sweep_path, row.sweep_holding), (None, None));
}

// --- the removal of a worktree ---------------------------------------------

fn project(raw: &str) -> ProjectName {
    ProjectName::new(raw).unwrap()
}

fn schedule_owner() -> ReactionOwner {
    ReactionOwner::Schedule(ScheduleName::new("trees").unwrap())
}

#[tokio::test]
async fn a_removed_worktree_reads_back_with_its_project_path_and_branch() {
    let events = vec![
        WatchEvent::WorktreeRemoved {
            at: at(1),
            project: project("webapp"),
            path: "/work/trees/a".to_owned(),
            branch: Some(BranchName::new("feat/a").unwrap()),
        },
        WatchEvent::WorktreeRemoved {
            at: at(2),
            project: project("webapp"),
            path: "/work/trees/detached".to_owned(),
            branch: None,
        },
    ];
    let (read, lines) = stored(events.clone()).await;
    assert_eq!(read, events);
    assert_eq!(kinds(&lines), ["worktree_removed"; 2]);
    assert_eq!(
        lines[0]["detail"],
        doc(r#"{"project":"webapp","path":"/work/trees/a","branch":"feat/a"}"#)
    );
    assert_eq!(
        lines[1]["detail"],
        doc(r#"{"project":"webapp","path":"/work/trees/detached"}"#)
    );
}

#[tokio::test]
async fn a_time_limit_names_its_project_only_when_it_has_one_and_other_text_is_unchanged() {
    let command = CommandLine::new("free", vec!["-x".into()]);
    let timed_out = |secs, what| WatchEvent::ReactionTimedOut {
        at: at(secs),
        owner: schedule_owner(),
        what,
    };
    let events = vec![
        timed_out(1, ReactionWhat::Worktrees(Some(project("webapp")))),
        timed_out(2, ReactionWhat::Worktrees(None)),
        timed_out(3, ReactionWhat::Clean),
        timed_out(4, ReactionWhat::Command(command)),
    ];
    let (read, _) = stored(events.clone()).await;
    assert_eq!(read, events);
    let details: Vec<String> = events
        .iter()
        .map(|event| WatchRow::from_event(event).unwrap().detail.unwrap())
        .collect();
    assert_eq!(
        details,
        [
            r#"{"schedule":"trees","do":"worktrees","project":"webapp"}"#,
            r#"{"schedule":"trees","do":"worktrees"}"#,
            r#"{"schedule":"trees","do":"clean"}"#,
            r#"{"schedule":"trees","do":"command","program":"free","args":["-x"]}"#,
        ],
        "the text of the other reactions is what it was before projects"
    );
}

#[test]
fn a_document_that_names_a_project_of_a_command_or_a_bad_project_is_refused() {
    let refused = |detail: &str| event_with_detail(1, "reaction_timed_out", Some(detail)).is_err();
    assert!(refused(
        r#"{"schedule":"a","do":"clean","project":"webapp"}"#
    ));
    assert!(refused(
        r#"{"schedule":"a","do":"worktrees","project":"not valid"}"#
    ));
    assert!(
        event_with_detail(
            1,
            "worktree_removed",
            Some(r#"{"project":"a b","path":"/x"}"#)
        )
        .is_err()
    );
}

// --- the guard: a sighting record and the events of stopping ---------------

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(1))
}

fn subject(pid: u32) -> Subject {
    Subject {
        process: process(pid),
        recipe: RecipeName::new("cargo").unwrap(),
        command: CommandSummary {
            program: "cargo".into(),
            args: vec!["build".into()],
        },
        place: Place::NotRecorded,
        origin: Origin::Itself,
    }
}

fn sighting(pid: u32, began: i64, state: SightingState) -> Sighting {
    Sighting::from_parts(subject(pid), at(began), state)
}

fn killing(asked_at: i64, seen_since: bool) -> SightingState {
    SightingState::Killing {
        asked_at: at(asked_at),
        seen_since,
    }
}

#[tokio::test]
async fn the_stored_text_of_a_reason_is_the_one_the_domain_names() {
    let mut store = opened();
    let all: Vec<Sighting> = (20..)
        .zip(SightingEnd::all())
        .map(|(pid, end)| sighting(pid, 100, SightingState::Ended { at: at(130), end }))
        .collect();
    store
        .handle
        .write(move |tx| all.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
    store.reopen();
    let text = tokio::fs::read_to_string(store.state_file()).await.unwrap();
    let state: Value = serde_json::from_str(&text).unwrap();
    let records = state["sightings"].as_array().unwrap();
    for (pid, end) in (20_i64..).zip(SightingEnd::all()) {
        let record = records.iter().find(|record| record["pid"] == pid).unwrap();
        assert_eq!(record["end_reason"], end.name(), "{pid}");
    }
}

#[test]
fn a_record_that_holds_a_name_the_domain_does_not_have_is_a_typed_record_error() {
    // The record keeps no list of names: the parser, which reads the domain's
    // tables, is the one check.
    /// A record of `state`, with `field` set to a text that no value has.
    struct Spoilt {
        state: SightingState,
        field: &'static str,
        text: &'static str,
    }
    let broken = [
        Spoilt {
            state: SightingState::Suspected { since: at(100) },
            field: "state",
            text: "dead",
        },
        Spoilt {
            state: SightingState::Flagged {
                at: at(115),
                under: ActiveMode::Shadow,
            },
            field: "flagged_under",
            text: "off",
        },
        Spoilt {
            state: SightingState::StopPending {
                kind: StopKind::Forced,
            },
            field: "stop_kind",
            text: "soft",
        },
        Spoilt {
            state: SightingState::Refused {
                kind: StopKind::Forced,
                at: at(130),
            },
            field: "stop_kind",
            text: "Forced",
        },
        Spoilt {
            state: SightingState::Ended {
                at: at(130),
                end: SightingEnd::GuardOff,
            },
            field: "end_reason",
            text: "could_not_stop",
        },
    ];
    for Spoilt { state, field, text } in broken {
        let mut row = SightingRow::from_sighting(&sighting(10, 100, state)).unwrap();
        match field {
            "state" => row.state = text.to_owned(),
            "flagged_under" => row.flagged_under = Some(text.to_owned()),
            "stop_kind" => row.stop_kind = Some(text.to_owned()),
            _ => row.end_reason = Some(text.to_owned()),
        }
        match row.into_sighting() {
            Err(RowError::Tag {
                column: found,
                value,
            }) => assert_eq!((found, value.as_str()), (field, text), "{field}"),
            other => panic!("{field}: {other:?}"),
        }
    }
}

#[test]
fn a_record_that_does_not_map_to_a_sighting_names_the_error_and_the_field() {
    /// What a record is reported as.
    #[derive(Debug)]
    enum Want {
        /// A field that the state owns is missing, or one it does not own is set.
        Shape(&'static str, &'static str),
        /// A field holds a name no value has.
        Tag(&'static str),
        /// A field holds a number out of range.
        Range(&'static str),
        /// A field holds a document of the wrong shape.
        Json(&'static str),
    }
    /// A record that is made from `state` and then spoilt by `spoil`.
    struct Broken {
        what: &'static str,
        state: SightingState,
        spoil: fn(&mut SightingRow),
        want: Want,
    }
    let flagged = SightingState::Flagged {
        at: at(115),
        under: ActiveMode::Shadow,
    };
    let broken = [
        Broken {
            what: "refused, with no time and no kind of stop",
            state: SightingState::Refused {
                kind: StopKind::Forced,
                at: at(130),
            },
            spoil: |row| {
                row.at = None;
                row.stop_kind = None;
            },
            want: Want::Shape("at", "refused"),
        },
        Broken {
            what: "flagged, with no mode and a kind of stop",
            state: flagged,
            spoil: |row| {
                row.flagged_under = None;
                row.stop_kind = Some("graceful".to_owned());
            },
            want: Want::Shape("flagged_under", "flagged"),
        },
        Broken {
            what: "killing, with no word of whether a round has seen it",
            state: killing(120, false),
            spoil: |row| row.seen_since_kill = None,
            want: Want::Shape("seen_since_kill", "killing"),
        },
        Broken {
            what: "killing, with a number that is not 0 or 1",
            state: killing(120, false),
            spoil: |row| row.seen_since_kill = Some(2),
            want: Want::Range("seen_since_kill"),
        },
        Broken {
            what: "ended, with a reason that is not one",
            state: SightingState::Ended {
                at: at(130),
                end: SightingEnd::GuardOff,
            },
            spoil: |row| row.end_reason = Some("stopped".to_owned()),
            want: Want::Tag("end_reason"),
        },
        Broken {
            what: "a state that the domain does not have",
            state: SightingState::Suspected { since: at(100) },
            spoil: |row| row.state = "dead".to_owned(),
            want: Want::Tag("state"),
        },
        Broken {
            what: "flagged, with a kind of stop that it does not own",
            state: flagged,
            spoil: |row| row.stop_kind = Some("graceful".to_owned()),
            want: Want::Shape("stop_kind", "flagged"),
        },
        Broken {
            what: "suspected, with a reason that it does not own",
            state: SightingState::Suspected { since: at(100) },
            spoil: |row| row.end_reason = Some("guard_off".to_owned()),
            want: Want::Shape("end_reason", "suspected"),
        },
        // The records below hold two errors. The values of the state and the
        // fields of the subject are read before the shape of the state, so an
        // error of a value or of the subject is the one reported.
        Broken {
            what: "terminating, with a number that is not 0 or 1 in a field it does not own",
            state: SightingState::Terminating { asked_at: at(120) },
            spoil: |row| row.seen_since_kill = Some(2),
            want: Want::Range("seen_since_kill"),
        },
        Broken {
            what: "suspected, with a mode that is not one in a field it does not own",
            state: SightingState::Suspected { since: at(100) },
            spoil: |row| row.flagged_under = Some("Enforce".to_owned()),
            want: Want::Tag("flagged_under"),
        },
        Broken {
            what: "ended, with no time and a reason that is not one",
            state: SightingState::Ended {
                at: at(130),
                end: SightingEnd::GuardOff,
            },
            spoil: |row| {
                row.at = None;
                row.end_reason = Some("stopped".to_owned());
            },
            want: Want::Tag("end_reason"),
        },
        Broken {
            what: "flagged, with a mode that is not one and a kind of stop it does not own",
            state: flagged,
            spoil: |row| {
                row.flagged_under = Some("bogus".to_owned());
                row.stop_kind = Some("graceful".to_owned());
            },
            want: Want::Tag("flagged_under"),
        },
        Broken {
            what: "flagged, with no time and a place that is not one",
            state: flagged,
            spoil: |row| {
                row.at = None;
                row.place = "bogus".to_owned();
            },
            want: Want::Tag("place"),
        },
        Broken {
            what: "flagged, with no mode and arguments that are not JSON",
            state: flagged,
            spoil: |row| {
                row.flagged_under = None;
                row.args = "not json".to_owned();
            },
            want: Want::Json("args"),
        },
    ];
    for Broken {
        what,
        state,
        spoil,
        want,
    } in broken
    {
        let mut row = SightingRow::from_sighting(&sighting(10, 100, state)).unwrap();
        spoil(&mut row);
        let error = row
            .into_sighting()
            .expect_err(&format!("{what}: the record was read"));
        let fits = match (&error, &want) {
            (RowError::Shape { column, state }, Want::Shape(want_column, want_state)) => {
                (*column, state.as_str()) == (*want_column, *want_state)
            }
            (RowError::Tag { column, .. }, Want::Tag(want_column))
            | (RowError::Range { column }, Want::Range(want_column))
            | (RowError::Json { column, .. }, Want::Json(want_column)) => column == want_column,
            _ => false,
        };
        assert!(fits, "{what}: wanted {want:?}, got {error:?}");
    }
}

#[tokio::test]
async fn the_events_of_stopping_a_finding_read_back_as_written() {
    let events = vec![
        WatchEvent::StopAsked {
            at: at(10),
            process: process(7),
            kind: StopKind::Graceful,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StopAsked {
            at: at(20),
            process: process(7),
            kind: StopKind::Forced,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StopDenied {
            at: at(30),
            process: process(8),
            kind: StopKind::Graceful,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::ProcessStopped {
            at: at(40),
            process: process(7),
            by: StopKind::Forced,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(50),
            process: process(9),
            reason: SightingEnd::GoneWhileStopping,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(60),
            process: process(9),
            reason: SightingEnd::Stopped {
                by: StopKind::Graceful,
            },
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
    ];
    let (read, lines) = stored(events.clone()).await;
    assert_eq!(
        kinds(&lines),
        [
            "stop_asked",
            "stop_asked",
            "stop_denied",
            "process_stopped",
            "stray_cleared",
            "stray_cleared"
        ]
    );
    assert_eq!(read, events);
}

// --- the reactions ---------------------------------------------------------

fn owner_of(gauge: GaugeId) -> ReactionOwner {
    ReactionOwner::Gauge(first(gauge))
}

#[tokio::test]
async fn every_reason_a_reaction_was_skipped_for_reads_back_as_written() {
    let skipped = |reason| WatchEvent::ReactionSkipped {
        at: at(7),
        owner: owner_of(main_disk()),
        reason,
    };
    let events = vec![
        skipped(SkipReason::TooSoon { again_at: at(3600) }),
        skipped(SkipReason::NotQuiet(BusyWhy::Leases(2))),
        skipped(SkipReason::NotQuiet(BusyWhy::Waiting(1))),
        skipped(SkipReason::NotQuiet(BusyWhy::Cleaning(3))),
        skipped(SkipReason::NotQuiet(BusyWhy::BuildsRunning(4))),
        skipped(SkipReason::NotQuiet(BusyWhy::BuildsUnknown)),
        skipped(SkipReason::Busy),
        skipped(SkipReason::ShuttingDown),
        skipped(SkipReason::Unchecked),
        skipped(SkipReason::Preempted),
    ];
    let (read, lines) = stored(events.clone()).await;
    assert_eq!(read, events);
    assert!(kinds(&lines).iter().all(|kind| *kind == "reaction_skipped"));
}

#[test]
fn a_skipped_reaction_of_the_old_reasons_keeps_the_document_it_always_had() {
    let row = WatchRow::from_event(&WatchEvent::ReactionSkipped {
        at: at(1),
        owner: owner_of(GaugeId::Swap),
        reason: SkipReason::Busy,
    })
    .unwrap();
    assert_eq!(
        row.detail.as_deref(),
        Some(r#"{"resource":"swap","reason":"busy"}"#)
    );
}

#[tokio::test]
async fn an_order_that_was_cut_short_reads_back_as_written_with_who_cut_it() {
    let by = Alarm {
        gauge: main_disk(),
        level: Level::Critical,
    };
    let events = vec![
        WatchEvent::ReactionPreempted {
            at: at(7),
            owner: ReactionOwner::Schedule(ScheduleName::new("worktrees").unwrap()),
            by: by.clone(),
        },
        WatchEvent::ReactionPreempted {
            at: at(8),
            owner: owner_of(GaugeId::Swap),
            by,
        },
    ];
    let (read, lines) = stored(events.clone()).await;
    assert_eq!(kinds(&lines), ["reaction_preempted"; 2]);
    assert_eq!(
        WatchRow::from_event(&events[0]).unwrap().detail.as_deref(),
        Some(r#"{"schedule":"worktrees","by_resource":"disk","by_level":"critical"}"#)
    );
    assert_eq!(
        lines[0]["detail"],
        doc(r#"{"schedule":"worktrees","by_resource":"disk","by_level":"critical"}"#)
    );
    assert_eq!(read, events);
}

#[test]
fn a_record_of_a_cut_short_order_without_the_alarm_that_cut_it_is_corrupt() {
    let detail = r#"{"resource":"swap"}"#;
    assert!(event_with_detail(1, "reaction_preempted", Some(detail)).is_err());
    assert!(event_with_detail(1, "reaction_preempted", None).is_err());
}
