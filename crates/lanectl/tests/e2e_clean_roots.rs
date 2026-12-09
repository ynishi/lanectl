//! `lanectl clean` over the work trees under `cleanup.roots`, as a user runs it:
//! git work trees in a temporary directory that no job was run in, with a
//! `Cargo.toml` and a `target` directory with a valid `CACHEDIR.TAG`, a keep
//! inside a workspace, and a work tree nested in another.
//!
//! Every directory is made inside the sandbox's temporary directory, and
//! lanectl is pointed at no other: the sandbox's settings file names the
//! sandbox's `projects` directory as the only root. The mode is `on` and
//! `cleanup.idle_after` is 0, so what is found is idle at once.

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

/// A sandbox whose settings file has the mode `on`, no idle time, the sandbox's
/// `projects` directory as the only root, and `more` after them.
fn sandbox_with(more: &str) -> (Sandbox, PathBuf) {
    sandbox_idle(0, more)
}

/// As [`sandbox_with`], with an idle time of `idle_after` seconds. The settings
/// are written before the daemon starts: `clean` runs with the daemon's.
fn sandbox_idle(idle_after: u32, more: &str) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(LANECTL);
    let projects = fs::canonicalize(sandbox.path()).unwrap().join("projects");
    fs::create_dir_all(&projects).unwrap();
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!(
            "{base}\n[cleanup]\nmode = \"on\"\nidle_after = {idle_after}\nroots = [{:?}]\n{more}\n",
            projects.to_str().unwrap()
        ),
    )
    .unwrap();
    (sandbox.served(), projects)
}

/// A git work tree: a directory with a `.git` directory.
fn work_tree(path: &Path) {
    fs::create_dir_all(path.join(".git")).unwrap();
}

/// A linked git work tree, as `git worktree add` makes: a `.git` file.
fn linked_work_tree(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::write(path.join(".git"), "gitdir: /nowhere\n").unwrap();
}

/// A cargo package at `path`: a `Cargo.toml` and a `target` directory that
/// holds a valid tag and a file of 1000 bytes.
fn cargo_package(path: &Path) {
    fs::create_dir_all(path.join("target").join("debug")).unwrap();
    fs::write(path.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    fs::write(
        path.join("target").join("CACHEDIR.TAG"),
        format!("{SIGNATURE}\n"),
    )
    .unwrap();
    fs::write(
        path.join("target").join("debug").join("x.bin"),
        vec![7_u8; 1000],
    )
    .unwrap();
}

/// A gradle project at `path`: a `build.gradle` and a `build` directory.
fn gradle_project(path: &Path) {
    fs::create_dir_all(path.join("build")).unwrap();
    fs::write(path.join("build.gradle"), "").unwrap();
    fs::write(path.join("build").join("x.class"), vec![1_u8; 100]).unwrap();
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

#[test]
fn a_work_tree_under_a_root_that_no_job_ran_in_is_found_and_its_cargo_target_is_removed() {
    let (sandbox, projects) = sandbox_with("");
    let repo = projects.join("repo");
    work_tree(&repo);
    cargo_package(&repo);
    fs::write(repo.join("main.rs"), "fn main() {}").unwrap();
    // A directory with a Cargo.toml and no .git is not a workspace.
    let stranger = projects.join("stranger");
    cargo_package(&stranger);

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned.stdout.contains(&format!("{}\n", repo.display())),
        "{}",
        cleaned.stdout
    );
    assert!(
        cleaned.stdout.contains("removed target (cargo)"),
        "{}",
        cleaned.stdout
    );
    assert!(!exists(&repo.join("target")));
    assert!(exists(&repo.join("Cargo.toml")) && exists(&repo.join("main.rs")));
    assert!(exists(&stranger.join("target")), "no .git, no workspace");
}

#[test]
fn a_dry_run_names_what_it_found_and_removes_nothing() {
    let (sandbox, projects) = sandbox_with("");
    let repo = projects.join("repo");
    work_tree(&repo);
    cargo_package(&repo);

    let said = sandbox.lanectl(&["clean", "--dry-run"]);

    assert_eq!(said.code, 0, "{said:?}");
    assert!(
        said.stdout.contains("would remove target (cargo)"),
        "{}",
        said.stdout
    );
    assert!(exists(&repo.join("target").join("debug").join("x.bin")));
}

#[test]
fn without_roots_a_work_tree_is_not_looked_for() {
    let sandbox = Sandbox::new(LANECTL);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{base}\n[cleanup]\nmode = \"on\"\nidle_after = 0\n"),
    )
    .unwrap();
    let sandbox = sandbox.served();
    let repo = fs::canonicalize(sandbox.path())
        .unwrap()
        .join("projects/repo");
    work_tree(&repo);
    cargo_package(&repo);

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(exists(&repo.join("target")));
    assert!(
        cleaned.stdout.contains("nothing to remove"),
        "{}",
        cleaned.stdout
    );
}

