//! A cleaning tool below a hold, under an enforcing guard: the guard covers
//! what the tool starts for as long as the hold lasts, and still stops a build
//! that nothing holds. The real daemon, the real process table and the real
//! stopper, fenced as `e2e_guard_enforce.rs` fences them.
//!
//! These tests must not be able to touch any process but the ones they start.
//! The machine they run on runs real builds of other sessions, and an
//! enforcing guard stops every build it finds outside a lease. So the settings
//! of every test here turn the process patterns of the built-in recipes off,
//! and the one recipe left names `sleep` with a marker no other process has, so
//! only the `sleep`s these tests start carry it. `lanectl_test_support::fence` does that and
//! checks it with `config show` before the test starts a daemon. The tool is a
//! script the test writes into its temporary directory, run by `/bin/sh`; it
//! starts the marker `sleep` and waits for it, and a watchdog of its own ends
//! that `sleep` after forty seconds, so a test that fails leaves nothing
//! behind. The only signals the test sends are to the `lanectl clean` it
//! started.
//!
//! The guard of this test sees every process of the machine, so it is a machine
//! test: it begins with [`Isolation::from_env`], which fails unless the test is
//! run where the processes of other users are not seen, through
//! `just verify <platform>`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use lanectl_test_support::fence::{self, OwnRecipe};
use lanectl_test_support::isolation::{Isolation, lanectl_bin};
use lanectl_test_support::marker::marker;
use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

const SIGTERM: i32 = 15;

/// The settings of the test before the fence: short intervals, the guard
/// enforcing, a recipe whose heavy command is `sleep` with the marker of the
/// test, a cleaning that removes for real, and the built-in recipe of Rust
/// projects cleaned by the tool the test writes.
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

# The tool is given to the built-in cargo recipe, which is what this test is
# about; the fence does not name it.
[recipes.cargo.clean]
tool = { program = "/bin/sh", args = ["@TOOL@", "{workspace}"], scope = "workspace" }
"#;

/// The recipe that is the test's own.
const OWN_RECIPE: &str = "sleeper";

/// The table of the recipe that is the test's own: its heavy command is `sleep`
/// with the marker.
const OWN_TABLE: &str =
    "class = \"build\"\nheavy = [{ program = [\"sleep\"], any_arg = [\"@MARKER@\"] }]";

/// A sandbox whose settings fence the guard to `marker` (see
/// `lanectl_test_support::fence`) and give the recipe `cargo` the tool `tool`.
fn fenced_sandbox(marker: &str, tool: &Path) -> Sandbox {
    let body = CONFIG
        .replace("@MARKER@", marker)
        .replace("@TOOL@", tool.to_str().unwrap());
    let sandbox = fence::sandbox(
        lanectl_bin(),
        &body,
        &OwnRecipe {
            name: OWN_RECIPE,
            marker,
            table: &OWN_TABLE.replace("@MARKER@", marker),
        },
    );
    let ran = sandbox.lanectl(&["config", "show"]);
    assert_eq!(ran.code, 0, "{ran:?}");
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
    Isolation::from_env();
    let marker = marker(1);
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
