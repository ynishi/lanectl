//! The census, as the binary runs it: a schedule with `do = "census"` walks the
//! scan roots, `log` lists a large directory as `disk_unaccounted`, `status`
//! shows what the last census found, and nothing is removed for any of it.
//!
//! The sandbox's daemon ticks every second, so a schedule of one second is due
//! at the second round after it was first seen.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::process::Command;

use lanectl_test_support::{Sandbox, wait_until};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// Adds `extra` to the settings file of the sandbox.
fn write_settings(sandbox: &Sandbox, extra: &str) {
    let config_path = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config_path).unwrap();
    fs::write(config_path, format!("{base}{extra}")).unwrap();
}

fn send(signal: &str, pid: u32) {
    let sent = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "kill {signal} {pid}");
}

/// A directory of `megabytes` MiB of data that is really written (a sparse file
/// takes no blocks).
fn fill(dir: &std::path::Path, megabytes: usize) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("data"), vec![7_u8; megabytes * 1024 * 1024]).unwrap();
}

#[test]
fn the_census_lists_the_large_directories_and_removes_nothing() {
    let sandbox = Sandbox::new(LANECTL);
    let scan = sandbox.work_dir().to_path_buf();
    let stray = scan.join("stray");
    fill(&stray, 3);
    write_settings(
        &sandbox,
        &format!(
            "\n[census]\nscan = [{scan:?}]\ntop = 10\nmin_size = \"1MiB\"\nmin_growth = \"1MiB\"\n\
             \n[[health.schedule]]\nname = \"census\"\nevery = 1\ntimeout = 30\n\
             run = [{{ do = \"census\" }}]\n"
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();
    let events = |kind: &str| -> Vec<String> {
        sandbox.json(&["log", "--kind", kind])["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["Watch"]["event"].to_string())
            .collect()
    };
    wait_until("the log to name the large directory", || {
        events("disk_unaccounted")
            .iter()
            .any(|event| event.contains("stray"))
    });
    wait_until("status to show the last census", || {
        !sandbox.status()["health"]["census"].is_null()
    });
    // `log` and `status` ask the daemon, so they are read while the daemon runs.
    let details = events("disk_unaccounted");
    let status = sandbox.status();

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");

    assert!(
        details.iter().any(|detail| detail.contains("stray")),
        "{details:?}"
    );
    assert!(stray.join("data").exists(), "the census removed something");
    assert!(
        status["health"]["census"]["unaccounted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|found| found["dir"].as_str().unwrap().ends_with("stray")),
        "{status}"
    );
}

#[test]
fn a_census_that_is_not_written_runs_nothing_and_a_holding_is_refused_naming_space() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        "\n[[holdings]]\nname = \"claude\"\nkind = \"transcript\"\nroot = \"/tmp\"\n",
    );
    let refused = sandbox.lanectl(&["status"]);
    assert_ne!(refused.code, 0, "{refused:?}");
    assert!(
        refused.stderr.contains("holdings") && refused.stderr.contains("space.resources"),
        "the refusal names its key and the one to use: {refused:?}"
    );
}
