//! `daemon`: what the command prints, says and exits with, and the daemon line
//! of `status` in text and in JSON.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use lanectl::app::{DaemonEnd, DaemonStatus, Record};
use lanectl::infra::{InstanceLockError, instance_lock};
use serde_json::json;

use super::commands::locked_then;
use super::error::CliError;

use super::dto::to_json;
use super::exit::{CliOutcome, DaemonOutcome, exit_code};
use super::explain::stderr_text;
use super::testkit;
use super::text::stdout_text;

fn status_with(daemon: DaemonStatus) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.daemon = daemon;
    CliOutcome::status(&report)
}

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn finished() -> CliOutcome {
    CliOutcome::Daemon(DaemonOutcome::Ended(DaemonEnd::Finished))
}

fn already_running() -> CliOutcome {
    CliOutcome::Daemon(DaemonOutcome::AlreadyRunning {
        state_dir: PathBuf::from("/state/lanectl"),
    })
}

#[tokio::test]
async fn a_daemon_reads_the_line_only_once_it_holds_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let opened = AtomicBool::new(false);
    let open = || async {
        opened.store(true, Ordering::SeqCst);
        Ok::<_, CliError>("the line")
    };

    // Another daemon holds the lock (it may still be writing the line): the
    // line is not read.
    let other = instance_lock::acquire(dir.path()).await.unwrap();
    assert!(locked_then(dir.path(), open).await.unwrap().is_none());
    assert!(!opened.load(Ordering::SeqCst));

    // It has let go: the lock is taken, and then the line is read.
    drop(other);
    let (_lock, line) = locked_then(dir.path(), open).await.unwrap().unwrap();
    assert_eq!(line, "the line");
    assert!(opened.load(Ordering::SeqCst));
    assert!(matches!(
        instance_lock::acquire(dir.path()).await,
        Err(InstanceLockError::AlreadyRunning { .. })
    ));
}

#[test]
fn status_ends_with_one_line_about_the_daemon_in_each_of_its_four_states() {
    let beat = testkit::beat(100);
    let cases = [
        (DaemonStatus::NeverRan, "daemon: never started\n"),
        (
            DaemonStatus::Running {
                beat: beat.clone(),
                record: Record::None,
            },
            "daemon: running (pid 4242), last round 1970-01-01T00:01:40Z\n",
        ),
        (
            DaemonStatus::NotRunning { beat: beat.clone() },
            "daemon: not running (last round 1970-01-01T00:01:40Z)\n",
        ),
        (
            DaemonStatus::Unknown { beat },
            "daemon: unknown (its process could not be read; last round 1970-01-01T00:01:40Z)\n",
        ),
    ];
    for (daemon, line) in cases {
        let text = stdout_text(&status_with(daemon));
        let with_blocks =
            format!("{line}guard: shadow, nothing outside a lease\nhealth: nothing watched\n");
        assert!(text.ends_with(&with_blocks), "{text}");
    }
}

#[test]
fn a_daemon_that_has_not_finished_a_round_shows_its_start_as_the_last_round() {
    let beat = testkit::beat(10);
    let text = stdout_text(&status_with(DaemonStatus::Running {
        beat,
        record: Record::None,
    }));
    assert!(
        text.ends_with(
            "daemon: running (pid 4242), last round 1970-01-01T00:00:10Z\n\
             guard: shadow, nothing outside a lease\n\
             health: nothing watched\n"
        ),
        "{text}"
    );
}

#[test]
fn the_json_of_status_has_a_daemon_object_tagged_with_its_state() {
    let beat = testkit::beat(100);
    let expected_beat = |state: &str| {
        json!({
            "state": state,
            "pid": 4242,
            "started_at_micros": 10_000_000,
            "beat_at_micros": 100_000_000,
        })
    };
    let json = |daemon| json_of(&status_with(daemon))["daemon"].clone();

    assert_eq!(json(DaemonStatus::NeverRan), json!({"state": "never_ran"}));
    // A running daemon also says which settings its part of the report is built
    // with (here, the ones the report was made with: no daemon runs for them).
    let mut running = expected_beat("running");
    running["settings"] = json!({"from": "this_call", "why": "not_running"});
    assert_eq!(
        json(DaemonStatus::Running {
            beat: beat.clone(),
            record: Record::None,
        }),
        running
    );
    assert_eq!(
        json(DaemonStatus::NotRunning { beat: beat.clone() }),
        expected_beat("not_running")
    );
    assert_eq!(
        json(DaemonStatus::Unknown { beat }),
        expected_beat("unknown")
    );
}

#[test]
fn a_daemon_that_ended_prints_nothing_and_exits_0() {
    let outcome = finished();
    assert_eq!(stdout_text(&outcome), "");
    assert_eq!(stderr_text(&outcome), "");
    assert_eq!(exit_code(&Ok(outcome)), 0);
}

#[test]
fn a_second_daemon_says_so_on_stderr_and_exits_0() {
    let outcome = already_running();
    assert_eq!(stdout_text(&outcome), "");
    assert_eq!(
        stderr_text(&outcome),
        "lanectl: a daemon is already running for /state/lanectl\n"
    );
    assert_eq!(exit_code(&Ok(outcome)), 0);
}

#[test]
fn the_json_of_daemon_names_how_it_ended() {
    assert_eq!(json_of(&finished()), json!({"outcome": "daemon_finished"}));
    assert_eq!(
        json_of(&already_running()),
        json!({"outcome": "daemon_already_running", "state_dir": "/state/lanectl"})
    );
}
