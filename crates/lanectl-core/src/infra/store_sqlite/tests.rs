//! The store's record: schema, round trips, events, rollback, corrupt rows.

use super::test_fixtures::{
    every_event, every_job, every_lease, job_id, lease_key, opened, queued_then_cancelled, raw,
    stored_events,
};
use crate::app::ports::{Store, StoreError};
use crate::domain::job::{Job, JobState};
use crate::domain::lease::Lease;
use crate::domain::time::Span;

const BUSY: Span = Span::from_secs(5);

#[tokio::test]
async fn migration_makes_the_tables_of_the_first_step_and_reopening_keeps_them() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();
    let (_handle, driver) = super::open(&db, BUSY).await.unwrap();
    let mut tables: Vec<String> = raw(&db)
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    tables.sort();
    for first in ["events", "jobs", "leases"] {
        assert!(tables.iter().any(|table| table == first), "{tables:?}");
    }
    let mode: String = raw(&db)
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn every_job_state_and_variant_reads_back_as_written() {
    let store = opened(BUSY).await;
    let jobs = every_job();
    let to_write = jobs.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|job| tx.put_job(job)))
        .await
        .unwrap();
    let ids: Vec<_> = jobs.iter().map(Job::id).collect();
    let (read, live) = store
        .handle
        .read(move |tx| {
            let read = ids
                .iter()
                .map(|id| tx.job(*id))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((read, tx.live_jobs()?))
        })
        .await
        .unwrap();
    let read: Vec<Job> = read.into_iter().map(Option::unwrap).collect();
    assert_eq!(read, jobs);
    let expected_live: Vec<Job> = jobs
        .into_iter()
        .filter(|job| {
            matches!(
                job.state(),
                JobState::Queued { .. } | JobState::Running { .. }
            )
        })
        .collect();
    assert_eq!(live.len(), 2);
    assert!(live.iter().all(|job| expected_live.contains(job)));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn every_lease_state_reads_back_as_written_and_only_active_ones_are_live() {
    let store = opened(BUSY).await;
    let leases = every_lease();
    let to_write = leases.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|lease| tx.put_lease(lease)))
        .await
        .unwrap();
    let ids: Vec<_> = leases.iter().map(lease_key).collect();
    let (read, active) = store
        .handle
        .read(move |tx| {
            let read = ids
                .iter()
                .map(|id| tx.lease(*id))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((read, tx.active_leases()?))
        })
        .await
        .unwrap();
    let read: Vec<Lease> = read.into_iter().map(Option::unwrap).collect();
    assert_eq!(read, leases);
    let expected_active: Vec<Lease> = leases
        .into_iter()
        .filter(|lease| matches!(lease, Lease::Active(_)))
        .collect();
    assert_eq!(active, expected_active);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_replaced_job_keeps_one_row_with_the_new_state() {
    let store = opened(BUSY).await;
    let (queued, cancelled) = queued_then_cancelled();
    let id = queued.id();
    let expected = cancelled.clone();
    store
        .handle
        .write(move |tx| tx.put_job(&queued))
        .await
        .unwrap();
    store
        .handle
        .write(move |tx| tx.put_job(&cancelled))
        .await
        .unwrap();
    let count: i64 = raw(&store.db())
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
    let read = store.handle.read(move |tx| tx.job(id)).await.unwrap();
    assert_eq!(read, Some(expected));
    let live = store.handle.read(|tx| tx.live_jobs()).await.unwrap();
    assert!(live.is_empty());
    let missing = store.handle.read(|tx| tx.job(job_id(999))).await.unwrap();
    assert_eq!(missing, None);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn events_are_appended_in_order_and_cannot_be_changed() {
    let store = opened(BUSY).await;
    let events = every_event();
    let (first, rest) = events.split_at(3);
    for batch in [first.to_vec(), rest.to_vec()] {
        store
            .handle
            .write(move |tx| batch.iter().try_for_each(|event| tx.append_event(event)))
            .await
            .unwrap();
    }
    assert_eq!(stored_events(&store.db()), events);
    let conn = raw(&store.db());
    assert!(conn.execute("UPDATE events SET at = 0", []).is_err());
    assert!(conn.execute("DELETE FROM events", []).is_err());
    assert_eq!(stored_events(&store.db()).len(), events.len());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_write_whose_closure_fails_keeps_neither_state_nor_events() {
    let store = opened(BUSY).await;
    let job = every_job().remove(0);
    let id = job.id();
    let event = every_event().remove(0);
    let result = store
        .handle
        .write(move |tx| {
            tx.put_job(&job)?;
            tx.append_event(&event)?;
            Err::<(), _>(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(matches!(result, Err(StoreError::Query(_))));
    let after = store.handle.read(move |tx| tx.job(id)).await.unwrap();
    assert_eq!(after, None);
    assert!(stored_events(&store.db()).is_empty());
    store.driver.shutdown().await.unwrap();
}

/// Changes that break a stored job: the change, what it breaks, whether the
/// read by id still finds the row, and whether the read of live jobs sees it.
const BROKEN_JOBS: [(&str, &str, bool, bool); 6] = [
    ("status = 'flying'", "an unknown state", true, false),
    ("started_at = 5", "a field queued does not own", true, true),
    (
        "owner_evidence = '{\"kind\":\"processes\",\"processes\":[]}'",
        "an empty process list",
        true,
        true,
    ),
    ("work = 'not json'", "a broken document", true, true),
    ("id = 'not-a-uuid'", "a broken id", false, true),
    ("priority = 1000", "a priority out of range", true, true),
];

#[tokio::test]
async fn a_row_that_does_not_map_is_corrupt() {
    for (set, what, found_by_id, live_sees_it) in BROKEN_JOBS {
        let store = opened(BUSY).await;
        let job = every_job().remove(0);
        let id = job.id();
        store
            .handle
            .write(move |tx| tx.put_job(&job))
            .await
            .unwrap();
        raw(&store.db())
            .execute(&format!("UPDATE jobs SET {set}"), [])
            .unwrap();
        let by_id = store.handle.read(move |tx| tx.job(id)).await;
        let live = store.handle.read(|tx| tx.live_jobs()).await;
        if found_by_id {
            assert!(
                matches!(by_id, Err(StoreError::Corrupt(_))),
                "{what}: {by_id:?}"
            );
        } else {
            assert!(matches!(by_id, Ok(None)), "{what}: {by_id:?}");
        }
        if live_sees_it {
            assert!(
                matches!(live, Err(StoreError::Corrupt(_))),
                "{what}: {live:?}"
            );
        } else {
            assert!(
                matches!(live, Ok(ref jobs) if jobs.is_empty()),
                "{what}: {live:?}"
            );
        }
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_lease_row_that_does_not_map_is_corrupt() {
    let store = opened(BUSY).await;
    let lease = every_lease().remove(0);
    store
        .handle
        .write(move |tx| tx.put_lease(&lease))
        .await
        .unwrap();
    raw(&store.db())
        .execute("UPDATE leases SET heartbeat_at = NULL", [])
        .unwrap();
    let active = store.handle.read(|tx| tx.active_leases()).await;
    assert!(matches!(active, Err(StoreError::Corrupt(_))), "{active:?}");
    store.driver.shutdown().await.unwrap();
}
