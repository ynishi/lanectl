//! Telling the owners who worked in a place that it was removed: the notes a
//! removal writes (in the write of the event, for the owners who used the place
//! and claimed their name), what `inbox` lists and marks, how many notes are
//! unread, and the one event `log` reads by its place.
//!
//! The repositories are planted in a scripted worktrees port; nothing touches
//! git or a file system.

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

use std::collections::BTreeSet;
use std::path::PathBuf;

use common::worktrees::{main_checkout, worktree};
use common::{ChildScript, EARLIER, Failure, Harness, run_request, secs, settings};
use lanectl_core::app::ports::{Clock as _, Store as _};
use lanectl_core::app::settings::{PartialProject, PartialSweep};
use lanectl_core::app::{
    CleanCancel, CleanRequest, InboxMode, InboxRequest, LogRequest, SourcedSettings,
    WorktreeRequest,
};
use lanectl_core::domain::cleanup::{CleanMode, CleanScope};
use lanectl_core::domain::guard::{Command, GuardMode, ProcessOwner, ProcessSeen, TableName};
use lanectl_core::domain::history::{LogFilter, LogLine, RecordLimit};
use lanectl_core::domain::ids::{OwnerName, OwnerQuery, SweepName};
use lanectl_core::domain::inbox::Read;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::watch::{Seq, WatchEvent};
use lanectl_core::domain::worktree::ProjectName;

const REPO: &str = "/repos/webapp";
const COMMON: &str = "/repos/webapp/.git";
const A: &str = "/repos/trees/a";
const B: &str = "/repos/trees/b";

fn query(name: &str) -> OwnerQuery {
    OwnerQuery::new(name).unwrap()
}

fn trees_settings(lookback: Option<Span>) -> SourcedSettings {
    settings(|args| {
        args.guard.mode = Some(GuardMode::Off);
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.notify.lookback = lookback;
        args.trees.projects.insert(
            ProjectName::new("webapp").unwrap(),
            PartialProject {
                repo: Some(PathBuf::from(REPO)),
                mode: Some(CleanMode::On),
                ..PartialProject::default()
            },
        );
    })
}

/// A project with the main checkout and the worktrees `A` and `B`, every fact
/// settled, and lanectl itself as the only process.
fn harness(lookback: Option<Span>) -> Harness {
    let h = Harness::with_settings(trees_settings(lookback));
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![
            main_checkout(REPO, "main"),
            worktree(A, "feat/a"),
            worktree(B, "feat/b"),
        ],
    );
    h.processes.set_listing(vec![ProcessSeen {
        identity: ProcessIdentity::new(100, EARLIER),
        parent: None,
        command: Command::Unreadable(TableName::of("")),
        owner: ProcessOwner::Mine,
    }]);
    h
}

/// A `run` of `owner` in `workspace` that ends at once.
async fn ran_as(h: &Harness, owner: OwnerName, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.owner = owner;
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
}

fn name(raw: &str) -> OwnerName {
    common::owner(raw)
}

async fn remove_all(h: &Harness) {
    let report = h
        .app
        .remove_worktrees(WorktreeRequest {
            project: None,
            dry_run: false,
            cancel: CleanCancel::never(),
        })
        .await
        .unwrap();
    assert_eq!(h.trees.removed().len(), 2, "{report:?}");
}

/// The unread notes of `owner`, without marking them.
async fn peek(h: &Harness, owner: &str) -> Vec<lanectl_core::domain::inbox::Letter> {
    h.app
        .inbox(InboxRequest {
            owner: query(owner),
            mode: InboxMode::Peek,
        })
        .await
        .unwrap()
        .letters
}

fn removed(path: &str) -> WatchEvent {
    WatchEvent::WorktreeRemoved {
        at: EARLIER,
        project: ProjectName::new("webapp").unwrap(),
        path: path.to_owned(),
        branch: None,
    }
}

