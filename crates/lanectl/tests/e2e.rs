//! The `lanectl` binary, run as a user runs it: exit codes, output and the
//! behaviour that only real processes show (signals, a holder that dies, two
//! processes competing for one slot).
//!
//! Each test has a [`lanectl_test_support::Sandbox`] of its own, so the tests share nothing
//! and run in parallel.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;
use std::time::{Duration, Instant};

use lanectl_test_support::{Sandbox, finish, redact, wait_until};
use serde_json::json;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

#[test]
fn run_of_a_command_that_succeeds_exits_0() {
    let sandbox = Sandbox::new(LANECTL).served();
    let ran = sandbox.lanectl(&["run", "--", "true"]);
    assert_eq!(ran.code, 0, "{ran:?}");
}

#[test]
fn run_exits_with_the_code_of_the_command() {
    let sandbox = Sandbox::new(LANECTL).served();
    let ran = sandbox.lanectl(&["run", "--", "sh", "-c", "exit 7"]);
    assert_eq!(ran.code, 7, "{ran:?}");
}

#[test]
fn run_of_a_command_that_does_not_exist_exits_127_and_says_why() {
    let sandbox = Sandbox::new(LANECTL).served();
    let ran = sandbox.lanectl(&["run", "--", "lanectl-no-such-command"]);
    assert_eq!(ran.code, 127, "{ran:?}");
    assert_eq!(ran.json()["NotStarted"]["failure"], "not_found", "{ran:?}");
}

#[test]
fn run_of_a_file_without_execute_permission_exits_126() {
    let sandbox = Sandbox::new(LANECTL).served();
    let script = sandbox.path().join("not-executable");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
    let ran = sandbox.lanectl(&["run", "--", script.to_str().unwrap()]);
    assert_eq!(ran.code, 126, "{ran:?}");
}

#[test]
fn run_of_a_command_ended_by_a_signal_exits_128_plus_the_signal() {
    let sandbox = Sandbox::new(LANECTL).served();
    let terminated = sandbox.lanectl(&["run", "--", "sh", "-c", "kill -TERM $$"]);
    assert_eq!(terminated.code, 143, "{terminated:?}");
    let killed = sandbox.lanectl(&["run", "--", "sh", "-c", "kill -KILL $$"]);
    assert_eq!(killed.code, 137, "{killed:?}");
}

