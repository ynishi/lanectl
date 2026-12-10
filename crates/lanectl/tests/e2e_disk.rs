//! `lanectl disk` as the binary runs it: the daemon keeps a point of the free
//! space of the disk it watches, `disk` prints the points and the falls, and a
//! settings file that still writes the removed census is refused.
//!
//! The sandbox's daemon ticks every second, so its first round reads the disk
//! at once.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// A sandbox whose settings watch the disk of the sandbox, with limits so low
/// that it is never short.
fn watching_the_disk() -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let path = sandbox.path().to_path_buf();
    sandbox.edit_config(|text| {
        format!(
            "{text}\n[health.disk]\npath = {path:?}\nbelow = \"1MiB\"\nrecover_above = \"2MiB\"\n"
        )
    });
    sandbox
}

/// The points `disk` prints.
fn points(sandbox: &Sandbox) -> Vec<Value> {
    sandbox.json(&["disk"])["points"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn disk_prints_the_points_the_daemon_kept_and_the_falls() {
    let sandbox = watching_the_disk();
    let _daemon = sandbox.start_daemon();

    wait_until("a point of the free space", || !points(&sandbox).is_empty());
    let shown = sandbox.json(&["disk", "--since", "1h"]);

    let first = &shown["points"][0];
    assert!(first["at"].as_i64().is_some(), "{shown}");
    assert!(
        first["free"].as_u64().is_some_and(|free| free > 0),
        "{shown}"
    );
    assert!(first["volume"].as_str().is_some(), "{shown}");
    assert!(!first["disk"].is_null(), "{shown}");
    assert!(shown["since"].as_i64().is_some(), "{shown}");
    // One reading, or a few that moved less than a step: nothing fell.
    assert!(shown["falls"].as_array().is_some(), "{shown}");
}

#[test]
fn disk_without_a_disk_watched_prints_no_point_and_a_wrong_length_is_refused() {
    let sandbox = Sandbox::new(LANECTL).served();

    let shown = sandbox.json(&["disk"]);
    assert_eq!(shown["points"], Value::Array(Vec::new()), "{shown}");
    assert_eq!(shown["falls"], Value::Array(Vec::new()), "{shown}");
    for wrong in ["2", "2w", "0s"] {
        let refused = sandbox.lanectl(&["disk", "--since", wrong]);
        assert_ne!(refused.code, 0, "{wrong}: {refused:?}");
    }
}

#[test]
fn a_settings_file_that_writes_the_census_is_refused_naming_it() {
    for extra in [
        "\n[census]\nscan = [\"/tmp\"]\ntop = 10\nmin_size = \"1MiB\"\nmin_growth = \"1MiB\"\n",
        "\n[[health.schedule]]\nname = \"survey\"\nevery = 60\ntimeout = 30\n\
         run = [{ do = \"census\" }]\n",
    ] {
        let sandbox = Sandbox::new(LANECTL);
        sandbox.edit_config(|text| format!("{text}{extra}"));
        let refused = sandbox.lanectl(&["config", "show"]);
        assert_ne!(refused.code, 0, "{refused:?}");
        assert!(
            refused.stderr.contains("census")
                && refused.stderr.contains("was removed")
                && refused.stderr.contains("lanectl disk"),
            "the refusal names the census and says what shows the space: {refused:?}"
        );
    }
}
