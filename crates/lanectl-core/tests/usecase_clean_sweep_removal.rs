//! `clean` with a sweep that removes (`remove` or `empty`): lanectl removes the
//! entries itself, under the stored hold of every known workspace, one item at a
//! time, and says what it did. A dry run removes nothing, a directory that is not
//! a plain directory apart from every other root is not touched, and a program
//! sweep is asked nothing of this.
//!
//! Every directory is planted in a scripted cleaner, every process is a line of a
//! scripted table; nothing touches a file system or starts a process.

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

use std::path::PathBuf;

use common::{ChildScript, EARLIER, Harness, run_request, secs, settings};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::{PartialSettings, PartialSweep};
use lanectl_core::app::{CleanCancel, CleanEnd, CleanReport, CleanRequest};
use lanectl_core::domain::cleanup::{
    CleanMode, CleanScope, EntryRefusal, ItemOutcome, LeftBehind, LeftTally, LeftWhy, ListedKind,
    ListedName, RemovalEnd, RemovalFailure, RemovalStop, StopCause, SweepAction, SweepResult,
    SweepRun, SweepSkip, ToolProgram,
};
use lanectl_core::domain::holding::{OverlapWith, PlaceProblem, RootPlace};
use lanectl_core::domain::ids::{HoldingName, SweepName, WorkspaceKey};
use lanectl_core::domain::watch::{SkipRecord, SweepPath, WatchEvent};

const A: &str = "/work/a";
const B: &str = "/work/b";
const FREES: &str = "/work";

fn sweep_of(name: &str, remove: Option<&[&str]>, empty: Option<bool>) -> PartialSweep {
    PartialSweep {
        name: SweepName::new(name).unwrap(),
        program: None,
        args: Vec::new(),
        frees: PathBuf::from(FREES),
        blocked_by: None,
        remove: remove.map(|entries| entries.iter().map(|entry| (*entry).to_owned()).collect()),
        empty,
    }
}

fn program_sweep(name: &str) -> PartialSweep {
    PartialSweep {
        name: SweepName::new(name).unwrap(),
        program: Some(PathBuf::from("/opt/tools/bin/free-caches")),
        args: vec!["--all".to_owned()],
        frees: PathBuf::from(FREES),
        blocked_by: None,
        remove: None,
        empty: None,
    }
}

/// A process with this sweep in the settings, every workspace idle at once, and
/// these edits.
fn harness_with(
    mode: CleanMode,
    sweep: PartialSweep,
    edit: impl FnOnce(&mut PartialSettings),
) -> Harness {
    Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.sweeps = Some(vec![sweep]);
        edit(args);
    }))
}

fn harness(sweep: PartialSweep) -> Harness {
    harness_with(CleanMode::On, sweep, |_| {})
}

fn request(dry_run: bool) -> CleanRequest {
    CleanRequest {
        scope: CleanScope::All,
        dry_run,
        cancel: CleanCancel::never(),
        urgency: lanectl_core::domain::cleanup::Urgency::Routine,
    }
}

/// A `run` of `cargo build` in `workspace` that ends at once, so the workspace
/// is one lanectl has run a job in.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut run = run_request("cargo", &["build"]);
    run.workspace = Some(PathBuf::from(workspace));
    h.app.run(run).await.unwrap();
}

/// The workspaces have a job and have rested. The clock moves only when the
/// test moves it.
async fn rested(h: &Harness, workspaces: &[&str]) {
    for (pid, workspace) in (4001..).zip(workspaces) {
        ran_in(h, workspace, pid).await;
    }
    h.clock.advance(secs(10));
    h.clock.set_auto(false);
}

async fn clean(h: &Harness, dry_run: bool) -> CleanReport {
    h.app.clean(request(dry_run)).await.unwrap()
}

fn the_sweep(report: &CleanReport) -> &SweepRun {
    assert_eq!(report.sweeps.len(), 1, "{report:?}");
    &report.sweeps[0]
}

fn recorded(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                WatchEvent::SweepRan { .. }
                    | WatchEvent::SweepRemoved { .. }
                    | WatchEvent::SweepSkipped { .. }
            )
        })
        .collect()
}

fn name_of(raw: &str) -> SweepName {
    SweepName::new(raw).unwrap()
}

fn done(removed: u32, absent: u32) -> RemovalEnd {
    RemovalEnd::Done {
        removed,
        absent,
        left: LeftTally::default(),
        kept_mounts: 0,
    }
}

fn entry_calls(h: &Harness) -> Vec<String> {
    h.cleaner
        .item_calls()
        .into_iter()
        .map(|(frees, entry)| {
            assert_eq!(frees, FREES);
            entry
        })
        .collect()
}

// ── a dry run removes nothing ──────────────────────────────────────────────

