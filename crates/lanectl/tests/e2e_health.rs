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

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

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

/// The `health` object of `status --json`.
fn health_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let status: Value = serde_json::from_str(ran.stdout.trim()).unwrap();
    status["health"].clone()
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
        status_once_answered(&sandbox).contains("(alerting)")
    });

    let text = status_text(&sandbox);
    let line = format!("  disk {}: short since ", sandbox.path().display());
    assert!(text.contains(&line), "{text}");
    assert!(text.contains("(alerting)\n"), "{text}");
    assert!(!text.contains("the daemon is not running"), "{text}");
    let health = health_json(&sandbox);
    assert_eq!(health["current"], true);
    assert_eq!(health["watched"][0]["kind"], "disk");
    assert_eq!(health["watched"][0]["state"], "alerting");
    assert_eq!(
        health["watched"][0]["path"],
        sandbox.path().to_str().unwrap()
    );
    assert_eq!(health["watched"][0]["probe"]["state"], "readable");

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
        status_once_answered(&sandbox).contains(": ok\n")
    });

    let text = status_text(&sandbox);
    assert!(
        text.contains(&format!("  disk {}: ok\n", sandbox.path().display())),
        "{text}"
    );
    assert!(
        !marker.exists(),
        "the command ran though the disk was not short"
    );
    assert_eq!(health_json(&sandbox)["watched"][0]["state"], "ok");

    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
    assert!(!marker.exists());
}

#[test]
fn with_no_rule_status_says_nothing_is_watched() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = sandbox.start(&["daemon"]);
    wait_until("the daemon to answer", || {
        status_once_answered(&sandbox).contains("daemon: running")
    });

    let text = status_text(&sandbox);

    assert!(text.ends_with("health: nothing watched\n"), "{text}");
    let health = health_json(&sandbox);
    assert_eq!(health["watched"].as_array().unwrap().len(), 0);
    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
}

#[test]
fn config_show_lists_the_rule_as_the_file_wrote_it() {
    let sandbox = sandbox_with_rule("10GiB", "12GiB", Path::new("/tmp/marker"));

    let ran = sandbox.lanectl(&["config", "show", "--origin"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    let out = ran.stdout;
    assert!(
        out.contains("health.repeat_after = 900s  (default)\n"),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "health.disk.path = {}  (file)\n",
            sandbox.path().display()
        )),
        "{out}"
    );
    assert!(out.contains("health.disk.below = 10GiB  (file)\n"), "{out}");
    assert!(
        out.contains("health.disk.recover_above = 12GiB  (file)\n"),
        "{out}"
    );
    assert!(out.contains("health.disk.hold = 0s  (file)\n"), "{out}");
    assert!(
        out.contains(
            "health.disk.on_alert = [{ do = \"command\", argv = [\"touch\", \"/tmp/marker\"] }]  (file)\n"
        ),
        "{out}"
    );
    assert!(!out.contains("health.memory"), "{out}");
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
