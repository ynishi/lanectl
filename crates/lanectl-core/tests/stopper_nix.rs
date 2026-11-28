//! The stopper against real processes, which are only children the test
//! starts itself (`sleep 30`), named by the id and start time the test read.
//!
//! Nothing here names a process the test did not start. What the stopper
//! refuses to signal (id 0, id 1, a negative id, lanectl's own id) is tested
//! against a machine that records and sends nothing, in the module of the
//! adapter, so that a mistake in the rule cannot reach a real process.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::time::Duration;

use lanectl_core::app::ports::{ProcessStopper, ProcessTable};
use lanectl_core::domain::guard::{StopKind, StopOutcome};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::Timestamp;
use lanectl_core::infra::process_sysinfo::SysinfoProcesses;
use lanectl_core::infra::stopper_nix::NixStopper;
use tokio::process::{Child, Command};

const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;

/// A `sleep 30` that is killed when the test lets go of it, in the process
/// group `group` (its own when it is 0).
fn sleeper(group: i32) -> Child {
    Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(group)
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

fn pid_of(child: &Child) -> u32 {
    child.id().unwrap()
}

/// The identity of a child the test started, as the process table reads it.
async fn identity_of(child: &Child) -> ProcessIdentity {
    SysinfoProcesses::new()
        .identify(pid_of(child))
        .await
        .unwrap()
}

async fn ended_by_signal(child: &mut Child) -> Option<i32> {
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the child did not end")
        .unwrap();
    status.signal()
}

#[tokio::test]
async fn a_gentle_request_ends_a_child_with_sigterm() {
    let mut child = sleeper(0);
    let process = identity_of(&child).await;

    let outcome = NixStopper.stop(process, StopKind::Graceful).await.unwrap();

    assert_eq!(outcome, StopOutcome::Asked);
    assert_eq!(ended_by_signal(&mut child).await, Some(SIGTERM));
}

#[tokio::test]
async fn a_forced_stop_ends_a_child_with_sigkill() {
    let mut child = sleeper(0);
    let process = identity_of(&child).await;

    let outcome = NixStopper.stop(process, StopKind::Forced).await.unwrap();

    assert_eq!(outcome, StopOutcome::Asked);
    assert_eq!(ended_by_signal(&mut child).await, Some(SIGKILL));
}

#[tokio::test]
async fn a_process_whose_start_time_is_not_the_one_named_is_replaced_and_left_alone() {
    let mut child = sleeper(0);
    let real = identity_of(&child).await;
    // The same id with another start time: another process, as far as the
    // stopper can tell.
    let other = ProcessIdentity::new(
        real.pid(),
        Timestamp::from_micros(real.started_at().as_micros() + 60_000_000),
    );

    for kind in [StopKind::Graceful, StopKind::Forced] {
        let outcome = NixStopper.stop(other, kind).await.unwrap();
        assert_eq!(outcome, StopOutcome::Replaced, "{kind:?}");
    }

    assert!(
        child.try_wait().unwrap().is_none(),
        "the child that was not meant was signalled"
    );
    child.kill().await.unwrap();
}

#[tokio::test]
async fn one_process_is_signalled_and_not_the_group_it_is_in() {
    // Two children in one process group: asking the first to stop leaves the
    // second, which a signal to the group would have ended.
    let mut first = sleeper(0);
    let group = i32::try_from(pid_of(&first)).unwrap();
    let mut second = sleeper(group);
    let process = identity_of(&first).await;
    let neighbour = identity_of(&second).await;
    assert_ne!(process.pid(), neighbour.pid());

    let outcome = NixStopper.stop(process, StopKind::Forced).await.unwrap();

    assert_eq!(outcome, StopOutcome::Asked);
    assert_eq!(ended_by_signal(&mut first).await, Some(SIGKILL));
    assert!(
        second.try_wait().unwrap().is_none(),
        "the other member of the group was signalled too"
    );
    second.kill().await.unwrap();
}
