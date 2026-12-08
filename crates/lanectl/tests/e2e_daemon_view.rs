//! What a running daemon was started with, as `status` and `config show
//! --daemon` show it, and who may read the place the daemon records it in.
//!
//! The daemon of a [`lanectl_test_support::Sandbox`] runs with a settings file that the tests
//! change after it started: a daemon reads its settings once, so what it runs with
//! and what the next command reads are then two different things.
//!
//! A `status` that a running daemon answers compares the daemon's settings with
//! the daemon's own reading, so it shows no difference; `config show --daemon`
//! shows them. The comparison with the caller's settings is made only on the
//! path that reads the store itself, which these tests take by removing the
//! file that says where the daemon listens ([`without_the_daemon`]); that path
//! stays until every command asks the daemon.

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

use lanectl_test_support::{Guard, Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

fn status_text(sandbox: &Sandbox) -> String {
    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    ran.stdout
}

fn wait_until_running(sandbox: &Sandbox) {
    wait_until("the daemon to be running", || {
        status_text(sandbox).contains("daemon: running")
    });
}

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

/// The lines under `daemon:` in the text of `status`.
fn under_the_daemon_line(text: &str) -> Vec<&str> {
    text.lines()
        .skip_while(|line| !line.starts_with("daemon:"))
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .collect()
}

/// Removes the file that says where the running daemon listens, so the next
/// `status` reads the store itself, as it does with no daemon to ask.
fn without_the_daemon(sandbox: &Sandbox) {
    fs::remove_file(sandbox.path().join("state").join("daemon.addr")).unwrap();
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
fn a_settings_file_changed_after_the_daemon_started_shows_as_a_difference() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = sandbox.start(&["daemon"]);
    wait_until_running(&sandbox);

    let before = status_text(&sandbox);
    let lines = under_the_daemon_line(&before);
    assert!(
        lines[0].starts_with("  program: ")
            && lines[0].ends_with("unchanged since the daemon started"),
        "{before}"
    );
    assert_eq!(
        lines[1], "  settings: the daemon's, the same as this call reads",
        "{before}"
    );
    assert!(before.contains("guard: shadow, "), "{before}");

    append_to_settings(&sandbox, "\n[guard]\nmode = \"enforce\"\n");

    let answered = status_text(&sandbox);
    assert_eq!(
        under_the_daemon_line(&answered)[1],
        "  settings: the daemon's, the same as this call reads",
        "the daemon answers with its own reading: {answered}"
    );

    without_the_daemon(&sandbox);
    let after = status_text(&sandbox);
    let lines = under_the_daemon_line(&after);
    assert_eq!(
        lines[1],
        "  settings: the daemon's; 1 differ from what this call reads (start the daemon again to apply)",
        "{after}"
    );
    assert_eq!(
        lines[2], "    guard.mode = shadow  (this call: enforce)",
        "{after}"
    );
    assert!(
        after.contains("guard: shadow, "),
        "the guard block is the daemon's, not what this call reads: {after}"
    );

    let daemons = sandbox.lanectl(&["config", "show", "--daemon"]);
    let this_calls = sandbox.lanectl(&["config", "show"]);
    assert_eq!(daemons.code, 0, "{daemons:?}");
    assert!(
        daemons
            .stdout
            .lines()
            .any(|line| line == "guard.mode = shadow"),
        "the value the daemon started with: {}",
        daemons.stdout
    );
    assert!(
        this_calls
            .stdout
            .lines()
            .any(|line| line == "guard.mode = enforce"),
        "{}",
        this_calls.stdout
    );

    let json = sandbox.lanectl(&["status", "--json"]);
    let status: Value = serde_json::from_str(json.stdout.trim()).unwrap();
    let differs = &status["daemon"]["settings"]["differs"];
    assert_eq!(
        differs[0],
        serde_json::json!({
            "key": "guard.mode",
            "daemon": "shadow",
            "here": "enforce",
            "daemon_text": "shadow",
            "here_text": "enforce"
        })
    );
    assert_eq!(status["daemon"]["settings"]["from"], "daemon");
    assert_eq!(status["daemon"]["program"]["match"], "same");

    terminate(daemon);
}

#[test]
fn config_show_daemon_shows_what_the_origin_of_each_value_was_when_the_daemon_started() {
    let sandbox = Sandbox::new(LANECTL);
    let daemon = sandbox.start(&["daemon"]);
    wait_until_running(&sandbox);
    append_to_settings(&sandbox, "\n[guard]\nmode = \"enforce\"\n");

    let ran = sandbox.lanectl(&["config", "show", "--daemon", "--origin"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stdout
            .lines()
            .any(|line| line == "guard.mode = shadow  (default)"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .lines()
            .any(|line| line == "timing.daemon_tick = 1s  (file)"),
        "{}",
        ran.stdout
    );
    terminate(daemon);
}

#[test]
fn config_show_daemon_with_no_daemon_says_there_is_no_record_and_exits_0() {
    let sandbox = Sandbox::new(LANECTL);

    let ran = sandbox.lanectl(&["config", "show", "--daemon"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.stdout.starts_with("no record:"), "{ran:?}");
    assert!(!ran.stdout.contains(" = "), "no setting is shown: {ran:?}");
    let json = sandbox.lanectl(&["config", "show", "--daemon", "--json"]);
    assert_eq!(json.code, 0, "{json:?}");
    let shown: Value = serde_json::from_str(json.stdout.trim()).unwrap();
    assert_eq!(
        shown,
        serde_json::json!({"outcome": "config_unavailable", "why": "no_record"})
    );
}

#[test]
fn config_show_without_daemon_does_not_open_the_store_and_with_daemon_does() {
    let sandbox = Sandbox::new(LANECTL);
    let state = sandbox.path().join("state");

    let plain = sandbox.lanectl(&["config", "show"]);
    assert_eq!(plain.code, 0, "{plain:?}");
    assert!(!state.exists(), "config show made the state directory");

    let daemons = sandbox.lanectl(&["config", "show", "--daemon"]);
    assert_eq!(daemons.code, 0, "{daemons:?}");
    assert!(state.join("lanectl.db").exists(), "the store was opened");
}

#[test]
fn the_variables_the_daemon_had_are_part_of_what_it_shows() {
    let sandbox = Sandbox::new(LANECTL);
    let mut command = sandbox.command(&["daemon"]);
    command.env("LANECTL_DEFAULTS_PRIORITY", "7");
    let daemon = sandbox.spawn(command);
    wait_until_running(&sandbox);

    let daemons = sandbox.lanectl(&["config", "show", "--daemon"]);
    let this_calls = sandbox.lanectl(&["config", "show"]);

    assert_eq!(daemons.code, 0, "{daemons:?}");
    assert!(
        daemons
            .stdout
            .lines()
            .any(|line| line == "defaults.priority = 7"),
        "the variable the daemon had is in the record: {}",
        daemons.stdout
    );
    assert!(
        !this_calls
            .stdout
            .lines()
            .any(|line| line == "defaults.priority = 7"),
        "this call does not have it: {}",
        this_calls.stdout
    );
    without_the_daemon(&sandbox);
    let status = status_text(&sandbox);
    assert!(
        status.contains("1 differ from what this call reads"),
        "{status}"
    );
    assert!(
        status.contains("defaults.priority = 7  (this call: 0)"),
        "{status}"
    );
    terminate(daemon);
}

#[test]
fn a_state_directory_and_a_store_that_a_command_makes_are_private() {
    let sandbox = Sandbox::new(LANECTL);
    let state = sandbox.path().join("state");

    let ran = sandbox.lanectl(&["status"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(mode_of(&state), 0o700);
    assert_eq!(mode_of(&state.join("lanectl.db")), 0o600);
}

#[test]
fn a_daemon_makes_a_loose_place_private_and_a_status_leaves_it_as_it_is() {
    let sandbox = Sandbox::new(LANECTL);
    let state = sandbox.path().join("state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();

    let ran = sandbox.lanectl(&["status"]);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(mode_of(&state), 0o755, "status does not change a mode");
    let db = state.join("lanectl.db");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(status_text(&sandbox).contains("daemon: never started"));
    assert_eq!(mode_of(&db), 0o644, "status does not change a mode");

    let daemon = sandbox.start(&["daemon"]);
    wait_until_running(&sandbox);

    assert_eq!(mode_of(&state), 0o700);
    assert_eq!(mode_of(&db), 0o600);
    let after = status_text(&sandbox);
    assert!(
        under_the_daemon_line(&after)[1].starts_with("  settings: the daemon's"),
        "the daemon recorded its settings once the place was private: {after}"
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
    wait_until_running(&sandbox);
    // What this call's own program is is known only to a status that reads the
    // store itself.
    without_the_daemon(&sandbox);
    let shown = program.display().to_string();

    let same = status_text(&sandbox);
    assert!(
        under_the_daemon_line(&same)[0]
            .contains(&format!("{shown}, unchanged since the daemon started")),
        "{same}"
    );

    // Another file takes the place of the program, as an upgrade does it: the
    // daemon goes on with the file it was started from.
    let replacement = sandbox.path().join("bin").join("lanectl.new");
    fs::write(&replacement, b"not the program").unwrap();
    fs::rename(&replacement, &program).unwrap();
    let replaced = status_text(&sandbox);
    let lines = under_the_daemon_line(&replaced);
    assert!(
        lines[0].contains("replaced since the daemon started; it still runs the old one"),
        "{replaced}"
    );
    assert!(
        lines[0].ends_with("(this lanectl is another file)"),
        "{replaced}"
    );
    assert!(
        lines[1].ends_with(
            "rebuilt with the defaults of this lanectl, which can differ from the daemon's"
        ),
        "{replaced}"
    );

    fs::remove_file(&program).unwrap();
    let gone = status_text(&sandbox);
    assert!(
        under_the_daemon_line(&gone)[0]
            .contains("gone since the daemon started; it still runs the old one"),
        "{gone}"
    );

    terminate(daemon);
}
