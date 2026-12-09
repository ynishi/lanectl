//! The terms of an alert's reactions and `[health.env]`, as the binary runs
//! them: a reaction that asks for a quiet machine is left out while a lease is
//! held, and `status` and `log` say so; the `PATH` of `[health.env]` is where
//! the program of a command is found.
//!
//! The disk rule is made to be always short (a limit far above any real free
//! space), so the tests do not depend on how full the machine is. What builds
//! on the machine is not controlled by the rule but by the fence
//! ([`lanectl_test_support::fence`]): the test that asks for quiet turns every
//! process pattern of the built-in recipes off, so no process of the machine is
//! a build to it. What is asserted about the reason for leaving a reaction out
//! is that it names the lease (`leases=1`), not that it is the only one or the
//! first: a process whose command cannot be read is not known to be no build,
//! whatever the fence says.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use lanectl_test_support::fence::{self, OwnRecipe};
use lanectl_test_support::marker::marker;
use lanectl_test_support::{CONFIG as SANDBOX_CONFIG, Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// A limit far above any free space a machine has: 10^6 TiB.
const FAR_ABOVE: &str = "1000000TiB";

/// The recipe that is the test's own: the one list that may hold a process
/// pattern in a fenced sandbox.
const OWN_RECIPE: &str = "sleeper";

/// The table of the recipe that is the test's own: its heavy command is `sleep`
/// with the marker, which no process has.
const OWN_TABLE: &str =
    "class = \"build\"\nheavy = [{ program = [\"sleep\"], any_arg = [\"@MARKER@\"] }]";

/// A sandbox with the short intervals of every sandbox, fenced so that no
/// process of the machine is a build.
fn fenced() -> Sandbox {
    let marker = marker(1);
    fence::sandbox(
        LANECTL,
        SANDBOX_CONFIG,
        &OwnRecipe {
            name: OWN_RECIPE,
            marker: &marker,
            table: &OWN_TABLE.replace("@MARKER@", &marker),
        },
    )
}

/// Whether `detail` says a reaction was left out for the lease that is held.
fn names_the_lease(detail: &str) -> bool {
    detail.contains("not_quiet") && detail.contains("leases=1")
}

/// Adds `extra` to the settings file of the sandbox.
fn write_settings(sandbox: &Sandbox, extra: &str) {
    let config_path = sandbox.path().join("config.toml");
    let base = fs::read_to_string(&config_path).unwrap();
    fs::write(config_path, format!("{base}{extra}")).unwrap();
}

/// The `[health.disk]` table of a rule that is always short, with the entries
/// of `on_alert` as written.
fn disk_rule(sandbox: &Sandbox, on_alert: &str) -> String {
    format!(
        "\n[health]\nrepeat_after = 1\n\n[health.disk]\npath = {:?}\nbelow = {FAR_ABOVE:?}\n\
         recover_above = \"1000001TiB\"\nhold = 0\non_alert = [{on_alert}]\n",
        sandbox.path()
    )
}

fn send(signal: &str, pid: u32) {
    let sent = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "kill {signal} {pid}");
}

fn status_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

