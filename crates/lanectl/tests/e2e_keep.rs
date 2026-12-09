//! `lanectl keep` and `lanectl unkeep` as a user runs them: a workspace in a
//! temporary directory in which a job ran, a keep that `clean` honours, and
//! the keep taken back.
//!
//! Every directory is made inside the sandbox's temporary directory, and
//! lanectl is pointed at no other. The sandbox's settings file sets
//! `cleanup.idle_after = 0` and `cleanup.mode = "on"`, so a workspace is idle at
//! once and what is not kept is removed.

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

/// A sandbox whose settings file has a `[cleanup]` table with the mode `on`,
/// no idle time and `lines`.
fn sandbox_with(lines: &str) -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{base}\n[cleanup]\nmode = \"on\"\nidle_after = 0\n{lines}\n"),
    )
    .unwrap();
    sandbox.served()
}

/// A project in the sandbox: a `Cargo.toml` and a `target` directory with a
/// valid tag. A job has run in it.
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

fn json(text: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap()
}

#[test]
fn a_kept_workspace_is_not_cleaned_until_the_keep_is_taken_back() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.lanectl(&["keep", dir, "--owner", "agent-1"]);
    assert_eq!(kept.code, 0, "{kept:?}");
    assert!(kept.stdout.starts_with("kept "), "{}", kept.stdout);
    assert!(kept.stdout.contains("by agent-1"), "{}", kept.stdout);
    assert_eq!(kept.stderr, "", "{}", kept.stderr);

    let cleaned = sandbox.lanectl(&["clean"]);
    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned.stdout.contains("kept: agent-1 asked to keep"),
        "{}",
        cleaned.stdout
    );
    assert!(
        cleaned.stdout.contains("nothing to remove"),
        "{}",
        cleaned.stdout
    );
    assert!(exists(&project.join("target")), "the kept output stays");

    let status = sandbox.lanectl(&["status"]);
    assert_eq!(status.code, 0, "{status:?}");
    assert!(status.stdout.contains("keeps\n"), "{}", status.stdout);
    assert!(status.stdout.contains("by agent-1"), "{}", status.stdout);

    let unkept = sandbox.lanectl(&["unkeep", dir, "--owner", "agent-1"]);
    assert_eq!(unkept.code, 0, "{unkept:?}");
    assert!(unkept.stdout.starts_with("unkept "), "{}", unkept.stdout);

    let dry = sandbox.lanectl(&["clean", "--dry-run"]);
    assert_eq!(dry.code, 0, "{dry:?}");
    assert!(
        dry.stdout.contains("would remove target (cargo)"),
        "{}",
        dry.stdout
    );
    assert!(exists(&project.join("target")), "a dry run removes nothing");
    let status = sandbox.lanectl(&["status"]);
    assert!(!status.stdout.contains("keeps\n"), "{}", status.stdout);

    let real = sandbox.lanectl(&["clean"]);
    assert_eq!(real.code, 0, "{real:?}");
    assert!(!exists(&project.join("target")), "{}", real.stdout);
}