#[tokio::test]
async fn a_dry_run_says_it_would_remove_and_removes_nothing_and_stores_no_hold() {
    let h = harness(sweep_of(
        "caches",
        Some(&["8.12/transforms", "cache"]),
        None,
    ));
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A, B]).await;

    let report = clean(&h, true).await;

    let sweep = the_sweep(&report);
    assert_eq!(sweep.result, SweepResult::WouldRun);
    assert!(matches!(sweep.action, SweepAction::Remove(_)));
    assert!(h.cleaner.item_calls().is_empty(), "nothing was removed");
    assert!(h.cleaner.list_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "a dry run stores no hold");
    assert!(
        recorded(&h).is_empty(),
        "a sweep that would run is not recorded"
    );
    assert_eq!(
        h.ledger.place_questions(),
        [(FREES.to_owned(), Vec::<String>::new())],
        "it was asked where the directory stands, like a real run"
    );
}

#[tokio::test]
async fn a_dry_run_of_a_sweep_that_empties_does_not_list_either() {
    let h = harness(sweep_of("caches", None, Some(true)));
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A]).await;

    let report = clean(&h, true).await;

    assert_eq!(the_sweep(&report).result, SweepResult::WouldRun);
    assert!(h.cleaner.item_calls().is_empty());
    assert!(h.cleaner.list_calls().is_empty());
}

// ── mode on removes, under the hold, and records ───────────────────────────

#[tokio::test]
async fn mode_on_removes_each_entry_in_the_order_written_under_the_hold_and_records_it() {
    let h = harness(sweep_of(
        "caches",
        Some(&["one", "two/inner", "three"]),
        None,
    ));
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A, B]).await;
    h.cleaner.script_item("two/inner", ItemOutcome::Absent);
    let store = h.store.clone();
    h.cleaner.during_item(1, move || {
        assert_eq!(store.cleanings().len(), 1, "it removes under the hold");
    });

    let report = clean(&h, false).await;

    assert_eq!(report.end, CleanEnd::Finished);
    let sweep = the_sweep(&report);
    assert_eq!(sweep.result, SweepResult::Removed(done(2, 1)));
    assert_eq!(entry_calls(&h), ["one", "two/inner", "three"]);
    assert_eq!(
        recorded(&h),
        [WatchEvent::SweepRemoved {
            at: h.clock.now(),
            name: name_of("caches"),
            path: SweepPath::Free,
            end: done(2, 1),
        }]
    );
    assert!(h.store.cleanings().is_empty(), "every hold was released");
}

#[tokio::test]
async fn a_sweep_that_empties_lists_once_and_removes_the_files_and_directories_it_found() {
    let h = harness(sweep_of("caches", None, Some(true)));
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A]).await;
    let utf8 = |name: &str, kind| ListedName::Utf8 {
        name: name.to_owned(),
        kind,
    };
    h.cleaner.script_listing(Ok(vec![
        utf8("a", ListedKind::File),
        utf8("b", ListedKind::Dir),
        utf8("c", ListedKind::Link),
        ListedName::NotUtf8 {
            shown: "d\u{fffd}".to_owned(),
        },
    ]));

    let report = clean(&h, false).await;

    assert_eq!(h.cleaner.list_calls(), [FREES]);
    assert_eq!(
        entry_calls(&h),
        ["a", "b"],
        "a link and a strange name stay"
    );
    let left = LeftTally::recorded(
        2,
        vec![
            LeftBehind {
                name: "c".to_owned(),
                why: LeftWhy::Link,
            },
            LeftBehind {
                name: "d\u{fffd}".to_owned(),
                why: LeftWhy::NotUtf8,
            },
        ],
    )
    .unwrap();
    assert_eq!(
        the_sweep(&report).result,
        SweepResult::Removed(RemovalEnd::Done {
            removed: 2,
            absent: 0,
            left,
            kept_mounts: 0,
        })
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_directory_that_could_not_be_listed_ends_the_sweep_with_nothing_removed() {
    let h = harness(sweep_of("caches", None, Some(true)));
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A]).await;
    h.cleaner.script_listing(Err(EntryRefusal::Unreadable));

    let report = clean(&h, false).await;

    assert_eq!(
        the_sweep(&report).result,
        SweepResult::Removed(RemovalEnd::Unlisted(EntryRefusal::Unreadable))
    );
    assert!(h.cleaner.item_calls().is_empty());
    assert!(h.store.cleanings().is_empty());
    assert_eq!(recorded(&h).len(), 1);
}

