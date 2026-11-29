//! `SysinfoProcesses::list` and `locate`, against real child processes of this
//! test: what a listing shows of a process, which workspace a process works in,
//! and how long one listing takes on this machine.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command as OsCommand};
use std::time::{Duration, Instant};

use lanectl_core::app::ports::ProcessTable;
use lanectl_core::domain::guard::{Command, Location, ProcessOwner, ProcessSeen};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::infra::process_sysinfo::SysinfoProcesses;

/// A child that is killed and reaped when the guard is dropped, so a failed
/// assertion leaves no `sleep` behind.
struct Sleeper(Child);

impl Sleeper {
    fn start(dir: Option<&Path>) -> Self {
        let mut command = OsCommand::new("sleep");
        command.arg("30");
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        Self(command.spawn().unwrap())
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        self.stop();
    }
}

fn find(listing: &[ProcessSeen], pid: u32) -> Option<&ProcessSeen> {
    listing.iter().find(|process| process.identity.pid() == pid)
}

fn key(path: &Path) -> WorkspaceKey {
    WorkspaceKey::new(path.to_str().unwrap()).unwrap()
}

async fn canonical(path: &Path) -> PathBuf {
    tokio::fs::canonicalize(path).await.unwrap()
}

#[tokio::test]
async fn a_child_is_listed_with_its_program_its_arguments_its_parent_and_my_user_as_owner() {
    let table = SysinfoProcesses::new();
    let child = Sleeper::start(None);

    let listing = table.list().await.unwrap();

    let seen = find(&listing, child.pid()).expect("the child is in the listing");
    assert_eq!(
        seen.command,
        Command::Read {
            program: "sleep".into(),
            args: vec!["30".into()]
        }
    );
    assert_eq!(seen.parent, Some(std::process::id()));
    assert_eq!(seen.owner, ProcessOwner::Mine);
    let me = find(&listing, std::process::id()).expect("this process is in the listing");
    assert_eq!(me.owner, ProcessOwner::Mine);
    assert!(
        matches!(me.command, Command::Read { .. }),
        "{:?}",
        me.command
    );
}

#[tokio::test]
async fn the_identity_of_a_listed_process_is_the_one_identify_gives() {
    let table = SysinfoProcesses::new();
    let child = Sleeper::start(None);

    let listing = table.list().await.unwrap();
    let identified = table.identify(child.pid()).await.unwrap();

    let seen = find(&listing, child.pid()).unwrap();
    assert_eq!(seen.identity, identified);
}

