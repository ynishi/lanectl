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

#[allow(
    dead_code,
    reason = "each test crate uses a different part of the shared sandbox"
)]
mod common;

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command};

use common::{Ran, Sandbox, wait_until};
use serde_json::Value;

/// A lanectl process whose stderr is read as it is written, so a test can wait
/// for what it says before it acts.
struct Reading {
    child: Child,
    stderr: BufReader<std::process::ChildStderr>,
    said: String,
}

impl Reading {
    fn start(sandbox: &Sandbox, args: &[&str]) -> Self {
        let mut child = sandbox.command(args).spawn().unwrap();
        let stderr = BufReader::new(child.stderr.take().unwrap());
        Self {
            child,
            stderr,
            said: String::new(),
        }
    }

    /// Reads stderr until a line has `part`, which the process says before it
    /// does anything else.
    fn until_it_says(&mut self, part: &str) {
        while !self.said.contains(part) {
            let mut line = String::new();
            let read = self.stderr.read_line(&mut line).unwrap();
            assert!(read > 0, "it ended before saying {part:?}: {}", self.said);
            self.said.push_str(&line);
        }
    }

    fn signal(&self, name: &str) {
        let sent = Command::new("kill")
            .args([&format!("-{name}"), &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    }

    /// Waits for the end, and returns what it printed in all.
    fn finish(mut self) -> Ran {
        let mut stdout = String::new();
        self.child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .unwrap();
        let mut rest = String::new();
        self.stderr.read_to_string(&mut rest).unwrap();
        let status = self.child.wait().unwrap();
        self.said.push_str(&rest);
        Ran {
            code: status.code().unwrap(),
            stdout,
            stderr: self.said,
        }
    }
}

fn json(ran: &Ran) -> Value {
    assert_eq!(ran.stdout.lines().count(), 1, "{ran:?}");
    serde_json::from_str(&ran.stdout).unwrap()
}

#[test]
fn a_wait_ends_with_0_when_the_job_it_follows_is_given_back_and_prints_how_it_ended() {
    let sandbox = Sandbox::new();
    let lease = sandbox.hold("alpha");
    let mut wait = Reading::start(
        &sandbox,
        &["wait", "--owner", "alpha", "--wait-timeout", "30"],
    );
    wait.until_it_says("waiting for 1 job to end");

    let released = sandbox.lanectl(&["release", "--lease", &lease, "--result", "done"]);
    assert_eq!(released.code, 0, "{released:?}");
    let ran = wait.finish();

    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(ran.stdout.lines().count(), 1, "{ran:?}");
    assert!(ran.stdout.contains("alpha"), "{ran:?}");
    assert!(ran.stdout.contains("released"), "{ran:?}");
    assert!(
        ran.stderr.contains("lanectl: waiting for 1 job to end\n"),
        "{ran:?}"
    );
    assert!(!ran.stderr.contains("nothing to wait for"), "{ran:?}");
}

#[test]
fn a_wait_as_json_says_ended_with_each_job_followed() {
    let sandbox = Sandbox::new();
    let lease = sandbox.hold("alpha");
    let mut wait = Reading::start(&sandbox, &["wait", "--lease", &lease, "--json"]);
    wait.until_it_says("waiting for 1 job to end");

    sandbox.lanectl(&["release", "--lease", &lease]);
    let ran = wait.finish();

    assert_eq!(ran.code, 0, "{ran:?}");
    let value = json(&ran);
    assert_eq!(value["outcome"], "ended");
    assert_eq!(value["jobs"][0]["owner"], "alpha");
    assert_eq!(value["jobs"][0]["end"]["kind"], "finished");
}

#[test]
fn a_wait_ends_with_0_also_when_the_job_it_followed_failed() {
    let sandbox = Sandbox::new();
    let run = sandbox.start(&["run", "--owner", "bg", "--", "sh", "-c", "sleep 1; exit 7"]);
    wait_until("the job to be recorded", || {
        sandbox
            .lanectl(&["history", "--owner", "bg"])
            .stdout
            .contains("bg")
    });

    let ran = sandbox.lanectl(&["wait", "--owner", "bg", "--wait-timeout", "30"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran.stdout.contains("exit 7"), "{ran:?}");
    assert_eq!(run.finish().code, 7);
}

#[test]
fn a_wait_for_a_job_that_had_ended_already_says_so_prints_its_line_and_exits_2() {
    let sandbox = Sandbox::new();
    let first = sandbox.lanectl(&["run", "--owner", "done", "--", "true"]);
    assert_eq!(first.code, 0, "{first:?}");

    let ran = sandbox.lanectl(&["wait", "--owner", "done"]);

    assert_eq!(ran.code, 2, "{ran:?}");
    assert!(ran.stdout.contains("exit 0"), "{ran:?}");
    assert_eq!(
        ran.stderr,
        "lanectl: nothing to wait for: the jobs asked for under the name done had ended already (exit 0)\n"
    );
    let as_json = sandbox.lanectl(&["wait", "--owner", "done", "--json"]);
    assert_eq!(as_json.code, 2, "{as_json:?}");
    assert_eq!(json(&as_json)["outcome"], "nothing_to_wait_for");
}

#[test]
fn a_wait_finds_the_job_of_a_run_that_named_no_owner_by_its_default_name() {
    let sandbox = Sandbox::new();
    let first = sandbox.lanectl(&["run", "--", "true"]);
    assert_eq!(first.code, 0, "{first:?}");
    let history = sandbox.lanectl(&["history", "--json"]);
    let owner = json(&history)["jobs"][0]["owner"]
        .as_str()
        .unwrap()
        .to_owned();
    let digits = owner.strip_prefix("run-").unwrap();
    assert!(digits.bytes().all(|b| b.is_ascii_digit()), "{owner}");

    let ran = sandbox.lanectl(&["wait", "--owner", &owner]);

    assert_eq!(ran.code, 2, "{ran:?}");
    assert!(ran.stdout.contains("exit 0"), "{ran:?}");
}

#[test]
fn a_wait_for_a_job_or_a_lease_that_had_ended_already_exits_2_with_the_line_of_the_job() {
    let sandbox = Sandbox::new();
    let lease = sandbox.hold("alpha");
    let released = sandbox.lanectl(&["release", "--lease", &lease]);
    assert_eq!(released.code, 0, "{released:?}");
    let history = sandbox.lanectl(&["history", "--json"]);
    let job = json(&history)["jobs"][0]["job"]
        .as_str()
        .unwrap()
        .to_owned();

    for args in [
        ["wait", "--lease", lease.as_str()],
        ["wait", "--job", job.as_str()],
    ] {
        let ran = sandbox.lanectl(&args);
        assert_eq!(ran.code, 2, "{args:?}: {ran:?}");
        assert!(ran.stdout.contains("alpha"), "{args:?}: {ran:?}");
        assert!(
            ran.stderr.contains("nothing to wait for"),
            "{args:?}: {ran:?}"
        );
    }
}

#[test]
fn a_wait_for_what_has_no_record_exits_1() {
    let sandbox = Sandbox::new();
    sandbox.hold("alpha");
    let unknown_id = "00000000-0000-0000-0000-00000000dead";

    for args in [
        &["wait", "--owner", "nobody"][..],
        &["wait", "--job", unknown_id],
        &["wait", "--lease", unknown_id],
    ] {
        let ran = sandbox.lanectl(args);
        assert_eq!(ran.code, 1, "{args:?}: {ran:?}");
        assert!(
            ran.stderr.starts_with("lanectl: no record of "),
            "{args:?}: {ran:?}"
        );
        assert_eq!(ran.stdout, "", "{args:?}: {ran:?}");
    }
    let as_json = sandbox.lanectl(&["wait", "--owner", "nobody", "--json"]);
    assert_eq!(as_json.code, 1, "{as_json:?}");
    assert_eq!(json(&as_json)["outcome"], "unknown");
}

#[test]
fn a_wait_whose_time_runs_out_exits_124_and_leaves_the_job_alone() {
    let sandbox = Sandbox::new();
    let lease = sandbox.hold("alpha");

    let ran = sandbox.lanectl(&["wait", "--lease", &lease, "--wait-timeout", "1"]);

    assert_eq!(ran.code, 124, "{ran:?}");
    assert!(
        ran.stderr
            .contains("lanectl: gave up waiting for 1 job to end: the wait timed out\n"),
        "{ran:?}"
    );
    assert_eq!(ran.stdout, "");
    let heartbeat = sandbox.lanectl(&["heartbeat", "--lease", &lease]);
    assert_eq!(heartbeat.code, 0, "the lease is still held: {heartbeat:?}");
}

#[test]
fn a_signal_stops_a_wait_with_128_plus_the_signal() {
    let sandbox = Sandbox::new();
    sandbox.hold("alpha");
    let mut wait = Reading::start(
        &sandbox,
        &["wait", "--owner", "alpha", "--wait-timeout", "none"],
    );
    wait.until_it_says("waiting for 1 job to end");

    wait.signal("TERM");
    let ran = wait.finish();

    assert_eq!(ran.code, 143, "{ran:?}");
    assert!(
        ran.stderr
            .contains("lanectl: stopped waiting for 1 job to end: received SIGTERM\n"),
        "{ran:?}"
    );
}

#[test]
fn a_job_whose_process_died_counts_as_ended_and_nothing_is_written() {
    let sandbox = Sandbox::new();
    let mut holder = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = holder.id().to_string();
    let held = sandbox.lanectl(&["acquire", "--owner", "mortal", "--pid", &pid, "build"]);
    assert_eq!(held.code, 0, "{held:?}");
    holder.kill().unwrap();
    holder.wait().unwrap();

    let ran = sandbox.lanectl(&["wait", "--owner", "mortal", "--json"]);

    assert_eq!(ran.code, 2, "{ran:?}");
    let value = json(&ran);
    assert_eq!(value["outcome"], "nothing_to_wait_for");
    assert_eq!(
        value["job"]["end"],
        serde_json::json!({"kind": "expired", "why": "owner_gone"})
    );
    // `wait` reclaims nothing: the record has no event of the lease expiring.
    let log = sandbox.lanectl(&["log", "--kind", "lease_expired"]);
    assert_eq!(log.stdout, "", "{log:?}");
}

#[test]
fn a_run_with_no_limit_on_its_wait_waits_for_the_slot_and_runs() {
    let sandbox = Sandbox::new();
    // A slot held for one second with no heartbeat comes free by itself.
    let held = sandbox.lanectl(&["acquire", "--owner", "alpha", "--ttl", "1", "short"]);
    assert_eq!(held.code, 0, "{held:?}");

    let ran = sandbox.lanectl(&["run", "--wait-timeout", "none", "--", "true"]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(
        ran.stderr.contains("lanectl: waiting for a slot: "),
        "{ran:?}"
    );
    assert!(ran.stderr.contains("lanectl: got a slot after "), "{ran:?}");
}

#[test]
fn a_run_with_no_limit_on_its_wait_ends_on_a_signal_with_128_plus_the_signal() {
    let sandbox = Sandbox::new();
    sandbox.hold("alpha");
    let mut run = Reading::start(&sandbox, &["run", "--wait-timeout", "none", "--", "true"]);
    run.until_it_says("waiting for a slot");

    run.signal("TERM");
    let ran = run.finish();

    assert_eq!(ran.code, 143, "{ran:?}");
    assert!(ran.stderr.contains("stopped waiting for a slot"), "{ran:?}");
}

#[test]
fn an_acquire_with_no_limit_on_its_wait_gets_the_slot_when_it_comes() {
    let sandbox = Sandbox::new();
    let held = sandbox.lanectl(&["acquire", "--owner", "alpha", "--ttl", "1", "short"]);
    assert_eq!(held.code, 0, "{held:?}");

    let ran = sandbox.lanectl(&[
        "acquire",
        "--owner",
        "beta",
        "--ttl",
        "60",
        "--wait",
        "--wait-timeout",
        "none",
        "work",
    ]);

    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(ran.stdout.trim().len(), 36, "{ran:?}");
}

#[test]
fn a_wait_timeout_of_none_without_wait_is_a_usage_error_for_acquire() {
    let sandbox = Sandbox::new();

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
    let sandbox = Sandbox::new();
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
