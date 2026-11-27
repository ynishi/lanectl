//! The store under contention: two connections, a held lock, callers that
//! give up, a store that is shut down, and the capacity of a lane.

use std::time::{Duration, Instant};

use super::test_fixtures::{another, at, command_spec, every_job, job_id, lease_id, opened, raw};
use crate::app::ports::{Store, StoreError, StoreTx};
use crate::domain::ids::{LaneName, OwnerName, ResourceClass};
use crate::domain::job::{CancelReason, Job};
use crate::domain::lane::{Capacity, Lane, LaneKind};
use crate::domain::lease::{Lease, LeaseTerms};
use crate::domain::owner::{Evidence, Owner};
use crate::domain::queue::{GrantDecision, Queue};
use crate::domain::time::Span;

const BUSY: Span = Span::from_secs(5);
const HOLD: Duration = Duration::from_millis(100);

fn job(n: usize) -> Job {
    every_job().remove(n)
}

#[tokio::test]
async fn two_connections_writing_at_once_both_succeed_one_after_the_other() {
    let store = opened(BUSY).await;
    let (other, other_driver) = another(&store.db(), BUSY).await;
    let (a, b) = (job(0), job(1));
    let (a_id, b_id) = (a.id(), b.id());
    let started = Instant::now();
    let hold = |job: Job| {
        move |tx: &mut dyn StoreTx| {
            std::thread::sleep(HOLD);
            tx.put_job(&job)
        }
    };
    let (first, second) = tokio::join!(store.handle.write(hold(a)), other.write(hold(b)));
    first.unwrap();
    second.unwrap();
    assert!(
        started.elapsed() >= HOLD * 2 - Duration::from_millis(10),
        "the writes overlapped: {:?}",
        started.elapsed()
    );
    let found = store
        .handle
        .read(move |tx| Ok((tx.job(a_id)?, tx.job(b_id)?)))
        .await
        .unwrap();
    assert!(found.0.is_some() && found.1.is_some());
    other_driver.shutdown().await.unwrap();
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_write_is_busy_after_the_timeout_while_another_connection_holds_the_lock() {
    let busy = Span::from_micros(40_000);
    let store = opened(busy).await;
    let holder = raw(&store.db());
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    let to_write = job(0);
    let result = store.handle.write(move |tx| tx.put_job(&to_write)).await;
    let waited = started.elapsed();
    assert!(matches!(result, Err(StoreError::Busy(_))), "{result:?}");
    assert!(
        waited >= Duration::from_millis(35),
        "did not wait: {waited:?}"
    );
    let reading = store.handle.read(|tx| tx.live_jobs()).await;
    assert!(
        reading.is_ok(),
        "a reader is not blocked by a writer in WAL mode"
    );
    holder.execute_batch("ROLLBACK").unwrap();
    let to_write = job(0);
    store
        .handle
        .write(move |tx| tx.put_job(&to_write))
        .await
        .unwrap();
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_request_dropped_before_it_starts_changes_nothing() {
    let store = opened(BUSY).await;
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let first_job = job(0);
    let first_id = first_job.id();
    let blocker = store.handle.clone();
    let first = tokio::spawn(async move {
        blocker
            .write(move |tx| {
                started_tx.send(()).unwrap();
                gate_rx.recv().unwrap();
                tx.put_job(&first_job)
            })
            .await
    });
    started_rx.await.unwrap();
    let second_job = job(1);
    let second_id = second_job.id();
    let gave_up = tokio::time::timeout(
        Duration::from_millis(20),
        store.handle.write(move |tx| tx.put_job(&second_job)),
    )
    .await;
    assert!(gave_up.is_err(), "the second write should still be queued");
    gate_tx.send(()).unwrap();
    first.await.unwrap().unwrap();
    let found = store
        .handle
        .read(move |tx| Ok((tx.job(first_id)?, tx.job(second_id)?)))
        .await
        .unwrap();
    assert!(found.0.is_some());
    assert_eq!(found.1, None, "the dropped request ran");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_write_that_started_commits_even_when_its_caller_gives_up() {
    let store = opened(BUSY).await;
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let to_write = job(0);
    let id = to_write.id();
    let write = store.handle.write(move |tx| {
        started_tx.send(()).unwrap();
        gate_rx.recv().unwrap();
        tx.put_job(&to_write)
    });
    tokio::select! {
        _ = write => panic!("the write cannot finish before the gate opens"),
        started = started_rx => started.unwrap(),
    }
    gate_tx.send(()).unwrap();
    let found = store.handle.read(move |tx| tx.job(id)).await.unwrap();
    assert!(found.is_some(), "the started write was not committed");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn requests_after_shutdown_are_closed() {
    let store = opened(BUSY).await;
    let handle = store.handle.clone();
    store.driver.shutdown().await.unwrap();
    let read = handle.read(|tx| tx.live_jobs()).await;
    assert!(matches!(read, Err(StoreError::Closed)), "{read:?}");
    let to_write = job(0);
    let write = handle.write(move |tx| tx.put_job(&to_write)).await;
    assert!(matches!(write, Err(StoreError::Closed)), "{write:?}");
}

fn lanes() -> Vec<Lane> {
    vec![Lane::new(
        LaneName::new("local").unwrap(),
        LaneKind::Local,
        [(
            ResourceClass::new("build").unwrap(),
            Capacity::new(1).unwrap(),
        )],
        true,
    )]
}

/// What `acquire` does in one write: read the queue, decide, write. The pause
/// between reading and writing widens the window a race would need.
fn acquire(n: u128) -> impl FnOnce(&mut dyn StoreTx) -> Result<bool, StoreError> + Send {
    move |tx| {
        let mut queue = Queue::new(lanes(), tx.live_jobs()?, tx.active_leases()?)
            .map_err(|error| StoreError::Corrupt(Box::new(error)))?;
        std::thread::sleep(Duration::from_millis(30));
        let now = at(100);
        let enqueued = queue.enqueue(command_spec(), job_id(500 + n), now);
        tx.append_event(&enqueued.event)?;
        let holder = Owner::new(OwnerName::new("agent-1").unwrap(), Evidence::HeartbeatOnly);
        let terms = LeaseTerms::new(Span::from_secs(60));
        match enqueued
            .waiter
            .try_grant(lease_id(500 + n), now, holder, terms)
        {
            GrantDecision::Granted { job, lease, event } => {
                tx.put_job(&job)?;
                tx.put_lease(&Lease::Active(lease))?;
                tx.append_event(&event)?;
                Ok(true)
            }
            GrantDecision::Waiting { waiter, .. } => {
                let cancelled = waiter.cancel(now, CancelReason::NoWait);
                tx.put_job(&cancelled.job)?;
                tx.append_event(&cancelled.event)?;
                Ok(false)
            }
        }
    }
}

#[tokio::test]
async fn two_connections_acquiring_at_once_never_exceed_a_capacity_of_one() {
    let store = opened(BUSY).await;
    let (other, other_driver) = another(&store.db(), BUSY).await;
    let mut granted = 0;
    for round in 0..3_u128 {
        let (a, b) = tokio::join!(
            store.handle.write(acquire(round * 2)),
            other.write(acquire(round * 2 + 1))
        );
        granted += usize::from(a.unwrap()) + usize::from(b.unwrap());
    }
    let active = store.handle.read(|tx| tx.active_leases()).await.unwrap();
    assert_eq!(active.len(), 1, "{active:?}");
    assert_eq!(granted, 1);
    other_driver.shutdown().await.unwrap();
    store.driver.shutdown().await.unwrap();
}
