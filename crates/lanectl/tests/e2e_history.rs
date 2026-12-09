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

fn json(sandbox: &Sandbox, args: &[&str]) -> Value {
    let ran = sandbox.lanectl(args);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(ran.stdout.lines().count(), 1, "{ran:?}");
    serde_json::from_str(&ran.stdout).unwrap()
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
    let lines: Vec<&str> = history.stdout.lines().collect();
    assert_eq!(lines.len(), 5, "{history:?}");
    let head: Vec<&str> = lines[0].split_whitespace().collect();
    assert_eq!(
        head,
        ["queued", "owner", "class", "waited", "ran", "end", "work"]
    );
    assert!(
        lines[1].contains("first") && lines[1].contains("exit 0"),
        "{lines:?}"
    );
    assert!(
        lines[2].contains("second") && lines[2].contains("exit 3"),
        "{lines:?}"
    );
    // A job that holds its slot shows its time so far, with a plus.
    assert!(
        lines[3].contains("third") && lines[3].contains("running"),
        "{lines:?}"
    );
    assert!(lines[3].contains("s+"), "{lines:?}");
    assert!(
        lines[4].starts_with("record: 3 jobs, the oldest queued 20"),
        "{lines:?}"
    );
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
    while !line.contains("waiting for a slot") {
        line.clear();
        assert!(stderr.read_line(&mut line).unwrap() > 0, "it ended early");
    }
    child.kill().unwrap();
    child.wait().unwrap();

    // The daemon holds the line: it takes the wait out when the waiter is
    // gone, and records it.
    wait_until("the daemon to record the dropped wait", || {
        sandbox
            .lanectl(&["log", "--kind", "waiter_dropped"])
            .stdout
            .contains("owner gone")
    });
    let history = sandbox.lanectl(&["history", "--owner", "dead"]);

    assert_eq!(history.code, 0, "{history:?}");
    assert!(
        history.stdout.contains("dropped: owner gone"),
        "{history:?}"
    );
    assert!(!history.stdout.contains("waiting"), "{history:?}");
}

#[test]
fn history_with_nothing_recorded_says_so_in_its_last_line() {
    let sandbox = Sandbox::new(LANECTL).served();

    let history = sandbox.lanectl(&["history"]);

    assert_eq!(history.code, 0, "{history:?}");
    assert_eq!(history.stdout, "record: no jobs\n");
}

#[test]
fn history_is_narrowed_by_owner_and_by_how_far_back_and_how_many() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    ran(&sandbox, "second");
    ran(&sandbox, "third");

    let owner = sandbox.lanectl(&["history", "--owner", "second"]);
    assert_eq!(owner.stdout.lines().count(), 3, "{owner:?}");
    assert!(owner.stdout.contains("second"), "{owner:?}");
    assert!(!owner.stdout.contains("first"), "{owner:?}");

    let limited = sandbox.lanectl(&["history", "--limit", "2", "--since", "1h"]);
    assert_eq!(limited.code, 0, "{limited:?}");
    // The newest two that ended: `second` and `third`.
    assert!(!limited.stdout.contains("first"), "{limited:?}");
    assert!(limited.stdout.contains("third"), "{limited:?}");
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

    let history = sandbox.lanectl(&["history", "--workspace", &elsewhere]);

    assert_eq!(history.code, 0, "{history:?}");
    assert!(history.stdout.contains("inbox"), "{history:?}");
    assert!(!history.stdout.contains("inwork"), "{history:?}");
}

