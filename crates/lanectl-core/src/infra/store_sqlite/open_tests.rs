//! Opening a store from many places at once, and waiting for the open lock.

use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use super::open_lock::lock_path;
use super::test_fixtures::every_job;
use super::{StoreDriver, StoreHandle, open};
use crate::app::ports::{Store, StoreError};
use crate::domain::time::Span;

const OPENERS: usize = 8;

/// Opens `db` from `OPENERS` threads released at the same moment, each with
/// a runtime of its own, as separate processes would.
fn open_all_at_once(db: &std::path::Path) -> Vec<Result<(StoreHandle, StoreDriver), StoreError>> {
    let start = Arc::new(Barrier::new(OPENERS));
    let openers: Vec<_> = (0..OPENERS)
        .map(|_| {
            let start = Arc::clone(&start);
            let db = db.to_path_buf();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                start.wait();
                runtime.block_on(open(&db, Span::from_secs(5)))
            })
        })
        .collect();
    openers
        .into_iter()
        .map(|opener| opener.join().unwrap())
        .collect()
}

#[tokio::test]
async fn eight_openers_of_a_new_store_all_succeed_and_all_can_read_and_write() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    let opened = tokio::task::spawn_blocking({
        let db = db.clone();
        move || open_all_at_once(&db)
    })
    .await
    .unwrap();
    let failures: Vec<_> = opened
        .iter()
        .filter_map(|result| result.as_ref().err())
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
    let stores: Vec<_> = opened.into_iter().map(Result::unwrap).collect();
    let jobs = every_job();
    for ((handle, _), job) in stores.iter().zip(jobs.iter().cloned()) {
        handle.write(move |tx| tx.put_job(&job)).await.unwrap();
    }
    let written: Vec<_> = jobs.iter().take(OPENERS).map(|job| job.id()).collect();
    for (handle, _) in &stores {
        let ids = written.clone();
        let found = handle
            .read(move |tx| {
                ids.iter()
                    .map(|id| tx.job(*id))
                    .collect::<Result<Vec<_>, _>>()
            })
            .await
            .unwrap();
        assert!(found.iter().all(Option::is_some), "{found:?}");
    }
    for (_, driver) in stores {
        driver.shutdown().await.unwrap();
    }
}

async fn mode_of(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    tokio::fs::metadata(path)
        .await
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

#[tokio::test]
async fn a_database_file_that_is_made_is_private_and_so_are_the_files_of_its_log() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    let (handle, driver) = open(&db, Span::from_secs(5)).await.unwrap();
    handle.read(|tx| tx.live_jobs()).await.unwrap();
    assert_eq!(mode_of(&db).await, 0o600);
    for suffix in ["-wal", "-shm"] {
        let mut name = db.as_os_str().to_os_string();
        name.push(suffix);
        assert_eq!(
            mode_of(std::path::Path::new(&name)).await,
            0o600,
            "{suffix}"
        );
    }
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_database_file_that_was_there_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    tokio::fs::write(&db, "").await.unwrap();
    tokio::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644))
        .await
        .unwrap();
    let (_, driver) = open(&db, Span::from_secs(5)).await.unwrap();
    driver.shutdown().await.unwrap();
    assert_eq!(mode_of(&db).await, 0o644);
}

#[tokio::test]
async fn open_is_busy_after_the_deadline_while_another_holds_the_open_lock() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    let holder = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(lock_path(&db))
        .unwrap();
    holder.lock().unwrap();
    let started = Instant::now();
    let result = open(&db, Span::from_micros(40_000)).await;
    let waited = started.elapsed();
    match result {
        Err(StoreError::Busy(why)) => {
            assert!(why.to_string().contains("open-lock"), "{why}");
        }
        other => panic!("expected Busy, got {other:?}"),
    }
    assert!(
        waited >= Duration::from_millis(35),
        "did not wait: {waited:?}"
    );
    holder.unlock().unwrap();
    let (handle, driver) = open(&db, Span::from_secs(5)).await.unwrap();
    assert!(handle.read(|tx| tx.live_jobs()).await.unwrap().is_empty());
    driver.shutdown().await.unwrap();
}
