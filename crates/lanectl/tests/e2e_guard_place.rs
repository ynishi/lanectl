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
store_busy_timeout = 5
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

fn status_text(sandbox: &Sandbox) -> String {
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    ran.stdout
}

fn strays(sandbox: &Sandbox) -> Vec<Value> {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let status: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    status["guard"]["strays"].as_array().unwrap().clone()
}

fn the_stray(sandbox: &Sandbox, pid: u64) -> Option<Value> {
    strays(sandbox)
        .into_iter()
        .find(|build| build["pid"].as_u64() == Some(pid))
}

fn log_lines(sandbox: &Sandbox, pid: u64) -> Vec<Value> {
    let ran = sandbox.lanectl(&["--json", "log", "--kind", "stray_seen"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let log: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    log["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| {
            line["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains(&format!("pid {pid}")))
        })
        .cloned()
        .collect()
}

/// Until the daemon listens, `status` finds no daemon and prints nothing.
fn wait_until_the_daemon_runs(sandbox: &Sandbox) {
    wait_until("the daemon to be running", || {
        sandbox
            .lanectl(&["status"])
            .stdout
            .contains("daemon: running")
    });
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
    wait_until_the_daemon_runs(&sandbox);
    make_known(&sandbox, &workspace);

    let stray = Stray::start(&marker, &below);

    wait_until("the build to be shown outside a lease", || {
        the_stray(&sandbox, stray.pid()).is_some()
    });
    let shown = the_stray(&sandbox, stray.pid()).unwrap();
    assert_eq!(shown["place"], "at", "{shown}");
    assert_eq!(shown["workspace"], workspace.to_str().unwrap(), "{shown}");
    assert_eq!(shown["cwd"], below.to_str().unwrap(), "{shown}");
    let text = status_text(&sandbox);
    assert!(
        text.contains(&format!(
            "  pid {} sleep {marker} (recipe sleeper), outside since ",
            stray.pid()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(", in {}\n", workspace.display())),
        "{text}"
    );

    wait_until("the flagged event to be in the log", || {
        !log_lines(&sandbox, stray.pid()).is_empty()
    });
    let lines = log_lines(&sandbox, stray.pid());
    assert_eq!(lines[0]["kind"], "stray_seen");
    assert_eq!(lines[0]["place"], "at", "{}", lines[0]);
    assert_eq!(lines[0]["workspace"], workspace.to_str().unwrap());
    assert_eq!(lines[0]["cwd"], below.to_str().unwrap());
    let ran = sandbox.lanectl(&["log", "--kind", "stray_seen"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let line = ran
        .stdout
        .lines()
        .find(|line| line.contains(&format!("pid {}", stray.pid())))
        .unwrap();
    assert!(
        line.ends_with(&format!(", in {}", workspace.display())),
        "{line}"
    );
}

#[test]
fn a_stray_outside_every_known_workspace_is_shown_with_its_directory() {
    let marker = marker(2);
    let sandbox = sandbox(&marker);
    let elsewhere = directory(&sandbox, "elsewhere");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let stray = Stray::start(&marker, &elsewhere);

    wait_until("the build to be shown outside a lease", || {
        the_stray(&sandbox, stray.pid()).is_some()
    });
    let shown = the_stray(&sandbox, stray.pid()).unwrap();
    assert_eq!(shown["place"], "at", "{shown}");
    assert_eq!(shown["cwd"], elsewhere.to_str().unwrap(), "{shown}");
    assert!(shown.get("workspace").is_none(), "{shown}");
    let text = status_text(&sandbox);
    assert!(
        text.contains(&format!(", at {}, in no workspace\n", elsewhere.display())),
        "{text}"
    );
    wait_until("the flagged event to be in the log", || {
        !log_lines(&sandbox, stray.pid()).is_empty()
    });
    let lines = log_lines(&sandbox, stray.pid());
    assert_eq!(lines[0]["place"], "at", "{}", lines[0]);
    assert_eq!(lines[0]["cwd"], elsewhere.to_str().unwrap());
    assert!(lines[0].get("workspace").is_none(), "{}", lines[0]);
}

#[test]
fn an_event_that_is_not_the_guards_has_no_place_in_the_json_of_log() {
    let sandbox = sandbox(&marker(3));
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let ran = sandbox.lanectl(&["--json", "log", "--kind", "daemon_started"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    let log: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    let lines = log["lines"].as_array().unwrap();
    assert!(!lines.is_empty(), "{log}");
    for line in lines {
        assert!(line.get("place").is_none(), "{line}");
    }
}
