//! The two levels of a health rule and the disks that can be added, as a
//! service manager would run them: a disk that is short past both its levels
//! is shown at the critical one and runs the commands of that level only, an
//! added disk has a line of its own, and the settings that cannot be made into
//! a rule are refused naming the key.
//!
//! As in `e2e_health`, a rule is made to be always short (a limit far above
//! any real free space) or never short (a limit of zero), so the tests do not
//! depend on how full the machine is.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::process::Command;

use lanectl_test_support::{Sandbox, setting, wait_until};
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// Whether the command of an alert made its marker file.
fn made(marker: &std::path::Path) -> bool {
    // arch-lint: allow(no-sync-io) reason="a test looks for a file a child process makes; no runtime is involved"
    marker.exists()
}

fn send(signal: &str, pid: u32) {
    let sent = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "kill {signal} {pid}");
}

/// The `health` object of `status`, once a daemon answers; `Null` before.
fn health_once_answered(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status"]);
    if ran.code == 0 {
        ran.json()["health"].clone()
    } else {
        Value::Null
    }
}

fn health_json(sandbox: &Sandbox) -> Value {
    sandbox.status()["health"].clone()
}

/// Adds `rules` to the settings file of `sandbox`.
fn write_rules(sandbox: &Sandbox, rules: &str) {
    let config_path = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config_path).unwrap();
    fs::write(config_path, format!("{base}\n{rules}")).unwrap();
}

