//! The guard of `lanectl daemon` with `guard.stop_scope = "tree"`, with the real
//! daemon, the real process table and the real stopper.
//!
//! These tests must not be able to touch any process but the ones they start.
//! The machine they run on runs real builds of other sessions, and an enforcing
//! guard stops every build it finds outside a lease. So the settings of every
//! test here turn the process patterns of the built-in recipes off, and the one
//! recipe left names `sh` with a marker no other process has, so only the shells
//! these tests start carry it. `lanectl_test_support::fence` does that and checks it with
//! `config show` before a test starts a daemon. What the guard follows below
//! that shell is what the shell runs and nothing else, which is a `sleep` the
//! test knows by its parent.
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

use std::fs;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use lanectl_test_support::fence::{self, OwnRecipe};
use lanectl_test_support::marker::marker;
use lanectl_test_support::{Sandbox, setting, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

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
daemon_tick = 1
guard_tick = 0.2

[guard]
mode = "@MODE@"
stop_scope = "@SCOPE@"
confirm_after = 0.5
stop_grace = 2
"#;

/// The recipe that is the test's own.
const OWN_RECIPE: &str = "sleeper";

/// The table of the recipe that is the test's own: its heavy command is `sh`
/// with the marker.
const OWN_TABLE: &str =
    "class = \"build\"\nheavy = [{ program = [\"sh\"], any_arg = [\"@MARKER@\"] }]";

/// A sandbox whose settings name `marker` as the heavy `sh`, set the guard's
/// mode and scope, and are fenced (see `lanectl_test_support::fence`): a build of another
/// session cannot make the guard stop it.
fn fenced_sandbox(marker: &str, mode: &str, scope: &str) -> Sandbox {
    let body = CONFIG
        .replace("@MARKER@", marker)
        .replace("@MODE@", mode)
        .replace("@SCOPE@", scope);
    let sandbox = fence::sandbox(
        LANECTL,
        &body,
        &OwnRecipe {
            name: OWN_RECIPE,
            marker,
            table: &OWN_TABLE.replace("@MARKER@", marker),
        },
    );
    let shown = sandbox.json(&["config", "show"]);
    assert_eq!(setting(&shown, "guard.mode").0, mode);
    assert_eq!(setting(&shown, "guard.stop_scope").0, scope);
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

/// The `guard` object of `status`.
fn guard_json(sandbox: &Sandbox) -> Value {
    sandbox.status()["guard"].clone()
}

/// The events of the daemon in `log` with `args`.
fn watch_events(sandbox: &Sandbox, args: &[&str]) -> Vec<Value> {
    let mut all = vec!["log"];
    all.extend_from_slice(args);
    sandbox.json(&all)["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line.get("Watch"))
        .map(|watch| watch["event"].clone())
        .collect()
}

fn the_build(list: &Value, pid: u64) -> Option<Value> {
    list.as_array()
        .unwrap()
        .iter()
        .find(|build| build["subject"]["process"]["pid"].as_u64() == Some(pid))
        .cloned()
}

/// How many events of each kind `log` holds: `(stray_seen, stop_asked,
/// process_stopped)`. This is what the guard recorded, counted.
fn recorded(sandbox: &Sandbox) -> (usize, usize, usize) {
    let events = watch_events(sandbox, &[]);
    let count = |kind: &str| events.iter().filter(|event| event["type"] == kind).count();
    (
        count("stray_seen"),
        count("stop_asked"),
        count("process_stopped"),
    )
}

#[test]
fn in_shadow_a_process_below_a_build_is_shown_under_it_and_nothing_is_stopped() {
    let marker = marker(1);
    let sandbox = fenced_sandbox(&marker, "shadow", "tree");
    let _daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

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
    let subject = &below["subject"];
    assert_eq!(subject["command"]["program"], "sleep", "{below}");
    assert_eq!(
        subject["origin"]["below"]["root"]["pid"].as_u64(),
        Some(build.pid()),
        "{below}"
    );
    assert_eq!(
        subject["place"]["recorded"]["unknown"], "not_read",
        "{below}"
    );
    assert!(below.get("stopping").is_none(), "{below}");
    let shell = the_build(&guard["strays"], build.pid()).unwrap();
    assert!(shell.get("origin").is_none(), "a build of its own: {shell}");
    assert_eq!(guard["strays"].as_array().unwrap().len(), 2, "{guard}");

    assert_eq!(recorded(&sandbox), (2, 0, 0), "two sightings, two events");
}

#[test]
fn in_enforce_with_the_scope_tree_the_build_and_what_is_below_it_are_asked_and_shown_as_stopped() {
    let marker = marker(2);
    let sandbox = fenced_sandbox(&marker, "enforce", "tree");
    let _daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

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
    let graceful = serde_json::json!({"stopped": {"by": "graceful"}});
    assert_eq!(shell["state"]["ended"]["end"], graceful, "{shell}");
    assert_eq!(below["state"]["ended"]["end"], graceful, "{below}");
    assert_eq!(
        below["subject"]["origin"]["below"]["root"]["pid"].as_u64(),
        Some(build.pid()),
        "{below}"
    );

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
    sandbox.wait_until_daemon_runs();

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
    let sandbox = Sandbox::new(LANECTL);
    fs::write(sandbox.path().join("config.toml"), MEASURING_CONFIG).unwrap();
    let _daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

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

    let lines = watch_events(&sandbox, &["--limit", "1000"]);
    let seen: Vec<&Value> = lines
        .iter()
        .filter(|event| event["type"] == "stray_seen")
        .collect();
    let below = seen
        .iter()
        .filter(|event| event["origin"].to_string().contains("below"))
        .count();
    let of_their_own = seen.len() - below;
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
