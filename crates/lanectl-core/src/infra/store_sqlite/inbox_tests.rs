//! The inbox and the push cursor in the file: the place an appended event is
//! given, the owners who used a workspace and when (the same time that
//! `workspace_uses` gives), the notes (read and unread, oldest first), the
//! cursor, how a failed push is stored, and that a write that fails keeps
//! neither the event nor the notes.

use std::collections::BTreeSet;

use super::test_fixtures::{at, job_id, lease_id, opened, raw};
use crate::app::ports::{Store, StoreError, Which};
use crate::domain::history::{LogFilter, RecordLimit};
use crate::domain::ids::{OwnerName, OwnerQuery, PushName, ResourceClass, WorkspaceKey};
use crate::domain::inbox::Read;
use crate::domain::job::{
    ChildExit, Job, JobEnd, JobSpec, Priority, SpawnFailure, TerminationSignal, Work,
};
use crate::domain::owner::{Evidence, Owner};
use crate::domain::restore::{self, JobRecord, JobStatus};
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::{PushFailure, Seq, WatchEvent};
use crate::domain::worktree::ProjectName;

const BUSY: Span = Span::from_secs(5);

fn owner(name: &str) -> OwnerName {
    OwnerName::restore(name).unwrap()
}

fn query(name: &str) -> OwnerQuery {
    OwnerQuery::new(name).unwrap()
}

fn removed(secs: i64, path: &str) -> WatchEvent {
    WatchEvent::WorktreeRemoved {
        at: at(secs),
        project: ProjectName::new("webapp").unwrap(),
        path: path.to_owned(),
        branch: None,
    }
}

fn record(n: u128, who: &str, workspace: &str, queued: i64, status: JobStatus) -> JobRecord {
    JobRecord {
        id: job_id(n),
        spec: JobSpec::new(
            Owner::new(owner(who), Evidence::HeartbeatOnly),
            Work::Manual {
                what: "work".into(),
            },
            WorkspaceKey::new(workspace).unwrap(),
            ResourceClass::new("build").unwrap(),
            Priority::default(),
        ),
        status,
        queued_at: at(queued),
        seen_at: None,
        started_at: None,
        ended_at: None,
        lease: None,
        end: None,
        cancel_reason: None,
        waiter_expiry: None,
        lease_expiry: None,
    }
}

/// A job that was queued at `queued`, started at once and ended at `ended`.
fn finished(n: u128, who: &str, workspace: &str, queued: i64, ended: i64) -> Job {
    let mut r = record(n, who, workspace, queued, JobStatus::Finished);
    r.started_at = Some(at(queued));
    r.ended_at = Some(at(ended));
    r.end = Some(JobEnd::Released { result: None });
    restore::job(r).unwrap()
}

/// A job that waits, and was last seen waiting at `seen`.
fn waiting(n: u128, who: &str, workspace: &str, queued: i64, seen: i64) -> Job {
    let mut r = record(n, who, workspace, queued, JobStatus::Queued);
    r.seen_at = Some(at(seen));
    restore::job(r).unwrap()
}

/// A job that runs, since `started`.
fn running(n: u128, who: &str, workspace: &str, queued: i64, started: i64) -> Job {
    let mut r = record(n, who, workspace, queued, JobStatus::Running);
    r.started_at = Some(at(started));
    r.lease = Some(lease_id(n));
    restore::job(r).unwrap()
}

async fn put_jobs(store: &super::test_fixtures::Opened, jobs: Vec<Job>) {
    store
        .handle
        .write(move |tx| jobs.iter().try_for_each(|job| tx.put_job(job)))
        .await
        .unwrap();
}

