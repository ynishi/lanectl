//! `lanectl wait` and a wait with no limit as the binary runs them: following a
//! job until it ends, what the exit code says, a holder that died, a name with
//! no record, a signal, and a `run` that waits for its slot without giving up.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::process::Command;

use lanectl_test_support::reading::Reading;
use lanectl_test_support::{Ran, Sandbox, wait_until};
use serde_json::{Value, json};

/// The lanectl program these tests run.
const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

/// The note a wait writes when it starts to follow one job.
const WATCHING_ONE: &str = r#"lanectl: {"Watching":{"live":1}}"#;

/// The note a `run` or `acquire` writes when it starts to wait for a slot.
const BEGAN: &str = r#"lanectl: {"Voice":{"Began""#;

/// The report of a `wait`.
fn report(ran: &Ran) -> Value {
    ran.json()["report"].clone()
}

/// The jobs of `history --owner owner`.
fn rows_of(sandbox: &Sandbox, owner: &str) -> Vec<Value> {
    sandbox.json(&["history", "--owner", owner])["rows"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn a_wait_ends_with_0_when_the_job_it_follows_is_given_back_and_prints_how_it_ended() {
    let sandbox = Sandbox::new(LANECTL).served();
    let lease = sandbox.hold("alpha");
    let mut wait = Reading::start(
        &sandbox,
        &["wait", "--owner", "alpha", "--wait-timeout", "30"],
    );
    wait.until_it_says(WATCHING_ONE);

    let released = sandbox.lanectl(&["release", "--lease", &lease, "--result", "done"]);
    assert_eq!(released.code, 0, "{released:?}");
    let ran = wait.finish();

    assert_eq!(ran.code, 0, "{ran:?}");
    let value = ran.json();
    assert_eq!(value["watched"], json!({"Owner": "alpha"}));
    let ended = value["report"]["Ended"].as_array().unwrap();
    assert_eq!(ended.len(), 1, "{value}");
    assert_eq!(ended[0]["job"]["spec"]["owner"]["name"], "alpha");
    assert_eq!(
        ended[0]["job"]["state"]["end"],
        json!({"released": {"result": "done"}})
    );
}

#[test]
fn a_wait_ends_with_0_also_when_the_job_it_followed_failed() {
    let sandbox = Sandbox::new(LANECTL).served();
    let go = sandbox.path().join("go");
    // The loop gives up after a minute, so a test that fails before it writes
    // `go` leaves no shell behind once the killed `run` has orphaned it.
    let job = format!(
        "i=0; while [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done; exit 7",
        go.display()
    );
    let run = sandbox.start(&["run", "--owner", "bg", "--", "sh", "-c", &job]);
    wait_until("the job to be recorded", || {
        !rows_of(&sandbox, "bg").is_empty()
    });
    let mut wait = Reading::start(&sandbox, &["wait", "--owner", "bg", "--wait-timeout", "30"]);
    wait.until_it_says(WATCHING_ONE);

    fs::write(&go, "").unwrap();
    let ran = wait.finish();

    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(
        report(&ran)["Ended"][0]["job"]["state"]["end"],
        json!({"ran": {"completed": {"exited": 7}}})
    );
    assert_eq!(run.finish().code, 7);
}

#[test]
fn a_wait_for_a_job_that_had_ended_already_prints_it_and_exits_2() {
    let sandbox = Sandbox::new(LANECTL).served();
    let first = sandbox.lanectl(&["run", "--owner", "done", "--", "true"]);
    assert_eq!(first.code, 0, "{first:?}");

    let ran = sandbox.lanectl(&["wait", "--owner", "done"]);

    assert_eq!(ran.code, 2, "{ran:?}");
    assert_eq!(
        report(&ran)["NothingLive"]["job"]["state"]["end"],
        json!({"ran": {"completed": {"exited": 0}}})
    );
}

#[test]
fn a_wait_finds_the_job_of_a_run_that_named_no_owner_by_its_default_name() {
    let sandbox = Sandbox::new(LANECTL).served();
    let first = sandbox.lanectl(&["run", "--", "true"]);
    assert_eq!(first.code, 0, "{first:?}");
    let history = sandbox.json(&["history"]);
    let owner = history["rows"][0]["job"]["spec"]["owner"]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    let digits = owner.strip_prefix("run-").unwrap();
    assert!(digits.bytes().all(|b| b.is_ascii_digit()), "{owner}");

    let ran = sandbox.lanectl(&["wait", "--owner", &owner]);

    assert_eq!(ran.code, 2, "{ran:?}");
    assert!(report(&ran)["NothingLive"].is_object(), "{ran:?}");
}

#[test]
fn a_wait_for_a_job_or_a_lease_that_had_ended_already_exits_2_with_the_job() {
    let sandbox = Sandbox::new(LANECTL).served();
    let lease = sandbox.hold("alpha");
    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    let job = rows_of(&sandbox, "alpha")[0]["job"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    for args in [
        ["wait", "--lease", lease.as_str()],
        ["wait", "--job", job.as_str()],
    ] {
        let ran = sandbox.lanectl(&args);
        assert_eq!(ran.code, 2, "{args:?}: {ran:?}");
        assert_eq!(
            report(&ran)["NothingLive"]["job"]["spec"]["owner"]["name"],
            "alpha",
            "{args:?}: {ran:?}"
        );
    }
}

#[test]
fn a_wait_for_what_has_no_record_exits_1() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");
    let unknown_id = "00000000-0000-0000-0000-00000000dead";

    for args in [
        &["wait", "--owner", "nobody"][..],
        &["wait", "--job", unknown_id],
        &["wait", "--lease", unknown_id],
    ] {
        let ran = sandbox.lanectl(args);
        assert_eq!(ran.code, 1, "{args:?}: {ran:?}");
        assert_eq!(report(&ran), json!("Unknown"), "{args:?}: {ran:?}");
    }
}

#[test]
fn a_wait_whose_time_runs_out_exits_124_and_leaves_the_job_alone() {
    let sandbox = Sandbox::new(LANECTL).served();
    let lease = sandbox.hold("alpha");

    let ran = sandbox.lanectl(&["wait", "--lease", &lease, "--wait-timeout", "1"]);

    assert_eq!(ran.code, 124, "{ran:?}");
    assert_eq!(
        report(&ran),
        json!({"Stopped": {"end": "Timeout", "live": 1}})
    );
    let heartbeat = sandbox.lanectl(&["heartbeat", "--lease", &lease]);
    assert_eq!(heartbeat.code, 0, "the lease is still held: {heartbeat:?}");
}

#[test]
fn a_signal_stops_a_wait_with_128_plus_the_signal() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");
    let mut wait = Reading::start(
        &sandbox,
        &["wait", "--owner", "alpha", "--wait-timeout", "none"],
    );
    wait.until_it_says(WATCHING_ONE);

    wait.signal("TERM");
    let ran = wait.finish();

    assert_eq!(ran.code, 143, "{ran:?}");
    assert_eq!(report(&ran)["Stopped"]["live"], 1, "{ran:?}");
    assert_eq!(
        report(&ran)["Stopped"]["end"]["Signal"],
        "terminate",
        "{ran:?}"
    );
}

#[test]
fn a_job_whose_process_died_is_ended_by_the_daemon_and_found_ended() {
    let sandbox = Sandbox::new(LANECTL).served();
    let mut holder = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = holder.id().to_string();
    let held = sandbox.lanectl(&["acquire", "--owner", "mortal", "--pid", &pid, "build"]);
    assert_eq!(held.code, 0, "{held:?}");
    holder.kill().unwrap();
    holder.wait().unwrap();
    let expired = || {
        sandbox.json(&["log", "--kind", "lease_expired"])["lines"]
            .as_array()
            .unwrap()
            .len()
    };
    // The daemon frees the slots of holders that are gone, and records it.
    wait_until("the daemon to expire the lease", || expired() > 0);

    let ran = sandbox.lanectl(&["wait", "--owner", "mortal"]);

    assert_eq!(ran.code, 2, "{ran:?}");
    let state = &report(&ran)["NothingLive"]["job"]["state"];
    assert_eq!(state["status"], "expired", "{state}");
    assert_eq!(state["reason"], "owner_gone", "{state}");
    // The one record of the expiry is the daemon's.
    assert_eq!(expired(), 1);
}

#[test]
fn a_run_with_no_limit_on_its_wait_waits_for_the_slot_and_runs() {
    let sandbox = Sandbox::new(LANECTL).served();
    let lease = sandbox.hold("alpha");
    let mut run = Reading::start(&sandbox, &["run", "--wait-timeout", "none", "--", "true"]);
    run.until_it_says(BEGAN);

    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    let ran = run.finish();

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.notes()
            .iter()
            .any(|note| note["Voice"]["Granted"]["waited"].is_u64()),
        "{ran:?}"
    );
}

