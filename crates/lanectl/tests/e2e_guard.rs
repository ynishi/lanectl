//! The guard of `lanectl daemon`, as a service manager would run it: a build
//! started without `lanectl run` is shown by `status` as outside a lease, a
//! build below `lanectl run` is not, and what ends is shown as cleared.
//!
//! The recipe of these tests names `sleep <marker>` as its heavy command, so
//! they do not depend on a build tool, and the settings give the guard a tick
//! of 0.2 s and a confirming time of 0.5 s, so that no test waits more than a
//! few seconds. The daemon reads the process table of the whole machine, which
//! the tests of this file share, and every real build on it (the `cargo test`
//! that runs these tests is one): each test therefore has a marker of its own,
//! and looks only at the processes that carry it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use lanectl_test_support::marker::marker;
use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// The settings of these tests: the short intervals of every sandbox, a guard
/// that looks every 0.2 s and flags after 0.5 s, and a recipe whose heavy
/// command is `sleep` with the marker of the test.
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
mode = "@MODE@"
confirm_after = 0.5

[recipes.sleeper]
class = "build"
heavy = [{ program = ["sleep"], any_arg = ["@MARKER@"] }]
"#;

/// A `sleep` with the marker that nothing leases, killed and reaped when
/// dropped.
struct Stray {
    child: Child,
}

impl Stray {
    fn start(marker: &str) -> Self {
        let child = Command::new("sleep")
            .arg(marker)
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

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Stray {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A sandbox whose settings name `marker` as the heavy `sleep` and set the
/// guard's `mode`.
fn sandbox(marker: &str, mode: &str) -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let config = CONFIG.replace("@MARKER@", marker).replace("@MODE@", mode);
    fs::write(sandbox.path().join("config.toml"), config).unwrap();
    sandbox
}

fn status_text(sandbox: &Sandbox) -> String {
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    ran.stdout
}

/// The `guard` object of `status --json`.
fn guard_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let status: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    status["guard"].clone()
}

/// The process ids of the `sleep`s in a list of builds of `status --json`.
fn sleeps(list: &Value) -> Vec<u64> {
    list.as_array()
        .unwrap()
        .iter()
        .filter(|build| build["program"] == "sleep")
        .map(|build| build["pid"].as_u64().unwrap())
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

fn terminate(pid: u32) {
    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
}

#[test]
fn a_build_started_without_run_is_shown_as_outside_a_lease_and_cleared_when_it_ends() {
    let marker = marker(1);
    let sandbox = sandbox(&marker, "shadow");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);
    assert!(sleeps(&guard_json(&sandbox)["strays"]).is_empty());

    let mut stray = Stray::start(&marker);

    wait_until("the build to be shown outside a lease", || {
        sleeps(&guard_json(&sandbox)["strays"]).contains(&stray.pid())
    });
    let text = status_text(&sandbox);
    assert!(text.contains("guard: shadow, "), "{text}");
    assert!(text.contains(" outside a lease\n"), "{text}");
    assert!(
        text.contains(&format!(
            "  pid {} sleep {marker} (recipe sleeper), outside since ",
            stray.pid()
        )),
        "{text}"
    );

    stray.kill();

    wait_until("the build to be shown as cleared", || {
        let guard = guard_json(&sandbox);
        sleeps(&guard["recently_cleared"]).contains(&stray.pid())
            && !sleeps(&guard["strays"]).contains(&stray.pid())
    });
    let text = status_text(&sandbox);
    assert!(text.contains("recently cleared\n"), "{text}");
    assert!(
        text.contains(&format!(
            "  pid {} sleep {marker} (recipe sleeper)",
            stray.pid()
        )),
        "{text}"
    );
    assert!(text.contains("(it ended)"), "{text}");
    let guard = guard_json(&sandbox);
    let cleared = guard["recently_cleared"]
        .as_array()
        .unwrap()
        .iter()
        .find(|build| build["pid"].as_u64() == Some(stray.pid()))
        .unwrap();
    assert_eq!(cleared["end"], "exited_itself");
}

#[test]
fn a_build_below_run_is_not_shown_and_is_counted_below_its_lease() {
    let marker = marker(2);
    let sandbox = sandbox(&marker, "shadow");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let run = sandbox.start(&["run", "--", "sleep", &marker]);
    wait_until(
        "the run to hold a lease and the guard to count its build",
        || {
            let text = status_text(&sandbox);
            text.contains("build  command") && text.contains("build entries seen in")
        },
    );

    // Several ticks and the confirming time, with the build running.
    sleep(Duration::from_millis(1500));

    let guard = guard_json(&sandbox);
    assert!(sleeps(&guard["strays"]).is_empty(), "{guard}");
    assert!(sleeps(&guard["recently_cleared"]).is_empty(), "{guard}");
    let loads = guard["loads"].as_array().unwrap();
    assert_eq!(loads.len(), 1, "{guard}");
    assert_eq!(loads[0]["max_entries"], 1, "{guard}");
    assert_eq!(loads[0]["work"], "command", "{guard}");
    assert_eq!(loads[0]["ticks_shared"], 0, "{guard}");
    let text = status_text(&sandbox);
    assert!(!text.contains(&format!("sleep {marker}")), "{text}");

    terminate(run.id());
    run.finish();
}

#[test]
fn with_the_guard_off_nothing_is_recorded() {
    let marker = marker(3);
    let sandbox = sandbox(&marker, "off");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);
    let _stray = Stray::start(&marker);
    sleep(Duration::from_millis(1500));

    let text = status_text(&sandbox);

    assert!(text.contains("guard: off\n"), "{text}");
    let guard = guard_json(&sandbox);
    assert_eq!(guard["mode"], "off");
    assert!(sleeps(&guard["strays"]).is_empty(), "{guard}");
    assert!(guard["strays"].as_array().unwrap().is_empty(), "{guard}");
}
