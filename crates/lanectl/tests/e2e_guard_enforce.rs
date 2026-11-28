//! The guard of `lanectl daemon` in the mode `enforce`, with the real daemon, the
//! real process table and the real stopper.
//!
//! These tests must not be able to touch any process but the ones they start.
//! The machine they run on runs real builds of other sessions, and an
//! enforcing guard stops every build it finds outside a lease. So the settings
//! of every test here turn the heavy commands of the built-in recipes off
//! (`heavy = []`), and the one recipe left names `sleep` with a marker no other
//! process has: the number is made from the id of the test process and the
//! time, so only the `sleep`s these tests start carry it. A test checks that
//! with `config show` before it starts a daemon, and stops if any recipe but
//! the test's own still has a heavy command.
//!
//! The settings give the guard a tick of 0.2 s, a confirming time of 0.5 s and
//! a grace of 2 s, so that no test waits more than a few seconds.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

#[allow(
    dead_code,
    reason = "each test crate uses a different part of the shared sandbox"
)]
mod common;

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{Sandbox, wait_until};
use serde_json::Value;

const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

/// The settings of these tests: short intervals, the guard in `@MODE@`, the
/// heavy commands of the built-in recipes turned off, and a recipe whose heavy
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
stop_grace = 2

[recipes.cargo]
heavy = []

[recipes.dotnet]
heavy = []

[recipes.gradle]
heavy = []

[recipes.node]
heavy = []

[recipes.sleeper]
class = "build"
heavy = [{ program = ["sleep"], any_arg = ["@MARKER@"] }]
"#;

/// The recipe that is the test's own.
const OWN_RECIPE: &str = "sleeper";

/// A number that only these tests give to `sleep`: made from the id of this
/// process, the time and `n`, so that no other process on the machine has it.
fn marker(n: u32) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    format!("86{:03}.{nanos}{n}", std::process::id() % 1000)
}

