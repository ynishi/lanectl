//! `lanectl clean` with a tool, as a user runs it: a made-up work tree in a
//! temporary directory, and a tool that is a small shell script the test
//! writes there.
//!
//! The tool is started as `/bin/sh <script> ..`, so a script that was just
//! written is never executed itself. Everything is made inside the sandbox's
//! temporary directory, and lanectl is pointed at no other; the only process
//! signalled is the `lanectl clean` the test started.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// A sandbox whose settings file has `lines` after a `[cleanup]` table that
/// cleans for real and treats every workspace as idle at once.
fn sandbox_with(lines: &str) -> Sandbox {
    configured(lines).served()
}

/// The sandbox of [`sandbox_with`] with no daemon, for settings no daemon can
/// start with.
fn configured(lines: &str) -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{base}\n[cleanup]\nmode = \"on\"\nidle_after = 0\n{lines}\n"),
    )
    .unwrap();
    sandbox
}

/// The settings of a sandbox with this text written after what it has. `clean`
/// runs with the daemon's settings, so the daemon is restarted after it.
fn append(sandbox: &Sandbox, text: &str) {
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(config, format!("{base}\n{text}\n")).unwrap();
}

/// A shell script in the sandbox with this body.
fn script(sandbox: &Sandbox, name: &str, body: &str) -> PathBuf {
    let path = sandbox.path().join(name);
    fs::write(&path, body).unwrap();
    path
}

