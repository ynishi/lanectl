//! What a running daemon was started with, as `status` and `config show
//! --daemon` show it, and who may read the place the daemon records it in.
//!
//! The daemon of a [`lanectl_test_support::Sandbox`] runs with a settings file that the tests
//! change after it started: a daemon reads its settings once, so what it runs with
//! and what the next command reads are then two different things.
//!
//! `status` is answered by the daemon with its own settings; what the daemon
//! runs with beside what the next command reads is `config show --daemon`
//! beside `config show`.
//! With no daemon `status` stops with 125 and opens no store, so only the
//! daemon makes the state directory and the store.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;

use lanectl_test_support::{Guard, Sandbox, setting};
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Writes `more` after the settings file of the sandbox.
fn append_to_settings(sandbox: &Sandbox, more: &str) {
    let path = sandbox.path().join("config.toml");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str(more);
    fs::write(&path, text).unwrap();
}

/// The settings the daemon runs with, from `config show --daemon [extra]`.
fn daemons_settings(sandbox: &Sandbox, extra: &[&str]) -> Value {
    let mut args = vec!["config", "show", "--daemon"];
    args.extend_from_slice(extra);
    sandbox.json(&args)["Lines"].clone()
}

fn terminate(daemon: Guard) {
    let pid = daemon.id();
    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let ended = daemon.finish();
    assert_eq!(ended.code, 0, "{ended:?}");
}

#[test]
fn a_settings_file_changed_after_the_daemon_started_shows_in_config_show_and_not_in_status() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

    let before = sandbox.status();
    assert_eq!(before["daemon"]["settings"], json!({"from": "daemon"}));
    assert_eq!(before["daemon"]["program"]["match"], "same");
    assert_eq!(before["guard"]["mode"], "shadow");

    append_to_settings(&sandbox, "\n[guard]\nmode = \"enforce\"\n");

    let answered = sandbox.status();
    assert_eq!(
        answered["guard"]["mode"], "shadow",
        "the guard is the daemon's, not what this call reads: {answered}"
    );
    assert_eq!(answered["daemon"]["settings"], json!({"from": "daemon"}));

    // `config show --daemon` asks the daemon, so it is read while it is reached.
    let daemons = daemons_settings(&sandbox, &[]);
    let this_calls = sandbox.json(&["config", "show"]);
    assert_eq!(setting(&daemons, "guard.mode").0, "shadow");
    assert_eq!(setting(&this_calls, "guard.mode").0, "enforce");

    terminate(daemon);
}

#[test]
fn config_show_daemon_shows_what_the_origin_of_each_value_was_when_the_daemon_started() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();
    append_to_settings(&sandbox, "\n[guard]\nmode = \"enforce\"\n");

    let daemons = daemons_settings(&sandbox, &["--origin"]);

    assert_eq!(
        setting(&daemons, "guard.mode"),
        (json!("shadow"), json!("Default"))
    );
    assert_eq!(setting(&daemons, "timing.daemon_tick").1, "File");
    terminate(daemon);
}

#[test]
fn config_show_daemon_with_no_daemon_says_there_is_no_record_and_exits_0() {
    let sandbox = Sandbox::new(LANECTL);

    assert_eq!(
        sandbox.json(&["config", "show", "--daemon"]),
        json!("NoRecord")
    );
}

#[test]
fn config_show_with_or_without_daemon_does_not_open_the_store() {
    let sandbox = Sandbox::new(LANECTL);
    let state = sandbox.path().join("state");

    let plain = sandbox.lanectl(&["config", "show"]);
    assert_eq!(plain.code, 0, "{plain:?}");
    assert!(!state.exists(), "config show made the state directory");

    // With no daemon to ask there is no record of a running one: the store is
    // not opened to find that out.
    let daemons = sandbox.lanectl(&["config", "show", "--daemon"]);
    assert_eq!(daemons.code, 0, "{daemons:?}");
    assert!(
        !state.join("state.json").exists(),
        "config show --daemon opened the store"
    );
}

#[test]
fn the_variables_the_daemon_had_are_part_of_what_it_shows() {
    let sandbox = Sandbox::new(LANECTL);
    let mut command = sandbox.command(&["daemon"]);
    command.env("LANECTL_DEFAULTS_PRIORITY", "7");
    let daemon = sandbox.spawn(command);
    sandbox.wait_until_daemon_runs();

    let daemons = daemons_settings(&sandbox, &[]);
    let this_calls = sandbox.json(&["config", "show"]);

    assert_eq!(
        setting(&daemons, "defaults.priority").0,
        7,
        "the variable the daemon had is in the record"
    );
    assert_ne!(
        setting(&this_calls, "defaults.priority").0,
        7,
        "this call does not have it"
    );
    terminate(daemon);
}

#[test]
fn a_state_directory_and_a_store_that_the_daemon_makes_are_private() {
    let sandbox = Sandbox::new(LANECTL);
    let state = sandbox.path().join("state");

    let daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

    assert_eq!(mode_of(&state), 0o700);
    assert_eq!(mode_of(&state.join("state.json")), 0o600);
    terminate(daemon);
}

#[test]
fn a_daemon_makes_a_loose_place_private_and_a_status_leaves_it_as_it_is() {
    let sandbox = Sandbox::new(LANECTL);
    let state = sandbox.path().join("state");
    let db = state.join("state.json");
    terminate({
        let first = sandbox.start(&["daemon"]);
        sandbox.wait_until_daemon_runs();
        first
    });
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();

    // With no daemon `status` stops before it opens anything.
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 125, "{ran:?}");
    assert_eq!(mode_of(&state), 0o755, "status does not change a mode");
    assert_eq!(mode_of(&db), 0o644, "status does not change a mode");

    let daemon = sandbox.start(&["daemon"]);
    sandbox.wait_until_daemon_runs();

    assert_eq!(mode_of(&state), 0o700);
    assert_eq!(mode_of(&db), 0o600);
    assert_eq!(
        sandbox.status()["daemon"]["settings"],
        json!({"from": "daemon"})
    );
    terminate(daemon);
}

/// A copy of lanectl at `to`, for a daemon that is started from a file the test
/// can then replace.
fn copy_program(to: &Path) {
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_lanectl"), to).unwrap();
}

#[test]
fn a_program_that_was_replaced_or_removed_after_the_daemon_started_says_so() {
    let sandbox = Sandbox::new(LANECTL);
    let program = sandbox.path().join("bin").join("lanectl");
    copy_program(&program);
    let daemon = sandbox.spawn(sandbox.command_of(&program, &["daemon"]));
    sandbox.wait_until_daemon_runs();
    let shown = program.display().to_string();

    let same = sandbox.status()["daemon"]["program"].clone();
    assert_eq!(same["path"], shown.as_str(), "{same}");
    assert_eq!(same["match"], "same", "{same}");

    // Another file takes the place of the program, as an upgrade does it: the
    // daemon goes on with the file it was started from.
    let replacement = sandbox.path().join("bin").join("lanectl.new");
    fs::write(&replacement, b"not the program").unwrap();
    fs::rename(&replacement, &program).unwrap();
    assert_eq!(sandbox.status()["daemon"]["program"]["match"], "replaced");

    fs::remove_file(&program).unwrap();
    assert_eq!(sandbox.status()["daemon"]["program"]["match"], "gone");

    terminate(daemon);
}
