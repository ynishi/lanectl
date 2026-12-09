//! What the binary says on stderr while it waits for a slot, the exit code of a
//! slot that waiting cannot give, and a `run` below a `run`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_test_support::reading::Reading;
use lanectl_test_support::{Sandbox, finish};
use serde_json::Value;

const LANECTL: &str = env!("CARGO_BIN_EXE_lanectl");

#[test]
fn a_run_that_waits_says_why_and_a_timeout_says_it_again_with_where_it_stood() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");

    let ran = sandbox.lanectl(&["run", "--wait-timeout", "1", "--", "true"]);

    assert_eq!(ran.code, 124, "{ran:?}");
    assert!(
        ran.stderr
            .contains("lanectl: waiting for a slot: every slot is held (by alpha); 0 ahead\n"),
        "{ran:?}"
    );
    assert!(
        ran.stderr.contains(
            "lanectl: gave up waiting for a slot: the wait timed out: every slot is held (by alpha); 0 ahead\n"
        ),
        "{ran:?}"
    );
    assert_eq!(ran.stdout, "");
}

#[test]
fn a_wait_with_nothing_new_says_that_it_goes_on_at_the_interval_of_the_setting() {
    // The daemon holds the wait and says what it says, so the interval is
    // the daemon's setting.
    let sandbox = Sandbox::new(LANECTL);
    sandbox.edit_config(|base| base.replace("[timing]\n", "[timing]\nwait_notice_every = 0.3\n"));
    let sandbox = sandbox.served();
    sandbox.hold("alpha");
    let mut command = sandbox.command(&["run", "--wait-timeout", "1", "--", "true"]);

    let ran = finish(command.spawn().unwrap());

    assert_eq!(ran.code, 124, "{ran:?}");
    assert!(
        ran.stderr
            .contains("lanectl: still waiting (0s): every slot is held (by alpha); 0 ahead\n"),
        "{ran:?}"
    );
}

#[test]
fn a_slot_that_comes_after_a_wait_says_so_and_one_that_was_free_says_nothing() {
    let sandbox = Sandbox::new(LANECTL).served();
    let lease = sandbox.hold("alpha");
    let mut run = Reading::start(&sandbox, &["run", "--wait-timeout", "10", "--", "true"]);
    run.until_it_says("waiting for a slot");

    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    let waited = run.finish();

    assert_eq!(waited.code, 0, "{waited:?}");
    assert!(
        waited.stderr.contains("lanectl: waiting for a slot: "),
        "{waited:?}"
    );
    assert!(
        waited.stderr.contains("lanectl: got a slot after "),
        "{waited:?}"
    );

    let at_once = sandbox.lanectl(&["run", "--", "true"]);

    assert_eq!(at_once.code, 0, "{at_once:?}");
    assert_eq!(at_once.stderr, "", "{at_once:?}");
}

#[test]
fn an_acquire_that_waits_says_why_too() {
    let sandbox = Sandbox::new(LANECTL).served();
    sandbox.hold("alpha");

    let ran = sandbox.lanectl(&[
        "acquire",
        "--owner",
        "beta",
        "--ttl",
        "600",
        "--wait",
        "--wait-timeout",
        "1",
        "work",
    ]);

    assert_eq!(ran.code, 124, "{ran:?}");
    assert!(
        ran.stderr
            .contains("lanectl: waiting for a slot: every slot is held (by alpha); 0 ahead"),
        "{ran:?}"
    );
}

#[test]
fn a_class_no_lane_runs_exits_3_for_run_and_for_acquire_with_or_without_wait() {
    let sandbox = Sandbox::new(LANECTL).served();
    let expected = "lanectl: no slot can be had by waiting: no lane runs this class\n";

    let run = sandbox.lanectl(&["run", "--class", "gpu", "--", "true"]);
    assert_eq!(run.code, 3, "{run:?}");
    assert_eq!(run.stderr, expected, "{run:?}");

    for wait in [&[][..], &["--wait"][..]] {
        let mut args = vec!["acquire", "--owner", "a", "--ttl", "60", "--class", "gpu"];
        args.extend_from_slice(wait);
        args.push("work");
        let ran = sandbox.lanectl(&args);
        assert_eq!(ran.code, 3, "{args:?}: {ran:?}");
        assert_eq!(ran.stderr, expected, "{args:?}: {ran:?}");
        assert_eq!(ran.stdout, "");
    }
}

#[test]
fn the_json_of_a_slot_waiting_cannot_give_names_the_outcome_and_the_reason() {
    let sandbox = Sandbox::new(LANECTL).served();

    let ran = sandbox.lanectl(&["run", "--json", "--class", "gpu", "--", "true"]);

    assert_eq!(ran.code, 3, "{ran:?}");
    let value: Value = serde_json::from_str(ran.stdout.lines().last().unwrap()).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "outcome": "unservable",
            "position": {"ahead": 0, "reason": {"kind": "no_capable_lane"}},
        })
    );
}

#[test]
fn a_run_below_a_run_takes_no_slot_of_its_own_and_ends_with_the_command_s_code() {
    let sandbox = Sandbox::new(LANECTL).served();

    // One slot: if the inner run queued for one it would wait for its parent's.
    let ran = sandbox.lanectl(&[
        "run",
        "--wait-timeout",
        "5",
        "--",
        LANECTL,
        "run",
        "--wait-timeout",
        "5",
        "--",
        "sh",
        "-c",
        "exit 5",
    ]);

    assert_eq!(ran.code, 5, "{ran:?}");
    assert!(
        ran.stderr.contains("running inside the slot of lease "),
        "{ran:?}"
    );
    assert!(ran.stderr.contains("no new slot is taken"), "{ran:?}");
}