/// A sandbox whose settings name `marker` as the heavy `sleep`, set the guard's
/// `mode`, and turn off the heavy commands of everything else. It is checked
/// before it is returned: a recipe with a heavy command that is not the test's
/// own would make the guard able to stop a build that is not the test's.
fn fenced_sandbox(marker: &str, mode: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    let config = CONFIG.replace("@MARKER@", marker).replace("@MODE@", mode);
    fs::write(sandbox.path().join("config.toml"), config).unwrap();

    let ran = sandbox.lanectl(&["config", "show"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let mut own_seen = false;
    for line in ran.stdout.lines() {
        let Some(rest) = line.strip_prefix("recipes.") else {
            continue;
        };
        let Some((recipe, value)) = rest.split_once(".heavy = ") else {
            continue;
        };
        if recipe == OWN_RECIPE {
            assert!(value.contains(marker), "{line}");
            assert_eq!(value.matches("program").count(), 1, "{line}");
            own_seen = true;
        } else {
            assert!(
                value.starts_with("[]"),
                "the recipe {recipe} still has a heavy command, and an enforcing guard \
                 could stop a real build: {line}"
            );
        }
    }
    assert!(own_seen, "the test's own recipe is not in the settings");
    let mode_line = format!("guard.mode = {mode}");
    assert!(ran.stdout.contains(&mode_line), "{}", ran.stdout);
    sandbox
}

/// A `sleep` with the marker that nothing leases, killed and reaped when
/// dropped. It may ignore the gentle request, as a build that does not end
/// when it is asked to.
struct Stray {
    child: Child,
}

impl Stray {
    fn start(marker: &str) -> Self {
        Self::from(Command::new("sleep").arg(marker).spawn_quietly())
    }

    /// A `sleep` that has its SIGTERM ignored: `exec` keeps the ignoring.
    fn start_ignoring_the_gentle_request(marker: &str) -> Self {
        Self::from(
            Command::new("sh")
                .args(["-c", &format!("trap '' TERM; exec sleep {marker}")])
                .spawn_quietly(),
        )
    }

    fn from(child: Child) -> Self {
        Self { child }
    }

    fn pid(&self) -> u64 {
        u64::from(self.child.id())
    }

    /// The signal that ended the process, once it has ended.
    fn ended_by(&mut self) -> Option<i32> {
        self.child.try_wait().unwrap().and_then(|s| s.signal())
    }

    fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Stray {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

trait SpawnQuietly {
    fn spawn_quietly(&mut self) -> Child;
}

impl SpawnQuietly for Command {
    fn spawn_quietly(&mut self) -> Child {
        self.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }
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

/// The builds of a list of `status --json` that are `sleep`s, with their pid.
fn sleeps(list: &Value, pid: u64) -> Vec<&Value> {
    list.as_array()
        .unwrap()
        .iter()
        .filter(|build| build["program"] == "sleep" && build["pid"].as_u64() == Some(pid))
        .collect()
}

fn wait_until_the_daemon_runs(sandbox: &Sandbox) {
    wait_until("the daemon to be running", || {
        status_text(sandbox).contains("daemon: running")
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
fn a_build_outside_a_lease_is_asked_to_stop_and_is_shown_as_stopped() {
    let marker = marker(1);
    let sandbox = fenced_sandbox(&marker, "enforce");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);
    assert!(status_text(&sandbox).contains("guard: enforce, "));

    let mut stray = Stray::start(&marker);

    wait_until("the build to be stopped", || !stray.is_running());
    assert_eq!(stray.ended_by(), Some(SIGTERM), "asked gently, not killed");

    wait_until("the build to be shown as stopped", || {
        let guard = guard_json(&sandbox);
        !sleeps(&guard["recently_cleared"], stray.pid()).is_empty()
    });
    let guard = guard_json(&sandbox);
    assert!(sleeps(&guard["strays"], stray.pid()).is_empty(), "{guard}");
    let cleared = sleeps(&guard["recently_cleared"], stray.pid())[0].clone();
    assert_eq!(cleared["end"], "stopped_graceful", "{cleared}");
    let text = status_text(&sandbox);
    assert!(
        text.contains("it was asked to stop (graceful) and is gone"),
        "{text}"
    );
}

#[test]
fn a_build_that_does_not_end_when_asked_is_forced_after_the_grace() {
    let marker = marker(2);
    let sandbox = fenced_sandbox(&marker, "enforce");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let mut stray = Stray::start_ignoring_the_gentle_request(&marker);

    // It was asked gently, ignores that, and is listed as being stopped.
    wait_until("the build to be shown as asked to stop", || {
        let guard = guard_json(&sandbox);
        sleeps(&guard["strays"], stray.pid())
            .first()
            .is_some_and(|build| build["stopping"]["state"] == "asked")
    });
    assert!(stray.is_running(), "the gentle request was not ignored");
    let text = status_text(&sandbox);
    assert!(text.contains("asked to stop (graceful) at "), "{text}");

    wait_until("the build to be forced to stop", || !stray.is_running());
    assert_eq!(stray.ended_by(), Some(SIGKILL));

    wait_until("the build to be shown as stopped", || {
        let guard = guard_json(&sandbox);
        !sleeps(&guard["recently_cleared"], stray.pid()).is_empty()
    });
    let guard = guard_json(&sandbox);
    let cleared = sleeps(&guard["recently_cleared"], stray.pid())[0].clone();
    assert_eq!(cleared["end"], "stopped_forced", "{cleared}");
}

#[test]
fn a_build_below_run_is_never_asked_to_stop() {
    let marker = marker(3);
    let sandbox = fenced_sandbox(&marker, "enforce");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let run = sandbox.start(&["run", "--", "sleep", &marker]);
    wait_until("the run to hold a lease", || {
        status_text(&sandbox).contains("build  command")
    });

    // Several ticks and the confirming time, and the grace, with the build running.
    sleep(Duration::from_millis(3000));

    let guard = guard_json(&sandbox);
    assert!(guard["strays"].as_array().unwrap().is_empty(), "{guard}");
    assert!(
        guard["recently_cleared"].as_array().unwrap().is_empty(),
        "{guard}"
    );
    terminate(run.id());
    run.finish();
}

#[test]
fn in_the_mode_shadow_the_same_build_is_shown_and_left_running() {
    let marker = marker(4);
    let sandbox = fenced_sandbox(&marker, "shadow");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let mut stray = Stray::start(&marker);

    wait_until("the build to be shown outside a lease", || {
        !sleeps(&guard_json(&sandbox)["strays"], stray.pid()).is_empty()
    });
    // Longer than the confirming time and the grace together.
    sleep(Duration::from_millis(3500));
    assert!(stray.is_running(), "a guard that only records stopped it");
    let guard = guard_json(&sandbox);
    let build = sleeps(&guard["strays"], stray.pid())[0].clone();
    assert!(build.get("stopping").is_none(), "{build}");
    assert!(status_text(&sandbox).contains("guard: shadow, "));
}
