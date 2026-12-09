//! `lanectl daemon`, run as a service manager runs it: one per state directory,
//! rounds at the tick, a signal to end it, and `status` saying that it runs,
//! or, with no daemon to ask, stopping with 125.
//!
//! The settings file of a [`lanectl_test_support::Sandbox`] sets `timing.daemon_tick` to one
//! second, so a round takes one second and no test waits longer than a few.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::process::Command;

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// What `status` prints, read-only.
fn status_text(sandbox: &Sandbox) -> String {
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    ran.stdout
}

/// The `daemon` object of `status --json`.
fn daemon_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let status: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    status["daemon"].clone()
}

/// Waits until the daemon answers `status` and says it runs: until it listens,
/// `status` finds no daemon and prints nothing.
fn wait_until_running(sandbox: &Sandbox) {
    wait_until("the daemon to be running", || {
        sandbox
            .lanectl(&["status"])
            .stdout
            .contains("daemon: running")
    });
}

/// `status` with no daemon to answer: it stops with 125, says so and reads
/// no store in its place.
fn assert_no_daemon(sandbox: &Sandbox) {
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 125, "{ran:?}");
    assert_eq!(ran.stdout, "", "{ran:?}");
    assert!(ran.stderr.contains("no daemon answers"), "{ran:?}");
}

fn send(signal: &str, pid: u32) {
    let sent = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "kill {signal} {pid}");
}

#[test]
fn a_daemon_runs_until_a_sigterm_and_status_follows_it() {
    let sandbox = Sandbox::new(LANECTL);
    assert_no_daemon(&sandbox);

    let daemon = sandbox.start(&["daemon"]);
    wait_until_running(&sandbox);
    let running = status_text(&sandbox);
    assert!(
        running.contains(&format!("daemon: running (pid {})", daemon.id())),
        "{running}"
    );
    let state = daemon_json(&sandbox);
    assert_eq!(state["state"], "running");
    assert_eq!(state["pid"], daemon.id());

    send("-TERM", daemon.id());
    let ended = daemon.finish();

    assert_eq!(ended.code, 0, "{ended:?}");
    assert_eq!(ended.stdout, "", "{ended:?}");
    assert_no_daemon(&sandbox);
}

#[test]
fn sigint_and_sighup_end_a_daemon_too() {
    for signal in ["-INT", "-HUP"] {
        let sandbox = Sandbox::new(LANECTL);
        let daemon = sandbox.start(&["daemon"]);
        wait_until_running(&sandbox);

        send(signal, daemon.id());
        let ended = daemon.finish();

        assert_eq!(ended.code, 0, "{signal}: {ended:?}");
        assert_no_daemon(&sandbox);
    }
}

#[test]
fn a_second_daemon_exits_0_and_says_one_already_runs() {
    let sandbox = Sandbox::new(LANECTL);
    let first = sandbox.start(&["daemon"]);
    wait_until_running(&sandbox);

    let second = sandbox.lanectl(&["daemon"]);

    assert_eq!(second.code, 0, "{second:?}");
    assert_eq!(second.stdout, "", "{second:?}");
    assert!(
        second
            .stderr
            .starts_with("lanectl: a daemon is already running for "),
        "{second:?}"
    );
    assert!(
        second
            .stderr
            .contains(sandbox.path().join("state").to_str().unwrap()),
        "{second:?}"
    );
    assert!(status_text(&sandbox).contains(&format!("daemon: running (pid {})", first.id())));
}

#[test]
fn a_daemon_that_was_killed_leaves_the_lock_free_for_the_next_one() {
    let sandbox = Sandbox::new(LANECTL);
    let mut first = sandbox.command(&["daemon"]).spawn().unwrap();
    wait_until_running(&sandbox);

    first.kill().unwrap();
    first.wait().unwrap();

    // A daemon that was killed leaves its address file: nothing takes a
    // connection there, which is no daemon.
    assert_no_daemon(&sandbox);
    let second = sandbox.start(&["daemon"]);
    wait_until_running(&sandbox);
    assert!(status_text(&sandbox).contains(&format!("daemon: running (pid {})", second.id())));
}

#[test]
fn a_daemon_frees_the_slot_of_a_holder_that_died_with_no_other_command_writing() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = sandbox.start(&["daemon"]);
    wait_until_running(&sandbox);
    let mut holder = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = holder.id().to_string();
    let held = sandbox.lanectl(&["acquire", "--owner", "alpha", "--pid", &pid, "build"]);
    assert_eq!(held.code, 0, "{held:?}");
    let started = daemon_json(&sandbox);
    assert!(status_text(&sandbox).contains("alpha"), "the slot is held");

    holder.kill().unwrap();
    holder.wait().unwrap();

    // `status` writes nothing, so it is the daemon that frees the slot.
    wait_until("the daemon to free the slot", || {
        let text = status_text(&sandbox);
        text.contains("no leases") && !text.contains("expiring") && !text.contains("alpha")
    });
    let now = daemon_json(&sandbox);
    assert_eq!(now["state"], "running");
    assert!(
        now["beat_at_micros"].as_i64().unwrap() > started["started_at_micros"].as_i64().unwrap(),
        "the round that freed the slot moved the beat: {started} then {now}"
    );
    drop(daemon);
}
