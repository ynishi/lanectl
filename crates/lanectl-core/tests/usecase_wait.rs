//! `run` while it waits for a slot and while it forwards signals: the deadline,
//! the signals, the store failing, and a wait that someone else removed.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

#[allow(
    dead_code,
    unused_imports,
    reason = "each test crate uses a different part of the shared fakes"
)]
mod common;

use common::{
    ChildScript, EARLIER, Failure, Harness, START, ended, event_kinds, killed, run_request, secs,
    the_job, the_lease,
};
use lanectl_core::app::ports::{Clock, StoreError};
use lanectl_core::app::{RunError, RunReport, WaitEnd, WaiterGone};
use lanectl_core::domain::ids::LeaseId;
use lanectl_core::domain::job::{CancelReason, ChildExit, JobState, Signal, WaiterExpiry};
use lanectl_core::domain::lease::{LeaseEnd, LeaseExpiry};
use lanectl_core::domain::queue::WaitLimit;
use uuid::Uuid;

const CHILD: u32 = 4242;

#[tokio::test]
async fn a_signal_while_waiting_cancels_the_wait() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    h.signals.push(Signal::Terminate);

    let report = h.app.run(run_request("cargo", &["build"])).await.unwrap();

    assert!(
        matches!(
            report,
            RunReport::Cancelled {
                end: WaitEnd::Signal(Signal::Terminate),
                ..
            }
        ),
        "{report:?}"
    );
    let JobState::Cancelled { reason, .. } = the_job(&h.store, "agent").state().clone() else {
        panic!("the job was not cancelled");
    };
    assert_eq!(reason, CancelReason::Signal(Signal::Terminate));
    assert!(h.runner.spawned().is_empty());
    assert_eq!(
        event_kinds(&h.store),
        ["queued", "granted", "queued", "waiting", "cancelled"]
    );
}

#[tokio::test]
async fn the_wait_ends_at_its_deadline() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    let request = lanectl_core::app::RunRequest {
        wait_timeout: Some(WaitLimit::Within(secs(5))),
        ..run_request("cargo", &["build"])
    };

    let report = h.app.run(request).await.unwrap();

    assert!(
        matches!(
            report,
            RunReport::Cancelled {
                end: WaitEnd::Timeout,
                ..
            }
        ),
        "{report:?}"
    );
    let JobState::Cancelled { reason, .. } = the_job(&h.store, "agent").state().clone() else {
        panic!("the job was not cancelled");
    };
    assert_eq!(reason, CancelReason::WaitTimeout);
    // The pauses were cut short to end exactly at the deadline, not after it.
    assert_eq!(h.clock.now(), START.saturating_add(secs(5)));
}

#[tokio::test]
async fn a_step_of_the_wall_clock_does_not_end_the_wait_before_its_limit() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    // While the wait sleeps for the first time, the time of the machine is set
    // three seconds ahead: a deadline on the wall clock would end the wait of
    // five seconds after two (short of the time a waiter or a holder is stale).
    let clock = h.clock.clone();
    h.clock
        .after_sleep_asked(1, move || clock.step_wall(secs(3)));
    let request = lanectl_core::app::RunRequest {
        wait_timeout: Some(WaitLimit::Within(secs(5))),
        ..run_request("cargo", &["build"])
    };

    let report = h.app.run(request).await.unwrap();

    assert!(
        matches!(
            report,
            RunReport::Cancelled {
                end: WaitEnd::Timeout,
                ..
            }
        ),
        "{report:?}"
    );
    // The whole limit was waited, on the clock that does not step.
    assert_eq!(h.clock.steady_now(), START.saturating_add(secs(5)));
    let slept = h
        .clock
        .sleeps()
        .iter()
        .fold(0, |total, span| total + span.as_micros());
    assert_eq!(slept, secs(5).as_micros());
}

