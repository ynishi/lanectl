//! `lanectl history` and `lanectl log` as the binary runs them: the table of
//! jobs and how each ended, the line below it, the events oldest first, the
//! narrowing by owner, kind and job, the JSON, and what a wrong argument does.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_test_support::{Sandbox, wait_until};
use serde_json::Value;

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// A job of `owner` that ran `true` and ended.
fn ran(sandbox: &Sandbox, owner: &str) {
    let ran = sandbox.lanectl(&["run", "--owner", owner, "--", "true"]);
    assert_eq!(ran.code, 0, "{ran:?}");
}

/// The rows of `history` with `args`.
fn rows(sandbox: &Sandbox, args: &[&str]) -> Vec<Value> {
    let mut all = vec!["history"];
    all.extend_from_slice(args);
    sandbox.json(&all)["rows"].as_array().unwrap().clone()
}

/// The owner of a row of `history`.
fn owner(row: &Value) -> &str {
    row["job"]["spec"]["owner"]["name"].as_str().unwrap()
}

/// The owners of the rows of `history` with `args`.
fn owners(sandbox: &Sandbox, args: &[&str]) -> Vec<String> {
    rows(sandbox, args)
        .iter()
        .map(|row| owner(row).to_owned())
        .collect()
}

/// The events of jobs in `log` with `args`.
fn job_events(sandbox: &Sandbox, args: &[&str]) -> Vec<Value> {
    let mut all = vec!["log"];
    all.extend_from_slice(args);
    sandbox.json(&all)["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line.get("Job").cloned())
        .collect()
}

#[test]
fn history_lists_the_jobs_oldest_first_with_how_each_ended_and_how_many_there_are() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    let failed = sandbox.lanectl(&["run", "--owner", "second", "--", "sh", "-c", "exit 3"]);
    assert_eq!(failed.code, 3, "{failed:?}");
    sandbox.hold("third");

    let history = sandbox.lanectl(&["history"]);

    assert_eq!(history.code, 0, "{history:?}");
    assert_eq!(history.stderr, "", "{history:?}");
    let value = history.json();
    assert_eq!(value["count"], 3, "{value}");
    let rows = value["rows"].as_array().unwrap();
    let names: Vec<&str> = rows.iter().map(owner).collect();
    assert_eq!(names, ["first", "second", "third"]);
    assert!(
        rows[0]["course"]["outcome"].to_string().contains("0"),
        "{value}"
    );
    assert!(
        rows[1]["course"]["outcome"].to_string().contains("3"),
        "{value}"
    );
    // A job that holds its slot has run for a time so far.
    assert_eq!(rows[2]["job"]["state"]["status"], "running", "{value}");
    assert!(rows[2]["course"]["ran"].get("SoFar").is_some(), "{value}");
    assert_eq!(value["oldest"], rows[0]["job"]["state"]["queued_at"]);
}

#[test]
fn history_shows_a_waiting_job_whose_process_was_killed_as_dropped_and_the_daemon_records_it() {
    use std::io::{BufRead, BufReader};
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");
    let mut child = sandbox
        .command(&[
            "run",
            "--owner",
            "dead",
            "--wait-timeout",
            "none",
            "--",
            "true",
        ])
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("Began") {
        line.clear();
        assert!(stderr.read_line(&mut line).unwrap() > 0, "it ended early");
    }
    child.kill().unwrap();
    child.wait().unwrap();

    // The daemon holds the line: it takes the wait out when the waiter is
    // gone, and records it.
    wait_until("the daemon to record the dropped wait", || {
        !job_events(&sandbox, &["--kind", "waiter_dropped"]).is_empty()
    });
    let rows = rows(&sandbox, &["--owner", "dead"]);

    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["job"]["state"]["status"], "dropped", "{rows:?}");
    assert!(rows[0].to_string().contains("owner_gone"), "{rows:?}");
}

#[test]
fn history_with_nothing_recorded_has_no_rows() {
    let sandbox = Sandbox::new(LANECTL).served();

    let value = sandbox.json(&["history"]);

    assert_eq!(value["rows"], serde_json::json!([]));
    assert_eq!(value["count"], 0);
    assert_eq!(value["oldest"], Value::Null);
}

#[test]
fn history_is_narrowed_by_owner_and_by_how_far_back_and_how_many() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    ran(&sandbox, "second");
    ran(&sandbox, "third");

    assert_eq!(owners(&sandbox, &["--owner", "second"]), ["second"]);
    // The newest two that ended: `second` and `third`.
    assert_eq!(
        owners(&sandbox, &["--limit", "2", "--since", "1h"]),
        ["second", "third"]
    );
}

