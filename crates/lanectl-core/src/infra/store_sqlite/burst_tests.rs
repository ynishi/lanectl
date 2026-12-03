//! What the store keeps of a slot granted above a lane's capacity: the detail
//! of its `lease_granted` event, the time of the last one, and the index of
//! the seventeenth migration that finds it, and which of some jobs were
//! granted one.

use std::collections::BTreeSet;

use super::codes::RowError;
use super::event_row::{self, BURST_DETAIL, LAST_BURST_GRANT};
use super::test_fixtures::{at, job_id, opened, raw};
use crate::app::ports::Store;
use crate::domain::event::{Event, EventKind};
use crate::domain::lane::Slot;
use crate::domain::time::Span;

const BUSY: Span = Span::from_secs(5);

fn granted(job: u128, secs: i64, slot: Slot) -> Event {
    Event::LeaseGranted {
        job: job_id(job),
        at: at(secs),
        slot,
    }
}

#[tokio::test]
async fn a_grant_reads_back_with_its_slot_and_one_within_the_capacity_keeps_a_null_detail() {
    let store = opened(BUSY).await;
    let written = vec![granted(1, 1, Slot::Capacity), granted(2, 2, Slot::Burst)];
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|event| tx.append_event(event)))
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT job_id, at, kind, detail FROM events ORDER BY seq")
        .unwrap();
    let rows: Vec<(String, i64, String, Option<String>)> = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let details: Vec<Option<&str>> = rows.iter().map(|row| row.3.as_deref()).collect();
    assert_eq!(details, [None, Some("burst")]);
    let read: Vec<Event> = rows
        .iter()
        .map(|(job, at, kind, detail)| {
            event_row::read::event(job, *at, kind, detail.as_deref()).unwrap()
        })
        .collect();
    assert_eq!(read, written);
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_grant_with_a_detail_that_is_no_slot_is_refused() {
    let job = job_id(1).as_uuid().to_string();
    for text in ["capacity", "other", ""] {
        let read = event_row::read::event(&job, 1, "lease_granted", Some(text));
        assert!(
            matches!(&read, Err(RowError::Tag { column: "detail", value }) if value == text),
            "{text}: {read:?}"
        );
    }
}

#[tokio::test]
async fn the_last_burst_grant_is_the_latest_grant_above_a_capacity_or_none() {
    let store = opened(BUSY).await;
    let none = store.handle.read(|tx| tx.last_burst_grant()).await.unwrap();
    assert_eq!(none, None);

    // Grants within the capacity, even later ones, do not count.
    let events = [
        granted(1, 9, Slot::Burst),
        granted(2, 5, Slot::Burst),
        granted(3, 20, Slot::Capacity),
        Event::JobQueued {
            job: job_id(4),
            at: at(30),
        },
    ];
    store
        .handle
        .write(move |tx| events.iter().try_for_each(|event| tx.append_event(event)))
        .await
        .unwrap();
    let last = store.handle.read(|tx| tx.last_burst_grant()).await.unwrap();
    assert_eq!(last, Some(at(9)));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_burst_grants_are_the_jobs_asked_for_whose_grant_was_above_a_capacity() {
    let store = opened(BUSY).await;
    let events = [
        granted(1, 1, Slot::Capacity),
        granted(2, 2, Slot::Burst),
        granted(3, 3, Slot::Burst),
        Event::JobQueued {
            job: job_id(4),
            at: at(4),
        },
    ];
    store
        .handle
        .write(move |tx| events.iter().try_for_each(|event| tx.append_event(event)))
        .await
        .unwrap();

    let asked = BTreeSet::from([job_id(1), job_id(2), job_id(4), job_id(5)]);
    let found = store
        .handle
        .read(move |tx| tx.burst_grants(&asked))
        .await
        .unwrap();
    // Job 3 was granted above the capacity, but it was not asked for.
    assert_eq!(found, BTreeSet::from([job_id(2)]));

    let none = store
        .handle
        .read(|tx| tx.burst_grants(&BTreeSet::new()))
        .await
        .unwrap();
    assert!(none.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[test]
fn the_query_of_the_burst_grants_names_the_texts_the_rows_are_written_with() {
    let sql = event_row::burst_grants_of("?1, ?2");
    assert!(sql.contains("job_id IN (?1, ?2)"), "{sql}");
    assert!(sql.contains(&format!("kind = '{}'", EventKind::LeaseGranted.name())));
    assert!(sql.contains(&format!("detail = '{BURST_DETAIL}'")));
}

#[test]
fn the_query_of_the_last_burst_grant_names_the_texts_the_rows_are_written_with() {
    assert_eq!(BURST_DETAIL, "burst");
    assert_eq!(EventKind::LeaseGranted.name(), "lease_granted");
    assert!(LAST_BURST_GRANT.contains(&format!("kind = '{}'", EventKind::LeaseGranted.name())));
    assert!(LAST_BURST_GRANT.contains(&format!("detail = '{BURST_DETAIL}'")));
}

#[tokio::test]
async fn the_seventeenth_migration_adds_an_index_the_query_of_the_last_burst_uses() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();
    let conn = raw(&db);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert!(
        version >= 17,
        "the seventeenth migration was not applied: {version}"
    );
    let mut statement = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {LAST_BURST_GRANT}"))
        .unwrap();
    let plan: Vec<String> = statement
        .query_map([], |row| row.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        plan.iter().any(|step| step.contains("events_burst_grants")),
        "{plan:?}"
    );
}
