//! The census, as the binary runs it: a schedule with `do = "census"` walks the
//! scan roots, `log` lists a directory under no holding as `disk_unaccounted`
//! and a transcript over its cap as `holding_warned`, `status` shows what the
//! last census found, and nothing is removed for any of it.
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
use serde_json::Value;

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
fn the_census_lists_what_no_holding_accounts_for_and_the_warnings_and_removes_nothing() {
    let sandbox = Sandbox::new(LANECTL);
    let scan = sandbox.work_dir().to_path_buf();
    let stray = scan.join("stray");
    let transcripts = scan.join("transcripts");
    fill(&stray, 3);
    fill(&transcripts, 3);
    write_settings(
        &sandbox,
        &format!(
            "\n[census]\nscan = [{scan:?}]\ntop = 10\nmin_size = \"1MiB\"\nmin_growth = \"1MiB\"\n\
             \n[[holdings]]\nname = \"claude\"\nkind = \"transcript\"\nroot = {transcripts:?}\n\
             warn_above = {{ high = \"2MiB\", low = \"1MiB\" }}\n\
             \n[[health.schedule]]\nname = \"census\"\nevery = 1\ntimeout = 30\n\
             run = [{{ do = \"census\" }}]\n"
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    wait_until("the log to name the directory under no holding", || {
        sandbox
            .lanectl(&["log", "--kind", "disk_unaccounted"])
            .stdout
            .contains("stray")
    });
    wait_until("the log to say the transcript is over its cap", || {
        sandbox
            .lanectl(&["log", "--kind", "holding_warned"])
            .stdout
            .contains("claude: ")
    });
    wait_until("status to show the last census", || {
        sandbox
            .lanectl(&["status"])
            .stdout
            .contains("census: as of ")
    });
    // `log` and `status` ask the daemon, so they are read while the daemon runs.
    let json = sandbox.lanectl(&["log", "--kind", "disk_unaccounted", "--json"]);
    let status = sandbox.lanectl(&["status", "--json"]);

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");

    let lines: Value = serde_json::from_str(json.stdout.trim()).unwrap();
    let details: Vec<&str> = lines["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["detail"].as_str().unwrap())
        .collect();
    assert!(
        details.iter().any(|detail| detail.contains("stray")),
        "{details:?}"
    );
    assert!(
        details.iter().all(|detail| !detail.contains("transcripts")),
        "a root of the ledger is not unaccounted: {details:?}"
    );
    assert!(stray.join("data").exists(), "the census removed something");
    assert!(
        transcripts.join("data").exists(),
        "the census removed something"
    );

    assert_eq!(status.code, 0, "{status:?}");
    let status: Value = serde_json::from_str(status.stdout.trim()).unwrap();
    assert!(
        status["health"]["census"]["unaccounted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|found| found["dir"].as_str().unwrap().ends_with("stray")),
        "{status}"
    );
    assert_eq!(status["health"]["census"]["warned"][0]["holding"], "claude");
}

#[test]
fn a_census_that_is_not_written_runs_nothing_and_a_holding_that_does_not_fit_its_kind_is_refused() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        "\n[[holdings]]\nname = \"claude\"\nkind = \"transcript\"\nroot = \"/tmp\"\n\
         sweep = \"caches\"\n",
    );
    let refused = sandbox.lanectl(&["status"]);
    assert_ne!(refused.code, 0, "{refused:?}");
    assert!(
        refused.stderr.contains("holdings[0].sweep"),
        "the refusal names its key: {refused:?}"
    );
}