/// A project: a `Cargo.toml` and a `target` that holds a valid tag and a file;
/// a job has run in it. Its canonical path, which is how lanectl names it.
fn project_with_a_job(sandbox: &Sandbox) -> PathBuf {
    let project = sandbox.path().join("project");
    fs::create_dir_all(project.join("target").join("debug")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    fs::write(
        project.join("target").join("CACHEDIR.TAG"),
        format!("{SIGNATURE}\n"),
    )
    .unwrap();
    fs::write(
        project.join("target").join("debug").join("x.bin"),
        vec![7_u8; 1000],
    )
    .unwrap();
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

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// A settings text that gives the recipe `cargo` a tool: `/bin/sh <script>
/// {workspace}`.
fn cargo_by(script: &Path) -> String {
    format!(
        "[recipes.cargo.clean]\ntool = {{ program = \"/bin/sh\", args = [\"{}\", \"{{workspace}}\"], scope = \"workspace\" }}\n",
        script.display()
    )
}

#[test]
fn a_tool_given_the_workspace_removes_the_output_of_a_work_tree_and_the_report_says_so() {
    let mut sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let log = sandbox.path().join("log.txt");
    let tool = script(
        &sandbox,
        "tool.sh",
        &format!(
            "echo \"$1\" >> {log}\nrm -rf \"$1/target\"\n",
            log = log.display()
        ),
    );
    append(&sandbox, &cargo_by(&tool));
    sandbox.restart_daemon();

    let ran = sandbox.lanectl(&["clean"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(!exists(&project.join("target")), "the tool removed it");
    assert!(exists(&project.join("Cargo.toml")), "and only it");
    assert_eq!(
        fs::read_to_string(&log).unwrap().trim(),
        project.to_str().unwrap(),
        "the tool was given the workspace"
    );
    assert!(
        ran.stdout.contains(&format!(
            "tool /bin/sh {} {}  (for cargo, in .): ended with status 0",
            tool.display(),
            project.display()
        )),
        "{}",
        ran.stdout
    );
    assert!(ran.stdout.contains("ran 1 tools"), "{}", ran.stdout);

    let json = sandbox.lanectl(&["--json", "clean"]);
    assert_eq!(json.code, 0, "{json:?}");
    let report: Value = serde_json::from_str(json.stdout.trim()).unwrap();
    assert_eq!(report["outcome"], "clean");
    let run = &report["workspaces"][0]["tools"][0];
    assert_eq!(run["recipe"], "cargo", "{run}");
    assert_eq!(run["program"], "/bin/sh", "{run}");
    assert_eq!(run["end"], "exited", "{run}");
    assert_eq!(run["code"], 0, "{run}");
}

#[test]
fn a_target_rule_gives_the_work_trees_under_a_directory_to_a_tool() {
    let mut sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let tool = script(&sandbox, "tool.sh", "rm -rf \"$1/target\"\n");
    append(
        &sandbox,
        &format!(
            "[[cleanup.targets]]\nunder = \"{}\"\ntool = {{ program = \"/bin/sh\", args = [\"{}\", \"{{workspace}}\"], scope = \"workspace\" }}\n",
            sandbox.path().display(),
            tool.display()
        ),
    );
    sandbox.restart_daemon();

    let ran = sandbox.lanectl(&["clean"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(!exists(&project.join("target")), "{ran:?}");
    assert!(
        ran.stdout.contains("(for a target rule, in .)"),
        "{}",
        ran.stdout
    );
}

#[test]
fn a_dry_run_starts_no_tool_and_says_which_would_run() {
    let mut sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let marker = sandbox.path().join("ran.txt");
    let tool = script(
        &sandbox,
        "tool.sh",
        &format!("echo ran > {}\n", marker.display()),
    );
    append(&sandbox, &cargo_by(&tool));
    sandbox.restart_daemon();

    let ran = sandbox.lanectl(&["clean", "--dry-run"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains(&format!(
            "tool /bin/sh {} {}  (for cargo, in .): would run",
            tool.display(),
            project.display()
        )),
        "{}",
        ran.stdout
    );
    assert!(ran.stdout.contains("would run 1 tools"), "{}", ran.stdout);
    assert!(!exists(&marker), "nothing was started");
    assert!(exists(&project.join("target")));
}

#[test]
fn a_program_that_is_not_an_absolute_path_is_refused_naming_the_key() {
    let sandbox = configured(
        "\n[[cleanup.targets]]\nunder = \"/work\"\ntool = { program = \"cleaner\", args = [\"{workspace}\"], scope = \"workspace\" }\n",
    );

    let ran = sandbox.lanectl(&["clean"]);

    assert_eq!(ran.code, 125, "{ran:?}");
    assert!(
        ran.stderr.contains("cleanup.targets[0].tool.program"),
        "{}",
        ran.stderr
    );
    assert_eq!(ran.stdout, "");
}

#[test]
fn a_signal_during_a_long_tool_ends_the_cleaning_cleanly_and_leaves_no_hold() {
    let mut sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let started = sandbox.path().join("started.txt");
    let pid_file = sandbox.path().join("tool.pid");
    let tool = script(
        &sandbox,
        "tool.sh",
        &format!(
            "echo $$ > {pid}\necho started > {started}\nsleep 60 &\nwait\n",
            pid = pid_file.display(),
            started = started.display()
        ),
    );
    append(&sandbox, &cargo_by(&tool));
    sandbox.restart_daemon();

    let clean = sandbox.start(&["clean"]);
    wait_until("the tool to start", || exists(&started));
    let held = sandbox.lanectl(&["status", "--json"]);
    let status: Value = serde_json::from_str(held.stdout.trim()).unwrap();
    assert_eq!(
        status["cleaning"].as_array().unwrap().len(),
        1,
        "the tool runs under the hold: {status}"
    );
    let sent = Command::new("kill")
        .args(["-INT", &clean.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let ran = clean.finish();

    assert_eq!(
        ran.code,
        128 + 2,
        "ended as a run that SIGINT ended: {ran:?}"
    );
    assert!(
        ran.stderr.contains("cleaning stopped: received SIGINT"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stdout.contains("stopped: the cleaning was cancelled"),
        "{}",
        ran.stdout
    );
    assert!(exists(&project.join("Cargo.toml")));
    let after = sandbox.lanectl(&["status", "--json"]);
    let status: Value = serde_json::from_str(after.stdout.trim()).unwrap();
    assert!(
        status["cleaning"].as_array().unwrap().is_empty(),
        "no hold is left: {status}"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    wait_until("the tool to be gone", || {
        !Command::new("ps")
            .args(["-p", &pid])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    });
}