#[test]
fn a_disk_short_past_both_levels_is_shown_critical_and_runs_the_critical_command_only() {
    let sandbox = Sandbox::new(LANECTL);
    let added = sandbox.path().join("data");
    fs::create_dir(&added).unwrap();
    let warning_marker = sandbox.path().join("warned");
    let critical_marker = sandbox.path().join("critical");
    write_rules(
        &sandbox,
        &format!(
            "[health.disk]\npath = {:?}\nbelow = \"2000000TiB\"\nrecover_above = \"2000001TiB\"\n\
             hold = 0\non_alert = [{{ do = \"command\", argv = [\"touch\", {:?}] }}]\n\
             [health.disk.critical]\nbelow = \"1000000TiB\"\nrecover_above = \"1000001TiB\"\n\
             on_alert = [{{ do = \"command\", argv = [\"touch\", {:?}] }}]\n\
             [health.disks.data]\npath = {:?}\nbelow = \"0\"\nrecover_above = \"0\"\n",
            sandbox.path(),
            warning_marker,
            critical_marker,
            added,
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    wait_until("the command of the critical level to run", || {
        made(&critical_marker)
    });
    wait_until("status to show the disk critical", || {
        health_once_answered(&sandbox)["watched"][0]["gauge"]["Short"]["level"] == "critical"
    });
    wait_until("the added disk to be read", || {
        health_json(&sandbox)["watched"][1]["gauge"] == "Ok"
    });
    assert!(
        !made(&warning_marker),
        "the warning level ran though the critical one covers it"
    );

    let health = health_json(&sandbox);
    let watched = health["watched"].as_array().unwrap();
    assert_eq!(watched.len(), 2);
    assert!(watched[0]["subject"]["Disk"].is_object(), "{}", watched[0]);
    assert_eq!(watched[0]["gauge"]["Short"]["reported"], true);
    assert_eq!(watched[0]["gauge"]["Short"]["level"], "critical");
    assert!(watched[1]["subject"]["Disk"].is_object(), "{}", watched[1]);
    assert!(
        watched[1]["subject"]["Disk"]["slot"]
            .to_string()
            .contains("data"),
        "{watched:?}"
    );
    assert_eq!(watched[1]["gauge"], "Ok");
    assert_eq!(
        watched[1]["subject"]["Disk"]["path"],
        added.to_str().unwrap()
    );

    let log = sandbox.json(&["log"]);
    assert!(log.to_string().contains("critical"), "{log}");

    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
}

#[test]
fn a_rule_with_one_level_is_shown_as_it_always_was() {
    let sandbox = Sandbox::new(LANECTL);
    write_rules(
        &sandbox,
        &format!(
            "[health.disk]\npath = {:?}\nbelow = \"2000000TiB\"\nrecover_above = \"2000001TiB\"\n\
             hold = 0\n",
            sandbox.path(),
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    wait_until("status to show the disk alerting", || {
        health_once_answered(&sandbox)["watched"][0]["gauge"]["Short"]["reported"] == true
    });

    let health = health_json(&sandbox);
    let entry = &health["watched"][0];
    assert_eq!(
        entry["subject"]["Disk"]["path"],
        sandbox.path().to_str().unwrap()
    );
    let log = sandbox.json(&["log"]);
    assert!(!log.to_string().contains("critical"), "{log}");

    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
}

#[test]
fn config_show_lists_the_keys_of_the_critical_level_and_of_an_added_disk() {
    let sandbox = Sandbox::new(LANECTL);
    write_rules(
        &sandbox,
        "[health.disk]\npath = \"/\"\nbelow = \"30GiB\"\nrecover_above = \"32GiB\"\nhold = 30\n\
         [health.disk.critical]\nbelow = \"10GiB\"\nrecover_above = \"12GiB\"\n\
         [health.disks.data]\npath = \"/vol/data\"\nbelow = \"50GiB\"\nrecover_above = \"55GiB\"\n\
         [health.disks.data.critical]\nbelow = \"20GiB\"\nrecover_above = \"22GiB\"\nhold = 0\n\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         [health.swap.critical]\nabove = \"16GiB\"\nrecover_below = \"12GiB\"\n",
    );

    let shown = sandbox.json(&["config", "show", "--origin"]);

    for key in [
        "health.disk.critical.below",
        "health.disk.critical.recover_above",
        "health.disk.critical.hold",
        "health.disks.data.path",
        "health.disks.data.below",
        "health.disks.data.critical.below",
        "health.disks.data.critical.hold",
        "health.swap.critical.above",
        "health.swap.critical.recover_below",
    ] {
        assert_eq!(setting(&shown, key).1, "File", "{key}");
    }
    assert_eq!(
        setting(&shown, "health.disk.critical.on_alert"),
        (json!([]), json!("Default"))
    );
    assert_eq!(setting(&shown, "health.disks.data.path").0, "/vol/data");
    assert!(!shown.to_string().contains("health.memory"), "{shown}");
}

#[test]
fn settings_that_cannot_be_made_into_a_rule_are_refused_naming_the_key() {
    let disk = "[health.disk]\npath = \"/\"\nbelow = \"10GiB\"\nrecover_above = \"12GiB\"\n";
    let swap = "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n";
    let cases = [
        (
            format!("{disk}[health.disk.critical]\nbelow = \"10GiB\"\nrecover_above = \"12GiB\"\n"),
            "health.disk.critical.below",
            "must be below the warning one",
        ),
        (
            format!("{disk}[health.disk.critical]\nbelow = \"5GiB\"\nrecover_above = \"20GiB\"\n"),
            "health.disk.critical.recover_above",
            "must be at most the warning one",
        ),
        (
            format!("{swap}[health.swap.critical]\nabove = \"4GiB\"\nrecover_below = \"3GiB\"\n"),
            "health.swap.critical.above",
            "must be above the warning one",
        ),
        (
            format!("{swap}[health.swap.critical]\nabove = \"16GiB\"\nrecover_below = \"5GiB\"\n"),
            "health.swap.critical.recover_below",
            "must be at least the warning one",
        ),
        (
            "[health.memory.critical]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n".to_owned(),
            "health.memory.below",
            "needs it",
        ),
        (
            format!(
                "{disk}[health.disks.data]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n"
            ),
            "health.disks.data.path",
            "two disks cannot watch the same path",
        ),
        (
            format!(
                "{disk}[health.disks.\"a:b\"]\npath = \"/vol\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n"
            ),
            "health.disks.a:b",
            "not a valid disk name",
        ),
        (
            format!("{disk}[health.disks.data]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n"),
            "health.disks.data.path",
            "needs it",
        ),
    ];
    for (rules, key, said) in cases {
        let sandbox = Sandbox::new(LANECTL);
        write_rules(&sandbox, &rules);

        let ran = sandbox.lanectl(&["status"]);

        assert_eq!(ran.code, 125, "{key}: {ran:?}");
        assert!(ran.stderr.contains(key), "{key}: {ran:?}");
        assert!(ran.stderr.contains(said), "{said}: {ran:?}");
        assert_eq!(ran.stdout, "", "{key}: {ran:?}");
    }
}
