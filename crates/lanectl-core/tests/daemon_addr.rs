//! The file that tells the commands where the daemon's server listens: what is
//! written is read back, a write replaces the file whole, and a missing file is
//! no daemon.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use lanectl_core::domain::listen::{ListenAddr, LoopbackHost};
use lanectl_core::infra::daemon_addr::{
    ADDR_FILE, DaemonAddrError, read, remove, socket_addr, write,
};

fn v4(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
}

fn v6(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)
}

/// The names of the entries of `dir`, sorted.
async fn names_in(dir: &std::path::Path) -> Vec<String> {
    let mut entries = tokio::fs::read_dir(dir).await.unwrap();
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    names
}

#[tokio::test]
async fn what_is_written_is_read_back() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), v4(53_124)).await.unwrap();
    assert_eq!(read(dir.path()).await.unwrap(), Some(v4(53_124)));
    let text = tokio::fs::read_to_string(dir.path().join(ADDR_FILE))
        .await
        .unwrap();
    assert_eq!(text, "127.0.0.1:53124\n");
}

#[tokio::test]
async fn a_second_write_replaces_the_first() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), v4(1_000)).await.unwrap();
    write(dir.path(), v6(2_000)).await.unwrap();
    assert_eq!(read(dir.path()).await.unwrap(), Some(v6(2_000)));
}

#[tokio::test]
async fn no_file_reads_as_no_address() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read(dir.path()).await.unwrap(), None);
}

#[tokio::test]
async fn remove_deletes_the_file_and_removing_again_is_fine() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), v4(8_080)).await.unwrap();
    remove(dir.path()).await.unwrap();
    let there = tokio::fs::try_exists(dir.path().join(ADDR_FILE))
        .await
        .unwrap();
    assert!(!there);
    assert_eq!(read(dir.path()).await.unwrap(), None);
    remove(dir.path()).await.unwrap();
}

#[tokio::test]
async fn a_file_that_holds_no_address_is_an_error_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(ADDR_FILE);
    tokio::fs::write(&path, "not an address\n").await.unwrap();
    let result = read(dir.path()).await;
    assert!(
        matches!(&result, Err(DaemonAddrError::NotAnAddress { path: named }) if *named == path),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_write_leaves_no_temporary_file_behind() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), v4(1)).await.unwrap();
    write(dir.path(), v4(2)).await.unwrap();
    assert_eq!(names_in(dir.path()).await, [ADDR_FILE]);
}

#[tokio::test]
async fn a_write_into_a_directory_that_is_not_there_fails_and_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let result = write(&missing, v4(1)).await;
    assert!(
        matches!(&result, Err(DaemonAddrError::Write { path, .. }) if *path == missing.join(ADDR_FILE)),
        "{result:?}"
    );
    assert!(names_in(dir.path()).await.is_empty());
}

#[test]
fn socket_addr_gives_the_loopback_address_of_each_host_with_its_port() {
    assert_eq!(socket_addr(ListenAddr::DEFAULT), v4(0));
    assert_eq!(
        socket_addr(ListenAddr::new(LoopbackHost::V4, 7_000)),
        v4(7_000)
    );
    assert_eq!(
        socket_addr(ListenAddr::new(LoopbackHost::V6, 7_000)),
        v6(7_000)
    );
}
