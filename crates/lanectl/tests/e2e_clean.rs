//! `lanectl clean` as a user runs it: a workspace in a temporary directory in
//! which a job ran, with a `Cargo.toml` and a `target` directory with a valid
//! `CACHEDIR.TAG`.
//!
//! Every directory is made inside the sandbox's temporary directory, and
//! lanectl is pointed at no other. The sandbox's settings file sets
//! `cleanup.idle_after = 0`, so a workspace is idle at once.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};

use lanectl_test_support::Sandbox;
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// A sandbox whose settings file has a `[cleanup]` table with `lines`.
fn sandbox_with(lines: &str) -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{base}\n[cleanup]\nidle_after = 0\n{lines}\n"),
    )
    .unwrap();
    sandbox.served()
}

/// A project in the sandbox: a `Cargo.toml` and a `target` directory that holds a valid
/// tag and a file of 1000 bytes. A job has run in it.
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
    project
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

#[test]
fn with_the_default_mode_clean_says_what_it_would_remove_and_removes_nothing() {
    let sandbox = Sandbox::new(LANECTL);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(config, format!("{base}\n[cleanup]\nidle_after = 0\n")).unwrap();
    let sandbox = sandbox.served();
    let project = project_with_a_job(&sandbox);

    let ran = sandbox.lanectl(&["clean"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains("would remove target (cargo)"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("would remove 1 directories"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stderr.contains("dry run: nothing was removed"),
        "{}",
        ran.stderr
    );
    assert!(exists(&project.join("target").join("debug").join("x.bin")));
    assert!(exists(&project.join("Cargo.toml")));
}

#[test]
fn with_the_mode_on_clean_removes_the_target_and_keeps_the_rest() {
    let sandbox = sandbox_with("mode = \"on\"");
    let project = project_with_a_job(&sandbox);
    fs::write(project.join("main.rs"), "fn main() {}").unwrap();

    let ran = sandbox.lanectl(&["clean"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains("removed target (cargo)"),
        "{}",
        ran.stdout
    );
    assert_eq!(ran.stderr, "", "{}", ran.stderr);
    assert!(!exists(&project.join("target")), "target is gone");
    assert!(exists(&project.join("Cargo.toml")));
    assert!(exists(&project.join("main.rs")));
    assert!(exists(&project), "the workspace itself stays");
}

#[test]
fn the_dry_run_flag_shows_what_would_go_even_when_the_mode_is_on() {
    let sandbox = sandbox_with("mode = \"on\"");
    let project = project_with_a_job(&sandbox);

    let ran = sandbox.lanectl(&["clean", "--dry-run"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains("would remove target (cargo)"),
        "{}",
        ran.stdout
    );
    assert!(exists(&project.join("target")));
}

#[test]
fn the_mode_off_does_nothing() {
    let sandbox = sandbox_with("mode = \"off\"");
    let project = project_with_a_job(&sandbox);

    let ran = sandbox.lanectl(&["clean"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.stdout.contains("nothing to remove"), "{}", ran.stdout);
    assert!(ran.stderr.contains("cleanup is off"), "{}", ran.stderr);
    assert!(exists(&project.join("target")));
}

#[test]
fn a_workspace_with_a_lease_is_kept_while_another_process_holds_it() {
    let sandbox = sandbox_with("mode = \"on\"");
    let project = project_with_a_job(&sandbox);
    let held = sandbox.lanectl(&[
        "acquire",
        "--owner",
        "holder",
        "--ttl",
        "600",
        "--workspace",
        project.to_str().unwrap(),
        "building by hand",
    ]);
    assert_eq!(held.code, 0, "{held:?}");

    let ran = sandbox.lanectl(&["clean"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains("a lease runs a job in it"),
        "{}",
        ran.stdout
    );
    assert!(
        exists(&project.join("target")),
        "kept while the lease is held"
    );

    let lease = held.stdout.trim().to_owned();
    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    let again = sandbox.lanectl(&["clean"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(!exists(&project.join("target")), "{}", again.stdout);
}

#[test]
fn clean_prints_one_json_object_that_lists_what_was_removed_and_kept() {
    let sandbox = sandbox_with("mode = \"on\"");
    let project = project_with_a_job(&sandbox);

    let ran = sandbox.lanectl(&["clean", "--json"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    let json: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    assert_eq!(json["outcome"], "clean");
    assert_eq!(json["mode"], "on");
    let workspaces = json["workspaces"].as_array().unwrap();
    assert_eq!(workspaces.len(), 1);
    let removed = &workspaces[0]["removed"][0];
    assert_eq!(removed["recipe"], "cargo");
    assert_eq!(removed["dir"], "target");
    assert!(removed["bytes"].as_u64().unwrap() >= 1000);
    assert!(!exists(&project.join("target")));
}

#[test]
fn a_target_that_is_a_link_is_kept_and_what_it_points_to_survives() {
    let sandbox = sandbox_with("mode = \"on\"");
    let project = sandbox.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\n").unwrap();
    let elsewhere = sandbox.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("CACHEDIR.TAG"), SIGNATURE).unwrap();
    fs::write(elsewhere.join("keep.txt"), "keep").unwrap();
    std::os::unix::fs::symlink(&elsewhere, project.join("target")).unwrap();
    let ran = sandbox.lanectl(&[
        "run",
        "--workspace",
        project.to_str().unwrap(),
        "--",
        "true",
    ]);
    assert_eq!(ran.code, 0, "{ran:?}");

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned.stdout.contains("it is a link"),
        "{}",
        cleaned.stdout
    );
    assert!(exists(&project.join("target")));
    assert_eq!(
        fs::read_to_string(elsewhere.join("keep.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn status_has_no_hold_to_show_when_nothing_is_being_cleaned_and_the_help_names_the_command() {
    let sandbox = sandbox_with("mode = \"on\"");
    let status = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(status.code, 0, "{status:?}");
    let json: Value = serde_json::from_str(status.stdout.trim()).unwrap();
    assert_eq!(json["cleaning"], serde_json::json!([]));
    let help = sandbox.lanectl(&["clean", "--help"]);
    assert_eq!(help.code, 0, "{help:?}");
    assert!(help.stdout.contains("--dry-run"), "{}", help.stdout);
}