#[test]
fn a_sigterm_sent_to_run_reaches_the_command_and_ends_with_143() {
    let sandbox = Sandbox::new(LANECTL).served();
    let marker = sandbox.path().join("started");
    let script = r#"touch "$0"; exec sleep 30"#;
    let marker_path = marker.to_str().unwrap();
    let run = sandbox.start(&["run", "--", "sh", "-c", script, marker_path]);
    // arch-lint: allow(no-sync-io) reason="a test polls for a file a child process makes; no runtime is involved"
    wait_until("the command to start", || marker.exists());
    let began = Instant::now();
    let sent = Command::new("kill")
        .args(["-TERM", &run.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let ran = run.finish();
    assert_eq!(ran.code, 143, "{ran:?}");
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "the command was not stopped by the signal"
    );
}

#[test]
fn a_usage_error_exits_125_not_clap_s_2() {
    let sandbox = Sandbox::new(LANECTL);
    let unknown = sandbox.lanectl(&["run", "--no-such-flag", "--", "true"]);
    assert_eq!(unknown.code, 125, "{unknown:?}");
    assert!(unknown.stderr.contains("--no-such-flag"), "{unknown:?}");
    let no_holder = sandbox.lanectl(&["acquire", "--owner", "a", "work"]);
    assert_eq!(no_holder.code, 125, "{no_holder:?}");
    assert!(no_holder.stderr.contains("--pid"), "{no_holder:?}");
}

#[test]
fn help_exits_0_and_lists_the_commands() {
    let sandbox = Sandbox::new(LANECTL);
    let ran = sandbox.lanectl(&["--help"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    for command in ["run", "acquire", "release", "heartbeat", "status", "config"] {
        assert!(ran.stdout.contains(command), "{command} missing: {ran:?}");
    }
}

#[test]
fn acquire_prints_the_lease_and_a_second_acquire_of_the_class_exits_2() {
    let sandbox = Sandbox::new(LANECTL).served();
    let first = sandbox.lanectl(&["acquire", "--owner", "a", "--ttl", "600", "first"]);
    assert_eq!(first.code, 0, "{first:?}");
    let id = first.json()["Granted"]["lease"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(id.len(), 36, "{first:?}");
    let second = sandbox.lanectl(&["acquire", "--owner", "b", "--ttl", "600", "second"]);
    assert_eq!(second.code, 2, "{second:?}");
    assert_eq!(
        second.json()["Busy"]["reason"],
        json!({"NoFreeSlot": {"holders": ["a"]}}),
        "{second:?}"
    );
}

#[test]
fn release_gives_the_slot_back_once_and_says_so_the_second_time() {
    let sandbox = Sandbox::new(LANECTL).served();
    let id = sandbox.hold("a");
    let first = sandbox.lanectl(&["release", "--lease", &id, "--result", "built"]);
    assert_eq!(first.code, 0, "{first:?}");
    assert_eq!(
        first.json()["Released"]["job"]["state"]["end"],
        json!({"released": {"result": "built"}})
    );
    let again = sandbox.lanectl(&["release", "--lease", &id]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(again.json(), json!("AlreadyReleased"));
    let unknown = sandbox.lanectl(&["release", "--lease", "0192f3a0-0000-7000-8000-000000000000"]);
    assert_eq!(unknown.code, 1, "{unknown:?}");
    assert_eq!(unknown.json(), json!("NotFound"));
    let slot = sandbox.lanectl(&["acquire", "--owner", "b", "--ttl", "600", "next"]);
    assert_eq!(slot.code, 0, "the released slot is free: {slot:?}");
}

#[test]
fn heartbeat_renews_a_lease_until_it_is_released() {
    let sandbox = Sandbox::new(LANECTL).served();
    let id = sandbox.hold("a");
    let renewed = sandbox.lanectl(&["heartbeat", "--lease", &id]);
    assert_eq!(renewed.code, 0, "{renewed:?}");
    assert_eq!(renewed.json()["Renewed"]["core"]["id"], id.as_str());
    let released = sandbox.lanectl(&["release", "--lease", &id]);
    assert_eq!(released.code, 0, "{released:?}");
    let ended = sandbox.lanectl(&["heartbeat", "--lease", &id]);
    assert_eq!(ended.code, 1, "{ended:?}");
    assert_eq!(ended.json(), json!({"Ended": "released"}));
}

/// Two `acquire`s of the one `build` slot, started together.
fn race_for_the_slot(sandbox: &Sandbox) {
    let args = |owner| ["acquire", "--owner", owner, "--ttl", "600", "race"];
    let first = sandbox.command(&args("a")).spawn().unwrap();
    let second = sandbox.command(&args("b")).spawn().unwrap();
    let (first, second) = (finish(first), finish(second));
    let mut codes = [first.code, second.code];
    codes.sort_unstable();
    assert_eq!(codes, [0, 2], "{first:?} {second:?}");
}

#[test]
fn two_processes_acquiring_at_once_get_one_slot_between_them() {
    let sandbox = Sandbox::new(LANECTL).served();
    let created = sandbox.lanectl(&["status"]);
    assert_eq!(created.code, 0, "{created:?}");
    race_for_the_slot(&sandbox);
}

#[test]
fn two_processes_acquiring_at_once_from_a_new_store_get_one_slot_between_them() {
    race_for_the_slot(&Sandbox::new(LANECTL).served());
}

#[test]
fn a_command_that_asks_the_daemon_stops_with_125_and_says_how_to_start_one_when_none_runs() {
    let sandbox = Sandbox::new(LANECTL);
    for argv in [
        &["run", "--", "true"][..],
        &["acquire", "--owner", "a", "--ttl", "600", "work"],
        &["release", "--lease", "0192f3a0-0000-7000-8000-000000000000"],
        &[
            "heartbeat",
            "--lease",
            "0192f3a0-0000-7000-8000-000000000000",
        ],
        &["wait", "--owner", "a"],
        &["clean", "--dry-run"],
        &["worktrees", "--dry-run"],
        &["status"],
        &["history"],
        &["log"],
        &["inbox", "--owner", "a"],
        &["keep", ".", "--owner", "a"],
        &["unkeep", ".", "--owner", "a"],
    ] {
        let ran = sandbox.lanectl(argv);
        assert_eq!(ran.code, 125, "{argv:?}: {ran:?}");
        assert_eq!(ran.stdout, "", "{argv:?}: {ran:?}");
        assert!(
            ran.stderr.contains("no daemon answers"),
            "{argv:?}: {ran:?}"
        );
        assert!(
            ran.stderr.contains("lanectl service install"),
            "{argv:?}: {ran:?}"
        );
    }
    // None of these opens a store: without a daemon nothing is made.
    assert!(!sandbox.path().join("state").join("state.json").exists());
}

#[test]
fn the_slot_of_a_dead_holder_is_taken_by_the_next_acquire() {
    let sandbox = Sandbox::new(LANECTL).served();
    let mut holder = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = holder.id().to_string();
    let held = sandbox.lanectl(&["acquire", "--owner", "a", "--pid", &pid, "build"]);
    assert_eq!(held.code, 0, "{held:?}");
    let busy = sandbox.lanectl(&["acquire", "--owner", "b", "--ttl", "600", "next"]);
    assert_eq!(busy.code, 2, "the holder is alive: {busy:?}");
    holder.kill().unwrap();
    holder.wait().unwrap();
    let reclaimed = sandbox.lanectl(&["acquire", "--owner", "b", "--ttl", "600", "next"]);
    assert_eq!(reclaimed.code, 0, "the holder is gone: {reclaimed:?}");
}

#[test]
fn run_that_waits_longer_than_its_wait_timeout_exits_124() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("a");
    let began = Instant::now();
    let ran = sandbox.lanectl(&["run", "--wait-timeout", "1", "--", "true"]);
    assert_eq!(ran.code, 124, "{ran:?}");
    assert!(began.elapsed() >= Duration::from_secs(1));
    assert_eq!(ran.json()["Cancelled"]["end"], "Timeout", "{ran:?}");
}

#[test]
fn run_prints_how_the_command_ended() {
    let sandbox = Sandbox::new(LANECTL).served();
    let run = sandbox.lanectl(&["run", "--", "sh", "-c", "exit 3"]);
    assert_eq!(run.code, 3, "{run:?}");
    assert_eq!(run.json(), json!({"Ran": {"exited": 3}}));
}

#[test]
fn status_shows_the_holder_and_the_line() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");
    let waiter = sandbox.start(&[
        "acquire",
        "--owner",
        "beta",
        "--ttl",
        "600",
        "--wait",
        "--wait-timeout",
        "30",
        "--priority",
        "5",
        "queued work",
    ]);
    wait_until("the second request to join the line", || {
        sandbox.status()["waiting"] != json!([])
    });
    let mut status = sandbox.status();
    assert_eq!(status["daemon"]["state"], "running", "{status}");
    status.as_object_mut().unwrap().remove("daemon");
    let pretty = serde_json::to_string_pretty(&status).unwrap();
    insta::assert_snapshot!("status_json", redact(&pretty));
    drop(waiter);
}

#[test]
fn config_show_origin_names_the_layer_of_each_value() {
    let sandbox = Sandbox::new(LANECTL);
    let plain = sandbox.json(&["config", "show"]);
    assert!(
        plain
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["layer"].is_null()),
        "{plain}"
    );
    let origin = sandbox.json(&["config", "show", "--origin"]);
    insta::assert_snapshot!(
        "config_show_origin",
        serde_json::to_string_pretty(&origin).unwrap()
    );
}