#[test]
fn clean_in_json_names_the_keep_that_stood_for_the_workspace() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();
    let kept = sandbox.lanectl(&["keep", dir, "--owner", "agent-1", "--json"]);
    assert_eq!(kept.code, 0, "{kept:?}");
    let declared = json(&kept.stdout);
    assert_eq!(declared["outcome"], "kept");
    assert_eq!(declared["keep"]["origin"], "declared");
    assert_eq!(declared["keep"]["owner"], "agent-1");
    assert_eq!(declared["keep"]["until_micros"], Value::Null);
    assert_eq!(declared["replaced"], Value::Null);
    let id = declared["keep"]["id"].as_str().unwrap().to_owned();

    let cleaned = sandbox.lanectl(&["clean", "--json"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    let report = json(&cleaned.stdout);
    let entry = &report["workspaces"][0]["kept"][0];
    assert_eq!(
        entry["Workspace"]["Declared"]["Declared"],
        Value::String(id),
        "{entry}"
    );
    let keeps = report["workspaces"][0]["keeps"].to_string();
    assert!(keeps.contains("agent-1"), "{keeps}");
    assert!(exists(&project.join("target")));

    let status = json(&sandbox.lanectl(&["status", "--json"]).stdout);
    assert_eq!(status["keeps"].as_array().unwrap().len(), 1);
    assert_eq!(status["keeps"][0]["owner"], "agent-1");
}

#[test]
fn a_keep_given_through_a_link_is_taken_back_by_the_place_itself_and_the_other_way_round() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let alias = sandbox.path().join("alias");
    std::os::unix::fs::symlink(&project, &alias).unwrap();
    let (real, link) = (project.to_str().unwrap(), alias.to_str().unwrap());
    let canonical = fs::canonicalize(&project).unwrap();

    // Kept through the link: stored as the place it leads to, and honoured.
    let kept = sandbox.lanectl(&["keep", link, "--owner", "agent-1", "--json"]);
    assert_eq!(kept.code, 0, "{kept:?}");
    assert_eq!(
        json(&kept.stdout)["keep"]["path"],
        Value::String(canonical.to_str().unwrap().to_owned())
    );
    let cleaned = sandbox.lanectl(&["clean"]);
    assert!(
        cleaned.stdout.contains("kept: agent-1 asked to keep"),
        "{}",
        cleaned.stdout
    );
    // Taken back by the place itself: it was found, and it is gone.
    let unkept = sandbox.lanectl(&["unkeep", real, "--owner", "agent-1", "--json"]);
    assert_eq!(unkept.code, 0, "{unkept:?}");
    let report = json(&unkept.stdout);
    assert_eq!(report["outcome"], "unkept");
    assert_ne!(report["removed"], Value::Null, "{report}");
    let status = sandbox.lanectl(&["status"]);
    assert!(!status.stdout.contains("keeps\n"), "{}", status.stdout);

    // Kept by the place, taken back through the link.
    let kept = sandbox.lanectl(&["keep", real, "--owner", "agent-1"]);
    assert_eq!(kept.code, 0, "{kept:?}");
    let unkept = sandbox.lanectl(&["unkeep", link, "--owner", "agent-1"]);
    assert_eq!(unkept.code, 0, "{unkept:?}");
    assert!(unkept.stdout.starts_with("unkept "), "{}", unkept.stdout);
    let status = sandbox.lanectl(&["status"]);
    assert!(!status.stdout.contains("keeps\n"), "{}", status.stdout);
    let real_clean = sandbox.lanectl(&["clean"]);
    assert_eq!(real_clean.code, 0, "{real_clean:?}");
    assert!(!exists(&project.join("target")), "{}", real_clean.stdout);
}

#[test]
fn the_default_owner_is_the_same_for_keep_and_unkeep_and_unkeep_of_nothing_says_so() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.lanectl(&["keep", dir]);
    assert_eq!(kept.code, 0, "{kept:?}");
    assert!(kept.stdout.contains("by user"), "{}", kept.stdout);
    let first = sandbox.lanectl(&["unkeep", dir]);
    assert_eq!(first.code, 0, "{first:?}");
    assert!(first.stdout.starts_with("unkept "), "{}", first.stdout);

    let again = sandbox.lanectl(&["unkeep", dir]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(
        again
            .stdout
            .starts_with("nothing to unkeep: user has no keep on"),
        "{}",
        again.stdout
    );
    let in_json = json(&sandbox.lanectl(&["unkeep", dir, "--json"]).stdout);
    assert_eq!(in_json["outcome"], "unkept");
    assert_eq!(in_json["removed"], Value::Null);
}

#[test]
fn keep_refuses_the_default_form_of_a_name_and_unkeep_still_accepts_it() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.lanectl(&["keep", dir, "--owner", "run-123"]);
    assert_eq!(kept.code, 125, "{kept:?}");

    let unkept = sandbox.lanectl(&["unkeep", dir, "--owner", "run-123"]);
    assert_eq!(unkept.code, 0, "{unkept:?}");
    assert!(
        unkept
            .stdout
            .contains("nothing to unkeep: run-123 has no keep"),
        "{unkept:?}"
    );
}

#[test]
fn another_owners_keep_still_stands_after_one_is_taken_back_and_unkeep_says_so() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();
    for owner in ["alpha", "beta"] {
        let kept = sandbox.lanectl(&["keep", dir, "--owner", owner]);
        assert_eq!(kept.code, 0, "{kept:?}");
    }

    let unkept = sandbox.lanectl(&["unkeep", dir, "--owner", "alpha"]);

    assert_eq!(unkept.code, 0, "{unkept:?}");
    assert!(
        unkept.stdout.contains("still kept:") && unkept.stdout.contains("by beta"),
        "{}",
        unkept.stdout
    );
    let cleaned = sandbox.lanectl(&["clean"]);
    assert!(
        cleaned.stdout.contains("kept: beta asked to keep"),
        "{}",
        cleaned.stdout
    );
    assert!(exists(&project.join("target")));
}

