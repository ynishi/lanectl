//! The health check of `lanectl daemon`, as a service manager would run it: a
//! rule for the disk of the sandbox, a command run at the alert, and `status`
//! saying where the resource stands.
//!
//! The rule is made to be always short (a limit far above any real free space)
//! or never short (a limit of zero), so the tests do not depend on how full the
//! machine is. The alert's command is `touch <marker>` in the sandbox, so the
//! test sees that the daemon ran it. The settings file of a
//! [`lanectl_test_support::Sandbox`] sets `timing.daemon_tick` to one second, so a round takes
//! one second and no test waits longer than a few.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use lanectl_test_support::{Sandbox, setting, wait_until};
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// A limit far above any free space a machine has: 10^6 TiB.
const FAR_ABOVE: &str = "1000000TiB";

/// The settings of a sandbox with a disk rule on its own directory: short
/// below `below` and recovered above `recover_above`, no holding time, and
/// `touch marker` at each alert.
fn sandbox_with_rule(below: &str, recover_above: &str, marker: &Path) -> Sandbox {
    let sandbox = Sandbox::new(LANECTL);
    let config_path = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config_path).unwrap();
    let rule = format!(
        "\n[health.disk]\npath = {:?}\nbelow = {below:?}\nrecover_above = {recover_above:?}\n\
         hold = 0\non_alert = [{{ do = \"command\", argv = [\"touch\", {:?}] }}]\n",
        sandbox.path(),
        marker,
    );
    fs::write(config_path, format!("{base}{rule}")).unwrap();
    sandbox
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

/// The `health` object of `status`.
fn health_json(sandbox: &Sandbox) -> Value {
    sandbox.status()["health"].clone()
}

fn send(signal: &str, pid: u32) {
    let sent = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "kill {signal} {pid}");
}

#[test]
fn a_disk_that_is_short_runs_the_command_of_its_rule_and_status_shows_it_alerting() {
    let marker = PathBuf::from("alerted");
    let sandbox = sandbox_with_rule(FAR_ABOVE, "1000001TiB", &marker);
    // The command runs in the directory the daemon was started in, so the
    // marker is relative to the sandbox's working directory.
    let marker = sandbox.work_dir().join(&marker);
    assert!(!marker.exists());

    let daemon = sandbox.start(&["daemon"]);
    // arch-lint: allow(no-sync-io) reason="a test polls for a file a child process makes; no runtime is involved"
    wait_until("the command of the rule to run", || marker.exists());
    wait_until("status to show the disk alerting", || {
        health_once_answered(&sandbox)["watched"][0]["gauge"]["Short"]["reported"] == true
    });

    let health = health_json(&sandbox);
    assert!(
        health["watched"][0]["subject"]["Disk"].is_object(),
        "{}",
        health["watched"][0]
    );
    assert_eq!(health["watched"][0]["gauge"]["Short"]["reported"], true);
    assert_eq!(
        health["watched"][0]["subject"]["Disk"]["path"],
        sandbox.path().to_str().unwrap()
    );
    assert_eq!(health["watched"][0]["probe"], "Readable");

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
    // With the daemon gone there is no one to say where the disk stands.
    let stopped = sandbox.lanectl(&["status"]);
    assert_eq!(stopped.code, 125, "{stopped:?}");
}

#[test]
fn a_disk_that_is_never_short_runs_nothing_and_status_says_ok() {
    let marker = PathBuf::from("alerted");
    let sandbox = sandbox_with_rule("0", "0", &marker);
    let marker = sandbox.work_dir().join(&marker);

    let daemon = sandbox.start(&["daemon"]);
    wait_until("status to show the disk read and ok", || {
        health_once_answered(&sandbox)["watched"][0]["gauge"] == "Ok"
    });

    let health = health_json(&sandbox);
    assert_eq!(
        health["watched"][0]["subject"]["Disk"]["path"],
        sandbox.path().to_str().unwrap()
    );
    assert!(
        !marker.exists(),
        "the command ran though the disk was not short"
    );

    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
    assert!(!marker.exists());
}

#[test]
fn with_no_rule_status_says_nothing_is_watched() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

    let health = health_json(&sandbox);

    assert_eq!(health["watched"], json!([]), "{health}");
    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
}

#[test]
fn config_show_lists_the_rule_as_the_file_wrote_it() {
    let sandbox = sandbox_with_rule("10GiB", "12GiB", Path::new("/tmp/marker"));

    let shown = sandbox.json(&["config", "show", "--origin"]);

    assert_eq!(setting(&shown, "health.repeat_after").1, "Default");
    for key in [
        "health.disk.path",
        "health.disk.below",
        "health.disk.recover_above",
        "health.disk.hold",
        "health.disk.on_alert",
    ] {
        assert_eq!(setting(&shown, key).1, "File", "{key}");
    }
    assert_eq!(
        setting(&shown, "health.disk.path").0,
        sandbox.path().to_str().unwrap()
    );
    let on_alert = setting(&shown, "health.disk.on_alert").0.to_string();
    assert!(
        on_alert.contains("touch") && on_alert.contains("/tmp/marker"),
        "{on_alert}"
    );
    assert!(!shown.to_string().contains("health.memory"), "{shown}");
}

#[test]
fn a_rule_the_settings_refuse_stops_the_command_and_names_the_key() {
    let cases = [
        (
            "[health.disk]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
             on_alert = [{ do = \"reboot\" }]\n",
            "health.disk.on_alert[0].do",
        ),
        (
            "[health.memory]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
             on_alert = [{ do = \"clean\" }]\n",
            "health.memory.on_alert[0].do",
        ),
        (
            "[health.disk]\npath = \"/\"\nbelow = \"2GiB\"\nrecover_above = \"1GiB\"\n",
            "health.disk.recover_above",
        ),
        (
            "[health.disk]\npath = \"relative\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n",
            "health.disk.path",
        ),
        (
            "[health.swap]\nabove = \"lots\"\nrecover_below = \"1GiB\"\n",
            "health.swap.above",
        ),
    ];
    for (rule, key) in cases {
        let sandbox = Sandbox::new(LANECTL);
        let config_path = sandbox.path().join("config.toml");
        let base = fs::read_to_string(&config_path).unwrap();
        fs::write(&config_path, format!("{base}\n{rule}")).unwrap();

        let ran = sandbox.lanectl(&["status"]);

        assert_eq!(ran.code, 125, "{key}: {ran:?}");
        assert!(ran.stderr.contains(key), "{key}: {ran:?}");
        assert_eq!(ran.stdout, "", "{key}: {ran:?}");
    }
}
