//! The guard of `lanectl daemon` with `guard.stop_scope = "tree"`, with the real
//! daemon, the real process table and the real stopper.
//!
//! These tests must not be able to touch any process but the ones they start.
//! The machine they run on runs real builds of other sessions, and an enforcing
//! guard stops every build it finds outside a lease. So the settings of every
//! test here turn the heavy commands of the built-in recipes off (`heavy = []`),
//! and the one recipe left names `sh` with a marker no other process has: the
//! number is made from the id of the test process and the time, so only the
//! shells these tests start carry it. A test checks that with `config show`
//! before it starts a daemon, and stops if any recipe but the test's own still
//! has a heavy command. What the guard follows below that shell is what the
//! shell runs and nothing else, which is a `sleep` the test knows by its parent.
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
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{Sandbox, wait_until};
use serde_json::Value;

/// The settings of these tests: short intervals, the guard in `@MODE@` with the
/// scope `@SCOPE@`, the heavy commands of the built-in recipes turned off, and a
/// recipe whose heavy command is `sh` with the marker of the test.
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
stop_scope = "@SCOPE@"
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
heavy = [{ program = ["sh"], any_arg = ["@MARKER@"] }]
"#;

/// The recipe that is the test's own.
const OWN_RECIPE: &str = "sleeper";

/// A number that only these tests give to `sh`: made from the id of this
/// process, the time and `n`, so that no other process on the machine has it.
fn marker(n: u32) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    format!("87{:03}.{nanos}{n}", std::process::id() % 1000)
}

/// A sandbox whose settings name `marker` as the heavy `sh`, set the guard's
/// mode and scope, and turn off the heavy commands of everything else. It is
/// checked before it is returned: a recipe with a heavy command that is not the
/// test's own would make the guard able to stop a build that is not the test's.
fn fenced_sandbox(marker: &str, mode: &str, scope: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    let config = CONFIG
        .replace("@MARKER@", marker)
        .replace("@MODE@", mode)
        .replace("@SCOPE@", scope);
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
    for line in [
        format!("guard.mode = {mode}"),
        format!("guard.stop_scope = {scope}"),
    ] {
        assert!(ran.stdout.contains(&line), "{}", ran.stdout);
    }
    sandbox
}

/// A shell with the marker that runs a `sleep` below it, killed and reaped when
/// dropped, and the `sleep` killed too.
struct Build {
    shell: Child,
    sleeper: u32,
}

impl Build {
    fn start(marker: &str) -> Self {
        let shell = Command::new("sh")
            .args(["-c", "sleep 600 & wait", marker])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let shell_pid = shell.id();
        let mut sleeper = 0;
        wait_until("the shell to have started its sleep", || {
            sleeper = child_of(shell_pid).unwrap_or(0);
            sleeper != 0
        });
        Self { shell, sleeper }
    }

    fn pid(&self) -> u64 {
        u64::from(self.shell.id())
    }

    fn sleeper(&self) -> u64 {
        u64::from(self.sleeper)
    }

    fn shell_runs(&mut self) -> bool {
        self.shell.try_wait().unwrap().is_none()
    }

    fn sleeper_runs(&self) -> bool {
        is_alive(self.sleeper)
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        let _ = self.shell.kill();
        let _ = self.shell.wait();
        let _ = Command::new("kill")
            .args(["-KILL", &self.sleeper.to_string()])
            .stderr(Stdio::null())
            .status();
    }
}

/// The process that is the child of `pid`, if it has one.
fn child_of(pid: u32) -> Option<u32> {
    let out = Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
}

fn is_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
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

fn the_build(list: &Value, pid: u64) -> Option<Value> {
    list.as_array()
        .unwrap()
        .iter()
        .find(|build| build["pid"].as_u64() == Some(pid))
        .cloned()
}

