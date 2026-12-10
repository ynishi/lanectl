//! `lanectl keep` and `lanectl unkeep` as a user runs them: a workspace in a
//! temporary directory in which a job ran, a keep that `clean` honours by
//! putting its place last (the band `kept`), and the keep taken back.
//!
//! Every directory is made inside the sandbox's temporary directory, and the
//! scope of `[space]` is that directory (by its real path), allowing only the
//! directories named `target`. What `clean` makes of a place is read from a
//! survey, which removes nothing; the `target` was just written, so without a
//! keep it is in the band `recent`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};

use lanectl_test_support::{Sandbox, setting};
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// The real path of the sandbox: the scope a reclaim walks.
fn root_of(sandbox: &Sandbox) -> PathBuf {
    fs::canonicalize(sandbox.path()).unwrap()
}

/// A sandbox whose settings file has a `[space]` over the sandbox and a
/// `[cleanup]` table with `lines`, and the daemon serving it.
fn sandbox_with(lines: &str) -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let root = root_of(&sandbox);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!(
            "{base}\n[space]\nroot = \"{}\"\nallow = [\"name:target\"]\nrecover_above = \"1000TiB\"\n\
             \n[cleanup]\n{lines}\n",
            root.display()
        ),
    )
    .unwrap();
    sandbox.served()
}

/// A project in the sandbox: a `Cargo.toml` and a `target` directory. A job
/// has run in it.
fn project_with_a_job(sandbox: &Sandbox) -> PathBuf {
    let project = root_of(sandbox).join("project");
    fs::create_dir_all(project.join("target").join("debug")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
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

/// The band a survey puts the one place of the scope in.
fn band(sandbox: &Sandbox) -> Value {
    let report = sandbox.json(&["clean", "--survey"]);
    let items = report["outcome"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{report}");
    items[0]["band"].clone()
}

/// The owners of the declared keeps `status` shows.
fn keep_owners(sandbox: &Sandbox) -> Vec<String> {
    sandbox.status()["keeps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|keep| keep["Declared"]["owner"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn a_kept_workspace_is_put_last_and_not_reached_until_the_keep_is_taken_back() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.lanectl(&["keep", dir, "--owner", "agent-1"]);
    assert_eq!(kept.code, 0, "{kept:?}");
    assert_eq!(kept.json()["keep"]["owner"], "agent-1", "{kept:?}");
    assert_eq!(kept.stderr, "", "{}", kept.stderr);
    assert_eq!(band(&sandbox), "kept");
    assert_eq!(keep_owners(&sandbox), ["agent-1"]);

    let unkept = sandbox.json(&["unkeep", dir, "--owner", "agent-1"]);
    assert!(unkept["removed"].is_object(), "{unkept}");
    assert_eq!(band(&sandbox), "recent");
    assert_eq!(keep_owners(&sandbox), Vec::<String>::new());

    let real = sandbox.lanectl(&["clean", "--critical"]);
    assert_eq!(real.code, 0, "{real:?}");
    assert!(!exists(&project.join("target")), "{}", real.stdout);
}

#[test]
fn a_keep_given_through_a_link_is_taken_back_by_the_place_itself_and_the_other_way_round() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let alias = sandbox.path().join("alias");
    std::os::unix::fs::symlink(&project, &alias).unwrap();
    let (real, link) = (project.to_str().unwrap(), alias.to_str().unwrap());

    // Kept through the link: stored as the place it leads to, and honoured.
    let kept = sandbox.json(&["keep", link, "--owner", "agent-1"]);
    assert_eq!(kept["keep"]["path"], real);
    assert_eq!(band(&sandbox), "kept");
    // Taken back by the place itself: it was found, and it is gone.
    let unkept = sandbox.json(&["unkeep", real, "--owner", "agent-1"]);
    assert_ne!(unkept["removed"], Value::Null, "{unkept}");
    assert_eq!(keep_owners(&sandbox), Vec::<String>::new());

    // Kept by the place, taken back through the link.
    sandbox.json(&["keep", real, "--owner", "agent-1"]);
    let unkept = sandbox.json(&["unkeep", link, "--owner", "agent-1"]);
    assert_ne!(unkept["removed"], Value::Null, "{unkept}");
    assert_eq!(keep_owners(&sandbox), Vec::<String>::new());
    assert_eq!(band(&sandbox), "recent");
}

#[test]
fn the_default_owner_is_the_same_for_keep_and_unkeep_and_unkeep_of_nothing_says_so() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.json(&["keep", dir]);
    assert_eq!(kept["keep"]["owner"], "user", "{kept}");
    let first = sandbox.json(&["unkeep", dir]);
    assert_ne!(first["removed"], Value::Null, "{first}");

    let again = sandbox.json(&["unkeep", dir]);
    assert_eq!(again["owner"], "user", "{again}");
    assert_eq!(again["removed"], Value::Null, "{again}");
}

#[test]
fn keep_refuses_the_default_form_of_a_name_and_unkeep_still_accepts_it() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.lanectl(&["keep", dir, "--owner", "run-123"]);
    assert_eq!(kept.code, 125, "{kept:?}");

    let unkept = sandbox.json(&["unkeep", dir, "--owner", "run-123"]);
    assert_eq!(unkept["owner"], "run-123", "{unkept}");
    assert_eq!(unkept["removed"], Value::Null, "{unkept}");
}

#[test]
fn another_owners_keep_still_stands_after_one_is_taken_back_and_unkeep_says_so() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();
    for owner in ["alpha", "beta"] {
        sandbox.json(&["keep", dir, "--owner", owner]);
    }

    let unkept = sandbox.json(&["unkeep", dir, "--owner", "alpha"]);

    assert_eq!(unkept["standing"].as_array().unwrap().len(), 1, "{unkept}");
    assert!(unkept["standing"].to_string().contains("beta"), "{unkept}");
    assert_eq!(band(&sandbox), "kept");
    let report = sandbox.json(&["clean"]);
    assert_eq!(report["outcome"]["removed"], json!([]), "{report}");
    assert!(exists(&project.join("target")));
}

