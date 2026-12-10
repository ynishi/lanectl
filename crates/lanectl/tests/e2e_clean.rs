//! `lanectl clean` as a user runs it: the reclaim of space over a scope in a
//! temporary directory, which holds a project with a `Cargo.toml` and a
//! `target` directory in which a job ran.
//!
//! Every directory is made inside the sandbox's temporary directory, and the
//! scope of `[space]` is that directory (by its real path), allowing only the
//! directories named `target`. `recover_above` is far above any disk, so the
//! need is never met and everything the pressure reaches is picked. The
//! `target` was just written, so it is in the band `recent`: only a critical
//! reclaim reaches it.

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
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// The real path of the sandbox: the scope a reclaim walks.
fn root_of(sandbox: &Sandbox) -> PathBuf {
    fs::canonicalize(sandbox.path()).unwrap()
}

/// A sandbox whose settings file has a `[space]` over the sandbox, and the
/// daemon serving it.
fn sandbox_with_space() -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let root = root_of(&sandbox);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!(
            "{base}\n[space]\nroot = \"{}\"\nallow = [\"name:target\"]\nrecover_above = \"1000TiB\"\n",
            root.display()
        ),
    )
    .unwrap();
    sandbox.served()
}

/// A project in the sandbox: a `Cargo.toml` and a `target` directory that
/// holds a file of 1000 bytes. A job has run in it.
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

/// The outcome of a `clean` report, with its tag checked.
fn outcome<'a>(report: &'a Value, tag: &str) -> &'a Value {
    let outcome = &report["outcome"];
    assert_eq!(outcome["outcome"], tag, "{report}");
    outcome
}

#[test]
fn without_space_clean_reclaims_nothing_and_says_so() {
    let sandbox = Sandbox::new(LANECTL).served();
    let project = project_with_a_job(&sandbox);

    let report = sandbox.json(&["clean", "--critical"]);

    outcome(&report, "not_set");
    assert!(exists(&project.join("target").join("debug").join("x.bin")));
}

#[test]
fn a_dry_run_says_what_it_would_take_in_order_with_its_band_and_removes_nothing() {
    let sandbox = sandbox_with_space();
    let project = project_with_a_job(&sandbox);
    let target = project.join("target");

    let report = sandbox.json(&["clean", "--dry-run", "--critical"]);

    let planned = outcome(&report, "planned");
    assert_eq!(planned["pressure"], "critical", "{report}");
    let order = planned["order"].as_array().unwrap();
    assert_eq!(order.len(), 1, "{report}");
    assert_eq!(order[0]["location"], target.to_str().unwrap(), "{report}");
    assert_eq!(order[0]["kind"], "cargo_target", "{report}");
    assert_eq!(order[0]["band"], "recent", "{report}");
    assert_eq!(order[0]["size"], Value::Null, "a plan measures nothing");
    assert!(exists(&target.join("debug").join("x.bin")));
}

#[test]
fn a_reclaim_at_the_warning_pressure_does_not_reach_what_was_just_used() {
    let sandbox = sandbox_with_space();
    let project = project_with_a_job(&sandbox);

    let report = sandbox.json(&["clean", "--dry-run"]);

    let planned = outcome(&report, "planned");
    assert_eq!(planned["pressure"], "warning", "{report}");
    assert_eq!(planned["order"], json!([]), "{report}");
    assert!(planned["need"].as_u64().unwrap() > 0, "{report}");
    assert!(exists(&project.join("target")));
}