#[test]
fn history_of_a_workspace_shows_only_the_jobs_run_in_it() {
    let sandbox = Sandbox::new(LANECTL).served();
    // `inwork` runs in the working directory of the sandbox, `inbox` in the
    // sandbox itself, which is another workspace.
    ran(&sandbox, "inwork");
    let elsewhere = sandbox.path().to_str().unwrap().to_owned();
    let other = sandbox.lanectl(&[
        "run",
        "--owner",
        "inbox",
        "--workspace",
        &elsewhere,
        "--",
        "true",
    ]);
    assert_eq!(other.code, 0, "{other:?}");

    assert_eq!(owners(&sandbox, &["--workspace", &elsewhere]), ["inbox"]);
}

#[test]
fn a_length_or_a_limit_that_is_not_one_is_a_usage_error() {
    let sandbox = Sandbox::new(LANECTL).served();
    for args in [
        &["history", "--since", "2"][..],
        &["history", "--since", "2w"],
        &["history", "--limit", "0"],
        &["history", "--limit", "1001"],
        &["log", "--since", "soon"],
        &["log", "--kind", "no_such_kind"],
        &["log", "--job", "not-an-id"],
    ] {
        let ran = sandbox.lanectl(args);
        assert_eq!(ran.code, 125, "{args:?}: {ran:?}");
        assert_eq!(ran.stdout, "", "{args:?}: {ran:?}");
    }
}

#[test]
fn log_lists_the_events_of_a_job_oldest_first() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");

    // The lines of the job; the daemon that serves has lines of its own.
    let events = job_events(&sandbox, &[]);

    let kinds: Vec<&str> = events
        .iter()
        .map(|event| event["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["job_queued", "lease_granted", "job_finished"]);
}

#[test]
fn log_of_one_job_and_of_one_kind_keeps_only_those() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    ran(&sandbox, "second");
    let first = rows(&sandbox, &[])[0]["job"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let of_job = job_events(&sandbox, &["--job", &first]);
    assert_eq!(of_job.len(), 3, "{of_job:?}");
    assert!(of_job.iter().all(|event| event["job"] == first.as_str()));

    let of_kind = job_events(&sandbox, &["--kind", "job_finished"]);
    assert_eq!(of_kind.len(), 2, "{of_kind:?}");
    assert!(of_kind.iter().all(|event| event["kind"] == "job_finished"));

    let limited = sandbox.json(&["log", "--limit", "1"]);
    let lines = limited["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1, "{limited}");
    assert_eq!(lines[0]["Job"]["kind"], "job_finished", "{limited}");
}

#[test]
fn log_of_a_wait_that_had_to_wait_has_the_reason_it_waited() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");
    let timed_out = sandbox.lanectl(&[
        "run",
        "--owner",
        "late",
        "--wait-timeout",
        "1",
        "--",
        "true",
    ]);
    assert_eq!(timed_out.code, 124, "{timed_out:?}");

    let events = job_events(
        &sandbox,
        &["--kind", "job_waiting", "--kind", "job_cancelled"],
    );

    let waiting = events
        .iter()
        .find(|event| event["kind"] == "job_waiting")
        .unwrap();
    assert_eq!(
        waiting["waiting"],
        serde_json::json!({"kind": "no_free_slot", "ahead": 0}),
        "{waiting}"
    );
    let cancelled = events
        .iter()
        .find(|event| event["kind"] == "job_cancelled")
        .unwrap();
    assert!(
        cancelled.to_string().contains("wait_timeout"),
        "{cancelled}"
    );
}

#[test]
fn history_and_log_write_nothing() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    let before = sandbox.lanectl(&["log"]).stdout;

    sandbox.lanectl(&["history"]);
    sandbox.lanectl(&["log"]);

    assert_eq!(sandbox.lanectl(&["log"]).stdout, before);
}

#[test]
fn history_of_an_owner_returns_that_owners_jobs_up_to_the_limit_whoever_ran_between() {
    let sandbox = Sandbox::new(LANECTL).served();
    for owner in ["a", "b", "a", "b", "a", "b"] {
        ran(&sandbox, owner);
    }

    assert_eq!(
        owners(&sandbox, &["--owner", "a", "--limit", "2"]),
        ["a", "a"]
    );
}

#[test]
fn a_run_cannot_claim_the_default_name_that_lanectl_gives_but_history_can_ask_for_it() {
    let sandbox = Sandbox::new(LANECTL).served();

    let refused = sandbox.lanectl(&["run", "--owner", "run-123", "--", "true"]);

    assert_eq!(refused.code, 125, "{refused:?}");
    assert!(
        refused
            .stderr
            .contains("lanectl gives a run that names no owner"),
        "{refused:?}"
    );
    let history = sandbox.lanectl(&["history", "--owner", "run-123"]);
    assert_eq!(history.code, 0, "{history:?}");
}
