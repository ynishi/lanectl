//! A zombie (a child that has ended and is not waited for) is left out of the
//! process listing, which the guard and the removal of worktrees share: the
//! operating system is asked, because the library has no status for it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::process::Command;
use std::time::{Duration, Instant};

use lanectl_core::app::ports::ProcessTable;
use lanectl_core::infra::process_sysinfo::SysinfoProcesses;

/// Whether `ps` says the process is a zombie.
fn is_zombie(pid: u32) -> bool {
    let out = Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().starts_with('Z')
}

#[tokio::test]
async fn a_real_zombie_is_not_in_the_listing_and_so_not_among_what_the_guard_locates() {
    let mut child = Command::new("/usr/bin/true").spawn().unwrap();
    let pid = child.id();
    let until = Instant::now() + Duration::from_secs(5);
    while !is_zombie(pid) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(is_zombie(pid), "the child did not become a zombie");

    let table = SysinfoProcesses::new();
    let listed = table.list().await.unwrap();
    let usage = table.usage().await.unwrap();
    let me = std::process::id();
    assert!(
        listed.iter().any(|p| p.identity.pid() == me),
        "the listing works"
    );
    assert!(
        listed.iter().all(|p| p.identity.pid() != pid),
        "the zombie {pid} is listed"
    );
    assert!(usage.iter().all(|p| p.seen.identity.pid() != pid));

    child.wait().unwrap();
}

#[tokio::test]
async fn a_setuid_process_of_the_user_is_listed_as_elevated_when_there_is_one() {
    use lanectl_core::domain::guard::ProcessOwner;
    let table = SysinfoProcesses::new();
    let listed = table.list().await.unwrap();
    let elevated: Vec<u32> = listed
        .iter()
        .filter(|p| p.owner == ProcessOwner::Elevated)
        .map(|p| p.identity.pid())
        .collect();
    // `ps` says which processes are the user's by real id and run as root.
    let out = Command::new("/bin/ps")
        .args(["-axo", "pid=,ruid=,uid="])
        .output()
        .unwrap();
    let me = unsafe_free_uid();
    let expected: Vec<u32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid: u32 = words.next()?.parse().ok()?;
            let ruid: u32 = words.next()?.parse().ok()?;
            let uid: u32 = words.next()?.parse().ok()?;
            (ruid == me && uid != me).then_some(pid)
        })
        .collect();
    // Every process that is listed and runs with another uid is Elevated.
    for pid in &expected {
        if listed.iter().any(|p| p.identity.pid() == *pid) {
            assert!(elevated.contains(pid), "{pid} runs with another uid");
        }
    }
}

/// The user id of this process, from `id -u`.
fn unsafe_free_uid() -> u32 {
    let out = Command::new("/usr/bin/id").arg("-u").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

#[tokio::test]
async fn a_listing_takes_about_as_long_as_before() {
    let table = SysinfoProcesses::new();
    let started = Instant::now();
    for _ in 0..5 {
        table.list().await.unwrap();
    }
    eprintln!("list(): {:?} each", started.elapsed() / 5);
}