/// Writes `count` events and a note of each for `owner`, in one write.
async fn leave_notes(h: &Harness, owner: &str, count: usize) {
    let owners = BTreeSet::from([name(owner)]);
    let at = h.clock.now();
    h.store
        .write(move |tx| {
            for index in 0..count {
                let seq = tx.append_watch_event(&removed(&format!("/abs/path/trees/n{index}")))?;
                tx.put_letters(seq, &owners, at)?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

// ── the notes a removal writes ─────────────────────────────────────────────

#[tokio::test]
async fn a_removal_writes_a_note_for_each_owner_who_had_a_job_in_the_group_in_the_write_of_the_event()
 {
    let h = harness(None);
    ran_as(&h, name("agent-a"), A, 4001).await;
    ran_as(&h, name("agent-b"), B, 4002).await;
    let writes = h.store.writes();

    remove_all(&h).await;

    let letters = h.store.letters();
    assert_eq!(letters.len(), 2, "{letters:?}");
    let events = h.store.watch_events();
    let about = |owner: &str| {
        letters
            .iter()
            .find(|letter| letter.to == name(owner))
            .unwrap_or_else(|| panic!("no note for {owner}"))
            .about
            .clone()
    };
    let (seq_a, event_a) = about("agent-a");
    let (seq_b, event_b) = about("agent-b");
    assert_eq!(events[usize::try_from(seq_a.get()).unwrap() - 1], event_a);
    assert_eq!(events[usize::try_from(seq_b.get()).unwrap() - 1], event_b);
    assert!(matches!(&event_a, WatchEvent::WorktreeRemoved { path, .. } if path == A));
    assert!(matches!(&event_b, WatchEvent::WorktreeRemoved { path, .. } if path == B));
    assert!(letters.iter().all(|letter| letter.read == Read::Unread));
    // The event and its notes are the one write that ends the hold: two
    // removals, a hold and a release each.
    assert_eq!(h.store.writes() - writes, 4, "no write of their own");
}

#[tokio::test]
async fn the_name_lanectl_gives_a_run_and_a_use_before_the_look_back_get_no_note() {
    let h = harness(Some(secs(1_500)));
    // Used the place, then left it for longer than the look-back.
    ran_as(&h, name("agent-old"), A, 4001).await;
    h.clock.advance(secs(2_000));
    ran_as(&h, name("agent-new"), A, 4002).await;
    ran_as(&h, OwnerName::unnamed_run(4242), A, 4003).await;
    h.clock.advance(secs(1_000));

    remove_all(&h).await;

    let told: Vec<OwnerName> = h
        .store
        .letters()
        .into_iter()
        .map(|letter| letter.to)
        .collect();
    assert_eq!(told, [name("agent-new")]);
}

#[tokio::test]
async fn nobody_having_used_the_place_means_no_note_and_the_event_is_written_all_the_same() {
    let h = harness(None);

    remove_all(&h).await;

    assert!(h.store.letters().is_empty());
    let removals = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::WorktreeRemoved { .. }))
        .count();
    assert_eq!(removals, 2);
}

#[tokio::test]
async fn a_dry_run_writes_no_note() {
    let h = harness(None);
    ran_as(&h, name("agent-a"), A, 4001).await;
    let writes = h.store.writes();

    h.app
        .remove_worktrees(WorktreeRequest {
            project: None,
            dry_run: true,
            cancel: CleanCancel::never(),
        })
        .await
        .unwrap();

    assert!(h.store.letters().is_empty());
    assert_eq!(h.store.writes(), writes);
}

#[tokio::test]
async fn a_cleaning_writes_its_events_for_nobody() {
    let h = harness(None);
    ran_as(&h, name("agent-a"), A, 4001).await;
    h.clock.advance(secs(2_000));
    h.cleaner.plant_output(A, "cargo", "target", 7_000);

    h.app
        .clean(CleanRequest {
            scope: CleanScope::All,
            dry_run: false,
            cancel: CleanCancel::never(),
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap();

    let purged = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::ArtifactsPurged { .. }))
        .count();
    assert_eq!(purged, 1, "the cleaning recorded what it removed");
    assert!(h.store.letters().is_empty(), "{:?}", h.store.letters());
}

#[tokio::test]
async fn a_sweep_writes_its_event_for_nobody() {
    let h = Harness::with_settings(settings(|args| {
        args.guard.mode = Some(GuardMode::Off);
        args.cleanup.mode = Some(CleanMode::On);
        args.cleanup.idle_after = Some(secs(0));
        args.cleanup.sweeps = Some(vec![PartialSweep {
            name: SweepName::new("caches").unwrap(),
            program: Some(PathBuf::from("/abs/path/free-caches")),
            args: Vec::new(),
            frees: PathBuf::from("/abs/path/work"),
            blocked_by: None,
            remove: None,
            empty: None,
        }]);
    }));
    ran_as(&h, name("agent-a"), A, 4001).await;
    h.clock.advance(secs(10));
    h.cleaner.script_tool(ChildScript::exits(901, secs(0), 0));

    let report = h
        .app
        .clean(CleanRequest {
            scope: CleanScope::All,
            dry_run: false,
            cancel: CleanCancel::never(),
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap();

    assert_eq!(report.sweeps.len(), 1, "{report:?}");
    let swept = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::SweepRan { .. }))
        .count();
    assert_eq!(swept, 1, "the sweep recorded how it ended");
    assert!(h.store.letters().is_empty(), "{:?}", h.store.letters());
}

#[tokio::test]
async fn a_write_that_fails_after_it_ran_keeps_neither_the_event_nor_the_notes() {
    // How many writes one removal makes, measured on a world of its own.
    let probe = harness(None);
    ran_as(&probe, name("agent-a"), A, 4001).await;
    let before = probe.store.writes();
    remove_all(&probe).await;
    let total = probe.store.writes() - before;

    let h = harness(None);
    ran_as(&h, name("agent-a"), A, 4001).await;
    let before = h.store.writes();
    // The write that ends the hold of the first worktree and records it.
    h.store
        .fail_write_after_run(before + total / 2, Failure::Commit);
    remove_all(&h).await;

    // The removal of `A` lost its write whole: its event, and the note for the
    // owner who worked in it. The removal of `B` was written.
    let events: Vec<WatchEvent> = h
        .store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::WorktreeRemoved { .. }))
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(matches!(&events[0], WatchEvent::WorktreeRemoved { path, .. } if path == B));
    assert!(h.store.letters().is_empty(), "{:?}", h.store.letters());
}

