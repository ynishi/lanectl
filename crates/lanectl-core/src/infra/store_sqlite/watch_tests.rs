//! The daemon's two records in the store: watch events and the beat, and the
//! second migration that makes their tables.

use std::path::Path;

use super::codes::RowError;
use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::{Store, StoreError};
use crate::domain::ids::OwnerName;
use crate::domain::owner::{Evidence, ProcessIdentity};
use crate::domain::time::Span;
use crate::domain::watch::{DaemonBeat, WatchEvent};
use crate::domain::worktree::ProjectName;

const BUSY: Span = Span::from_secs(5);

fn daemon_name() -> OwnerName {
    OwnerName::new("lanectl-daemon").unwrap()
}

fn beat(pid: u32, started: i64) -> DaemonBeat {
    DaemonBeat::start(daemon_name(), ProcessIdentity::new(pid, at(1)), at(started))
}

/// The watch events in the file, in the order they were appended.
fn stored_watch_events(db: &Path) -> Vec<WatchEvent> {
    let conn = raw(db);
    let mut statement = conn
        .prepare("SELECT at, kind FROM watch_events ORDER BY seq")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .map(|row| {
            let (at, kind) = row.unwrap();
            watch_row::read::event_with_detail(at, &kind, None).unwrap()
        })
        .collect()
}

