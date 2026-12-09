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

use lanectl_test_support::{Sandbox, setting, wait_until};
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
    sandbox.status()
}

/// The events of the daemon of `kind` in `log`.
fn events(sandbox: &Sandbox, kind: &str) -> Vec<Value> {
    sandbox.json(&["log", "--kind", kind])["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line.get("Watch"))
        .map(|watch| watch["event"].clone())
        .collect()
}

/// Whether one of `events` has every one of `parts` in its JSON.
fn any_with(events: &[Value], parts: &[&str]) -> bool {
    events.iter().any(|event| {
        let text = event.to_string();
        parts.iter().all(|part| text.contains(part))
    })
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
    sandbox.wait_until_daemon_runs();
    // arch-lint: allow(no-sync-io) reason="a test polls for a file a child process makes; no runtime is involved"
    wait_until("the schedule to run its command", || marker.exists());
    wait_until("the log to say the schedule ran", || {
        any_with(&events(&sandbox, "reaction_ran"), &["free-disk", "touch"])
    });
    // `log` asks the daemon, so it is read while the daemon runs.
    let ran = events(&sandbox, "reaction_ran");

    send("-TERM", daemon.id());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
    assert!(
        any_with(&ran, &["free-disk", "touch", "\"exited\":0"]),
        "{ran:?}"
    );
}

#[test]
fn status_says_when_a_schedule_is_next_due() {
    let sandbox = Sandbox::new(LANECTL);
    write_settings(
        &sandbox,
        "\n[[health.schedule]]\nname = \"nightly\"\nevery = 3600\ntimeout = 60\n\
         run = [{ do = \"clean\" }]\n",
    );

    let daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();
    wait_until("status to say when it is due", || {
        status_json(&sandbox)["health"]["schedules"][0]["view"]["Next"].is_i64()
    });
    let after = status_json(&sandbox);
    assert_eq!(after["health"]["schedules"][0]["name"], "nightly");
    assert!(
        after["health"]["schedules"][0]["view"]["Next"]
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
    sandbox.wait_until_daemon_runs();
    wait_until("the log to say the limit came", || {
        any_with(&events(&sandbox, "reaction_timed_out"), &["slow", "sleep"])
    });
    wait_until("the log to say how the command ended", || {
        any_with(&events(&sandbox, "reaction_ran"), &["slow", "sleep"])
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

    let shown = sandbox.json(&["config", "show"]);

    let schedule = setting(&shown, "health.schedule").0.to_string();
    for part in ["free-disk", "quiet", "/opt/tools/bin/free-disk", "CleanAll"] {
        assert!(schedule.contains(part), "{part}: {schedule}");
    }
    let swap = setting(&shown, "health.swap.on_alert").0.to_string();
    assert!(swap.contains("free"), "{swap}");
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