#[test]
fn a_keep_inside_an_output_directory_puts_that_output_last() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let inner = project.join("target").join("release");
    sandbox.json(&["keep", inner.to_str().unwrap()]);

    assert_eq!(band(&sandbox), "kept");
    assert!(exists(&project.join("target").join("debug")));
}

#[test]
fn a_keep_of_the_settings_puts_the_workspace_last_and_is_marked_as_the_settings_in_status() {
    let sandbox = Sandbox::new(LANECTL);
    let root = root_of(&sandbox);
    let project = root.join("project");
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!(
            "{base}\n[space]\nroot = \"{}\"\nallow = [\"name:target\"]\nrecover_above = \"1000TiB\"\n\
             \n[cleanup]\nkeep = [{:?}]\n",
            root.display(),
            project.to_str().unwrap()
        ),
    )
    .unwrap();
    let sandbox = sandbox.served();
    let project = project_with_a_job(&sandbox);

    assert_eq!(band(&sandbox), "kept");
    let status = sandbox.status();
    assert!(status["keeps"][0]["Settings"].is_object(), "{status}");
    let (value, layer) = setting(
        &sandbox.json(&["config", "show", "--origin"]),
        "cleanup.keep",
    );
    assert_eq!(layer, "File");
    assert!(value.to_string().contains("project"), "{value}");
    assert!(exists(&project.join("target")));
}

#[test]
fn a_relative_directory_is_made_absolute_against_the_working_directory() {
    let sandbox = sandbox_with("");

    let kept = sandbox.json(&["keep", "."]);

    let path = kept["keep"]["path"].as_str().unwrap().to_owned();
    assert!(Path::new(&path).is_absolute(), "{path}");
    assert!(path.ends_with("/work"), "{path}");
}

#[test]
fn an_end_in_the_future_is_kept_and_shown_and_an_end_in_the_past_is_refused() {
    let sandbox = sandbox_with("");
    let project = project_with_a_job(&sandbox);
    let dir = project.to_str().unwrap();

    let kept = sandbox.json(&["keep", dir, "--until", "2099-01-01T00:00:00Z"]);
    let until = json!(4_070_908_800_000_000_i64);
    assert_eq!(kept["keep"]["end"]["At"], until, "{kept}");
    assert_eq!(sandbox.status()["keeps"][0]["Declared"]["end"]["At"], until);
    let again = sandbox.json(&["keep", dir]);
    assert_eq!(
        again["replaced"]["end"]["At"], until,
        "the same owner keeping it again replaces its own keep: {again}"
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