#[tokio::test]
async fn a_busy_store_at_a_poll_does_not_end_the_wait() {
    let h = Harness::new();
    h.occupy("holder", 5).await;
    h.runner.script_child(ChildScript::exits(CHILD, secs(0), 0));
    h.processes.set_present(CHILD, EARLIER);
    h.store.fail_write(3, Failure::Busy);

    let report = h.app.run(run_request("cargo", &["build"])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    let holder = the_lease(&h.store, "holder");
    assert_eq!(
        ended(&holder).end(),
        LeaseEnd::Expired(LeaseExpiry::HeartbeatOverdue)
    );
}

#[tokio::test]
async fn a_busy_read_at_a_poll_does_not_end_the_wait() {
    let h = Harness::new();
    h.occupy("holder", 5).await;
    h.runner.script_child(ChildScript::exits(CHILD, secs(0), 0));
    h.processes.set_present(CHILD, EARLIER);
    // The reads of the call: the holder's slot, the two of the nesting check,
    // the entry into the line, and then the first poll.
    h.store.fail_read(5, Failure::Busy);

    let report = h.app.run(run_request("cargo", &["build"])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
}

#[tokio::test]
async fn another_failure_at_a_poll_is_an_error_and_the_job_stays_in_line() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    h.store.fail_write(3, Failure::Query);

    let result = h.app.run(run_request("cargo", &["build"])).await;

    assert!(
        matches!(result, Err(RunError::Store(StoreError::Query(_)))),
        "{result:?}"
    );
    assert!(matches!(
        the_job(&h.store, "agent").state(),
        JobState::Queued { .. }
    ));
}

#[tokio::test]
async fn a_failed_first_write_is_an_error() {
    let h = Harness::new();
    h.store.fail_write(1, Failure::Busy);

    let result = h.app.run(run_request("cargo", &["build"])).await;

    assert!(
        matches!(result, Err(RunError::Store(StoreError::Busy(_)))),
        "{result:?}"
    );
    assert!(h.store.jobs().is_empty());
    assert!(h.runner.spawned().is_empty());
}

#[tokio::test]
async fn a_failed_write_that_stops_the_wait_still_ends_it() {
    for failure in [Failure::Busy, Failure::Query, Failure::Commit] {
        let h = Harness::new();
        h.occupy("holder", 3600).await;
        h.signals.push(Signal::Interrupt);
        h.store.fail_write(3, failure);

        let report = h.app.run(run_request("cargo", &["build"])).await.unwrap();

        assert!(
            matches!(
                report,
                RunReport::Cancelled {
                    end: WaitEnd::Signal(Signal::Interrupt),
                    ..
                }
            ),
            "{failure:?} gave {report:?}"
        );
        // The write did not happen, so the wait is left for the next reclaim.
        assert!(matches!(
            the_job(&h.store, "agent").state(),
            JobState::Queued { .. }
        ));
    }
}

#[tokio::test]
async fn a_deadline_with_a_busy_store_still_ends_the_wait() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    h.store.fail_write(4, Failure::Busy);
    let request = lanectl_core::app::RunRequest {
        wait_timeout: Some(WaitLimit::Within(secs(2))),
        ..run_request("cargo", &["build"])
    };

    let report = h.app.run(request).await.unwrap();

    assert!(
        matches!(
            report,
            RunReport::Cancelled {
                end: WaitEnd::Timeout,
                ..
            }
        ),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_wait_that_another_process_dropped_is_gone_and_a_signal_does_not_overwrite_it() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    h.clock.set_auto(false);
    // Another process whose process table does not show this one.
    let other = h.another_process(101);
    let run = h.app.run(run_request("cargo", &["build"]));
    let driver = async {
        h.clock.until_sleeping().await;
        other
            .app
            .heartbeat(LeaseId::new(Uuid::nil()))
            .await
            .unwrap();
        h.signals.push(Signal::Terminate);
    };

    let (report, ()) = tokio::join!(run, driver);

    let report = report.unwrap();
    assert!(
        matches!(
            report,
            RunReport::WaiterGone(WaiterGone::Dropped(WaiterExpiry::OwnerGone))
        ),
        "{report:?}"
    );
    assert!(matches!(
        the_job(&h.store, "agent").state(),
        JobState::Dropped { .. }
    ));
    assert_eq!(
        event_kinds(&h.store),
        ["queued", "granted", "queued", "waiting", "dropped"]
    );
}

#[tokio::test]
async fn a_wait_that_another_process_dropped_is_found_at_the_next_poll() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    h.clock.set_auto(false);
    let other = h.another_process(101);
    let run = h.app.run(run_request("cargo", &["build"]));
    let driver = async {
        h.clock.until_sleeping().await;
        other
            .app
            .heartbeat(LeaseId::new(Uuid::nil()))
            .await
            .unwrap();
        h.clock.advance(secs(2));
    };

    let (report, ()) = tokio::join!(run, driver);

    let report = report.unwrap();
    assert!(
        matches!(
            report,
            RunReport::WaiterGone(WaiterGone::Dropped(WaiterExpiry::OwnerGone))
        ),
        "{report:?}"
    );
    assert!(h.runner.spawned().is_empty());
}

#[tokio::test]
async fn a_wait_that_is_not_in_the_store_is_gone() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    h.clock.set_auto(false);
    let store = h.store.clone();
    let run = h.app.run(run_request("cargo", &["build"]));
    let driver = async {
        h.clock.until_sleeping().await;
        store.forget_jobs_and_leases();
        h.clock.advance(secs(2));
    };

    let (report, ()) = tokio::join!(run, driver);

    let report = report.unwrap();
    assert!(
        matches!(report, RunReport::WaiterGone(WaiterGone::NotFound)),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_signal_while_running_is_passed_to_the_child() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner.script_child(
        ChildScript::exits(CHILD, secs(3600), 0).dies_on_signal(common::signaled(15)),
    );
    h.signals.push(Signal::Terminate);

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    let child = &h.runner.children()[0];
    assert_eq!(child.signals().len(), 1);
    assert_eq!(child.signals()[0].0, Signal::Terminate);
    assert!(child.killed_at().is_none());
    assert!(
        matches!(report, RunReport::Ran(ChildExit::Signaled(s)) if s.get() == 15),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_child_that_ignores_the_signal_is_killed_when_the_grace_period_is_over() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0));
    h.signals.push(Signal::Interrupt);

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    let child = &h.runner.children()[0];
    let (_, signalled_at) = child.signals()[0];
    // The grace period is 10 seconds, counted from the signal.
    assert_eq!(
        child.killed_at(),
        Some(signalled_at.saturating_add(secs(10)))
    );
    assert!(
        matches!(report, RunReport::Ran(e) if e == killed()),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_second_signal_kills_the_child_without_waiting_for_the_grace_period() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0));
    h.signals.push(Signal::Interrupt);
    h.signals.push(Signal::Interrupt);

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    let child = &h.runner.children()[0];
    assert_eq!(child.signals().len(), 1, "the second signal kills instead");
    assert_eq!(child.killed_at(), Some(START));
    assert!(
        matches!(report, RunReport::Ran(e) if e == killed()),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_signal_that_arrives_during_a_write_is_not_lost() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0));
    // The write that adds the child is the second one.
    let signals = h.signals.clone();
    h.store.after_write(2, move || signals.push(Signal::Hangup));

    h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    let child = &h.runner.children()[0];
    assert_eq!(child.signals().len(), 1);
    assert_eq!(child.signals()[0].0, Signal::Hangup);
}
