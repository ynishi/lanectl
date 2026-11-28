//! The lock that lets one daemon run for a state directory: who gets it, when
//! it is free again, and what a refusal says.
//!
//! These tests are a program of their own on purpose. A process forked while
//! the lock file is open holds the lock until it execs, so they must not share
//! a program with tests that start child processes. Nothing here starts one.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_core::infra::instance_lock::{InstanceLockError, LOCK_FILE, acquire};

#[tokio::test]
async fn the_first_taker_gets_the_lock_and_a_second_is_refused_while_it_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let first = acquire(dir.path()).await.unwrap();
    let second = acquire(dir.path()).await;
    assert!(
        matches!(&second, Err(InstanceLockError::AlreadyRunning { path }) if *path == dir.path().join(LOCK_FILE)),
        "{second:?}"
    );
    drop(first);
}

#[tokio::test]
async fn the_lock_can_be_taken_again_once_the_holder_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let first = acquire(dir.path()).await.unwrap();
    drop(first);
    let again = acquire(dir.path()).await;
    assert!(again.is_ok(), "{again:?}");
}

#[tokio::test]
async fn a_lock_file_left_behind_locks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join(LOCK_FILE), "left by a crash")
        .await
        .unwrap();
    let taken = acquire(dir.path()).await;
    assert!(taken.is_ok(), "{taken:?}");
}

#[tokio::test]
async fn two_state_directories_have_two_locks() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = acquire(one.path()).await.unwrap();
    let second = acquire(two.path()).await;
    assert!(second.is_ok(), "{second:?}");
    drop(first);
}

#[tokio::test]
async fn a_missing_state_directory_is_an_io_error_naming_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let result = acquire(&missing).await;
    assert!(
        matches!(&result, Err(InstanceLockError::Io { path, .. }) if *path == missing.join(LOCK_FILE)),
        "{result:?}"
    );
}