#[test]
fn history_as_json_is_one_object_with_each_job_and_its_lengths() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    sandbox.hold("second");

    let value = json(&sandbox, &["history", "--json"]);

    assert_eq!(value["outcome"], "history");
    assert_eq!(value["count"], 2);
    let jobs = value["jobs"].as_array().unwrap();
    assert_eq!(jobs[0]["owner"], "first");
    assert_eq!(jobs[0]["waited"]["state"], "done");
    assert_eq!(jobs[0]["ran"]["state"], "done");
    assert_eq!(jobs[0]["end"]["kind"], "finished");
    assert_eq!(jobs[0]["end"]["end"]["kind"], "ran");
    assert_eq!(jobs[1]["owner"], "second");
    assert_eq!(jobs[1]["ran"]["state"], "so_far");
    assert_eq!(jobs[1]["end"], serde_json::json!({"kind": "running"}));
    assert_eq!(
        value["oldest_queued_at_micros"],
        jobs[0]["queued_at_micros"]
    );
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

    let log = sandbox.lanectl(&["log"]);

    assert_eq!(log.code, 0, "{log:?}");
    // The lines of the job; the daemon that serves has lines of its own.
    let of_job: Vec<&str> = log
        .stdout
        .lines()
        .filter(|line| line.split_whitespace().nth(2) == Some("job"))
        .collect();
    let kinds: Vec<&str> = of_job
        .iter()
        .map(|line| {
            line.split_whitespace()
                .find(|word| word.starts_with("job_") || word.starts_with("lease_"))
                .unwrap()
        })
        .collect();
    assert_eq!(
        kinds,
        ["job_queued", "lease_granted", "job_finished"],
        "{log:?}"
    );
    let finished = of_job.last().unwrap();
    assert!(finished.ends_with("exit 0"), "{finished}");
}

#[test]
fn log_of_one_job_and_of_one_kind_keeps_only_those() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    ran(&sandbox, "second");
    let history = json(&sandbox, &["history", "--json"]);
    let first = history["jobs"][0]["job"].as_str().unwrap().to_owned();

    let of_job = sandbox.lanectl(&["log", "--job", &first]);
    assert_eq!(of_job.code, 0, "{of_job:?}");
    assert_eq!(of_job.stdout.lines().count(), 3, "{of_job:?}");
    assert!(of_job.stdout.lines().all(|line| line.contains(&first)));

    let of_kind = sandbox.lanectl(&["log", "--kind", "job_finished"]);
    assert_eq!(of_kind.stdout.lines().count(), 2, "{of_kind:?}");
    assert!(
        of_kind
            .stdout
            .lines()
            .all(|line| line.contains("job_finished"))
    );

    let limited = sandbox.lanectl(&["log", "--limit", "1"]);
    assert_eq!(limited.stdout.lines().count(), 1, "{limited:?}");
    assert!(limited.stdout.contains("job_finished"), "{limited:?}");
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

    let log = sandbox.lanectl(&["log", "--kind", "job_waiting", "--kind", "job_cancelled"]);

    assert_eq!(log.code, 0, "{log:?}");
    assert!(
        log.stdout.contains("job_waiting") && log.stdout.contains("no_free_slot ahead=0"),
        "{log:?}"
    );
    assert!(
        log.stdout.contains("job_cancelled") && log.stdout.contains("wait timeout"),
        "{log:?}"
    );
}

#[test]
fn log_as_json_has_each_event_with_its_source_and_kind() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");

    let value = json(&sandbox, &["log", "--json"]);

    assert_eq!(value["outcome"], "log");
    // The lines of the job; the daemon that serves has lines of its own.
    let lines: Vec<&Value> = value["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["source"] == "job")
        .collect();
    assert_eq!(lines.len(), 3, "{value}");
    assert_eq!(lines[0]["kind"], "job_queued");
    assert_eq!(lines[2]["kind"], "job_finished");
    assert_eq!(lines[2]["detail"]["end"]["kind"], "ran");
}

#[test]
fn history_and_log_write_nothing_and_do_not_need_a_daemon() {
    let sandbox = Sandbox::new(LANECTL).served();
    ran(&sandbox, "first");
    let before = sandbox.lanectl(&["log"]).stdout;

    sandbox.lanectl(&["history"]);
    sandbox.lanectl(&["log", "--json"]);

    assert_eq!(sandbox.lanectl(&["log"]).stdout, before);
}

#[test]
fn history_of_an_owner_returns_that_owners_jobs_up_to_the_limit_whoever_ran_between() {
    let sandbox = Sandbox::new(LANECTL).served();
    for owner in ["a", "b", "a", "b", "a", "b"] {
        ran(&sandbox, owner);
    }

    let value = json(
        &sandbox,
        &["--json", "history", "--owner", "a", "--limit", "2"],
    );

    let jobs = value["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2, "{value}");
    assert!(jobs.iter().all(|job| job["owner"] == "a"), "{value}");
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
