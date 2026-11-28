//! A cleaning tool below a hold, under an enforcing guard: the guard covers
//! what the tool starts for as long as the hold lasts, and still stops a build
//! that nothing holds. The real daemon, the real process table and the real
//! stopper, fenced exactly as `e2e_guard_enforce.rs` fences them.
//!
//! These tests must not be able to touch any process but the ones they start.
//! The machine they run on runs real builds of other sessions, and an
//! enforcing guard stops every build it finds outside a lease. So the settings
//! of every test here turn the heavy commands of the built-in recipes off
//! (`heavy = []`), and the one recipe left names `sleep` with a marker no other
//! process has: the number is made from the id of the test process and the
//! time, so only the `sleep`s these tests start carry it. The test checks that
//! with `config show` before it starts a daemon, and stops if any recipe but
//! the test's own still has a heavy command. The tool is a script the test
//! writes into its temporary directory, run by `/bin/sh`; it starts the marker
//! `sleep` and waits for it, and a watchdog of its own ends that `sleep` after
//! forty seconds, so a test that fails leaves nothing behind. The only
//! signals the test sends are to the `lanectl clean` it started.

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
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{Sandbox, wait_until};
use serde_json::Value;

const SIGTERM: i32 = 15;

/// The settings of the test: short intervals, the guard enforcing, the heavy
/// commands of the built-in recipes turned off, a recipe whose heavy command is
/// `sleep` with the marker of the test, a cleaning that removes for real, and
/// the recipe `cargo` cleaned by the tool the test writes.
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
mode = "enforce"
confirm_after = 0.5
stop_grace = 2

[cleanup]
mode = "on"
idle_after = 0

[recipes.cargo]
heavy = []

[recipes.cargo.clean]
tool = { program = "/bin/sh", args = ["@TOOL@", "{workspace}"], scope = "workspace" }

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

/// A number that only this test gives to `sleep`: made from the id of this
/// process and the time, so that no other process on the machine has it.
fn marker() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    format!("86{:03}.{nanos}7", std::process::id() % 1000)
}

/// A sandbox whose settings fence the guard to `marker` and give the recipe
/// `cargo` the tool `tool`. It is checked before it is returned: a recipe with
/// a heavy command that is not the test's own would make the guard able to
/// stop a build that is not the test's.
fn fenced_sandbox(marker: &str, tool: &Path) -> Sandbox {
    let sandbox = Sandbox::new();
    let config = CONFIG
        .replace("@MARKER@", marker)
        .replace("@TOOL@", tool.to_str().unwrap());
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
    assert!(
        ran.stdout.contains("guard.mode = enforce"),
        "{}",
        ran.stdout
    );
    assert!(ran.stdout.contains("cleanup.mode = on"), "{}", ran.stdout);
    sandbox
}

/// A `sleep` with the marker that nothing holds, killed and reaped when
/// dropped.
struct Stray {
    child: Child,
}

impl Stray {
    fn start(marker: &str) -> Self {
        Self {
            child: Command::new("sleep")
                .arg(marker)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        }
    }

    fn pid(&self) -> u64 {
        u64::from(self.child.id())
    }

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

fn status_text(sandbox: &Sandbox) -> String {
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    ran.stdout
}

/// The `status --json` object.
fn status_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

/// The builds of a list of `status --json` that are `sleep`s, with their pid.
fn sleeps(list: &Value, pid: u64) -> Vec<&Value> {
    list.as_array()
        .unwrap()
        .iter()
        .filter(|build| build["program"] == "sleep" && build["pid"].as_u64() == Some(pid))
        .collect()
}

/// Whether the process `pid` exists, asked of `ps`, which sends it nothing.
fn alive(pid: u64) -> bool {
    Command::new("ps")
        .args(["-p", &pid.to_string()])
        .stdout(Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn what_a_tool_starts_under_a_hold_is_covered_while_a_build_nothing_holds_is_stopped() {
    let marker = marker();
    let scratch = tempfile::tempdir().unwrap();
    let started = scratch.path().join("started.txt");
    let pid_file = scratch.path().join("sleeper.pid");
    let tool = scratch.path().join("tool.sh");
    fs::write(
        &tool,
        format!(
            "sleep {marker} &\nS=$!\n( sleep 40; kill $S 2>/dev/null ) &\necho $S > {pid}\necho started > {started}\nwait $S\n",
            pid = pid_file.display(),
            started = started.display()
        ),
    )
    .unwrap();
    let sandbox = fenced_sandbox(&marker, &tool);
    let _daemon = sandbox.start(&["daemon"]);
    wait_until("the daemon to be running", || {
        status_text(&sandbox).contains("daemon: running")
    });

    // A work tree lanectl has run a job in, and a cleaning that runs the tool.
    let project = sandbox.path().join("project");
    fs::create_dir_all(project.join("target")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let job = sandbox.lanectl(&[
        "run",
        "--workspace",
        project.to_str().unwrap(),
        "--",
        "true",
    ]);
    assert_eq!(job.code, 0, "{job:?}");
    let clean = sandbox.start(&["clean"]);
    wait_until("the tool to start", || {
        fs::symlink_metadata(&started).is_ok()
    });
    let tools_sleep: u64 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        status_json(&sandbox)["cleaning"].as_array().unwrap().len(),
        1,
        "the tool runs under the hold"
    );

    // The control: the same sleep, started by the test and held by nothing.
    let mut stray = Stray::start(&marker);
    wait_until("the build nothing holds to be stopped", || {
        !stray.is_running()
    });
    assert_eq!(stray.ended_by(), Some(SIGTERM), "asked gently, not killed");

    // Longer than the confirming time and the grace together, with the guard
    // looking at every tick: what the tool started was never flagged.
    sleep(Duration::from_millis(3500));
    assert!(
        alive(tools_sleep),
        "the guard stopped what the tool started"
    );
    let guard = status_json(&sandbox)["guard"].clone();
    assert!(sleeps(&guard["strays"], tools_sleep).is_empty(), "{guard}");
    assert!(
        sleeps(&guard["recently_cleared"], tools_sleep).is_empty(),
        "{guard}"
    );
    assert_eq!(
        sleeps(&guard["recently_cleared"], stray.pid()).len(),
        1,
        "the control was stopped and is shown as stopped: {guard}"
    );

    // The signal ends the cleaning, which asks its tool to end: the tool, and
    // the sleep it started in its group, are gone, and no hold is left.
    let sent = Command::new("kill")
        .args(["-TERM", &clean.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let ran = clean.finish();
    assert_eq!(ran.code, 128 + SIGTERM, "{ran:?}");
    wait_until("what the tool started to be gone", || !alive(tools_sleep));
    assert!(
        status_json(&sandbox)["cleaning"]
            .as_array()
            .unwrap()
            .is_empty(),
        "no hold is left"
    );
}