/// The lease is never released: its holder does nothing, and the slot comes to
/// the `run` when the lease runs out. Usually the `run` waits first and goes on
/// when the lease expires; on a slow machine the lease may have run out before
/// the `run` starts, so it does not wait. Both ways end with 0, so the test does
/// not look at what the `run` said.
#[test]
fn a_run_that_waits_gets_the_slot_when_the_lease_ahead_of_it_runs_out() {
    let sandbox = Sandbox::new(LANECTL).served();
    let held = sandbox.lanectl(&["acquire", "--owner", "alpha", "--ttl", "2", "short"]);
    assert_eq!(held.code, 0, "{held:?}");

    let ran = sandbox.lanectl(&["run", "--wait-timeout", "30", "--", "true"]);

    assert_eq!(ran.code, 0, "{ran:?}");
}

#[test]
fn a_run_with_no_limit_on_its_wait_ends_on_a_signal_with_128_plus_the_signal() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");
    let mut run = Reading::start(&sandbox, &["run", "--wait-timeout", "none", "--", "true"]);
    run.until_it_says(BEGAN);

    run.signal("TERM");
    let ran = run.finish();

    assert_eq!(ran.code, 143, "{ran:?}");
    assert!(ran.json()["Cancelled"].is_object(), "{ran:?}");
}