fn count(db: &Path, table: &str) -> i64 {
    raw(db)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn both_watch_events_read_back_as_written_in_order() {
    let store = opened(BUSY).await;
    let events = [
        WatchEvent::DaemonStarted { at: at(10) },
        WatchEvent::DaemonStopped { at: at(20) },
        WatchEvent::DaemonStarted { at: at(30) },
    ];
    let (first, rest) = events.split_at(1);
    for batch in [first.to_vec(), rest.to_vec()] {
        store
            .handle
            .write(move |tx| {
                batch
                    .iter()
                    .try_for_each(|e| tx.append_watch_event(e).map(drop))
            })
            .await
            .unwrap();
    }
    assert_eq!(stored_watch_events(&store.db()), events);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_kind_column_of_a_written_row_is_the_name_of_the_kind_of_the_event() {
    let store = opened(BUSY).await;
    let removed = WatchEvent::WorktreeRemoved {
        at: at(30),
        project: ProjectName::new("webapp").unwrap(),
        path: "/abs/path/trees/a".to_owned(),
        branch: None,
    };
    let events = [
        WatchEvent::DaemonStarted { at: at(10) },
        WatchEvent::DaemonStopped { at: at(20) },
        removed,
    ];
    let to_write = events.to_vec();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|e| tx.append_watch_event(e).map(drop))
        })
        .await
        .unwrap();
    let kinds: Vec<String> = raw(&store.db())
        .prepare("SELECT kind FROM watch_events ORDER BY seq")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let named: Vec<&str> = events.iter().map(|e| e.kind().name()).collect();
    assert_eq!(kinds, named);
    assert_eq!(
        kinds,
        ["daemon_started", "daemon_stopped", "worktree_removed"]
    );
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_row_of_a_kind_no_event_has_is_a_broken_row() {
    match watch_row::read::event_with_detail(1, "no_such_kind", None) {
        Err(RowError::Tag { column, value }) => {
            assert_eq!((column, value.as_str()), ("kind", "no_such_kind"));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn watch_events_cannot_be_updated_or_deleted() {
    let store = opened(BUSY).await;
    store
        .handle
        .write(|tx| tx.append_watch_event(&WatchEvent::DaemonStarted { at: at(1) }))
        .await
        .unwrap();
    let conn = raw(&store.db());
    assert!(conn.execute("UPDATE watch_events SET at = 0", []).is_err());
    assert!(conn.execute("DELETE FROM watch_events", []).is_err());
    assert_eq!(count(&store.db(), "watch_events"), 1);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_store_that_never_had_a_daemon_has_no_beat() {
    let store = opened(BUSY).await;
    let read = store.handle.read(|tx| tx.daemon_beat()).await.unwrap();
    assert_eq!(read, None);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_beat_reads_back_as_written_with_its_process_and_times() {
    let store = opened(BUSY).await;
    let written = beat(4242, 100).round(at(160));
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| tx.put_daemon_beat(&to_write))
        .await
        .unwrap();
    let read = store.handle.read(|tx| tx.daemon_beat()).await.unwrap();
    let read = read.unwrap();
    assert_eq!(read, written);
    assert_eq!(read.process(), Some(ProcessIdentity::new(4242, at(1))));
    assert_eq!(read.started_at(), at(100));
    assert_eq!(read.beat_at(), at(160));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn putting_a_beat_replaces_the_single_row() {
    let store = opened(BUSY).await;
    let (first, second) = (beat(1, 10), beat(2, 20));
    let expected = second.clone();
    for next in [first, second] {
        store
            .handle
            .write(move |tx| tx.put_daemon_beat(&next))
            .await
            .unwrap();
    }
    assert_eq!(count(&store.db(), "daemon_beat"), 1);
    let read = store.handle.read(|tx| tx.daemon_beat()).await.unwrap();
    assert_eq!(read, Some(expected));
    let second_row = raw(&store.db()).execute(
        "INSERT INTO daemon_beat (id, holder_name, holder_evidence, started_at, beat_at) \
         VALUES (2, 'x', '{}', 0, 0)",
        [],
    );
    assert!(second_row.is_err(), "a second row was accepted");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failed_write_keeps_neither_the_beat_nor_the_event() {
    let store = opened(BUSY).await;
    let result = store
        .handle
        .write(|tx| {
            tx.put_daemon_beat(&beat(1, 10))?;
            tx.append_watch_event(&WatchEvent::DaemonStarted { at: at(10) })?;
            Err::<(), _>(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(matches!(result, Err(StoreError::Query(_))));
    assert_eq!(count(&store.db(), "daemon_beat"), 0);
    assert_eq!(count(&store.db(), "watch_events"), 0);
    store.driver.shutdown().await.unwrap();
}

/// Changes that break the stored beat, and what each breaks.
const BROKEN_BEATS: [(&str, &str); 4] = [
    ("holder_name = 'not a name'", "an invalid name"),
    ("holder_evidence = 'not json'", "a broken document"),
    (
        "holder_evidence = '{\"kind\":\"processes\",\"processes\":[]}'",
        "an empty process list",
    ),
    (
        "holder_evidence = '{\"kind\":\"heartbeat_only\"}'",
        "a holder with no process",
    ),
];

#[tokio::test]
async fn a_beat_row_that_does_not_map_is_corrupt() {
    for (set, what) in BROKEN_BEATS {
        let store = opened(BUSY).await;
        store
            .handle
            .write(|tx| tx.put_daemon_beat(&beat(1, 10)))
            .await
            .unwrap();
        raw(&store.db())
            .execute(&format!("UPDATE daemon_beat SET {set}"), [])
            .unwrap();
        let read = store.handle.read(|tx| tx.daemon_beat()).await;
        assert!(
            matches!(read, Err(StoreError::Corrupt(_))),
            "{what}: {read:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn the_evidence_of_the_holder_is_the_one_of_a_lease_holder() {
    let store = opened(BUSY).await;
    store
        .handle
        .write(|tx| tx.put_daemon_beat(&beat(4242, 10)))
        .await
        .unwrap();
    let document: String = raw(&store.db())
        .query_row("SELECT holder_evidence FROM daemon_beat", [], |row| {
            row.get(0)
        })
        .unwrap();
    let read = store.handle.read(|tx| tx.daemon_beat()).await.unwrap();
    let read = read.unwrap();
    let Evidence::Processes { first, rest } = read.holder().evidence() else {
        panic!("a beat names a process");
    };
    assert!(rest.is_empty());
    assert_eq!(*first, ProcessIdentity::new(4242, at(1)));
    assert!(document.contains("\"kind\":\"processes\""), "{document}");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_database_that_has_only_the_first_migration_is_brought_up_to_date() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    {
        let conn = raw(&db);
        conn.execute_batch(include_str!("migrations/0001_initial.sql"))
            .unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO events (job_id, at, kind, detail) VALUES ('a', 5, 'job_queued', NULL)",
            [],
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let before = handle.read(|tx| tx.daemon_beat()).await.unwrap();
    assert_eq!(before, None);
    handle
        .write(|tx| {
            tx.put_daemon_beat(&beat(9, 50))?;
            tx.append_watch_event(&WatchEvent::DaemonStarted { at: at(50) })
        })
        .await
        .unwrap();
    assert_eq!(count(&db, "events"), 1, "a row of the first step was lost");
    assert_eq!(count(&db, "watch_events"), 1);
    assert_eq!(count(&db, "daemon_beat"), 1);
    driver.shutdown().await.unwrap();
}
