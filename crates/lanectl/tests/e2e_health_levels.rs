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

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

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

fn status_text(sandbox: &Sandbox) -> String {
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    ran.stdout
}

/// What `status` prints, for a wait: until the daemon listens, `status` finds
/// no daemon and prints nothing.
fn status_once_answered(sandbox: &Sandbox) -> String {
    sandbox.lanectl(&["status"]).stdout
}

fn health_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let status: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    status["health"].clone()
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
        status_once_answered(&sandbox).contains("critical since")
    });

    let text = status_text(&sandbox);
    let line = format!("  disk {}: critical since ", sandbox.path().display());
    assert!(text.contains(&line), "{text}");
    assert!(text.contains("(alerting)\n"), "{text}");
    wait_until("the added disk to be read", || {
        status_text(&sandbox).contains(&format!("  disk:data {}: ok\n", added.display()))
    });
    assert!(
        !made(&warning_marker),
        "the warning level ran though the critical one covers it"
    );

    let health = health_json(&sandbox);
    let watched = health["watched"].as_array().unwrap();
    assert_eq!(watched.len(), 2);
    assert_eq!(watched[0]["kind"], "disk");
    assert_eq!(watched[0]["state"], "alerting");
    assert_eq!(watched[0]["level"], "critical");
    assert!(watched[0].get("name").is_none(), "{watched:?}");
    assert_eq!(watched[1]["kind"], "disk");
    assert_eq!(watched[1]["name"], "disk:data");
    assert_eq!(watched[1]["state"], "ok");
    assert!(watched[1].get("level").is_none(), "{watched:?}");
    assert_eq!(watched[1]["path"], added.to_str().unwrap());

    let log = sandbox.lanectl(&["log"]);
    assert_eq!(log.code, 0, "{log:?}");
    assert!(log.stdout.contains("disk critical"), "{}", log.stdout);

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
        status_once_answered(&sandbox).contains("(alerting)")
    });

    let text = status_text(&sandbox);
    assert!(
        text.contains(&format!(
            "  disk {}: short since ",
            sandbox.path().display()
        )),
        "{text}"
    );
    assert!(!text.contains("critical"), "{text}");
    let health = health_json(&sandbox);
    let entry = &health["watched"][0];
    assert!(entry.get("level").is_none(), "{entry:?}");
    assert!(entry.get("name").is_none(), "{entry:?}");
    let log = sandbox.lanectl(&["log"]);
    assert!(!log.stdout.contains("critical"), "{}", log.stdout);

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

    let ran = sandbox.lanectl(&["config", "show", "--origin"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    let out = ran.stdout;
    for line in [
        "health.disk.critical.below = 10GiB  (file)\n",
        "health.disk.critical.recover_above = 12GiB  (file)\n",
        "health.disk.critical.hold = 30s  (file)\n",
        "health.disk.critical.on_alert = []  (default)\n",
        "health.disks.data.path = /vol/data  (file)\n",
        "health.disks.data.below = 50GiB  (file)\n",
        "health.disks.data.critical.below = 20GiB  (file)\n",
        "health.disks.data.critical.hold = 0s  (file)\n",
        "health.swap.critical.above = 16GiB  (file)\n",
        "health.swap.critical.recover_below = 12GiB  (file)\n",
    ] {
        assert!(out.contains(line), "{line:?} not in\n{out}");
    }
    assert!(!out.contains("health.memory"), "{out}");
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
