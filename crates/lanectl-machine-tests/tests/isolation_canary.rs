//! The canary of the isolation: whether the process of another user is seen by
//! the lanectl that runs here, in the direction the run expects.
//!
//! A machine test is run where the processes of other users are not seen. That
//! is a property of the machine, not of lanectl, so it is checked, on every
//! run, by a process nobody here started: the verification starts `sleep` with
//! a marker as the user it runs as (the foreign marker), and this test asks
//! lanectl whether it counts that `sleep` as a build.
//!
//! The recipe of the sandbox is fenced (`lanectl_test_support::fence`) and its
//! own recipe names `sleep` with the foreign marker, the same shape of recipe
//! the machine tests use. A sweep is set up and a dry run of `lanectl clean`
//! says what it would do, as `e2e_clean_sweeps.rs` reads it:
//!
//! ```text
//!   CanaryExpect::Visible   the sweep is skipped, because the marker process runs
//!                           (the run is not isolated, so lanectl sees it: the
//!                           canary can see at all)
//!   CanaryExpect::Hidden    the sweep would run: no build is counted, and none
//!                           is unsure (the run is isolated)
//! ```
//!
//! This test does not call `Isolation::from_env`: the `Visible` direction is
//! run outside the isolation on purpose, to show that the canary sees what the
//! isolation then hides.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;

use lanectl_core::infra::platform::CURRENT;
use lanectl_test_support::Sandbox;
use lanectl_test_support::fence::{self, OwnRecipe};
use lanectl_test_support::isolation::{CanaryExpect, foreign_marker, lanectl_bin};
use serde_json::Value;

/// The settings of the test before the fence: a cleaning that runs for real
/// with every workspace idle at once, and a sweep that is never started (the
/// test asks for a dry run).
const CONFIG: &str = r#"
[cleanup]
mode = "on"
idle_after = 0

[[cleanup.sweeps]]
name = "canary"
program = "/bin/true"
frees = "@FREES@"
"#;

/// The recipe that is the test's own.
const OWN_RECIPE: &str = "sleeper";

/// The table of the recipe that is the test's own: its heavy command is `sleep`
/// with the foreign marker.
const OWN_TABLE: &str =
    "class = \"build\"\nheavy = [{ program = [\"sleep\"], any_arg = [\"@MARKER@\"] }]";

/// A work tree lanectl has run a job in: a project with a `Cargo.toml`, so a
/// cleaning has something to look at.
fn project_with_a_job(sandbox: &Sandbox) {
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
}

/// What a dry run of `lanectl clean` says, as JSON.
fn dry_run(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["--json", "clean", "--dry-run"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

#[test]
fn the_process_of_another_user_is_seen_or_not_as_the_run_expects() {
    let expect = CanaryExpect::from_env();
    let marker = foreign_marker();
    let scratch = tempfile::tempdir().unwrap();
    let frees = fs::canonicalize(scratch.path()).unwrap();
    let sandbox = fence::sandbox(
        lanectl_bin(),
        &CONFIG.replace("@FREES@", frees.to_str().unwrap()),
        &OwnRecipe {
            name: OWN_RECIPE,
            marker: &marker,
            table: &OWN_TABLE.replace("@MARKER@", &marker),
        },
    )
    // `run` and `clean` ask the daemon.
    .served();
    project_with_a_job(&sandbox);

    let json = dry_run(&sandbox);

    let sweep = &json["sweeps"][0];
    match expect {
        CanaryExpect::Visible => {
            assert!(
                sweep["result"]["Skipped"]["BuildsRunning"]
                    .as_u64()
                    .is_some_and(|builds| builds >= 1),
                "on {CURRENT:?}: the process with the foreign marker is not seen, so the \
                 canary sees nothing and proves nothing about the isolation: {json}"
            );
        }
        CanaryExpect::Hidden => {
            assert_eq!(
                sweep["result"], "WouldRun",
                "on {CURRENT:?}: the process with the foreign marker is seen (or \
                 something is not known), so the run is not isolated: {json}"
            );
        }
    }
}
