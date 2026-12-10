//! The canary of the isolation: whether the process of another user is seen by
//! the lanectl that runs here, in the direction the run expects.
//!
//! A machine test is run where the processes of other users are not seen. That
//! is a property of the machine, not of lanectl, so it is checked, on every
//! run, by a process nobody here started: the verification starts `sleep` with
//! a marker as the user it runs as (the foreign marker), and this test asks
//! lanectl whether its guard counts that `sleep` as a build.
//!
//! The recipe of the sandbox is fenced (`lanectl_test_support::fence`) and its
//! own recipe names `sleep` with the foreign marker, the same shape of recipe
//! the machine tests use. The guard runs in the mode `shadow`, so it only
//! records what it sees and stops nothing, and `status` says what it saw:
//!
//! ```text
//!   CanaryExpect::Visible   the marker process is listed among the strays
//!                           (the run is not isolated, so lanectl sees it: the
//!                           canary can see at all)
//!   CanaryExpect::Hidden    no stray with the marker is listed after several
//!                           rounds of the guard (the run is isolated)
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

use std::thread::sleep;
use std::time::Duration;

use lanectl_core::infra::platform::CURRENT;
use lanectl_test_support::fence::{self, OwnRecipe};
use lanectl_test_support::isolation::{CanaryExpect, foreign_marker, lanectl_bin};
use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The settings of the test before the fence: short intervals, and a guard
/// that looks every 0.2 s, confirms a stray after 0.5 s and stops nothing.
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
mode = "shadow"
confirm_after = 0.5
"#;

/// The recipe that is the test's own.
const OWN_RECIPE: &str = "sleeper";

/// The table of the recipe that is the test's own: its heavy command is `sleep`
/// with the foreign marker.
const OWN_TABLE: &str =
    "class = \"build\"\nheavy = [{ program = [\"sleep\"], any_arg = [\"@MARKER@\"] }]";

/// How long the `Hidden` direction lets the guard look: many rounds of it, and
/// several times its confirming time.
const LOOK: Duration = Duration::from_secs(3);

/// The builds the guard of `sandbox` lists (strays, and the ones it has
/// cleared lately) whose command is `sleep` with `marker`.
fn marked(sandbox: &Sandbox, marker: &str) -> Vec<Value> {
    let guard = sandbox.status()["guard"].clone();
    ["strays", "recently_cleared"]
        .iter()
        .filter_map(|list| guard[*list].as_array().cloned())
        .flatten()
        .filter(|build| {
            let command = &build["subject"]["command"];
            command["program"] == "sleep" && command["args"].to_string().contains(marker)
        })
        .collect()
}

#[test]
fn the_process_of_another_user_is_seen_or_not_as_the_run_expects() {
    let expect = CanaryExpect::from_env();
    let marker = foreign_marker();
    let sandbox = fence::sandbox(
        lanectl_bin(),
        CONFIG,
        &OwnRecipe {
            name: OWN_RECIPE,
            marker: &marker,
            table: &OWN_TABLE.replace("@MARKER@", &marker),
        },
    )
    // The guard runs in the daemon.
    .served();

    match expect {
        CanaryExpect::Visible => {
            wait_until(
                &format!(
                    "on {CURRENT:?}: the guard to see the process with the foreign marker \
                     (if it never does, the canary sees nothing and proves nothing about \
                     the isolation)"
                ),
                || !marked(&sandbox, &marker).is_empty(),
            );
        }
        CanaryExpect::Hidden => {
            sleep(LOOK);
            let seen = marked(&sandbox, &marker);
            assert!(
                seen.is_empty(),
                "on {CURRENT:?}: the process with the foreign marker is seen, so the run \
                 is not isolated: {seen:?}"
            );
        }
    }
}