#[test]
fn a_critical_reclaim_removes_the_target_keeps_the_rest_and_status_shows_it() {
    let sandbox = sandbox_with_space();
    let project = project_with_a_job(&sandbox);
    fs::write(project.join("main.rs"), "fn main() {}").unwrap();

    let ran = sandbox.lanectl(&["clean", "--critical"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    let report = ran.json();
    assert_eq!(report["end"], "Finished", "{report}");
    let reclaimed = outcome(&report, "reclaimed");
    assert_eq!(reclaimed["removed"][0]["kind"], "cargo_target", "{report}");
    assert_eq!(reclaimed["removed"][0]["outcome"], "removed", "{report}");
    assert!(reclaimed["short"].as_u64().unwrap() > 0, "{report}");
    assert!(!exists(&project.join("target")), "target is gone");
    assert!(exists(&project.join("Cargo.toml")));
    assert!(exists(&project.join("main.rs")));
    assert!(exists(&project), "the workspace itself stays");

    let space = &sandbox.status()["space"];
    assert_eq!(space["pressure"], "critical", "{space}");
    assert_eq!(space["picked"], 1, "{space}");
    assert!(space["short"].as_u64().unwrap() > 0, "{space}");
}

#[test]
fn a_survey_shows_each_place_in_its_band_and_removes_nothing() {
    let sandbox = sandbox_with_space();
    let project = project_with_a_job(&sandbox);

    let report = sandbox.json(&["clean", "--survey"]);

    let surveyed = outcome(&report, "surveyed");
    let items = surveyed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{report}");
    assert_eq!(items[0]["band"], "recent", "{report}");
    assert_eq!(items[0]["size"], Value::Null, "no size unless asked");
    assert!(exists(&project.join("target")));
    assert_eq!(sandbox.status()["space"], Value::Null);

    let sized = sandbox.json(&["clean", "--survey", "--sizes"]);

    let items = outcome(&sized, "surveyed")["items"].as_array().unwrap();
    assert!(items[0]["size"].as_u64().unwrap() >= 1000, "{sized}");
}

#[test]
fn the_target_of_a_workspace_with_a_lease_is_claimed_and_not_removed_while_the_lease_is_held() {
    let sandbox = sandbox_with_space();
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

    let report = sandbox.json(&["clean", "--critical"]);

    let reclaimed = outcome(&report, "reclaimed");
    assert_eq!(reclaimed["removed"], json!([]), "{report}");
    assert_eq!(
        reclaimed["skipped"].as_array().unwrap().len(),
        1,
        "{report}"
    );
    assert!(
        exists(&project.join("target")),
        "kept while the lease is held"
    );

    let lease = held.json()["Granted"]["lease"].as_str().unwrap().to_owned();
    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    let again = sandbox.lanectl(&["clean", "--critical"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(!exists(&project.join("target")), "{}", again.stdout);
}

#[test]
fn a_target_that_is_a_link_is_not_followed_and_what_it_points_to_survives() {
    let sandbox = sandbox_with_space();
    let root = root_of(&sandbox);
    let project = root.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]\n").unwrap();
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("keep.txt"), "keep").unwrap();
    std::os::unix::fs::symlink(&elsewhere, project.join("target")).unwrap();

    let report = sandbox.json(&["clean", "--critical"]);

    assert_eq!(
        outcome(&report, "reclaimed")["removed"],
        json!([]),
        "{report}"
    );
    assert!(exists(&project.join("target")));
    assert_eq!(
        fs::read_to_string(elsewhere.join("keep.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn a_removed_key_of_the_old_cleaning_is_refused_naming_the_space_key() {
    let sandbox = Sandbox::new(LANECTL);
    let config = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(config, format!("{base}\n[cleanup]\nmode = \"on\"\n")).unwrap();

    let shown = sandbox.lanectl(&["config", "show"]);

    assert_ne!(shown.code, 0, "{shown:?}");
    assert!(shown.stderr.contains("cleanup.mode"), "{}", shown.stderr);
    assert!(shown.stderr.contains("[space]"), "{}", shown.stderr);
}

#[test]
fn status_has_no_hold_to_show_when_nothing_is_being_reclaimed_and_the_help_names_the_flags() {
    let sandbox = sandbox_with_space();
    assert_eq!(sandbox.status()["cleanings"], json!([]));
    let help = sandbox.lanectl(&["clean", "--help"]);
    assert_eq!(help.code, 0, "{help:?}");
    for flag in ["--dry-run", "--survey", "--critical"] {
        assert!(help.stdout.contains(flag), "{}", help.stdout);
    }
}