#[test]
fn a_work_tree_nested_in_a_workspace_is_never_cleaned_as_part_of_it_when_no_root_names_it() {
    // No `cleanup.roots`: the nested work tree is not known to lanectl, no job
    // ran in it, and it must not be cleaned as if it were a place of the outer
    // workspace, which a job did run in.
    let sandbox = Sandbox::new(LANECTL);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{base}\n[cleanup]\nmode = \"on\"\nidle_after = 0\n"),
    )
    .unwrap();
    let sandbox = sandbox.served();
    let outer = fs::canonicalize(sandbox.path()).unwrap().join("outer");
    work_tree(&outer);
    cargo_package(&outer);
    let nested = outer.join("trees").join("feat");
    linked_work_tree(&nested);
    cargo_package(&nested);
    let ran = sandbox.lanectl(&["run", "--workspace", outer.to_str().unwrap(), "--", "true"]);
    assert_eq!(ran.code, 0, "{ran:?}");

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        !exists(&outer.join("target")),
        "the outer target is its own and goes: {}",
        cleaned.stdout
    );
    assert!(
        exists(&nested.join("target").join("debug").join("x.bin")),
        "the nested work tree's target is not the outer one's: {}",
        cleaned.stdout
    );
    assert!(exists(&nested.join("Cargo.toml")));
    assert!(
        !cleaned.stdout.contains("trees/feat"),
        "nothing is said of the nested work tree: {}",
        cleaned.stdout
    );
}

#[test]
fn a_work_tree_with_a_build_system_whose_time_is_not_trusted_is_kept_as_not_tracked() {
    let (sandbox, projects) = sandbox_with("");
    let repo = projects.join("repo");
    work_tree(&repo);
    gradle_project(&repo);

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned
            .stdout
            .contains("kept: no job of lanectl is known in it"),
        "{}",
        cleaned.stdout
    );
    assert!(
        cleaned.stdout.contains("recipes.<recipe>.output_clock"),
        "{}",
        cleaned.stdout
    );
    assert!(exists(&repo.join("build").join("x.class")));
    let json: Value =
        serde_json::from_str(sandbox.lanectl(&["clean", "--json"]).stdout.trim()).unwrap();
    let kept = &json["workspaces"][0]["kept"][0];
    assert_eq!(kept["kind"], "workspace");
    assert_eq!(kept["reason"], "not_tracked");
}

#[test]
fn trusting_the_clock_of_a_recipe_in_the_settings_makes_its_work_trees_cleanable() {
    let (sandbox, projects) = sandbox_with("[recipes.gradle]\noutput_clock = \"trusted\"\n");
    let repo = projects.join("repo");
    work_tree(&repo);
    gradle_project(&repo);

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(!exists(&repo.join("build")), "{}", cleaned.stdout);
    assert!(exists(&repo.join("build.gradle")));
}

#[test]
fn an_output_written_just_now_keeps_a_work_tree_as_used_when_the_idle_time_is_long() {
    let (sandbox, projects) = sandbox_idle(3600, "");
    let repo = projects.join("repo");
    work_tree(&repo);
    cargo_package(&repo);

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned
            .stdout
            .contains("kept: used less than cleanup.idle_after ago"),
        "{}",
        cleaned.stdout
    );
    assert!(exists(&repo.join("target")));
}

#[test]
fn a_work_tree_nested_in_another_survives_the_cleaning_of_the_outer_one() {
    let (sandbox, projects) = sandbox_with("");
    let outer = projects.join("outer");
    work_tree(&outer);
    cargo_package(&outer);
    let nested = outer.join("trees").join("x");
    linked_work_tree(&nested);
    cargo_package(&nested);
    // Keep the nested one: it is a boundary of the outer one, which is cleaned
    // around it, and the keep stands for it.
    let kept = sandbox.lanectl(&["keep", nested.to_str().unwrap()]);
    assert_eq!(kept.code, 0, "{kept:?}");

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(!exists(&outer.join("target")), "{}", cleaned.stdout);
    assert!(
        exists(&nested.join("target").join("debug").join("x.bin")),
        "{}",
        cleaned.stdout
    );
    assert!(
        cleaned.stdout.contains("asked to keep"),
        "{}",
        cleaned.stdout
    );
}