#[tokio::test]
async fn a_process_that_ended_is_not_listed_even_before_it_is_reaped() {
    let table = SysinfoProcesses::new();
    let mut child = Sleeper::start(None);
    let pid = child.pid();
    assert!(find(&table.list().await.unwrap(), pid).is_some());

    // Killed, but not waited for: a zombie until it is reaped.
    child.0.kill().unwrap();
    let mut gone = false;
    for _ in 0..50 {
        if find(&table.list().await.unwrap(), pid).is_none() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    child.stop();

    assert!(gone, "a zombie was listed as a process that runs");
    assert!(find(&table.list().await.unwrap(), pid).is_none());
}

#[tokio::test]
async fn locate_finds_the_innermost_of_two_nested_workspaces() {
    let table = SysinfoProcesses::new();
    let root = tempfile::tempdir().unwrap();
    let outer = canonical(root.path()).await;
    let inner = outer.join("member");
    let deeper = inner.join("src");
    tokio::fs::create_dir_all(&deeper).await.unwrap();
    let child = Sleeper::start(Some(&deeper));
    let listing = table.list().await.unwrap();
    let identity = find(&listing, child.pid()).unwrap().identity;

    let both = [key(&outer), key(&inner)];
    let both_reversed = [key(&inner), key(&outer)];
    let outer_only = [key(&outer)];
    let found = table.locate(&[identity], &both).await;
    let found_reversed = table.locate(&[identity], &both_reversed).await;
    let found_outer = table.locate(&[identity], &outer_only).await;
    let found_none = table.locate(&[identity], &[]).await;

    assert_eq!(found[&identity].location(), Location::Within(key(&inner)));
    assert_eq!(
        found_reversed[&identity].location(),
        Location::Within(key(&inner))
    );
    assert_eq!(
        found_outer[&identity].location(),
        Location::Within(key(&outer))
    );
    assert_eq!(found_none[&identity].location(), Location::Outside);
}

#[tokio::test]
async fn a_workspace_is_a_prefix_by_path_components_and_not_by_characters() {
    let table = SysinfoProcesses::new();
    let root = tempfile::tempdir().unwrap();
    let base = canonical(root.path()).await;
    let short = base.join("ab");
    let long = base.join("abc");
    tokio::fs::create_dir_all(&short).await.unwrap();
    tokio::fs::create_dir_all(&long).await.unwrap();
    let child = Sleeper::start(Some(&long));
    let identity = find(&table.list().await.unwrap(), child.pid())
        .unwrap()
        .identity;

    let found = table.locate(&[identity], &[key(&short)]).await;

    assert_eq!(found[&identity].location(), Location::Outside);
}

#[tokio::test]
async fn a_process_is_found_in_the_workspace_when_its_directory_is_a_link_into_it() {
    let table = SysinfoProcesses::new();
    let root = tempfile::tempdir().unwrap();
    let real = canonical(root.path()).await.join("real");
    tokio::fs::create_dir_all(&real).await.unwrap();
    let link = canonical(root.path()).await.join("link");
    tokio::fs::symlink(&real, &link).await.unwrap();
    let child = Sleeper::start(Some(&link));
    let identity = find(&table.list().await.unwrap(), child.pid())
        .unwrap()
        .identity;

    let found = table.locate(&[identity], &[key(&real)]).await;

    assert_eq!(found[&identity].location(), Location::Within(key(&real)));
}

#[tokio::test]
async fn a_process_that_is_gone_or_was_replaced_is_unreadable_and_every_process_asked_has_an_answer()
 {
    let table = SysinfoProcesses::new();
    let mut child = Sleeper::start(None);
    let identity = find(&table.list().await.unwrap(), child.pid())
        .unwrap()
        .identity;
    let replaced = ProcessIdentity::new(
        identity.pid(),
        lanectl_core::domain::time::Timestamp::from_micros(
            identity.started_at().as_micros() - 60_000_000,
        ),
    );
    let never = ProcessIdentity::new(2_000_000_000, identity.started_at());
    child.stop();

    let found = table.locate(&[identity, replaced, never], &[]).await;

    assert_eq!(found.len(), 3);
    assert_eq!(found[&identity].location(), Location::Unreadable, "gone");
    assert_eq!(
        found[&replaced].location(),
        Location::Unreadable,
        "another process now"
    );
    assert_eq!(found[&never].location(), Location::Unreadable, "never was");
    assert!(table.locate(&[], &[]).await.is_empty());
}

#[tokio::test]
async fn one_listing_takes_well_under_a_tick_of_the_guard() {
    let table = SysinfoProcesses::new();
    let _warm = table.list().await.unwrap();

    let mut times = Vec::new();
    let mut count = 0;
    for _ in 0..5 {
        let started = Instant::now();
        let listing = table.list().await.unwrap();
        times.push(started.elapsed());
        count = listing.len();
    }

    times.sort();
    let slowest = times.last().copied().unwrap();
    let median = times[times.len() / 2];
    eprintln!(
        "list(): {} ms for one listing (median of 5; slowest {} ms), {count} processes",
        median.as_millis(),
        slowest.as_millis()
    );
    assert!(
        slowest < Duration::from_secs(2),
        "one listing took {slowest:?}"
    );
}

#[tokio::test]
async fn what_this_machine_lets_a_user_read_of_the_processes_in_a_listing() {
    let table = SysinfoProcesses::new();
    let listing = table.list().await.unwrap();
    let mine: Vec<&ProcessSeen> = listing
        .iter()
        .filter(|process| process.owner == ProcessOwner::Mine)
        .collect();
    let mine_unreadable = mine
        .iter()
        .filter(|process| process.command == Command::Unreadable)
        .count();
    let other = listing
        .iter()
        .filter(|process| process.owner == ProcessOwner::Other)
        .count();
    let other_readable = listing
        .iter()
        .filter(|process| process.owner == ProcessOwner::Other)
        .filter(|process| process.command != Command::Unreadable)
        .count();
    let owner_unreadable = listing
        .iter()
        .filter(|process| process.owner == ProcessOwner::Unreadable)
        .count();
    let identities: Vec<ProcessIdentity> = mine.iter().map(|process| process.identity).collect();
    let places = table.locate(&identities, &[]).await;
    let cwd_unreadable = places
        .values()
        .filter(|place| place.location() == Location::Unreadable)
        .count();
    eprintln!(
        "listing: {} processes; mine {} ({} with an unreadable command, {} with an unreadable \
         working directory); another user's {} ({} with a readable command); owner unreadable {}",
        listing.len(),
        mine.len(),
        mine_unreadable,
        cwd_unreadable,
        other,
        other_readable,
        owner_unreadable
    );
    assert!(!mine.is_empty(), "this process is mine");
}