#[test]
fn a_reaction_that_asks_for_quiet_is_left_out_while_a_lease_is_held_and_status_and_log_say_so() {
    let sandbox = fenced();
    let marker = sandbox.work_dir().join("freed");
    // The lease is taken from a daemon without the rule, so it is held before
    // the first round of the daemon that has the rule: that daemon reads it
    // from the store when it starts.
    let before = sandbox.start_daemon();
    let lease = sandbox.hold("agent");
    send("-TERM", before.id());
    assert_eq!(before.finish().code, 0);
    write_settings(
        &sandbox,
        &disk_rule(
            &sandbox,
            &format!(
                "{{ do = \"command\", argv = [\"touch\", {:?}], when = \"quiet\", min_interval = 3600 }}",
                marker
            ),
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    wait_until("the log to say the reaction was left out", || {
        names_the_lease(
            &sandbox
                .lanectl(&["log", "--kind", "reaction_skipped"])
                .stdout,
        )
    });

    assert!(!marker.exists(), "it ran though a lease was held");
    let log = sandbox.lanectl(&["log", "--kind", "reaction_skipped"]);
    assert_eq!(log.code, 0, "{log:?}");
    assert_eq!(
        log.stdout.lines().count(),
        1,
        "said once though the alert repeats every second: {}",
        log.stdout
    );
    assert!(
        log.stdout.contains("disk: ") && names_the_lease(&log.stdout),
        "{}",
        log.stdout
    );

    let text = sandbox.lanectl(&["status"]).stdout;
    assert!(
        text.contains(&format!(
            "  disk: command \"touch\" {:?} waits: a lease is active (since ",
            marker.display().to_string()
        )),
        "{text}"
    );
    let health = status_json(&sandbox)["health"].clone();
    assert_eq!(health["waiting"][0]["resource"], "disk");
    assert_eq!(health["waiting"][0]["do"], "command");
    assert_eq!(health["waiting"][0]["argv"][0], "touch");
    assert_eq!(health["waiting"][0]["why"], "leases");

    let json_log = sandbox.lanectl(&["log", "--kind", "reaction_skipped", "--json"]);
    let lines: Value = serde_json::from_str(json_log.stdout.trim()).unwrap();
    let detail = lines["lines"][0]["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("disk: ") && names_the_lease(detail),
        "{json_log:?}"
    );

    // The lease ends; the reaction is left out for another reason if a build
    // runs on this machine (which a test run does), or runs; either way the
    // waiting is no longer about a lease.
    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    wait_until("the reaction to stop waiting for a lease", || {
        status_json(&sandbox)["health"]["waiting"][0]["why"] != "leases"
    });

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
}

/// A script `name` in `dir` that writes the variable `HEALTH_ENV_PROBE` to the
/// file it is given.
fn write_tool(dir: &Path, name: &str) {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(
        &path,
        "#!/bin/sh\nprintf '%s' \"$HEALTH_ENV_PROBE\" > \"$1\"\n",
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_path_of_health_env_is_where_the_program_of_a_command_is_found() {
    let sandbox = Sandbox::new(LANECTL);
    let tools = sandbox.path().join("tools");
    write_tool(&tools, "free-the-disk");
    let marker = sandbox.work_dir().join("probe");
    write_settings(
        &sandbox,
        &format!(
            "\n[health.env]\nPATH = {:?}\nHEALTH_ENV_PROBE = \"from the settings\"\n{}",
            format!("{}:/usr/bin:/bin", tools.display()),
            disk_rule(
                &sandbox,
                &format!("{{ do = \"command\", argv = [\"free-the-disk\", {marker:?}] }}")
            )
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    // arch-lint: allow(no-sync-io) reason="a test polls for a file a child process makes; no runtime is involved"
    wait_until("the tool found through PATH to run", || marker.exists());

    assert_eq!(fs::read_to_string(&marker).unwrap(), "from the settings");
    // `log` asks the daemon: it is read while the daemon runs, once the
    // command's end is recorded.
    wait_until("the log to say the tool ran", || {
        sandbox
            .lanectl(&["log", "--kind", "reaction_ran"])
            .stdout
            .contains("free-the-disk")
    });
    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
}

#[test]
fn without_a_path_in_health_env_the_same_command_is_not_found() {
    let sandbox = Sandbox::new(LANECTL);
    let tools = sandbox.path().join("tools");
    write_tool(&tools, "free-the-disk");
    let marker = sandbox.work_dir().join("probe");
    write_settings(
        &sandbox,
        &disk_rule(
            &sandbox,
            &format!("{{ do = \"command\", argv = [\"free-the-disk\", {marker:?}] }}"),
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    wait_until("the log to say the command could not start", || {
        let stdout = sandbox.lanectl(&["log", "--kind", "reaction_ran"]).stdout;
        stdout.contains("free-the-disk") && stdout.contains("could not start")
    });

    assert!(!marker.exists());
    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
}

#[test]
fn config_show_lists_the_terms_and_the_variables() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        &format!(
            "\n[health.env]\nLANG = \"en_US.UTF-8\"\n{}",
            disk_rule(
                &sandbox,
                "{ do = \"command\", argv = [\"free\"], when = \"quiet\", min_interval = 3600 }, { do = \"clean\", when = \"quiet\" }"
            )
        ),
    );

    let ran = sandbox.lanectl(&["config", "show"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains("health.env.LANG = en_US.UTF-8\n"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains(
            "health.disk.on_alert = [{ do = \"command\", argv = [\"free\"], when = \"quiet\", min_interval = 3600 }, { do = \"clean\", when = \"quiet\" }]\n"
        ),
        "{}",
        ran.stdout
    );
    let json = sandbox.lanectl(&["config", "show", "--json"]);
    let settings: Value = serde_json::from_str(json.stdout.trim()).unwrap();
    let on_alert = settings["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["key"] == "health.disk.on_alert")
        .unwrap();
    assert_eq!(on_alert["value"][0]["when"], "quiet");
    assert_eq!(on_alert["value"][0]["min_interval"], 3600.0);
    assert_eq!(on_alert["value"][1]["do"], "clean");
}

#[test]
fn the_same_reaction_twice_in_a_list_is_refused_naming_the_second() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        &disk_rule(
            &sandbox,
            "{ do = \"clean\" }, { do = \"command\", argv = [\"a\"], when = \"quiet\" }, { do = \"command\", argv = [\"a\"], min_interval = 5 }",
        ),
    );

    let ran = sandbox.lanectl(&["config", "show"]);

    assert_ne!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stderr.contains("health.disk.on_alert[2]"),
        "{}",
        ran.stderr
    );
}