#[tokio::test]
async fn an_item_the_port_refuses_or_fails_ends_the_sweep_and_the_rest_are_not_tried() {
    let refused = EntryRefusal::Link {
        part: "two".to_owned(),
    };
    let cases = [
        ItemOutcome::Refused(refused.clone()),
        ItemOutcome::Failed(RemovalFailure::PermissionDenied),
    ];
    for outcome in cases {
        let h = harness(sweep_of("caches", Some(&["one", "two", "three"]), None));
        h.ledger.set_place(FREES, RootPlace::Plain);
        rested(&h, &[A]).await;
        h.cleaner.script_item("two", outcome.clone());

        let report = clean(&h, false).await;

        assert_eq!(entry_calls(&h), ["one", "two"], "{outcome:?}");
        let SweepResult::Removed(end) = &the_sweep(&report).result else {
            panic!("not removed: {report:?}");
        };
        match (&outcome, end) {
            (
                ItemOutcome::Refused(why),
                RemovalEnd::Refused {
                    entry,
                    why: found,
                    removed,
                },
            ) => {
                assert_eq!((entry.as_str(), found, *removed), ("two", why, 1));
            }
            (
                ItemOutcome::Failed(kind),
                RemovalEnd::Failed {
                    entry,
                    kind: found,
                    removed,
                },
            ) => {
                assert_eq!((entry.as_str(), found, *removed), ("two", kind, 1));
            }
            other => panic!("the end does not say what the port said: {other:?}"),
        }
        assert_eq!(recorded(&h).len(), 1, "{outcome:?}");
        assert!(h.store.cleanings().is_empty(), "{outcome:?}");
    }
}

// ── the budget and the room of the hold stop it between items ──────────────

#[tokio::test]
async fn a_budget_that_ends_while_an_item_is_removed_stops_it_before_the_next_one() {
    let h = harness_with(
        CleanMode::On,
        sweep_of("caches", Some(&["one", "two", "three"]), None),
        |args| args.cleanup.sweep_budget = Some(secs(10)),
    );
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A]).await;
    let clock = h.clock.clone();
    h.cleaner.during_item(1, move || clock.advance(secs(10)));

    let report = clean(&h, false).await;

    assert_eq!(
        entry_calls(&h),
        ["one"],
        "the item that was started finished"
    );
    assert_eq!(
        the_sweep(&report).result,
        SweepResult::Removed(RemovalEnd::Stopped {
            why: RemovalStop::Stopped(StopCause::Budget),
            removed: 1,
        })
    );
    assert_eq!(report.end, CleanEnd::Finished);
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(recorded(&h).len(), 1);
}

#[tokio::test]
async fn a_hold_with_less_time_left_than_an_item_may_take_removes_nothing() {
    let h = harness_with(
        CleanMode::On,
        sweep_of("caches", Some(&["one", "two"]), None),
        |args| {
            args.cleanup.max_hold = Some(secs(900));
            args.cleanup.work_budget = Some(secs(800));
            args.cleanup.sweep_budget = Some(secs(800));
        },
    );
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A]).await;
    let clock = h.clock.clone();
    // The run that used the workspace read one listing; the look of the sweep
    // is the fourth, and it takes the time that the hold had left.
    h.processes
        .during_listing(4, move || clock.advance(secs(200)));

    let report = clean(&h, false).await;

    assert!(h.cleaner.item_calls().is_empty());
    assert_eq!(
        the_sweep(&report).result,
        SweepResult::Removed(RemovalEnd::Stopped {
            why: RemovalStop::NoRoom,
            removed: 0,
        })
    );
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert_eq!(
        recorded(&h),
        [WatchEvent::SweepRemoved {
            at: h.clock.now(),
            name: name_of("caches"),
            path: SweepPath::Free,
            end: RemovalEnd::Stopped {
                why: RemovalStop::NoRoom,
                removed: 0,
            },
        }]
    );
}

