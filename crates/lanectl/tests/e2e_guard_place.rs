//! Where the guard found a stray, as a person reads it: `status` says it in the
//! line of the build, and `log` says it in the line of the event, in the
//! workspace when the build works in one lanectl knows and in its own directory
//! when it does not. The JSON of both says it with `place`, `cwd` and
//! `workspace`.
//!
//! The guard runs in `shadow` here, so nothing is stopped. The recipe names
//! `sleep <marker>` as its heavy command, as `e2e_guard` does, and each test
//! has a marker of its own because the daemon reads the whole machine's
//! process table.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use lanectl_test_support::marker::marker;
use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

const CONFIG: &str = r#"
[timing]
heartbeat_interval = 0.2
heartbeat_within = 5
poll_interval = 0.1
waiter_stale_after = 5
wait_timeout = 10
signal_grace = 1
daemon_tick = 1
guard_tick = 0.2

[guard]
mode = "shadow"
confirm_after = 0.5

[recipes.sleeper]
class = "build"
heavy = [{ program = ["sleep"], any_arg = ["@MARKER@"] }]
"#;

/// A `sleep` with the marker, started in `dir`, killed and reaped when dropped.
struct Stray {
    child: Child,
}

impl Stray {
    fn start(marker: &str, dir: &Path) -> Self {
        let child = Command::new("sleep")
            .arg(marker)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self { child }
    }

    fn pid(&self) -> u64 {
        u64::from(self.child.id())
    }
}

impl Drop for Stray {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sandbox(marker: &str) -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    fs::write(
        sandbox.path().join("config.toml"),
        CONFIG.replace("@MARKER@", marker),
    )
    .unwrap();
    sandbox
}

/// A directory of the sandbox under its resolved name, as the process table
/// resolves a working directory.
fn directory(sandbox: &Sandbox, name: &str) -> PathBuf {
    let dir = sandbox.path().join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::canonicalize(dir).unwrap()
}

fn strays(sandbox: &Sandbox) -> Vec<Value> {
    sandbox.status()["guard"]["strays"]
        .as_array()
        .unwrap()
        .clone()
}

fn the_stray(sandbox: &Sandbox, pid: u64) -> Option<Value> {
    strays(sandbox)
        .into_iter()
        .find(|build| build["subject"]["process"]["pid"].as_u64() == Some(pid))
}

/// The `stray_seen` events of `log` for the process `pid`.
fn log_lines(sandbox: &Sandbox, pid: u64) -> Vec<Value> {
    sandbox.json(&["log", "--kind", "stray_seen"])["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line.get("Watch"))
        .map(|watch| watch["event"].clone())
        .filter(|event| event["process"]["pid"].as_u64() == Some(pid))
        .collect()
}

/// The place an event recorded: `{"cwd", "workspace"}`.
fn recorded_at(event: &Value) -> Value {
    event["place"]["recorded"]["at"].clone()
}

/// A job has run in `workspace`, so lanectl knows it.
fn make_known(sandbox: &Sandbox, workspace: &Path) {
    let ran = sandbox.lanectl(&[
        "run",
        "--workspace",
        workspace.to_str().unwrap(),
        "--",
        "true",
    ]);
    assert_eq!(ran.code, 0, "{ran:?}");
}

#[test]
fn a_stray_in_a_known_workspace_is_shown_with_the_workspace_in_status_and_in_log() {
    let marker = marker(1);
    let sandbox = sandbox(&marker);
    let workspace = directory(&sandbox, "project");
    let below = directory(&sandbox, "project/crates");
    let _daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();
    make_known(&sandbox, &workspace);

    let stray = Stray::start(&marker, &below);

    wait_until("the build to be shown outside a lease", || {
        the_stray(&sandbox, stray.pid()).is_some()
    });
    let shown = the_stray(&sandbox, stray.pid()).unwrap();
    let at = recorded_at(&shown["subject"]);
    assert_eq!(at["workspace"], workspace.to_str().unwrap(), "{shown}");
    assert_eq!(at["cwd"], below.to_str().unwrap(), "{shown}");
    assert_eq!(shown["subject"]["recipe"], "sleeper", "{shown}");

    wait_until("the flagged event to be in the log", || {
        !log_lines(&sandbox, stray.pid()).is_empty()
    });
    let lines = log_lines(&sandbox, stray.pid());
    assert_eq!(lines[0]["type"], "stray_seen");
    let at = recorded_at(&lines[0]);
    assert_eq!(at["workspace"], workspace.to_str().unwrap(), "{}", lines[0]);
    assert_eq!(at["cwd"], below.to_str().unwrap(), "{}", lines[0]);
}

#[test]
fn a_stray_outside_every_known_workspace_is_shown_with_its_directory() {
    let marker = marker(2);
    let sandbox = sandbox(&marker);
    let elsewhere = directory(&sandbox, "elsewhere");
    let _daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

    let stray = Stray::start(&marker, &elsewhere);

    wait_until("the build to be shown outside a lease", || {
        the_stray(&sandbox, stray.pid()).is_some()
    });
    let shown = the_stray(&sandbox, stray.pid()).unwrap();
    assert_eq!(
        recorded_at(&shown["subject"])["cwd"],
        elsewhere.to_str().unwrap(),
        "{shown}"
    );
    assert!(shown.get("workspace").is_none(), "{shown}");
    wait_until("the flagged event to be in the log", || {
        !log_lines(&sandbox, stray.pid()).is_empty()
    });
    let lines = log_lines(&sandbox, stray.pid());
    let at = recorded_at(&lines[0]);
    assert_eq!(at["cwd"], elsewhere.to_str().unwrap(), "{}", lines[0]);
    assert!(at["workspace"].is_null(), "{}", lines[0]);
}

#[test]
fn an_event_that_is_not_the_guards_has_no_place_in_the_json_of_log() {
    let sandbox = sandbox(&marker(3));
    let _daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

    let log = sandbox.json(&["log", "--kind", "daemon_started"]);

    let lines = log["lines"].as_array().unwrap();
    assert!(!lines.is_empty(), "{log}");
    for line in lines {
        assert!(line["Watch"]["event"].get("place").is_none(), "{line}");
    }
}
