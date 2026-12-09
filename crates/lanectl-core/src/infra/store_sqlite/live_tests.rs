//! The daemon's store over this one: the line read once at the start, kept in
//! memory, written through, and left as it was by a write that fails.

use std::future::Future;
use std::sync::Arc;

use tokio::sync::Notify;

use super::StoreHandle;
use super::test_fixtures::{opened, queued_then_cancelled};
use crate::app::ports::{Store, StoreError, StoreTx};
use crate::domain::time::Span;
use crate::infra::store_live::LiveStore;

const BUSY: Span = Span::from_secs(5);

/// A store whose every write runs, says so, waits for `gate`, and then fails
/// as a commit that does not go through: it is rolled back.
#[derive(Clone)]
struct FailingCommit {
    inner: StoreHandle,
    written: Arc<Notify>,
    gate: Arc<Notify>,
}

impl Store for FailingCommit {
    fn read<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        self.inner.read(f)
    }

    fn write<F, R>(&self, f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        let this = self.clone();
        async move {
            let ran = this
                .inner
                .write(move |tx| {
                    f(tx)?;
                    Err::<R, _>(StoreError::Closed)
                })
                .await;
            this.written.notify_one();
            this.gate.notified().await;
            ran
        }
    }
}

#[tokio::test]
async fn the_line_that_was_stored_is_read_once_at_the_start_and_kept() {
    let store = opened(BUSY).await;
    let (queued, _) = queued_then_cancelled();
    let put = queued.clone();
    store
        .handle
        .write(move |tx| tx.put_job(&put))
        .await
        .unwrap();

    let live = LiveStore::open(store.handle.clone()).await.unwrap();
    let jobs = live.read(|tx| tx.live_jobs()).await.unwrap();
    assert_eq!(jobs, vec![queued.clone()]);
    let one = live.read(move |tx| tx.job(queued.id())).await.unwrap();
    assert!(one.is_some());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_write_goes_to_the_memory_and_to_the_store() {
    let store = opened(BUSY).await;
    let live = LiveStore::open(store.handle.clone()).await.unwrap();
    let (queued, cancelled) = queued_then_cancelled();

    let put = queued.clone();
    live.write(move |tx| tx.put_job(&put)).await.unwrap();
    assert_eq!(
        live.read(|tx| tx.live_jobs()).await.unwrap(),
        vec![queued.clone()]
    );
    let stored = store.handle.read(|tx| tx.live_jobs()).await.unwrap();
    assert_eq!(stored, vec![queued]);

    // The job ends: it leaves the line in both.
    live.write(move |tx| tx.put_job(&cancelled)).await.unwrap();
    assert!(live.read(|tx| tx.live_jobs()).await.unwrap().is_empty());
    assert!(
        store
            .handle
            .read(|tx| tx.live_jobs())
            .await
            .unwrap()
            .is_empty()
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_read_during_a_write_whose_commit_fails_never_sees_what_it_wrote() {
    let store = opened(BUSY).await;
    let failing = FailingCommit {
        inner: store.handle.clone(),
        written: Arc::new(Notify::new()),
        gate: Arc::new(Notify::new()),
    };
    let live = Arc::new(LiveStore::open(failing.clone()).await.unwrap());
    let (queued, _) = queued_then_cancelled();

    let writer = Arc::clone(&live);
    let write = tokio::spawn(async move { writer.write(move |tx| tx.put_job(&queued)).await });
    // The job is in the memory now, and its commit is about to fail.
    failing.written.notified().await;
    let reader = Arc::clone(&live);
    let read = tokio::spawn(async move { reader.read(|tx| tx.live_jobs()).await });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(!read.is_finished(), "the read waits for the write to end");
    failing.gate.notify_one();

    assert!(matches!(write.await.unwrap(), Err(StoreError::Closed)));
    assert!(read.await.unwrap().unwrap().is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_write_that_fails_leaves_the_memory_and_the_store_as_they_were() {
    let store = opened(BUSY).await;
    let live = LiveStore::open(store.handle.clone()).await.unwrap();
    let (queued, _) = queued_then_cancelled();

    let failed = live
        .write(move |tx| {
            tx.put_job(&queued)?;
            Err::<(), _>(StoreError::Closed)
        })
        .await;
    assert!(matches!(failed, Err(StoreError::Closed)), "{failed:?}");
    assert!(live.read(|tx| tx.live_jobs()).await.unwrap().is_empty());
    assert!(
        store
            .handle
            .read(|tx| tx.live_jobs())
            .await
            .unwrap()
            .is_empty()
    );
    store.driver.shutdown().await.unwrap();
}