#[test]
fn a_work_tree_nested_in_another_is_cleaned_as_a_workspace_of_its_own() {
    let (sandbox, projects) = sandbox_with("");
    let outer = projects.join("outer");
    work_tree(&outer);
    cargo_package(&outer);
    let nested = outer.join("trees").join("x");
    linked_work_tree(&nested);
    cargo_package(&nested);

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(!exists(&outer.join("target")), "{}", cleaned.stdout);
    assert!(!exists(&nested.join("target")), "{}", cleaned.stdout);
    assert!(exists(&nested.join("Cargo.toml")));
    // It was cleaned as its own workspace, not as a place of the outer one.
    let json: Value =
        serde_json::from_str(sandbox.lanectl(&["clean", "--json"]).stdout.trim()).unwrap();
    assert!(json["workspaces"].as_array().unwrap().iter().all(|entry| {
        entry["removed"]
            .as_array()
            .unwrap()
            .iter()
            .all(|removed| removed.get("place").is_none())
    }));
}

#[test]
fn a_keep_inside_a_workspace_is_gone_around_the_rest_is_cleaned_and_the_kept_directory_stays() {
    let (sandbox, projects) = sandbox_with("");
    let repo = projects.join("repo");
    work_tree(&repo);
    cargo_package(&repo);
    cargo_package(&repo.join("services").join("api"));
    cargo_package(&repo.join("services").join("web"));
    let kept = sandbox.lanectl(&["keep", repo.join("services").join("api").to_str().unwrap()]);
    assert_eq!(kept.code, 0, "{kept:?}");

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(!exists(&repo.join("target")), "{}", cleaned.stdout);
    assert!(
        !exists(&repo.join("services").join("web").join("target")),
        "{}",
        cleaned.stdout
    );
    assert!(
        cleaned
            .stdout
            .contains("removed services/web/target (cargo)"),
        "{}",
        cleaned.stdout
    );
    assert!(
        exists(
            &repo
                .join("services")
                .join("api")
                .join("target")
                .join("debug")
                .join("x.bin")
        ),
        "{}",
        cleaned.stdout
    );
}

#[test]
fn an_output_directory_that_holds_a_kept_directory_is_not_removed_and_says_so() {
    let (sandbox, projects) = sandbox_with("");
    let repo = projects.join("repo");
    work_tree(&repo);
    cargo_package(&repo);
    cargo_package(&repo.join("services").join("web"));
    let release = repo.join("target").join("release");
    fs::create_dir_all(&release).unwrap();
    let kept = sandbox.lanectl(&["keep", release.to_str().unwrap()]);
    assert_eq!(kept.code, 0, "{kept:?}");

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(exists(&repo.join("target").join("debug").join("x.bin")));
    assert!(exists(&release));
    assert!(!exists(&repo.join("services").join("web").join("target")));
    assert!(
        cleaned
            .stdout
            .contains("kept target (cargo): a keep, or another workspace, is inside it"),
        "{}",
        cleaned.stdout
    );
    let json: Value =
        serde_json::from_str(sandbox.lanectl(&["clean", "--json"]).stdout.trim()).unwrap();
    let kept = json["workspaces"][0]["kept"]
        .as_array()
        .unwrap()
        .iter()
        .find(|kept| kept["kind"] == "directory")
        .unwrap();
    assert_eq!(kept["why"], "holds_boundary");
}

#[test]
fn a_root_that_is_not_there_is_reported_and_is_not_an_error() {
    let (sandbox, projects) = sandbox_with("");
    fs::remove_dir(&projects).unwrap();

    let cleaned = sandbox.lanectl(&["clean"]);

    assert_eq!(cleaned.code, 0, "{cleaned:?}");
    assert!(
        cleaned
            .stdout
            .contains(&format!("could not read {}", projects.display())),
        "{}",
        cleaned.stdout
    );
    let json: Value =
        serde_json::from_str(sandbox.lanectl(&["clean", "--json"]).stdout.trim()).unwrap();
    assert_eq!(
        json["unreadable"],
        serde_json::json!([projects.to_str().unwrap()])
    );
}

#[test]
fn config_show_names_the_roots_and_the_output_clock_of_each_recipe() {
    let (sandbox, projects) = sandbox_with("");

    let shown = sandbox.lanectl(&["config", "show", "--origin"]);

    assert_eq!(shown.code, 0, "{shown:?}");
    assert!(
        shown.stdout.contains(&format!(
            "cleanup.roots = [{:?}]  (file)",
            projects.to_str().unwrap()
        )),
        "{}",
        shown.stdout
    );
    assert!(
        shown
            .stdout
            .contains("recipes.cargo.output_clock = trusted  (default)"),
        "{}",
        shown.stdout
    );
    assert!(
        shown
            .stdout
            .contains("recipes.gradle.output_clock = untrusted  (default)"),
        "{}",
        shown.stdout
    );
}