#[tokio::test]
async fn a_cancel_raised_while_an_item_is_removed_stops_it_before_the_next_one() {
    let h = harness(sweep_of("caches", Some(&["one", "two"]), None));
    h.ledger.set_place(FREES, RootPlace::Plain);
    rested(&h, &[A]).await;
    let (switch, cancel) = CleanCancel::new();
    h.cleaner.during_item(1, move || switch.raise());

    let report = h
        .app
        .clean(CleanRequest {
            scope: CleanScope::All,
            dry_run: false,
            cancel,
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap();

    assert_eq!(entry_calls(&h), ["one"]);
    assert_eq!(
        the_sweep(&report).result,
        SweepResult::Removed(RemovalEnd::Stopped {
            why: RemovalStop::Stopped(StopCause::Cancelled),
            removed: 1,
        })
    );
    assert_eq!(report.end, CleanEnd::Cancelled);
    assert!(h.store.cleanings().is_empty());
}

// ── where the directory stands ─────────────────────────────────────────────

#[tokio::test]
async fn a_directory_that_is_not_a_plain_place_is_skipped_before_anything_is_held() {
    let other = OverlapWith::Holding(HoldingName::new("copy").unwrap());
    let cases = [
        (RootPlace::Missing, PlaceProblem::Missing),
        (RootPlace::NotPlainDir, PlaceProblem::NotPlainDir),
        (
            RootPlace::Overlaps(other.clone()),
            PlaceProblem::Overlaps(other),
        ),
        (RootPlace::Unknown, PlaceProblem::Unknown),
    ];
    for (place, problem) in cases {
        let h = harness(sweep_of("caches", Some(&["one"]), None));
        h.ledger.set_place(FREES, place.clone());
        rested(&h, &[A]).await;

        let report = clean(&h, false).await;

        let why = SweepSkip::Unplaced(problem);
        assert_eq!(
            the_sweep(&report).result,
            SweepResult::Skipped(why.clone()),
            "{place:?}"
        );
        assert!(h.cleaner.item_calls().is_empty(), "{place:?}");
        assert!(h.store.cleanings().is_empty(), "{place:?}");
        assert_eq!(
            recorded(&h),
            [WatchEvent::SweepSkipped {
                at: h.clock.now(),
                name: name_of("caches"),
                path: SweepPath::Free,
                why: SkipRecord::Known(why),
            }],
            "{place:?}"
        );
    }
}

#[tokio::test]
async fn an_empty_sweep_whose_directory_holds_a_known_workspace_is_skipped_and_removes_nothing() {
    let h = harness(sweep_of("caches", None, Some(true)));
    // The adapter finds the workspace `/work/a` inside `/work`, the directory
    // the sweep frees space on.
    let overlap = OverlapWith::Workspace(WorkspaceKey::new(A).unwrap());
    h.ledger
        .set_place(FREES, RootPlace::Overlaps(overlap.clone()));
    rested(&h, &[A, B]).await;

    let report = clean(&h, false).await;

    let why = SweepSkip::Unplaced(PlaceProblem::Overlaps(overlap));
    assert_eq!(the_sweep(&report).result, SweepResult::Skipped(why.clone()));
    // The place was asked against the workspaces the run knows, as keys.
    assert_eq!(
        h.ledger.place_workspaces(),
        [vec![A.to_owned(), B.to_owned()]]
    );
    assert!(h.cleaner.item_calls().is_empty());
    assert!(h.cleaner.list_calls().is_empty());
    assert!(h.store.cleanings().is_empty());
    assert_eq!(
        recorded(&h),
        [WatchEvent::SweepSkipped {
            at: h.clock.now(),
            name: name_of("caches"),
            path: SweepPath::Free,
            why: SkipRecord::Known(why),
        }]
    );
}

#[tokio::test]
async fn a_place_nobody_scripted_is_one_that_could_not_be_told() {
    let h = harness(sweep_of("caches", None, Some(true)));
    rested(&h, &[A]).await;

    let report = clean(&h, false).await;

    assert_eq!(
        the_sweep(&report).result,
        SweepResult::Skipped(SweepSkip::Unplaced(PlaceProblem::Unknown))
    );
    assert!(h.cleaner.list_calls().is_empty());
}

// ── a program sweep is what it was ─────────────────────────────────────────

#[tokio::test]
async fn a_program_sweep_is_not_asked_where_it_stands_and_still_starts_its_program() {
    let h = harness(program_sweep("caches"));
    rested(&h, &[A]).await;
    h.cleaner.script_tool(ChildScript::exits(901, secs(0), 0));

    let report = clean(&h, false).await;

    assert!(h.ledger.place_questions().is_empty());
    let sweep = the_sweep(&report);
    assert!(matches!(
        &sweep.action,
        SweepAction::Program { program, args }
            if *program == ToolProgram::new("/opt/tools/bin/free-caches").unwrap()
                && args == &["--all".to_owned()]
    ));
    assert_eq!(h.cleaner.tools_started().len(), 1);
    assert!(h.cleaner.item_calls().is_empty());
    assert!(
        recorded(&h)
            .iter()
            .all(|event| matches!(event, WatchEvent::SweepRan { .. })),
        "{:?}",
        recorded(&h)
    );
}

#[tokio::test]
async fn a_sweep_of_a_mode_that_is_off_is_left_alone() {
    let h = harness_with(
        CleanMode::Off,
        sweep_of("caches", Some(&["one"]), None),
        |_| {},
    );
    rested(&h, &[A]).await;

    let report = clean(&h, false).await;

    assert_eq!(
        the_sweep(&report).result,
        SweepResult::Skipped(SweepSkip::ModeOff)
    );
    assert!(h.ledger.place_questions().is_empty());
    assert!(h.cleaner.item_calls().is_empty());
    assert!(recorded(&h).is_empty());
}