#[tokio::test]
async fn an_appended_event_is_given_its_place_and_can_be_read_by_it() {
    let store = opened(BUSY).await;
    let events = [removed(1, "/w/a"), removed(2, "/w/b"), removed(3, "/w/c")];
    let to_write = events.to_vec();

    let seqs: Vec<Seq> = store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .map(|event| tx.append_watch_event(event))
                .collect()
        })
        .await
        .unwrap();

    assert_eq!(seqs, [Seq::new(1), Seq::new(2), Seq::new(3)]);
    let second = store
        .handle
        .read(|tx| tx.watch_event(Seq::new(2)))
        .await
        .unwrap();
    assert_eq!(second, Some((Seq::new(2), events[1].clone())));
    let none = store
        .handle
        .read(|tx| tx.watch_event(Seq::new(9)))
        .await
        .unwrap();
    assert_eq!(none, None);
    let after = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::new(1), 5))
        .await
        .unwrap();
    assert_eq!(
        after,
        [
            (Seq::new(2), events[1].clone()),
            (Seq::new(3), events[2].clone())
        ]
    );
    let capped = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 2))
        .await
        .unwrap();
    assert_eq!(capped.len(), 2);
    let newest = store.handle.read(|tx| tx.newest_watch_seq()).await.unwrap();
    assert_eq!(newest, Seq::new(3));
    // The places `watch_events_since` gives are the same ones.
    let since = store
        .handle
        .read(|tx| tx.watch_events_since(at(0), &LogFilter::default(), RecordLimit::default()))
        .await
        .unwrap();
    let places: Vec<i64> = since.iter().map(|(seq, _)| seq.get()).collect();
    assert_eq!(places, [3, 2, 1]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn with_no_event_the_newest_place_is_zero() {
    let store = opened(BUSY).await;
    let newest = store.handle.read(|tx| tx.newest_watch_seq()).await.unwrap();
    assert_eq!(newest, Seq::ZERO);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_last_use_an_owner_has_is_the_time_workspace_uses_gives() {
    let store = opened(BUSY).await;
    put_jobs(
        &store,
        vec![
            finished(1, "agent-a", "/w/one", 10, 50),
            waiting(2, "agent-b", "/w/one", 20, 90),
            running(3, "agent-a", "/w/two", 30, 70),
            finished(4, "agent-c", "/w/other", 1, 2),
        ],
    )
    .await;

    let (used, uses) = store
        .handle
        .read(|tx| {
            let keys = [
                WorkspaceKey::new("/w/one").unwrap(),
                WorkspaceKey::new("/w/two").unwrap(),
            ];
            Ok((tx.owners_who_used(&keys)?, tx.workspace_uses()?))
        })
        .await
        .unwrap();

    let last: Vec<(String, Timestamp)> = used
        .iter()
        .map(|used| (used.owner.to_string(), used.last))
        .collect();
    assert_eq!(
        last,
        [
            ("agent-a".to_owned(), at(70)),
            ("agent-b".to_owned(), at(90))
        ],
        "in owner order, the newest time of any job in the keys"
    );
    // The newest of the owners' times in a workspace is what that workspace's
    // last use is.
    let of = |workspace: &str| {
        uses.iter()
            .find(|use_| use_.workspace.as_str() == workspace)
            .unwrap()
            .last_used
    };
    assert_eq!(of("/w/one"), at(90));
    assert_eq!(of("/w/two"), at(70));
    let one = store
        .handle
        .read(|tx| tx.owners_who_used(&[WorkspaceKey::new("/w/one").unwrap()]))
        .await
        .unwrap();
    assert_eq!(
        one.iter().map(|used| used.last).max(),
        Some(of("/w/one")),
        "one workspace's owners give that workspace's time"
    );
    let none = store
        .handle
        .read(|tx| tx.owners_who_used(&[]))
        .await
        .unwrap();
    assert!(none.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn notes_are_read_oldest_first_marked_once_and_counted() {
    let store = opened(BUSY).await;
    store
        .handle
        .write(|tx| {
            for index in 0..3 {
                let seq = tx.append_watch_event(&removed(index, &format!("/w/{index}")))?;
                let owners = BTreeSet::from([owner("agent-a"), owner("agent-b")]);
                tx.put_letters(seq, &owners, at(100 + index))?;
            }
            Ok(())
        })
        .await
        .unwrap();

    let unread = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Unread))
        .await
        .unwrap();
    assert_eq!(unread.len(), 3);
    assert!(unread.windows(2).all(|pair| pair[0].id < pair[1].id));
    assert!(unread.iter().all(|letter| letter.read == Read::Unread));
    assert!(unread.iter().all(|letter| letter.to == owner("agent-a")));
    assert_eq!(unread[0].about, (Seq::new(1), removed(0, "/w/0")));
    assert_eq!(unread[0].at, at(100));
    let count = store
        .handle
        .read(|tx| tx.unread(&query("agent-a")))
        .await
        .unwrap();
    assert_eq!(count, 3);

    let first_two: Vec<_> = unread[..2].iter().map(|letter| letter.id).collect();
    store
        .handle
        .write(move |tx| tx.mark_read(&first_two, at(200)))
        .await
        .unwrap();
    // Marking again keeps the time the note was first read at.
    let again: Vec<_> = unread[..1].iter().map(|letter| letter.id).collect();
    store
        .handle
        .write(move |tx| tx.mark_read(&again, at(300)))
        .await
        .unwrap();

    let left = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Unread))
        .await
        .unwrap();
    assert_eq!(left.len(), 1);
    let newest_two = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Newest(2)))
        .await
        .unwrap();
    assert_eq!(newest_two.len(), 2);
    assert_eq!(newest_two[0].read, Read::ReadAt(at(200)));
    assert_eq!(newest_two[1].read, Read::Unread);
    assert_eq!(
        store
            .handle
            .read(|tx| tx.unread(&query("agent-a")))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .handle
            .read(|tx| tx.unread(&query("agent-b")))
            .await
            .unwrap(),
        3,
        "another inbox is not touched"
    );
    assert_eq!(
        store
            .handle
            .read(|tx| tx.unread(&query("run-123")))
            .await
            .unwrap(),
        0
    );
    let to = store
        .handle
        .read(|tx| tx.addressees_of(&[Seq::new(1), Seq::new(9)]))
        .await
        .unwrap();
    assert_eq!(
        to.get(&Seq::new(1)),
        Some(&BTreeSet::from([owner("agent-a"), owner("agent-b")]))
    );
    assert!(!to.contains_key(&Seq::new(9)));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_note_holds_no_words_and_reads_the_event_back_whole() {
    let store = opened(BUSY).await;
    store
        .handle
        .write(|tx| {
            let seq = tx.append_watch_event(&removed(5, "/w/a b"))?;
            tx.put_letters(seq, &BTreeSet::from([owner("agent-a")]), at(6))
        })
        .await
        .unwrap();

    let columns: Vec<String> = raw(&store.db())
        .prepare("SELECT name FROM pragma_table_info('inbox') ORDER BY cid")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(columns, ["id", "owner", "event_seq", "at", "read_at"]);
    let letters = store
        .handle
        .read(|tx| tx.letters(&query("agent-a"), Which::Unread))
        .await
        .unwrap();
    assert_eq!(letters[0].about.1, removed(5, "/w/a b"));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_push_cursor_is_none_until_one_is_stored_and_then_the_last_stored() {
    let store = opened(BUSY).await;
    assert_eq!(
        store.handle.read(|tx| tx.push_cursor()).await.unwrap(),
        None
    );
    store
        .handle
        .write(|tx| tx.put_push_cursor(Seq::new(4)))
        .await
        .unwrap();
    store
        .handle
        .write(|tx| tx.put_push_cursor(Seq::new(9)))
        .await
        .unwrap();
    assert_eq!(
        store.handle.read(|tx| tx.push_cursor()).await.unwrap(),
        Some(Seq::new(9))
    );
    store
        .handle
        .write(|tx| tx.delete_push_cursor())
        .await
        .unwrap();
    assert_eq!(
        store.handle.read(|tx| tx.push_cursor()).await.unwrap(),
        None,
        "removed"
    );
    // Removing what is not there is no error.
    store
        .handle
        .write(|tx| tx.delete_push_cursor())
        .await
        .unwrap();
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failed_push_is_stored_and_read_back_whatever_its_reason() {
    let store = opened(BUSY).await;
    let signal = ChildExit::Signaled(TerminationSignal::new(15).unwrap());
    let reasons = [
        PushFailure::NotStarted(SpawnFailure::NotFound),
        PushFailure::NotStarted(SpawnFailure::NotExecutable),
        PushFailure::NotStarted(SpawnFailure::Other),
        PushFailure::Failed(ChildExit::Exited(3)),
        PushFailure::Failed(signal),
        PushFailure::TimedOut(ChildExit::Exited(0)),
        PushFailure::TimedOut(signal),
        PushFailure::EndUnknown,
    ];
    let events: Vec<WatchEvent> = reasons
        .iter()
        .zip(1..)
        .map(|(why, secs)| WatchEvent::PushFailed {
            at: at(secs),
            seq: Seq::new(secs),
            rule: PushName::new("tell-agents").unwrap(),
            why: *why,
        })
        .collect();
    let to_write = events.clone();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();

    let read = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 100))
        .await
        .unwrap();
    let read: Vec<WatchEvent> = read.into_iter().map(|(_, event)| event).collect();
    assert_eq!(read, events);
    let kinds: BTreeSet<String> = raw(&store.db())
        .prepare("SELECT DISTINCT kind FROM watch_events")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(kinds, BTreeSet::from(["push_failed".to_owned()]));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_write_that_fails_after_the_event_keeps_neither_the_event_nor_the_notes() {
    let store = opened(BUSY).await;

    let written = store
        .handle
        .write(|tx| {
            let seq = tx.append_watch_event(&removed(1, "/w/a"))?;
            let owners = BTreeSet::from([owner("agent-a")]);
            tx.put_letters(seq, &owners, at(2))?;
            // The same note twice is refused by the table: the write fails.
            tx.put_letters(seq, &owners, at(3))
        })
        .await;

    assert!(matches!(written, Err(StoreError::Query(_))), "{written:?}");
    let events = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 10))
        .await
        .unwrap();
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(
        store
            .handle
            .read(|tx| tx.unread(&query("agent-a")))
            .await
            .unwrap(),
        0
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_store_is_at_its_fifteenth_step_with_the_two_new_tables() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    let version: i64 = raw(&db)
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert!(
        version >= 15,
        "the fifteenth migration was not applied: {version}"
    );
    let tables: BTreeSet<String> = raw(&db)
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(tables.contains("inbox") && tables.contains("push_cursor"));
    // A store that has the step is opened again as it is.
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    assert_eq!(handle.read(|tx| tx.push_cursor()).await.unwrap(), None);
    driver.shutdown().await.unwrap();
}
