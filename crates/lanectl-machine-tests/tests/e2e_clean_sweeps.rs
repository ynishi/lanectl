//! `lanectl clean` with a sweep, as a user runs it: a made-up work tree in a
//! temporary directory, and a sweep that is a small shell script the test writes
//! there.
//!
//! A sweep runs only when no build runs anywhere on the machine, and the
//! processes of a machine that runs real builds are not something a fence can
//! keep out: a process whose command cannot be read is not known to be no build
//! whatever the settings say. So these are machine tests: each begins with
//! [`Isolation::from_env`], which fails unless the test is run where the
//! processes of other users are not seen, through `just verify <platform>`.
//! Inside that isolation the settings of every test are still fenced by
//! `lanectl_test_support::fence`, which turns every process pattern of every
//! built-in recipe off and checks that with `config show`, and the one recipe
//! left names `sleep` with a marker no other process has, as
//! `e2e_guard_enforce.rs` and `e2e_clean_tools_guard.rs` fence the guard. Only
//! the `sleep` the test starts can then be a build to the sweep, so the sweep
//! runs when the marker process is absent and is not run while it is there.
//!
//! The sweep is started as `/bin/sh <script> ..`, so a script that was just
//! written is never executed itself. Everything is made inside temporary
//! directories: the sandbox's, and one of the test's own for the script, its
//! log and the directory it frees. No signal is sent
//! to any process but the `sleep` the test itself started, which is killed and
//! reaped when its handle is dropped.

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

use lanectl_test_support::fence::{self, OwnRecipe};
use lanectl_test_support::isolation::{Isolation, lanectl_bin};
use lanectl_test_support::marker::marker;
use lanectl_test_support::{Ran, Sandbox, wait_until};
use serde_json::Value;
use tempfile::TempDir;

/// The settings of the test before the fence: a recipe whose heavy command is
/// `sleep` with the marker of the test, a cleaning that runs for real with
/// every workspace idle at once, and a sweep that is the script of the test.
const CONFIG: &str = r#"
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

/// The table of the recipe that is the test's own: its heavy command is `sleep`
/// with the marker.
const OWN_TABLE: &str =
    "class = \"build\"\nheavy = [{ program = [\"sleep\"], any_arg = [\"@MARKER@\"] }]";

/// What the sweep of the test is made of, in a directory of its own: the script,
/// the log it appends to, and the directory it frees space on.
struct Scratch {
    _dir: TempDir,
    script: PathBuf,
    log: PathBuf,
    frees: PathBuf,
}

impl Scratch {
    fn new(script_body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let script = base.join("sweep.sh");
        fs::write(&script, script_body).unwrap();
        let frees = base.join("frees");
        fs::create_dir(&frees).unwrap();
        Self {
            log: base.join("sweep.log"),
            _dir: dir,
            script,
            frees,
        }
    }

    /// The settings of the test, without the recipe of its own.
    fn settings(&self) -> String {
        CONFIG
            .replace("@SCRIPT@", self.script.to_str().unwrap())
            .replace("@LOG@", self.log.to_str().unwrap())
            .replace("@FREES@", self.frees.to_str().unwrap())
    }
}

/// A sandbox whose settings fence the sweep to `marker` (see
/// `lanectl_test_support::fence`)
/// and give it the script of `scratch`, which gets `log` as its argument.
struct Fenced {
    sandbox: Sandbox,
    marker: String,
    log: PathBuf,
    frees: PathBuf,
    _scratch: Scratch,
}

fn fenced(script_body: &str) -> Fenced {
    let marker = marker(1);
    let scratch = Scratch::new(script_body);
    let sandbox = fence::sandbox(
        lanectl_bin(),
        &scratch.settings(),
        &OwnRecipe {
            name: OWN_RECIPE,
            marker: &marker,
            table: &OWN_TABLE.replace("@MARKER@", &marker),
        },
    )
    // `run` and `clean` ask the daemon.
    .served();
    let ran = sandbox.lanectl(&["config", "show"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.stdout.contains("cleanup.mode = on"), "{}", ran.stdout);
    assert!(
        ran.stdout.contains("cleanup.sweeps = [{ name = \"caches\""),
        "{}",
        ran.stdout
    );
    Fenced {
        sandbox,
        marker,
        log: scratch.log.clone(),
        frees: scratch.frees.clone(),
        _scratch: scratch,
    }
}

/// Waits until the build with the marker is in the process list as `clean`
/// reads it: a dry run, which starts nothing, says the sweep is skipped for one
/// build.
fn wait_until_the_build_is_seen(sandbox: &Sandbox) {
    wait_until("the build to be in the process list", || {
        let (_, json) = clean_json(sandbox, &["--dry-run"]);
        json["sweeps"][0]["skipped"]["builds"] == 1
    });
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
fn clean_json(sandbox: &Sandbox, extra: &[&str]) -> (Ran, Value) {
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
    Isolation::from_env();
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
    Isolation::from_env();
    let test = fenced(&recording(0));
    project_with_a_job(&test.sandbox);
    let mut build = Build::start(&test.marker);
    wait_until_the_build_is_seen(&test.sandbox);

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
    Isolation::from_env();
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
    wait_until_the_build_is_seen(&test.sandbox);
    let (_, json) = clean_json(&test.sandbox, &["--dry-run"]);
    assert_eq!(
        json["sweeps"][0]["skipped"]["why"], "builds_running",
        "{json}"
    );
}

#[test]
fn a_sweep_that_fails_is_told_and_does_not_make_the_command_fail() {
    Isolation::from_env();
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
    Isolation::from_env();
    // Outside the fence: nothing here runs a sweep, and the settings are
    // read and refused, not acted on.
    let scratch = Scratch::new(&recording(0));
    let sandbox = Sandbox::new(lanectl_bin());
    let config = sandbox.path().join("config.toml");
    fs::write(&config, scratch.settings()).unwrap();
    let shown = sandbox.lanectl(&["config", "show", "--origin"]);
    assert_eq!(shown.code, 0, "{shown:?}");
    assert!(
        shown
            .stdout
            .contains("cleanup.sweep_budget = 900s  (default)"),
        "{}",
        shown.stdout
    );
    assert!(
        shown.stdout.contains(&format!(
            "frees = {:?}",
            scratch.frees.display().to_string()
        )),
        "{}",
        shown.stdout
    );

    let base = fs::read_to_string(&config).unwrap();
    let refused = |extra: &str, key: &str| {
        fs::write(&config, format!("{base}\n{extra}\n")).unwrap();
        let ran = sandbox.lanectl(&["config", "show"]);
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
