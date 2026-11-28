//! `lanectl clean` with a sweep, as a user runs it: a made-up work tree in a
//! temporary directory, and a sweep that is a small shell script the test writes
//! there.
//!
//! A sweep runs only when no build runs anywhere on the machine, and the machine
//! these tests run on runs real builds of other sessions. So no test here depends
//! on there being no build with the built-in recipes: the settings of every test
//! turn the heavy commands of every built-in recipe off (`heavy = []`), and the
//! one recipe left names `sleep` with a marker no other process has (made from
//! the id of the test process and the time), exactly as `e2e_guard_enforce.rs`
//! and `e2e_clean_tools_guard.rs` fence the guard. The test checks that with
//! `config show` before it runs anything, and stops if any recipe but its own
//! still has a heavy command. Only the `sleep` the test starts can then be a
//! build to the sweep, so the sweep runs when the marker process is absent and
//! is not run while it is there.
//!
//! The sweep is started as `/bin/sh <script> ..`, so a script that was just
//! written is never executed itself. Everything is made inside the sandbox's
//! temporary directory, and lanectl is pointed at no other. No signal is sent
//! to any process but the `sleep` the test itself started, which is killed and
//! reaped when its handle is dropped.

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
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::Sandbox;
use serde_json::Value;

/// The settings of the test: the heavy commands of the built-in recipes off, a
/// recipe whose heavy command is `sleep` with the marker of the test, a cleaning
/// that runs for real with every workspace idle at once, and a sweep that is the
/// script of the test.
const CONFIG: &str = r#"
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

[cleanup]
mode = "on"
idle_after = 0

[[cleanup.sweeps]]
name = "caches"
program = "/bin/sh"
args = ["@SCRIPT@", "@LOG@"]
frees = "@FREES@"
"#;

/// The recipe that is the test's own.
const OWN_RECIPE: &str = "sleeper";

/// A number that only one test gives to `sleep`: made from the id of this
/// process, the time and a count of the numbers this process has given, so that
/// no other process on the machine has it and no other test of this file does.
/// The time alone is not enough: the clock ticks coarsely, so five threads
/// that draw together often draw the same number (half of the rounds, when
/// measured), and the `sleep` of one test would be a build to the sweep of
/// another.
fn marker() -> String {
    static GIVEN: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let given = GIVEN.fetch_add(1, Ordering::Relaxed);
    format!("87{:03}.{nanos}9{given}", std::process::id() % 1000)
}

/// A sandbox whose settings fence the sweep to `marker` and give it the script
/// `script`, which gets `log` as its argument. Checked before it is returned: a
/// recipe with a heavy command that is not the test's own would make a build of
/// another session stop the sweep.
struct Fenced {
    sandbox: Sandbox,
    marker: String,
    log: PathBuf,
    frees: PathBuf,
}

fn fenced(script_body: &str) -> Fenced {
    let marker = marker();
    let sandbox = Sandbox::new();
    let frees = fs::canonicalize(sandbox.work_dir()).unwrap();
    let script = sandbox.path().join("sweep.sh");
    fs::write(&script, script_body).unwrap();
    let log = sandbox.path().join("sweep.log");
    let config = CONFIG
        .replace("@MARKER@", &marker)
        .replace("@SCRIPT@", script.to_str().unwrap())
        .replace("@LOG@", log.to_str().unwrap())
        .replace("@FREES@", frees.to_str().unwrap());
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
            assert!(value.contains(&marker), "{line}");
            assert_eq!(value.matches("program").count(), 1, "{line}");
            own_seen = true;
        } else {
            assert!(
                value.starts_with("[]"),
                "the recipe {recipe} still has a heavy command, and a build of another \
                 session could stop the sweep: {line}"
            );
        }
    }
    assert!(own_seen, "the test's own recipe is not in the settings");
    assert!(ran.stdout.contains("cleanup.mode = on"), "{}", ran.stdout);
    assert!(
        ran.stdout.contains("cleanup.sweeps = [{ name = \"caches\""),
        "{}",
        ran.stdout
    );
    Fenced {
        sandbox,
        marker,
        log,
        frees,
    }
}

