//! The daemon's server, as `status` reaches it: the daemon writes where it
//! listens into its state directory, `status` asks it there, and a `status`
//! with no daemon to reach reads the store itself as before.
//!
//! Which path answered is told by the settings comparison: a daemon compares
//! its settings with its own reading and finds no difference, while a `status`
//! that reads the store itself compares them with the caller's. A caller with
//! `LANECTL_GUARD_MODE=off` against a daemon that runs `shadow` therefore sees
//! `differs` empty only when the daemon answered.
//!
//! Every daemon listens on port 0 (the default `daemon.listen`), so the tests
//! run in parallel; a test waits for the address file, never for a time.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::Command;

use lanectl_test_support::{CONFIG, Guard, Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

fn addr_file(sandbox: &Sandbox) -> PathBuf {
    sandbox.path().join("state").join("daemon.addr")
}

/// Starts a daemon and waits until it has written where it listens and
/// `status` says it runs.
fn start_daemon(sandbox: &Sandbox) -> Guard {
    let daemon = sandbox.start(&["daemon"]);
    let file = addr_file(sandbox);
    wait_until("the daemon's address file", || {
        // arch-lint: allow(no-sync-io) reason="a test looks for a file a child process makes; no runtime is involved"
        file.exists()
    });
    wait_until("the daemon to be running", || {
        status_json(sandbox, &[])["daemon"]["state"] == "running"
    });
    daemon
}

fn addr_of(sandbox: &Sandbox) -> SocketAddr {
    fs::read_to_string(addr_file(sandbox))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// `status --json` with the variables `env` added to the sandbox's.
fn status_json(sandbox: &Sandbox, env: &[(&str, &str)]) -> Value {
    let mut command = sandbox.command(&["status", "--json"]);
    command.envs(env.iter().copied());
    let ran = sandbox.spawn(command).finish();
    assert_eq!(ran.code, 0, "{ran:?}");
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

fn terminate(daemon: Guard) {
    let sent = Command::new("kill")
        .args(["-TERM", &daemon.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
}

/// A caller whose guard mode differs from the daemon's (`shadow`).
const CALLER: [(&str, &str); 1] = [("LANECTL_GUARD_MODE", "off")];

#[test]
fn status_is_answered_by_the_daemon_and_read_from_the_store_once_the_daemon_is_gone() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = start_daemon(&sandbox);
    let pid = daemon.id();

    let answered = status_json(&sandbox, &CALLER);
    assert_eq!(answered["daemon"]["state"], "running", "{answered}");
    assert_eq!(answered["daemon"]["pid"], pid, "{answered}");
    assert_eq!(
        answered["daemon"]["settings"]["from"], "daemon",
        "{answered}"
    );
    assert_eq!(
        answered["daemon"]["settings"]["differs"],
        serde_json::json!([]),
        "the daemon compares its settings with its own reading: {answered}"
    );
    let mut command = sandbox.command(&["status"]);
    command.envs(CALLER);
    let text = sandbox.spawn(command).finish();
    assert_eq!(text.code, 0, "{text:?}");
    assert!(
        text.stdout
            .contains("  settings: the daemon's, the same as this call reads"),
        "{text:?}"
    );

    terminate(daemon);

    assert!(
        !addr_file(&sandbox).exists(),
        "the daemon removes its address file when it stops"
    );
    let read = status_json(&sandbox, &CALLER);
    assert_eq!(read["daemon"]["state"], "not_running", "{read}");
}

#[test]
fn the_same_call_without_the_address_file_reads_the_store_and_sees_its_own_settings_differ() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = start_daemon(&sandbox);
    assert_eq!(
        status_json(&sandbox, &CALLER)["daemon"]["settings"]["differs"],
        serde_json::json!([])
    );

    fs::remove_file(addr_file(&sandbox)).unwrap();

    let read = status_json(&sandbox, &CALLER);
    assert_eq!(read["daemon"]["state"], "running", "{read}");
    assert_eq!(
        read["daemon"]["settings"]["differs"],
        serde_json::json!([{
            "key": "guard.mode",
            "daemon": "shadow",
            "here": "off",
            "daemon_text": "shadow",
            "here_text": "off"
        }]),
        "{read}"
    );
    terminate(daemon);
}

#[test]
fn status_without_a_daemon_reads_the_store_as_before() {
    let sandbox = Sandbox::new(LANECTL);

    let ran = sandbox.lanectl(&["status"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.stdout.contains("daemon: never started"), "{ran:?}");
    assert_eq!(status_json(&sandbox, &[])["daemon"]["state"], "never_ran");
}

#[test]
fn an_address_file_left_by_a_daemon_that_is_gone_is_the_same_as_no_daemon() {
    let sandbox = Sandbox::new(LANECTL);
    assert_eq!(sandbox.lanectl(&["status"]).code, 0);
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    fs::write(addr_file(&sandbox), format!("{closed}\n")).unwrap();

    let ran = sandbox.lanectl(&["status"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.stdout.contains("daemon: never started"), "{ran:?}");
}

#[test]
fn a_daemon_that_cannot_listen_does_not_start() {
    let sandbox = Sandbox::new(LANECTL);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    fs::write(
        sandbox.path().join("config.toml"),
        format!("{CONFIG}\n[daemon]\nlisten = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();

    let ran = sandbox.lanectl(&["daemon"]);

    assert_eq!(ran.code, 125, "{ran:?}");
    assert!(
        ran.stderr.contains(&format!(
            "the daemon's server could not listen on 127.0.0.1:{port}"
        )),
        "{ran:?}"
    );
    assert!(!addr_file(&sandbox).exists());
    let status = sandbox.lanectl(&["status"]);
    assert!(
        status.stdout.contains("daemon: never started"),
        "{status:?}"
    );
    drop(taken);
}

#[test]
fn two_daemons_listen_on_two_ports_and_each_answers_for_its_own_state() {
    let first = Sandbox::new(LANECTL);
    let second = Sandbox::new(LANECTL);
    let first_daemon = start_daemon(&first);
    let second_daemon = start_daemon(&second);

    assert_ne!(addr_of(&first), addr_of(&second));
    assert!(addr_of(&first).ip().is_loopback());
    assert_eq!(status_json(&first, &[])["daemon"]["pid"], first_daemon.id());
    assert_eq!(
        status_json(&second, &[])["daemon"]["pid"],
        second_daemon.id()
    );

    terminate(first_daemon);
    terminate(second_daemon);
}

/// The leases the daemon shows, by id.
fn leases(sandbox: &Sandbox) -> Vec<String> {
    status_json(sandbox, &[])["lanes"][0]["leases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|lease| lease["lease"].as_str().unwrap().to_owned())
        .collect()
}

/// A `run` whose command says it started by making `started`, then runs until
/// `go` is there.
fn start_held_run(sandbox: &Sandbox) -> (Guard, PathBuf, PathBuf) {
    let started = sandbox.path().join("started");
    let go = sandbox.path().join("go");
    let script = r#"touch "$0"; while [ ! -e "$1" ]; do sleep 0.05; done"#;
    let run = sandbox.start(&[
        "run",
        "--owner",
        "agent-a",
        "--",
        "sh",
        "-c",
        script,
        started.to_str().unwrap(),
        go.to_str().unwrap(),
    ]);
    // arch-lint: allow(no-sync-io) reason="a test polls for a file a child process makes; no runtime is involved"
    wait_until("the command to start", || started.exists());
    (run, started, go)
}

#[test]
fn a_run_keeps_its_slot_and_its_command_when_the_daemon_restarts() {
    let sandbox = Sandbox::new(LANECTL);
    let first = start_daemon(&sandbox);
    let (run, _, go) = start_held_run(&sandbox);
    let held = leases(&sandbox);
    assert_eq!(held.len(), 1, "{held:?}");

    terminate(first);
    let second = start_daemon(&sandbox);
    // A new grant waits until the run has come back, and the run holds the
    // slot again: the same lease.
    let busy = sandbox.lanectl(&["acquire", "--owner", "b", "--ttl", "600", "next"]);
    assert_eq!(busy.code, 2, "{busy:?}");
    assert!(busy.stderr.contains("(by agent-a)"), "{busy:?}");
    assert_eq!(leases(&sandbox), held);

    fs::write(&go, "").unwrap();
    let ran = run.finish();
    assert_eq!(ran.code, 0, "the command went on: {ran:?}");
    // The new daemon recorded the end: the slot is free.
    let free = sandbox.lanectl(&["acquire", "--owner", "b", "--ttl", "600", "next"]);
    assert_eq!(free.code, 0, "{free:?}");
    terminate(second);
}

#[test]
fn a_run_past_its_max_hold_is_stopped_and_gives_its_slot_back() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = start_daemon(&sandbox);
    let started = sandbox.path().join("started");
    let run = sandbox.start(&[
        "run",
        "--owner",
        "agent-a",
        "--max-hold",
        "2",
        "--",
        "sh",
        "-c",
        r#"touch "$0"; sleep 60"#,
        started.to_str().unwrap(),
    ]);
    // arch-lint: allow(no-sync-io) reason="a test polls for a file a child process makes; no runtime is involved"
    wait_until("the command to start", || started.exists());
    let status = status_json(&sandbox, &[]);
    assert_eq!(
        status["lanes"][0]["leases"][0]["max_hold"],
        serde_json::json!({"kind": "within", "secs": 2.0}),
        "status shows the limit: {status}"
    );

    let ran = run.finish();

    assert_eq!(ran.code, 123, "{ran:?}");
    assert!(
        ran.stderr.contains("past its limit of 2s (max_hold)"),
        "{ran:?}"
    );
    assert!(leases(&sandbox).is_empty(), "the slot was given back");
    terminate(daemon);
}

#[test]
fn a_run_whose_connection_is_gone_loses_its_slot() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = start_daemon(&sandbox);
    let (run, _, go) = start_held_run(&sandbox);
    assert_eq!(leases(&sandbox).len(), 1);

    let killed = Command::new("kill")
        .args(["-KILL", &run.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    drop(run);
    wait_until("the slot to be free", || leases(&sandbox).is_empty());
    // The command the run started is not the daemon's to stop.
    fs::write(&go, "").unwrap();
    terminate(daemon);
}