// ── inbox ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn inbox_lists_the_unread_notes_oldest_first_and_marks_them_read() {
    let h = harness(None);
    leave_notes(&h, "agent-a", 3).await;
    leave_notes(&h, "agent-b", 1).await;

    let taken = h
        .app
        .inbox(InboxRequest {
            owner: query("agent-a"),
            mode: InboxMode::Take,
        })
        .await
        .unwrap();

    let paths: Vec<String> = taken
        .letters
        .iter()
        .map(|letter| match &letter.about.1 {
            WatchEvent::WorktreeRemoved { path, .. } => path.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        paths,
        [
            "/abs/path/trees/n0",
            "/abs/path/trees/n1",
            "/abs/path/trees/n2"
        ]
    );
    assert!(
        taken
            .letters
            .iter()
            .all(|letter| letter.read == Read::Unread)
    );
    assert!(peek(&h, "agent-a").await.is_empty(), "they were marked");
    assert_eq!(peek(&h, "agent-b").await.len(), 1, "another inbox is left");
    let again = h
        .app
        .inbox(InboxRequest {
            owner: query("agent-a"),
            mode: InboxMode::Take,
        })
        .await
        .unwrap();
    assert!(again.letters.is_empty());
}

#[tokio::test]
async fn peek_marks_nothing_and_all_lists_what_was_read_too_up_to_the_newest_fifty() {
    let h = harness(None);
    leave_notes(&h, "agent-a", 60).await;

    assert_eq!(peek(&h, "agent-a").await.len(), 60);
    assert_eq!(peek(&h, "agent-a").await.len(), 60, "still unread");
    let all = h
        .app
        .inbox(InboxRequest {
            owner: query("agent-a"),
            mode: InboxMode::All,
        })
        .await
        .unwrap();
    assert_eq!(all.letters.len(), 50);
    let ids: Vec<i64> = all.letters.iter().map(|letter| letter.id.get()).collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "oldest first");
    assert_eq!(ids[0], 11, "the newest fifty of sixty");
    assert_eq!(peek(&h, "agent-a").await.len(), 60, "--all marks nothing");

    h.app
        .inbox(InboxRequest {
            owner: query("agent-a"),
            mode: InboxMode::Take,
        })
        .await
        .unwrap();
    let all = h
        .app
        .inbox(InboxRequest {
            owner: query("agent-a"),
            mode: InboxMode::All,
        })
        .await
        .unwrap();
    assert_eq!(all.letters.len(), 50, "read notes are listed with --all");
    assert!(
        all.letters
            .iter()
            .all(|letter| matches!(letter.read, Read::ReadAt(_)))
    );
}