/// A script that records that it ran and the directory it ran in, and ends with
/// `status`.
fn recording(status: i32) -> String {
    format!("echo ran >> \"$1\"\npwd -P >> \"$1\"\nexit {status}\n")
}

/// A `sleep` with the marker, which is a build to the sweep. Killed and reaped
/// when dropped.
struct Build {
    child: Child,
}

impl Build {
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

    /// Ends it, so that it is no longer a build: the one process the test
    /// started.
    fn end(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A work tree lanectl has run a job in: a project with a `Cargo.toml`.
fn project_with_a_job(sandbox: &Sandbox) -> PathBuf {
    let project = sandbox.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let ran = sandbox.lanectl(&[
        "run",
        "--workspace",
        project.to_str().unwrap(),
        "--",
        "true",
    ]);
    assert_eq!(ran.code, 0, "{ran:?}");
    fs::canonicalize(project).unwrap()
}

/// The `status --json` object.
fn status_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

/// What `lanectl clean` with these arguments says as JSON, from one run. A
/// process whose command cannot be read for a moment (one between `fork` and
/// `exec`) makes the answer "not known"; the use case looks again, a fraction of
/// a second apart, so a run on a machine with nothing in it that is a build is
/// not told "not known", and this does not make the run again to hide it.
fn clean_json(sandbox: &Sandbox, extra: &[&str]) -> (common::Ran, Value) {
    let mut args = vec!["--json", "clean"];
    args.extend_from_slice(extra);
    let ran = sandbox.lanectl(&args);
    assert_eq!(ran.code, 0, "{ran:?}");
    let json: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    (ran, json)
}

fn log_lines(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

#[test]
fn a_sweep_runs_in_the_directory_it_frees_when_nothing_builds_and_says_so_and_holds_nothing_after()
{
    let test = fenced(&recording(0));
    let project = project_with_a_job(&test.sandbox);

    let (ran, json) = clean_json(&test.sandbox, &[]);

    assert_eq!(
        log_lines(&test.log),
        ["ran".to_owned(), test.frees.display().to_string()],
        "the sweep ran once, in the directory it frees space on"
    );
    let sweep = &json["sweeps"][0];
    assert_eq!(sweep["name"], "caches");
    assert_eq!(sweep["program"], "/bin/sh");
    assert_eq!(sweep["end"], "exited");
    assert_eq!(sweep["code"], 0);
    assert!(
        json["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["workspace"] == project.to_str().unwrap()),
        "the work tree was looked at as well: {json}"
    );
    assert!(
        status_json(&test.sandbox)["cleaning"]
            .as_array()
            .unwrap()
            .is_empty(),
        "every hold was released"
    );

    let text = test.sandbox.lanectl(&["clean"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(
        text.stdout.contains("sweep caches  /bin/sh ")
            && text.stdout.contains("ended with status 0"),
        "{}",
        text.stdout
    );
    assert!(text.stdout.contains("ran 1 sweeps"), "{}", text.stdout);
    assert!(ran.stderr.is_empty(), "{ran:?}");
}

#[test]
fn a_sweep_is_not_run_while_a_build_runs_and_is_run_when_it_ends() {
    let test = fenced(&recording(0));
    project_with_a_job(&test.sandbox);
    let mut build = Build::start(&test.marker);
    // The process has been started: it is in the table once it has an image.
    sleep(Duration::from_millis(300));

    let (_, json) = clean_json(&test.sandbox, &[]);

    let sweep = &json["sweeps"][0];
    assert_eq!(sweep["skipped"]["why"], "builds_running", "{json}");
    assert_eq!(sweep["skipped"]["builds"], 1, "{json}");
    assert!(log_lines(&test.log).is_empty(), "the sweep did not run");
    let text = test.sandbox.lanectl(&["clean"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(
        text.stdout.contains("not run: a build runs on the machine"),
        "{}",
        text.stdout
    );
    assert!(
        status_json(&test.sandbox)["cleaning"]
            .as_array()
            .unwrap()
            .is_empty(),
        "the holds taken for it were released"
    );

    build.end();
    let (_, json) = clean_json(&test.sandbox, &[]);

    assert_eq!(json["sweeps"][0]["end"], "exited", "{json}");
    assert_eq!(log_lines(&test.log).len(), 2, "it ran once, now");
}

#[test]
fn a_dry_run_says_it_would_run_the_sweep_and_starts_nothing() {
    let test = fenced(&recording(0));
    project_with_a_job(&test.sandbox);

    let (_, json) = clean_json(&test.sandbox, &["--dry-run"]);

    assert_eq!(json["sweeps"][0]["would_run"], true, "{json}");
    assert!(log_lines(&test.log).is_empty(), "nothing was started");
    let text = test.sandbox.lanectl(&["clean", "--dry-run"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(
        text.stdout.contains("sweep caches  /bin/sh ") && text.stdout.contains(": would run"),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout.contains("would run 1 sweeps"),
        "{}",
        text.stdout
    );

    // With a build running, a dry run decides as a real run does.
    let _build = Build::start(&test.marker);
    sleep(Duration::from_millis(300));
    let (_, json) = clean_json(&test.sandbox, &["--dry-run"]);
    assert_eq!(
        json["sweeps"][0]["skipped"]["why"], "builds_running",
        "{json}"
    );
}

#[test]
fn a_sweep_that_fails_is_told_and_does_not_make_the_command_fail() {
    let test = fenced(&recording(3));
    project_with_a_job(&test.sandbox);

    let (_, json) = clean_json(&test.sandbox, &[]);

    assert_eq!(json["sweeps"][0]["end"], "exited", "{json}");
    assert_eq!(json["sweeps"][0]["code"], 3, "{json}");
    let text = test.sandbox.lanectl(&["clean"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(
        text.stdout.contains("failed: it ended with status 3"),
        "{}",
        text.stdout
    );
    assert!(
        status_json(&test.sandbox)["cleaning"]
            .as_array()
            .unwrap()
            .is_empty(),
        "the holds were released although it failed"
    );
}

#[test]
fn a_sweep_is_shown_by_config_and_a_wrong_one_is_refused_naming_its_key() {
    let test = fenced(&recording(0));
    let shown = test.sandbox.lanectl(&["config", "show", "--origin"]);
    assert_eq!(shown.code, 0, "{shown:?}");
    assert!(
        shown
            .stdout
            .contains("cleanup.sweep_budget = 900s  (default)"),
        "{}",
        shown.stdout
    );
    assert!(
        shown
            .stdout
            .contains(&format!("frees = {:?}", test.frees.display().to_string())),
        "{}",
        shown.stdout
    );

    let config = test.sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    let refused = |extra: &str, key: &str| {
        fs::write(&config, format!("{base}\n{extra}\n")).unwrap();
        let ran = test.sandbox.lanectl(&["config", "show"]);
        assert_eq!(ran.code, 125, "{extra}: {ran:?}");
        assert!(ran.stderr.contains(key), "{extra}: {}", ran.stderr);
    };
    refused(
        "[[cleanup.sweeps]]\nname = \"x\"\nprogram = \"free-caches\"\nfrees = \"/\"",
        "cleanup.sweeps[1].program",
    );
    refused(
        "[[cleanup.sweeps]]\nname = \"x\"\nprogram = \"/bin/true\"\nfrees = \"relative\"",
        "cleanup.sweeps[1].frees",
    );
    refused(
        "[[cleanup.sweeps]]\nname = \"x\"\nprogram = \"/bin/true\"\nargs = [\"{workspace}\"]\nfrees = \"/\"",
        "cleanup.sweeps[1].args",
    );
    refused(
        "[[cleanup.sweeps]]\nname = \"x\"\nprogram = \"/bin/true\"\nfrees = \"/\"\nblocked_by = [\"gradel\"]",
        "cleanup.sweeps[1].blocked_by",
    );
    refused(
        "[[cleanup.sweeps]]\nname = \"x\"\nprogram = \"/bin/true\"",
        "cleanup.sweeps[1].frees",
    );
}
