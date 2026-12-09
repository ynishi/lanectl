//! The two measures the health check learned, as a service manager would run
//! them: a group of processes whose resident memory is watched by a daemon
//! that finds a process the test started, and the settings that write memory
//! as a share of the total or cannot be made into a rule.
//!
//! The process the group counts is a link to `sleep` under a name nothing else
//! on the machine has, so the pattern finds it and only it. The limit is one
//! byte, so any process that holds memory is above it, and the group alerts
//! whatever the machine does.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// Whether the command of an alert made its marker file.
fn made(marker: &Path) -> bool {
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

/// A program name that no other process has: this test process's id in it.
fn unique_program() -> String {
    format!("lanectl-measure-sleeper-{}", std::process::id())
}

/// Where the `sleep` of this machine is.
fn sleep_program() -> PathBuf {
    ["/bin/sleep", "/usr/bin/sleep"]
        .into_iter()
        .map(PathBuf::from)
        // arch-lint: allow(no-sync-io) reason="a test looks for a program; no runtime is involved"
        .find(|path| path.exists())
        .expect("this machine has a sleep program")
}

/// Starts a `sleep` under the unique name, for a minute at most.
fn start_sleeper(sandbox: &Sandbox) -> Child {
    let link = sandbox.path().join(unique_program());
    symlink(sleep_program(), &link).unwrap();
    Command::new(&link)
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// The rule of a group `measure` that counts the sleeper: short above one
/// byte, recovered below one byte, no holding time, and `touch marker` at each
/// alert.
fn group_rule(marker: &Path) -> String {
    format!(
        "[health.processes.measure]\nmatch = [{{ program = [{:?}] }}]\nabove = \"1\"\n\
         recover_below = \"1\"\nhold = 0\n\
         on_alert = [{{ do = \"command\", argv = [\"touch\", {:?}] }}]\n",
        unique_program(),
        marker,
    )
}

#[test]
fn a_daemon_finds_the_process_a_pattern_names_and_alerts_and_recovers_when_it_ends() {
    let sandbox = Sandbox::new(LANECTL);
    let marker = PathBuf::from("alerted");
    write_rules(&sandbox, &group_rule(&marker));
    let marker = sandbox.work_dir().join(&marker);
    let mut sleeper = start_sleeper(&sandbox);

    let daemon = sandbox.start(&["daemon"]);
    wait_until("the command of the group's alert to run", || made(&marker));
    wait_until("status to show the group alerting", || {
        status_once_answered(&sandbox).contains("(alerting)")
    });

    let text = status_text(&sandbox);
    assert!(text.contains("  processes:measure: short since "), "{text}");
    let health = health_json(&sandbox);
    let watched = health["watched"].as_array().unwrap();
    assert_eq!(watched.len(), 1, "{watched:?}");
    assert_eq!(watched[0]["kind"], "processes");
    assert_eq!(watched[0]["name"], "processes:measure");
    assert_eq!(watched[0]["state"], "alerting");
    assert!(watched[0].get("path").is_none(), "{watched:?}");
    assert!(watched[0].get("level").is_none(), "{watched:?}");

    let log = sandbox.lanectl(&["log"]);
    assert_eq!(log.code, 0, "{log:?}");
    assert!(log.stdout.contains("processes:measure"), "{}", log.stdout);

    // The process ends: nothing is counted, and the group recovers.
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    wait_until("status to show the group ok again", || {
        status_text(&sandbox).contains("  processes:measure: ok\n")
    });
    let log = sandbox.lanectl(&["log"]);
    assert!(log.stdout.contains("processes:measure"), "{}", log.stdout);

    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
}

#[test]
fn a_group_that_matches_nothing_is_ok() {
    let sandbox = Sandbox::new(LANECTL);
    write_rules(
        &sandbox,
        "[health.processes.nothing]\nmatch = [{ program = [\"lanectl-no-such-program\"] }]\n\
         above = \"1\"\nrecover_below = \"1\"\nhold = 0\n",
    );

    let daemon = sandbox.start(&["daemon"]);
    wait_until("status to show the group read and ok", || {
        status_once_answered(&sandbox).contains("  processes:nothing: ok\n")
    });

    let health = health_json(&sandbox);
    assert_eq!(health["watched"][0]["kind"], "processes");
    assert_eq!(health["watched"][0]["state"], "ok");

    send("-TERM", daemon.id());
    assert_eq!(daemon.finish().code, 0);
}

#[test]
fn config_show_lists_a_group_and_the_shares_of_memory() {
    let sandbox = Sandbox::new(LANECTL);
    write_rules(
        &sandbox,
        "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20%\"\n\
         [health.memory.critical]\nbelow = \"5GiB\"\nrecover_above = \"6GiB\"\n\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         [health.processes.java]\nmatch = [{ program = [\"java\"] }]\n\
         older_than = 3600\nlarger_than = \"1GiB\"\nabove = \"16GiB\"\nrecover_below = \"14GiB\"\n",
    );

    let ran = sandbox.lanectl(&["config", "show", "--origin"]);

    // The critical level of memory is in sizes while the first is in shares:
    // refused, and nothing is shown.
    assert_eq!(ran.code, 125, "{ran:?}");
    assert!(
        ran.stderr.contains("health.memory.critical.below"),
        "{ran:?}"
    );

    let sandbox = Sandbox::new(LANECTL);
    write_rules(
        &sandbox,
        "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20%\"\n\
         [health.memory.critical]\nbelow = \"5%\"\nrecover_above = \"8%\"\n\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         [health.processes.java]\nmatch = [{ program = [\"java\"], no_arg = [\"--stop\"] }]\n\
         older_than = 3600\nlarger_than = \"1GiB\"\nabove = \"16GiB\"\nrecover_below = \"14GiB\"\n",
    );
    let ran = sandbox.lanectl(&["config", "show", "--origin"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    let out = ran.stdout;
    for line in [
        "health.memory.below = 15%  (file)\n",
        "health.memory.recover_above = 20%  (file)\n",
        "health.memory.critical.below = 5%  (file)\n",
        "health.memory.critical.recover_above = 8%  (file)\n",
        "health.swap.above = 8GiB  (file)\n",
        "health.processes.java.older_than = 3600s  (file)\n",
        "health.processes.java.larger_than = 1GiB  (file)\n",
        "health.processes.java.above = 16GiB  (file)\n",
        "health.processes.java.recover_below = 14GiB  (file)\n",
        "health.processes.java.hold = 60s  (default)\n",
    ] {
        assert!(out.contains(line), "{line:?} not in\n{out}");
    }
    assert!(
        out.contains("health.processes.java.match = ["),
        "the match is listed as patterns:\n{out}"
    );

    let json = sandbox.lanectl(&["config", "show", "--json"]);
    assert_eq!(json.code, 0, "{json:?}");
    assert!(json.stdout.contains("\"15%\""), "{}", json.stdout);
}

#[test]
fn settings_that_cannot_be_made_into_a_rule_are_refused_naming_the_key() {
    let java = "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\n";
    let cases = [
        (
            "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20GiB\"\n".to_owned(),
            "health.memory.recover_above",
            "both be sizes or both be shares",
        ),
        (
            "[health.memory]\nbelow = \"15%\"\nrecover_above = \"100%\"\n".to_owned(),
            "health.memory.recover_above",
            "below 100%",
        ),
        (
            "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"0\"\n".to_owned(),
            "health.swap.recover_below",
            "above zero",
        ),
        (
            "[health.swap]\nabove = \"50%\"\nrecover_below = \"1GiB\"\n".to_owned(),
            "health.swap.above",
            "is not a size",
        ),
        (
            format!("{java}above = \"50%\"\nrecover_below = \"1GiB\"\n"),
            "health.processes.java.above",
            "is not a size",
        ),
        (
            "[health.processes.java]\nabove = \"2GiB\"\nrecover_below = \"1GiB\"\n".to_owned(),
            "health.processes.java.match",
            "needs it",
        ),
        (
            "[health.processes.java]\nmatch = []\nabove = \"2GiB\"\nrecover_below = \"1GiB\"\n"
                .to_owned(),
            "health.processes.java.match",
            "at least one pattern",
        ),
        (
            format!("{java}above = \"2GiB\"\nrecover_below = \"1GiB\"\nolder_than = 0\n"),
            "health.processes.java.older_than",
            "longer than zero",
        ),
        (
            "[health.processes.\"a b\"]\nmatch = [{ program = [\"java\"] }]\n".to_owned(),
            "health.processes.a b",
            "not a valid process group name",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"], lead = [\"build\"] }]\n\
             above = \"2GiB\"\nrecover_below = \"1GiB\"\n"
                .to_owned(),
            "lead",
            "unknown field",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"], script = [\"x.sh\"] }]\n\
             above = \"2GiB\"\nrecover_below = \"1GiB\"\n"
                .to_owned(),
            "script",
            "unknown field",
        ),
    ];
    for (rules, key, said) in cases {
        let sandbox = Sandbox::new(LANECTL);
        write_rules(&sandbox, &rules);

        let ran = sandbox.lanectl(&["status"]);

        assert_ne!(ran.code, 0, "{key}: {ran:?}");
        assert!(ran.stderr.contains(key), "{key}: {ran:?}");
        assert!(ran.stderr.contains(said), "{said}: {ran:?}");
        assert_eq!(ran.stdout, "", "{key}: {ran:?}");
    }
}