#[tokio::test]
async fn two_commands_at_once_read_a_note_only_once_between_them() {
    let h = harness(None);
    leave_notes(&h, "agent-a", 1).await;
    let take = || InboxRequest {
        owner: query("agent-a"),
        mode: InboxMode::Take,
    };

    let (first, second) = tokio::join!(h.app.inbox(take()), h.app.inbox(take()));

    let counts = [first.unwrap().letters.len(), second.unwrap().letters.len()];
    assert_eq!(counts.iter().sum::<usize>(), 1, "{counts:?}");
}

#[tokio::test]
async fn the_unread_count_counts_what_a_take_has_not_read_and_marks_nothing() {
    let h = harness(None);
    leave_notes(&h, "agent-a", 2).await;

    assert_eq!(h.app.unread(&query("agent-a")).await.unwrap(), 2);
    assert_eq!(h.app.unread(&query("agent-a")).await.unwrap(), 2);
    assert_eq!(h.app.unread(&query("agent-b")).await.unwrap(), 0);
    assert_eq!(
        h.app.unread(&query("run-4242")).await.unwrap(),
        0,
        "the name of a run that named nobody has no inbox"
    );
    h.app
        .inbox(InboxRequest {
            owner: query("agent-a"),
            mode: InboxMode::Take,
        })
        .await
        .unwrap();
    assert_eq!(h.app.unread(&query("agent-a")).await.unwrap(), 0);
}

#[tokio::test]
async fn a_count_that_cannot_be_read_is_an_error_and_not_none() {
    let h = harness(None);
    h.store.fail_read(1, Failure::Query);

    assert!(h.app.unread(&query("agent-a")).await.is_err());
}

// ── log, by the place of an event ──────────────────────────────────────────

#[tokio::test]
async fn log_reads_the_one_event_at_a_place_whenever_it_happened_and_says_whom_it_was_written_for()
{
    let h = harness(None);
    leave_notes(&h, "agent-a", 1).await;
    let seq = Seq::new(1);
    // Far outside the window that `log` looks back over.
    h.clock.advance(secs(100 * 24 * 60 * 60));

    let windowed = h
        .app
        .log(LogRequest {
            back: secs(24 * 60 * 60),
            limit: RecordLimit::default(),
            filter: LogFilter::default(),
        })
        .await
        .unwrap();
    assert!(windowed.lines.is_empty(), "{:?}", windowed.lines);

    let found = h.app.log_watch_event(seq).await.unwrap().unwrap();
    assert_eq!(found.seq, seq);
    assert!(matches!(found.event, WatchEvent::WorktreeRemoved { .. }));
    assert_eq!(found.to, BTreeSet::from([name("agent-a")]));
    assert!(h.app.log_watch_event(Seq::new(99)).await.unwrap().is_none());
}

#[tokio::test]
async fn the_events_log_lists_carry_their_place_and_addressees() {
    let h = harness(None);
    leave_notes(&h, "agent-a", 1).await;
    h.store
        .write(|tx| tx.append_watch_event(&removed("/abs/path/trees/other")))
        .await
        .unwrap();

    // The events were planted a few days before the clock's now.
    let report = h
        .app
        .log(LogRequest {
            back: secs(30 * 24 * 60 * 60),
            limit: RecordLimit::default(),
            filter: LogFilter::default(),
        })
        .await
        .unwrap();

    let lines: Vec<(i64, usize)> = report
        .lines
        .iter()
        .map(|line| match line {
            LogLine::Watch(line) => (line.seq.get(), line.to.len()),
            LogLine::Job(_) => panic!("no job event was recorded"),
        })
        .collect();
    assert_eq!(lines, [(1, 1), (2, 0)]);
}