#[test]
fn an_acquire_with_no_limit_on_its_wait_gets_the_slot_when_it_comes() {
    let sandbox = Sandbox::new(LANECTL).served();
    let lease = sandbox.hold("alpha");
    let mut acquire = Reading::start(
        &sandbox,
        &[
            "acquire",
            "--owner",
            "beta",
            "--ttl",
            "60",
            "--wait",
            "--wait-timeout",
            "none",
            "work",
        ],
    );
    acquire.until_it_says(BEGAN);

    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    let ran = acquire.finish();

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.json()["Granted"]["lease"].is_string(), "{ran:?}");
}

#[test]
fn a_wait_timeout_of_none_without_wait_is_a_usage_error_for_acquire() {
    let sandbox = Sandbox::new(LANECTL).served();

    let ran = sandbox.lanectl(&[
        "acquire",
        "--owner",
        "a",
        "--ttl",
        "60",
        "--wait-timeout",
        "none",
        "work",
    ]);

    assert_eq!(ran.code, 125, "{ran:?}");
    assert!(ran.stderr.contains("--wait"), "{ran:?}");
    let also_a_number = sandbox.lanectl(&[
        "acquire",
        "--owner",
        "a",
        "--ttl",
        "60",
        "--wait-timeout",
        "5",
        "work",
    ]);
    assert_eq!(also_a_number.code, 125, "{also_a_number:?}");
}

#[test]
fn a_wait_names_exactly_one_thing_to_follow() {
    let sandbox = Sandbox::new(LANECTL).served();
    let id = "00000000-0000-0000-0000-000000000001";
    for args in [
        &["wait"][..],
        &["wait", "--owner", "a", "--job", id],
        &["wait", "--wait-timeout", "5"],
        &["wait", "--owner", "a", "--wait-timeout", "0"],
        &["wait", "--owner", "a", "--wait-timeout", "soon"],
    ] {
        let ran = sandbox.lanectl(args);
        assert_eq!(ran.code, 125, "{args:?}: {ran:?}");
    }
}
