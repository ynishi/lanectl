//! What a cleaning keeps in the store: the holds, the record of what it did,
//! when a workspace was last used, and the fifth migration that makes the
//! table of holds.

use std::collections::BTreeMap;

use super::test_fixtures::{at, every_job, opened, raw};
use super::watch_row;
use crate::app::ports::{Store, StoreError};
use crate::domain::cleanup::{
    ArtifactDir, KeepReason, Kept, PlaceDir, Removed, SkipReason, WorkspaceGroup, WorkspaceUse,
};
use crate::domain::health::{Bytes, GaugeKind, ReactionOwner};
use crate::domain::ids::{OwnerName, RecipeName, WorkspaceKey};
use crate::domain::owner::{Evidence, ProcessIdentity};
use crate::domain::queue::{Cleaning, HoldDecision, InUse, Queue};
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

/// A hold taken through the queue, as a cleaning takes it.
fn cleaning(target: &str, others: &[&str], pid: u32, began: i64, until: i64) -> Cleaning {
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let group = WorkspaceGroup::new(key(target), others.iter().map(|other| key(other)));
    let decision = queue.hold_for_cleaning(
        group,
        OwnerName::new("lanectl-clean").unwrap(),
        ProcessIdentity::new(pid, at(1)),
        at(began),
        at(until),
    );
    match decision {
        HoldDecision::Held(cleaning) => cleaning,
        HoldDecision::InUse(why) => panic!("not held: {why:?}"),
    }
}