#[test]
fn a_keep_inside_an_output_directory_leaves_that_output_alone() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let inner = project.join("target").join("release");
    let kept = sandbox.lanectl(&["keep", inner.to_str().unwrap()]);
    assert_eq!(kept.code, 0, "{kept:?}");

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned
            .stdout
            .contains("kept target (cargo): a keep, or another workspace, is inside it"),
        "{}",
        cleaned.stdout
    );
    assert!(exists(&project.join("target").join("debug")));
}

#[test]
fn a_keep_of_the_settings_keeps_the_workspace_and_is_marked_as_the_settings_in_status() {
    let mut sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        base.replace(
            "idle_after = 0\n",
            &format!("idle_after = 0\nkeep = [{:?}]\n", project.to_str().unwrap()),
        ),
    )
    .unwrap();
    // `status` is the daemon's: one that reads the keep.
    sandbox.restart_daemon();

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned
            .stdout
            .contains("kept: the settings (cleanup.keep) say to keep"),
        "{}",
        cleaned.stdout
    );
    assert!(exists(&project.join("target")));
    let status = sandbox.lanectl(&["status"]);
    assert!(
        status.stdout.contains("from the settings (cleanup.keep)"),
        "{}",
        status.stdout
    );
    let shown = sandbox.lanectl(&["config", "show", "--origin"]);
    let line = shown
        .stdout
        .lines()
        .find(|line| line.starts_with("cleanup.keep = "))
        .unwrap();
    assert!(line.ends_with("(file)"), "{line}");
    assert!(line.contains("project"), "{line}");
}

#[test]
fn a_relative_directory_is_made_absolute_against_the_working_directory() {
    let sandbox = sandbox_with("");

    let kept = sandbox.lanectl(&["keep", ".", "--json"]);

    assert_eq!(kept.code, 0, "{kept:?}");
    let path = json(&kept.stdout)["keep"]["path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(Path::new(&path).is_absolute(), "{path}");
    assert!(path.ends_with("/work"), "{path}");
}

#[test]
fn an_end_in_the_future_is_kept_and_shown_and_an_end_in_the_past_is_refused() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.lanectl(&["keep", dir, "--until", "2099-01-01T00:00:00Z", "--json"]);
    assert_eq!(kept.code, 0, "{kept:?}");
    assert_eq!(
        json(&kept.stdout)["keep"]["until_micros"],
        Value::from(4_070_908_800_000_000_i64)
    );
    let status = sandbox.lanectl(&["status"]);
    assert!(
        status.stdout.contains("until 2099-01-01T00:00:00Z"),
        "{}",
        status.stdout
    );
    let again = sandbox.lanectl(&["keep", dir, "--json"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(
        json(&again.stdout)["replaced"]["until_micros"],
        Value::from(4_070_908_800_000_000_i64),
        "the same owner keeping it again replaces its own keep"
    );

    let past = sandbox.lanectl(&["keep", dir, "--until", "2001-01-01T00:00:00Z"]);
    assert_eq!(past.code, 125, "{past:?}");
    assert!(past.stderr.contains("already be over"), "{}", past.stderr);
    let nonsense = sandbox.lanectl(&["keep", dir, "--until", "tomorrow"]);
    assert_eq!(nonsense.code, 125, "{nonsense:?}");
    assert!(nonsense.stderr.contains("RFC 3339"), "{}", nonsense.stderr);
}

#[test]
fn the_help_names_both_commands_and_the_agent_help_says_when_to_keep() {
    let sandbox = sandbox_with("");
    for command in ["keep", "unkeep"] {
        let help = sandbox.lanectl(&[command, "--help"]);
        assert_eq!(help.code, 0, "{help:?}");
        assert!(help.stdout.contains("--owner"), "{}", help.stdout);
    }
    let agent = sandbox.lanectl(&["--help"]);
    assert!(
        agent.stdout.contains("build output must stay"),
        "{}",
        agent.stdout
    );
}
