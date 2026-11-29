//! What the health check keeps in the store: one record per watched resource,
//! the events it appends, and the fourth migration that makes the table.

use std::collections::BTreeSet;
use std::path::Path;

use super::test_fixtures::{at, opened, raw};
use super::{gauge_row, watch_row};
use crate::app::ports::{Store, StoreError};
use crate::domain::health::{
    Bytes, GaugeKind, GaugeRecord, GaugeState, ProbeState, ReactionOwner, Reading, SkipReason,
    Subject, VolumeName,
};
use crate::domain::job::{ChildExit, CommandLine, RunOutcome, SpawnFailure, TerminationSignal};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn count(db: &Path, table: &str) -> i64 {
    raw(db)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

/// What a record of `kind` is judged for: the disk by a path, the others by
/// nothing.
fn subject(kind: GaugeKind) -> Subject {
    match kind {
        GaugeKind::DiskFree => Subject::Disk {
            path: "/data".into(),
        },
        GaugeKind::MemoryAvailable => Subject::Memory,
        GaugeKind::SwapUsed => Subject::Swap,
    }
}

/// A record that was read, last at 90 s.
fn record(kind: GaugeKind, gauge: GaugeState, probe: ProbeState) -> GaugeRecord {
    GaugeRecord {
        subject: subject(kind),
        gauge,
        probe,
        read_at: Some(at(90)),
    }
}

/// A record in every state and probe state, one for each kind but with the
/// states cycling, so that every combination of kind and state is stored at
/// least once across the three kinds of a run.
fn every_state() -> Vec<GaugeState> {
    vec![
        GaugeState::Normal,
        GaugeState::Pending { since: at(10) },
        GaugeState::Alerting {
            since: at(10),
            notified_at: at(70),
        },
    ]
}

fn every_probe_state() -> Vec<ProbeState> {
    vec![
        ProbeState::Readable,
        ProbeState::Failing { since: at(20) },
        ProbeState::FailingReported { since: at(20) },
    ]
}

async fn put(store: &super::test_fixtures::Opened, records: Vec<GaugeRecord>) {
    store
        .handle
        .write(move |tx| records.iter().try_for_each(|r| tx.put_gauge_state(r)))
        .await
        .unwrap();
}

async fn stored(store: &super::test_fixtures::Opened) -> Vec<GaugeRecord> {
    store.handle.read(|tx| tx.gauge_states()).await.unwrap()
}

#[tokio::test]
async fn a_store_that_never_watched_anything_has_no_records() {
    let store = opened(BUSY).await;
    assert!(stored(&store).await.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_record_in_every_gauge_state_and_probe_state_reads_back_as_written() {
    for gauge in every_state() {
        for probe in every_probe_state() {
            let store = opened(BUSY).await;
            let written = record(GaugeKind::MemoryAvailable, gauge, probe);
            put(&store, vec![written.clone()]).await;
            assert_eq!(stored(&store).await, vec![written], "{gauge:?} {probe:?}");
            store.driver.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn the_subject_and_the_time_of_the_last_read_come_back_as_written() {
    let store = opened(BUSY).await;
    let never_read = GaugeRecord::new(subject(GaugeKind::DiskFree));
    let read = record(
        GaugeKind::SwapUsed,
        GaugeState::Normal,
        ProbeState::Readable,
    );
    let memory = GaugeRecord {
        read_at: None,
        ..GaugeRecord::new(Subject::Memory)
    };
    put(
        &store,
        vec![never_read.clone(), memory.clone(), read.clone()],
    )
    .await;
    assert_eq!(stored(&store).await, vec![never_read, memory, read]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn deleting_a_record_removes_that_resource_only_and_a_missing_one_is_no_error() {
    let store = opened(BUSY).await;
    let normal = |kind| record(kind, GaugeState::Normal, ProbeState::Readable);
    put(
        &store,
        vec![normal(GaugeKind::DiskFree), normal(GaugeKind::SwapUsed)],
    )
    .await;
    store
        .handle
        .write(|tx| {
            tx.delete_gauge_state(GaugeKind::DiskFree)?;
            tx.delete_gauge_state(GaugeKind::MemoryAvailable)
        })
        .await
        .unwrap();
    let kinds: Vec<GaugeKind> = stored(&store).await.iter().map(GaugeRecord::kind).collect();
    assert_eq!(kinds, [GaugeKind::SwapUsed]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn storing_a_record_again_replaces_the_row_of_that_resource() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![record(
            GaugeKind::DiskFree,
            GaugeState::Pending { since: at(10) },
            ProbeState::Readable,
        )],
    )
    .await;
    let later = record(
        GaugeKind::DiskFree,
        GaugeState::Alerting {
            since: at(10),
            notified_at: at(70),
        },
        ProbeState::Failing { since: at(80) },
    );
    put(&store, vec![later.clone()]).await;
    assert_eq!(stored(&store).await, vec![later]);
    assert_eq!(count(&store.db(), "gauge_states"), 1);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_records_come_back_in_the_order_of_the_kinds_whatever_the_order_written() {
    let store = opened(BUSY).await;
    let normal = |kind| record(kind, GaugeState::Normal, ProbeState::Readable);
    put(
        &store,
        vec![
            normal(GaugeKind::SwapUsed),
            normal(GaugeKind::DiskFree),
            normal(GaugeKind::MemoryAvailable),
        ],
    )
    .await;
    let kinds: Vec<GaugeKind> = stored(&store).await.iter().map(GaugeRecord::kind).collect();
    assert_eq!(kinds, GaugeKind::ALL);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn every_tag_the_row_writer_produces_is_accepted_by_the_table_and_no_other_is() {
    let store = opened(BUSY).await;
    let mut every = Vec::new();
    for (kind, (gauge, probe)) in GaugeKind::ALL
        .into_iter()
        .zip(every_state().into_iter().zip(every_probe_state()))
    {
        every.push(record(kind, gauge, probe));
    }
    put(&store, every).await;

    let conn = raw(&store.db());
    let column = |name: &str| -> BTreeSet<String> {
        let mut statement = conn
            .prepare(&format!("SELECT DISTINCT {name} FROM gauge_states"))
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let as_set = |tags: Vec<&'static str>| -> BTreeSet<String> {
        tags.into_iter().map(str::to_owned).collect()
    };
    let (kinds, states, probes) = gauge_row::written_tags();
    assert_eq!(column("kind"), as_set(kinds));
    assert_eq!(column("state"), as_set(states));
    assert_eq!(column("probe"), as_set(probes));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_table_itself_refuses_a_kind_a_state_or_a_probe_state_nothing_has() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![record(
            GaugeKind::DiskFree,
            GaugeState::Normal,
            ProbeState::Readable,
        )],
    )
    .await;
    let conn = raw(&store.db());
    assert!(
        conn.execute("UPDATE gauge_states SET kind = 'cpu'", [])
            .is_err()
    );
    assert!(
        conn.execute("UPDATE gauge_states SET state = 'dead'", [])
            .is_err()
    );
    assert!(
        conn.execute("UPDATE gauge_states SET probe = 'gone'", [])
            .is_err()
    );
    store.driver.shutdown().await.unwrap();
}

/// Changes that break a stored record, and what each breaks.
const BROKEN: [(&str, &str); 9] = [
    ("state = 'normal', since = 5", "a normal state with a time"),
    (
        "state = 'pending', since = NULL",
        "a pending state with no time",
    ),
    (
        "state = 'alerting', notified_at = NULL",
        "an alerting state with no alert time",
    ),
    (
        "state = 'pending', since = 5, notified_at = 6",
        "a pending state with an alert time",
    ),
    (
        "probe = 'failing', probe_since = NULL",
        "a failing probe with no time",
    ),
    (
        "probe = 'readable', probe_since = 5",
        "a readable probe with a time",
    ),
    (
        "read_at = NULL",
        "an alerting state of a resource that was never read",
    ),
    (
        "subject = '/data'",
        "a subject on a resource that has none (the swap)",
    ),
    (
        "kind = 'disk', subject = NULL",
        "a disk with no subject to say which path it was judged for",
    ),
];

#[tokio::test]
async fn a_row_that_does_not_map_is_corrupt() {
    for (set, what) in BROKEN {
        let store = opened(BUSY).await;
        put(
            &store,
            vec![record(
                GaugeKind::SwapUsed,
                GaugeState::Alerting {
                    since: at(1),
                    notified_at: at(2),
                },
                ProbeState::Readable,
            )],
        )
        .await;
        raw(&store.db())
            .execute(&format!("UPDATE gauge_states SET {set}"), [])
            .unwrap();
        let read = store.handle.read(|tx| tx.gauge_states()).await;
        assert!(
            matches!(read, Err(StoreError::Corrupt(_))),
            "{what}: {read:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_failed_write_keeps_neither_the_record_nor_the_event() {
    let store = opened(BUSY).await;
    let result = store
        .handle
        .write(|tx| {
            tx.put_gauge_state(&record(
                GaugeKind::DiskFree,
                GaugeState::Pending { since: at(1) },
                ProbeState::Readable,
            ))?;
            tx.append_watch_event(&WatchEvent::ProbeBack {
                at: at(1),
                kind: GaugeKind::DiskFree,
            })?;
            Err::<(), _>(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(matches!(result, Err(StoreError::Query(_))));
    assert_eq!(count(&store.db(), "gauge_states"), 0);
    assert_eq!(count(&store.db(), "watch_events"), 0);
    store.driver.shutdown().await.unwrap();
}

fn volume(name: &str) -> VolumeName {
    VolumeName::new(name).unwrap()
}

/// One event of every kind the health check appends, with every shape of
/// reading and of how a command ended.
fn health_events() -> Vec<WatchEvent> {
    let disk = Reading::DiskFree {
        volume: volume("/System/Volumes/Data"),
        free: Bytes::new(9 * 1024 * 1024 * 1024),
    };
    let memory = Reading::MemoryAvailable(Bytes::new(1_500_000_000));
    let swap = Reading::SwapUsed(Bytes::new(u64::MAX));
    let ran = |outcome| WatchEvent::ReactionRan {
        at: at(40),
        owner: ReactionOwner::Gauge(GaugeKind::DiskFree),
        command: CommandLine::new(
            "notify-send",
            vec!["disk is full".into(), "a b \"c\"".into()],
        ),
        outcome,
    };
    vec![
        WatchEvent::GaugeAlert {
            at: at(10),
            kind: GaugeKind::DiskFree,
            reading: disk.clone(),
            repeat: false,
        },
        WatchEvent::GaugeAlert {
            at: at(11),
            kind: GaugeKind::MemoryAvailable,
            reading: memory.clone(),
            repeat: true,
        },
        WatchEvent::GaugeRecovered {
            at: at(12),
            kind: GaugeKind::SwapUsed,
            reading: swap,
        },
        WatchEvent::GaugeRecovered {
            at: at(13),
            kind: GaugeKind::DiskFree,
            reading: disk,
        },
        WatchEvent::ProbeFailing {
            at: at(20),
            kind: GaugeKind::MemoryAvailable,
        },
        WatchEvent::ProbeBack {
            at: at(30),
            kind: GaugeKind::MemoryAvailable,
        },
        ran(RunOutcome::Completed(ChildExit::Exited(3))),
        ran(RunOutcome::Completed(ChildExit::Signaled(
            TerminationSignal::new(15).unwrap(),
        ))),
        ran(RunOutcome::NotStarted(SpawnFailure::NotFound)),
        ran(RunOutcome::NotStarted(SpawnFailure::NotExecutable)),
        ran(RunOutcome::NotStarted(SpawnFailure::Other)),
        WatchEvent::ReactionSkipped {
            at: at(50),
            owner: ReactionOwner::Gauge(GaugeKind::SwapUsed),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionSkipped {
            at: at(51),
            owner: ReactionOwner::Gauge(GaugeKind::SwapUsed),
            reason: SkipReason::ShuttingDown,
        },
    ]
}

#[tokio::test]
async fn the_events_of_the_health_check_read_back_as_written_in_order() {
    let store = opened(BUSY).await;
    let events = health_events();
    let to_write = events.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|e| tx.append_watch_event(e)))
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
async fn each_kind_of_health_event_is_stored_under_its_own_name() {
    let store = opened(BUSY).await;
    let events = health_events();
    store
        .handle
        .write(move |tx| events.iter().try_for_each(|e| tx.append_watch_event(e)))
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT DISTINCT kind FROM watch_events")
        .unwrap();
    let kinds: BTreeSet<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected: BTreeSet<String> = [
        "gauge_alert",
        "gauge_recovered",
        "probe_failing",
        "probe_back",
        "reaction_ran",
        "reaction_skipped",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(kinds, expected);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_database_with_the_first_three_migrations_gets_the_health_table_and_keeps_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    {
        let conn = raw(&db);
        conn.execute_batch(include_str!("migrations/0001_initial.sql"))
            .unwrap();
        conn.execute_batch(include_str!("migrations/0002_watch.sql"))
            .unwrap();
        conn.execute_batch(include_str!("migrations/0003_guard.sql"))
            .unwrap();
        conn.pragma_update(None, "user_version", 3).unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let before = handle.read(|tx| tx.gauge_states()).await.unwrap();
    assert!(before.is_empty());
    handle
        .write(|tx| {
            tx.put_gauge_state(&record(
                GaugeKind::DiskFree,
                GaugeState::Normal,
                ProbeState::Readable,
            ))
        })
        .await
        .unwrap();
    assert_eq!(
        count(&db, "watch_events"),
        1,
        "a row of an earlier step was lost"
    );
    assert_eq!(count(&db, "gauge_states"), 1);
    driver.shutdown().await.unwrap();
}
