//! The schedules of the health check and the time limit of a reaction, as the
//! binary runs them: a schedule runs its command every interval and `log`,
//! `status` and `config show` say so, a command that outlasts its limit is
//! stopped and the log says that, and a schedule that cannot be written is
//! refused naming its key.
//!
//! The sandbox's daemon ticks every second, so an interval of one second is
//! due at the second round after the schedule was first seen, and a limit of
//! one second is the longest any test here waits for.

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

fn status_json(sandbox: &Sandbox) -> Value {
    let ran = sandbox.lanectl(&["status", "--json"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    serde_json::from_str(ran.stdout.trim()).unwrap()
}

#[test]
fn a_schedule_runs_its_command_every_interval_and_the_log_names_the_schedule() {
    let sandbox = Sandbox::new(LANECTL);
    let marker = sandbox.work_dir().join("freed");
    write_settings(
        &sandbox,
        &format!(
            "\n[[health.schedule]]\nname = \"free-disk\"\nevery = 1\ntimeout = 30\n\
             run = [{{ do = \"command\", argv = [\"touch\", {marker:?}] }}]\n"
        ),
    );

    let daemon = sandbox.start(&["daemon"]);
    // arch-lint: allow(no-sync-io) reason="a test polls for a file a child process makes; no runtime is involved"
    wait_until("the schedule to run its command", || marker.exists());
    wait_until("the log to say the schedule ran", || {
        sandbox
            .lanectl(&["log", "--kind", "reaction_ran"])
            .stdout
            .contains("schedule:free-disk: touch")
    });

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
    let json_log = sandbox.lanectl(&["log", "--kind", "reaction_ran", "--json"]);
    let lines: Value = serde_json::from_str(json_log.stdout.trim()).unwrap();
    assert!(
        lines["lines"][0]["detail"]
            .as_str()
            .unwrap()
            .starts_with("schedule:free-disk: touch "),
        "{json_log:?}"
    );
    assert!(
        lines["lines"][0]["detail"]
            .as_str()
            .unwrap()
            .ends_with(", exited 0"),
        "{json_log:?}"
    );
    assert_eq!(
        lines["lines"][0]["outcome"]["kind"], "completed",
        "{json_log:?}"
    );
    assert_eq!(
        lines["lines"][0]["outcome"]["child"]["code"], 0,
        "{json_log:?}"
    );
}

#[test]
fn status_says_when_a_schedule_is_next_due_and_that_a_daemon_has_not_seen_it_before_that() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        "\n[[health.schedule]]\nname = \"nightly\"\nevery = 3600\ntimeout = 60\n\
         run = [{ do = \"clean\" }]\n",
    );

    let before = sandbox.lanectl(&["status"]).stdout;
    assert!(
        before.contains("health:\n  schedule \"nightly\": not seen by a daemon yet\n"),
        "{before}"
    );
    let before_json = status_json(&sandbox);
    assert_eq!(before_json["health"]["schedules"][0]["name"], "nightly");
    assert_eq!(before_json["health"]["schedules"][0]["state"], "not_seen");

    let daemon = sandbox.start(&["daemon"]);
    wait_until("status to say when it is due", || {
        sandbox
            .lanectl(&["status"])
            .stdout
            .contains("  schedule \"nightly\": next due ")
    });
    let after = status_json(&sandbox);
    assert_eq!(after["health"]["schedules"][0]["state"], "scheduled");
    assert!(
        after["health"]["schedules"][0]["next_micros"]
            .as_i64()
            .unwrap()
            > 0
    );

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
}

#[test]
fn a_command_that_outlasts_the_limit_of_its_schedule_is_stopped_and_the_log_says_so() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        "\n[[health.schedule]]\nname = \"slow\"\nevery = 1\ntimeout = 1\n\
         run = [{ do = \"command\", argv = [\"sleep\", \"30\"] }]\n",
    );

    let daemon = sandbox.start(&["daemon"]);
    wait_until("the log to say the limit came", || {
        sandbox
            .lanectl(&["log", "--kind", "reaction_timed_out"])
            .stdout
            .contains("schedule:slow: timed out, command sleep 30")
    });
    wait_until("the log to say how the command ended", || {
        sandbox
            .lanectl(&["log", "--kind", "reaction_ran"])
            .stdout
            .contains("schedule:slow: sleep 30")
    });

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
}

#[test]
fn config_show_lists_the_schedules_and_the_limits() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        "\n[[health.schedule]]\nname = \"free-disk\"\nevery = 21600\nwhen = \"quiet\"\ntimeout = 1800\n\
         run = [{ do = \"command\", argv = [\"/opt/tools/bin/free-disk\"] }, { do = \"clean\" }]\n\
         \n[health.swap]\nabove = \"2GiB\"\nrecover_below = \"1GiB\"\n\
         on_alert = [{ do = \"command\", argv = [\"free\"], timeout = 60 }]\n",
    );

    let ran = sandbox.lanectl(&["config", "show"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout.contains(
            "health.schedule = [{ name = \"free-disk\", every = 21600, when = \"quiet\", timeout = 1800, \
             run = [{ do = \"command\", argv = [\"/opt/tools/bin/free-disk\"] }, { do = \"clean\" }] }]\n"
        ),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains(
            "health.swap.on_alert = [{ do = \"command\", argv = [\"free\"], timeout = 60 }]\n"
        ),
        "{}",
        ran.stdout
    );
    let json = sandbox.lanectl(&["config", "show", "--json"]);
    let settings: Value = serde_json::from_str(json.stdout.trim()).unwrap();
    let schedule = settings["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["key"] == "health.schedule")
        .unwrap();
    assert_eq!(schedule["value"][0]["name"], "free-disk");
    assert_eq!(schedule["value"][0]["when"], "quiet");
    assert_eq!(schedule["value"][0]["run"][1]["do"], "clean");
}

#[test]
fn a_schedule_with_a_limit_of_zero_or_a_name_used_twice_is_refused_naming_its_key() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        "\n[[health.schedule]]\nname = \"a\"\nevery = 1\ntimeout = 0\nrun = [{ do = \"clean\" }]\n",
    );
    let zero = sandbox.lanectl(&["config", "show"]);
    assert_ne!(zero.code, 0, "{zero:?}");
    assert!(
        zero.stderr.contains("health.schedule[0].timeout"),
        "{}",
        zero.stderr
    );

    let twice = Sandbox::new(LANECTL);
    write_settings(
        &twice,
        "\n[[health.schedule]]\nname = \"a\"\nevery = 1\ntimeout = 1\nrun = [{ do = \"clean\" }]\n\
         [[health.schedule]]\nname = \"a\"\nevery = 2\ntimeout = 1\nrun = [{ do = \"clean\" }]\n",
    );
    let ran = twice.lanectl(&["config", "show"]);
    assert_ne!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stderr.contains("health.schedule[1].name"),
        "{}",
        ran.stderr
    );
}