/// How many events of each kind `log` holds: `(stray_seen, stop_asked,
/// process_stopped)`. This is what the guard recorded, counted.
fn recorded(sandbox: &Sandbox) -> (usize, usize, usize) {
    let ran = sandbox.lanectl(&["--json", "log"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let log: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    let count = |kind: &str| {
        log["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|line| line["kind"] == kind)
            .count()
    };
    (
        count("stray_seen"),
        count("stop_asked"),
        count("process_stopped"),
    )
}

fn wait_until_the_daemon_runs(sandbox: &Sandbox) {
    wait_until("the daemon to be running", || {
        status_text(sandbox).contains("daemon: running")
    });
}

#[test]
fn in_shadow_a_process_below_a_build_is_shown_under_it_and_nothing_is_stopped() {
    let marker = marker(1);
    let sandbox = fenced_sandbox(&marker, "shadow", "tree");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let mut build = Build::start(&marker);

    wait_until("the sleep to be shown below the build", || {
        the_build(&guard_json(&sandbox)["strays"], build.sleeper()).is_some()
    });
    // Longer than the confirming time and the grace together.
    sleep(Duration::from_millis(3000));
    assert!(
        build.shell_runs(),
        "a guard that only records stopped the shell"
    );
    assert!(
        build.sleeper_runs(),
        "a guard that only records stopped the sleep"
    );

    let guard = guard_json(&sandbox);
    let below = the_build(&guard["strays"], build.sleeper()).unwrap();
    assert_eq!(below["program"], "sleep", "{below}");
    assert_eq!(below["origin"], "below", "{below}");
    assert_eq!(below["root_pid"].as_u64(), Some(build.pid()), "{below}");
    assert_eq!(below["place"], "not_read", "{below}");
    assert!(below.get("stopping").is_none(), "{below}");
    let shell = the_build(&guard["strays"], build.pid()).unwrap();
    assert!(shell.get("origin").is_none(), "a build of its own: {shell}");
    assert_eq!(guard["strays"].as_array().unwrap().len(), 2, "{guard}");

    let text = status_text(&sandbox);
    assert!(
        text.contains(&format!("below pid {}", build.pid())),
        "{text}"
    );
    let shell_line = text
        .lines()
        .position(|line| line.starts_with(&format!("  pid {} ", build.pid())))
        .unwrap();
    let sleep_line = text
        .lines()
        .position(|line| line.starts_with(&format!("    pid {} ", build.sleeper())))
        .unwrap();
    assert_eq!(
        sleep_line,
        shell_line + 1,
        "under its build, indented:\n{text}"
    );

    assert_eq!(recorded(&sandbox), (2, 0, 0), "two sightings, two events");
}

#[test]
fn in_enforce_with_the_scope_tree_the_build_and_what_is_below_it_are_asked_and_shown_as_stopped() {
    let marker = marker(2);
    let sandbox = fenced_sandbox(&marker, "enforce", "tree");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let mut build = Build::start(&marker);

    wait_until("the shell and the sleep to be stopped", || {
        !build.shell_runs() && !build.sleeper_runs()
    });

    wait_until("both to be shown as stopped", || {
        let guard = guard_json(&sandbox);
        the_build(&guard["recently_cleared"], build.pid()).is_some()
            && the_build(&guard["recently_cleared"], build.sleeper()).is_some()
    });
    let guard = guard_json(&sandbox);
    assert!(guard["strays"].as_array().unwrap().is_empty(), "{guard}");
    let shell = the_build(&guard["recently_cleared"], build.pid()).unwrap();
    let below = the_build(&guard["recently_cleared"], build.sleeper()).unwrap();
    assert_eq!(shell["end"], "stopped_graceful", "{shell}");
    assert_eq!(below["end"], "stopped_graceful", "{below}");
    assert_eq!(below["origin"], "below", "{below}");
    assert_eq!(below["root_pid"].as_u64(), Some(build.pid()), "{below}");

    assert_eq!(
        recorded(&sandbox),
        (2, 2, 2),
        "a build and a process below it: two sightings, and each one's three events"
    );
}

#[test]
fn in_enforce_with_the_default_scope_the_process_below_the_build_is_left_alone() {
    let marker = marker(3);
    let sandbox = fenced_sandbox(&marker, "enforce", "process");
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let mut build = Build::start(&marker);

    wait_until("the shell to be stopped", || !build.shell_runs());
    wait_until("the shell to be shown as stopped", || {
        the_build(&guard_json(&sandbox)["recently_cleared"], build.pid()).is_some()
    });
    // Longer than the confirming time and the grace together.
    sleep(Duration::from_millis(3000));

    assert!(
        build.sleeper_runs(),
        "the scope process stops the build only"
    );
    let guard = guard_json(&sandbox);
    assert!(
        the_build(&guard["strays"], build.sleeper()).is_none(),
        "{guard}"
    );
    assert!(
        the_build(&guard["recently_cleared"], build.sleeper()).is_none(),
        "{guard}"
    );
    assert_eq!(recorded(&sandbox), (1, 1, 1), "the build alone");
}

/// The settings of the measurement below: the built-in recipes, as they are,
/// and the guard in `shadow` with the scope `tree` and short times, so that a
/// process that lives for half a second is counted: the count is the most a
/// build can cost, not what the default times would record.
const MEASURING_CONFIG: &str = r#"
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
stop_scope = "tree"
confirm_after = 0.5
"#;

/// A measurement, not a check: how many sightings and events the guard records
/// for a real `cargo test` of this workspace, in `shadow` with the scope `tree`
/// and the shortest times. Nothing is stopped (the mode is `shadow`), and the
/// recipes are the built-in ones, so every build of every session on the machine
/// is seen as well; the numbers are of the whole machine's builds during the
/// run, which is more than the one measured. It is left out of a normal run
/// because it runs a `cargo test` of its own:
///
/// ```text
/// cargo test -p lanectl --test e2e_guard_tree -- --ignored --nocapture
/// ```
#[test]
#[ignore = "a measurement: it runs a nested cargo test"]
fn a_real_cargo_test_below_the_guard_in_shadow_records_how_many_rows() {
    let sandbox = Sandbox::new();
    fs::write(sandbox.path().join("config.toml"), MEASURING_CONFIG).unwrap();
    let _daemon = sandbox.start(&["daemon"]);
    wait_until_the_daemon_runs(&sandbox);

    let mut cargo = Command::new("cargo")
        .args(["test", "-p", "lanectl", "--test", "e2e_guard_enforce"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while cargo.try_wait().unwrap().is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(240),
            "the nested cargo test did not end"
        );
        sleep(Duration::from_millis(200));
    }
    sleep(Duration::from_millis(1500));

    let ran = sandbox.lanectl(&["--json", "log", "--limit", "1000"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let log: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    let lines = log["lines"].as_array().unwrap();
    let seen = |place: &str| {
        lines
            .iter()
            .filter(|line| line["kind"] == "stray_seen" && line["place"] == place)
            .count()
    };
    let below = seen("not_read");
    let of_their_own = lines
        .iter()
        .filter(|line| line["kind"] == "stray_seen")
        .count()
        - below;
    let events = lines.len();
    eprintln!(
        "nested cargo test of e2e_guard_enforce, shadow + tree, confirm_after 0.5 s: \
         {} s; stray_seen of a build of its own: {of_their_own}; stray_seen of a process \
         below one: {below}; every event of the guard and the daemon: {events}",
        started.elapsed().as_secs()
    );
    assert!(
        below < 300,
        "{below} processes below a build were recorded: the number of sightings kept and \
         the way `status` shows the ended ones are to be decided again before this ships"
    );
}