fn count(db: &std::path::Path, table: &str) -> i64 {
    raw(db)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn a_store_that_never_held_a_workspace_has_no_holds() {
    let store = opened(BUSY).await;
    let held = store.handle.read(|tx| tx.cleanings()).await.unwrap();
    assert!(held.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn holds_read_back_as_written_in_order_of_their_target() {
    let store = opened(BUSY).await;
    let (b, a) = (
        cleaning("/w/b", &[], 11, 10, 100),
        cleaning("/w/a", &["/w/a/inner", "/w"], 12, 20, 200),
    );
    let written = [b.clone(), a.clone()];
    store
        .handle
        .write(move |tx| written.iter().try_for_each(|c| tx.put_cleaning(c)))
        .await
        .unwrap();
    let read = store.handle.read(|tx| tx.cleanings()).await.unwrap();
    assert_eq!(read, vec![a.clone(), b]);
    let group = read.first().unwrap().group();
    assert_eq!(group.target(), &key("/w/a"));
    assert_eq!(group.overlapping(), [key("/w"), key("/w/a/inner")]);
    assert_eq!(read.first().unwrap().holder(), a.holder());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn putting_a_hold_of_a_target_replaces_the_one_that_was_there() {
    let store = opened(BUSY).await;
    let (first, second) = (
        cleaning("/w/a", &[], 11, 10, 100),
        cleaning("/w/a", &["/w/a/inner"], 12, 50, 150),
    );
    let (one, two) = (first.clone(), second.clone());
    store
        .handle
        .write(move |tx| tx.put_cleaning(&one))
        .await
        .unwrap();
    store
        .handle
        .write(move |tx| tx.put_cleaning(&two))
        .await
        .unwrap();
    let read = store.handle.read(|tx| tx.cleanings()).await.unwrap();
    assert_eq!(read, vec![second]);
    assert_eq!(count(&store.db(), "cleanings"), 1);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn deleting_a_hold_removes_only_that_target_and_a_missing_one_is_no_error() {
    let store = opened(BUSY).await;
    let (a, b) = (
        cleaning("/w/a", &[], 11, 10, 100),
        cleaning("/w/b", &[], 12, 10, 100),
    );
    let keep = b.clone();
    store
        .handle
        .write(move |tx| {
            tx.put_cleaning(&a)?;
            tx.put_cleaning(&b)?;
            tx.delete_cleaning(&key("/w/a"))?;
            tx.delete_cleaning(&key("/w/never-held"))
        })
        .await
        .unwrap();
    let read = store.handle.read(|tx| tx.cleanings()).await.unwrap();
    assert_eq!(read, vec![keep]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_hold_written_by_one_connection_is_read_by_another_with_its_times_and_holder() {
    let store = opened(BUSY).await;
    let written = cleaning("/w/a", &["/w/a/inner"], 4242, 10, 1810);
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| tx.put_cleaning(&to_write))
        .await
        .unwrap();
    let (other, driver) = super::test_fixtures::another(&store.db(), BUSY).await;
    let read = other.read(|tx| tx.cleanings()).await.unwrap();
    let hold = read.first().unwrap();
    assert_eq!(hold, &written);
    assert_eq!((hold.began_at(), hold.until()), (at(10), at(1810)));
    assert_eq!(
        hold.holder().evidence(),
        &Evidence::process(ProcessIdentity::new(4242, at(1)))
    );
    driver.shutdown().await.unwrap();
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_whose_holder_names_no_process_is_corrupt_and_not_skipped() {
    let store = opened(BUSY).await;
    raw(&store.db())
        .execute(
            "INSERT INTO cleanings (target, workspaces, holder_name, holder_evidence, began_at, until) \
             VALUES ('/w/a', '[\"/w/a\"]', 'lanectl-clean', '{\"kind\":\"heartbeat_only\"}', 1, 2)",
            [],
        )
        .unwrap();
    let read = store.handle.read(|tx| tx.cleanings()).await;
    assert!(matches!(read, Err(StoreError::Corrupt(_))), "{read:?}");
    raw(&store.db())
        .execute("UPDATE cleanings SET workspaces = 'not json'", [])
        .unwrap();
    let read = store.handle.read(|tx| tx.cleanings()).await;
    assert!(matches!(read, Err(StoreError::Corrupt(_))), "{read:?}");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_hold_is_kept_by_a_write_that_fails_only_if_the_write_commits() {
    let store = opened(BUSY).await;
    let hold = cleaning("/w/a", &[], 11, 10, 100);
    let failed: Result<(), StoreError> = store
        .handle
        .write(move |tx| {
            tx.put_cleaning(&hold)?;
            Err(StoreError::Closed)
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(count(&store.db(), "cleanings"), 0);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_last_use_of_each_workspace_is_the_newest_time_any_of_its_jobs_records() {
    let store = opened(BUSY).await;
    let jobs = every_job();
    let to_write = jobs.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|job| tx.put_job(job)))
        .await
        .unwrap();
    let mut newest: BTreeMap<WorkspaceKey, Timestamp> = BTreeMap::new();
    for job in &jobs {
        let seen = newest
            .entry(job.workspace().clone())
            .or_insert(job.last_activity());
        *seen = (*seen).max(job.last_activity());
    }
    let expected: Vec<WorkspaceUse> = newest
        .into_iter()
        .map(|(workspace, last_used)| WorkspaceUse {
            workspace,
            last_used,
        })
        .collect();
    let read = store.handle.read(|tx| tx.workspace_uses()).await.unwrap();
    assert_eq!(read, expected);
    assert_eq!(read.len(), 2);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn each_job_alone_gives_the_time_its_state_says_whatever_the_state() {
    let store = opened(BUSY).await;
    for (n, job) in every_job().into_iter().enumerate() {
        // Only this job is in the table.
        raw(&store.db()).execute("DELETE FROM jobs", []).unwrap();
        let (workspace, expected) = (job.workspace().clone(), job.last_activity());
        store
            .handle
            .write(move |tx| tx.put_job(&job))
            .await
            .unwrap();
        let read = store.handle.read(|tx| tx.workspace_uses()).await.unwrap();
        assert_eq!(
            read,
            vec![WorkspaceUse {
                workspace,
                last_used: expected
            }],
            "job number {n}"
        );
    }
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_store_with_no_jobs_has_no_workspace_in_use() {
    let store = opened(BUSY).await;
    let read = store.handle.read(|tx| tx.workspace_uses()).await.unwrap();
    assert!(read.is_empty());
    store.driver.shutdown().await.unwrap();
}

fn cleanup_events() -> Vec<WatchEvent> {
    let removed_at = |place: &str, dir: &str, bytes: u64| Removed {
        recipe: RecipeName::new("cargo").unwrap(),
        place: PlaceDir::new(place).unwrap(),
        dir: ArtifactDir::new(dir).unwrap(),
        bytes: Bytes::new(bytes),
    };
    let removed = |dir: &str, bytes: u64| removed_at("", dir, bytes);
    let directory = |dir: &str| ArtifactDir::new(dir).unwrap();
    let recipe = || RecipeName::new("gradle").unwrap();
    let workspace = || key("/w/a");
    vec![
        WatchEvent::ArtifactsPurged {
            at: at(1),
            workspace: workspace(),
            removed: vec![
                removed("target", 1_000_000),
                removed("build", 7),
                removed_at("crates/a", "target", 9),
            ],
            dry_run: false,
        },
        WatchEvent::ArtifactsPurged {
            at: at(2),
            workspace: workspace(),
            removed: vec![removed("target", 0)],
            dry_run: true,
        },
        WatchEvent::ArtifactKept {
            at: at(3),
            workspace: workspace(),
            reason: Kept::Workspace(KeepReason::BusyUnknown),
        },
        WatchEvent::ArtifactKept {
            at: at(4),
            workspace: workspace(),
            reason: Kept::InUse(InUse::AlreadyHeld),
        },
        WatchEvent::ArtifactKept {
            at: at(5),
            workspace: workspace(),
            reason: Kept::OwnProcessUnreadable,
        },
        WatchEvent::ArtifactKept {
            at: at(6),
            workspace: workspace(),
            reason: Kept::Directory {
                recipe: recipe(),
                place: PlaceDir::root(),
                dir: directory(".gradle"),
                why: SkipReason::Redirected,
            },
        },
        WatchEvent::ArtifactKept {
            at: at(7),
            workspace: workspace(),
            reason: Kept::Failed {
                recipe: recipe(),
                place: PlaceDir::new("services/api").unwrap(),
                dir: directory("build"),
            },
        },
        WatchEvent::ArtifactKept {
            at: at(9),
            workspace: workspace(),
            reason: Kept::Workspace(KeepReason::ActivityUnknown),
        },
        WatchEvent::ReactionAbandoned {
            at: at(8),
            owner: ReactionOwner::Gauge(GaugeKind::DiskFree),
        },
    ]
}

#[tokio::test]
async fn the_events_of_a_cleaning_read_back_as_written() {
    let store = opened(BUSY).await;
    let events = cleanup_events();
    let to_write = events.clone();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|event| tx.append_watch_event(event))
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
    assert_eq!(read, events);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_hold_in_the_store_refuses_a_second_hold_of_an_overlapping_group_when_read_into_a_queue()
{
    let store = opened(BUSY).await;
    let held = cleaning("/w/a", &["/w/a/inner"], 11, 10, 100);
    let to_write = held.clone();
    store
        .handle
        .write(move |tx| tx.put_cleaning(&to_write))
        .await
        .unwrap();
    let read = store.handle.read(|tx| tx.cleanings()).await.unwrap();
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new())
        .unwrap()
        .with_cleanings(read);
    let decision = queue.hold_for_cleaning(
        WorkspaceGroup::new(key("/w/a/inner"), [key("/w/a")]),
        OwnerName::new("another").unwrap(),
        ProcessIdentity::new(9, at(1)),
        at(20),
        at(30),
    );
    assert_eq!(decision, HoldDecision::InUse(InUse::AlreadyHeld));
    store.driver.shutdown().await.unwrap();
}
