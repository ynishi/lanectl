//! `acquire`, `release` and `heartbeat`: manual leases, and the reclaim that
//! every one of them starts with.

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
    ChildScript, EARLIER, Harness, START, acquire_request, active, ended, event_kinds,
    leave_waiting, owner, run_request, secs, settings_with_capacity, the_job, the_lease,
};
use lanectl_core::app::ports::IdentifyError;
use lanectl_core::app::{AcquireError, AcquireHolder, AcquireReport, RunReport, WaitEnd, WaitMode};
use lanectl_core::domain::ids::LeaseId;
use lanectl_core::domain::job::{CancelReason, ChildExit, JobEnd, JobState, Signal};
use lanectl_core::domain::lease::{Lease, LeaseEnd, LeaseExpiry};
use lanectl_core::domain::queue::{HeartbeatDecision, ReleaseDecision, WaitLimit, WaitReason};
use uuid::Uuid;

fn heartbeat_within(ttl: u64) -> AcquireHolder {
    AcquireHolder::Heartbeat { ttl: secs(ttl) }
}

fn granted(report: AcquireReport) -> LeaseId {
    match report {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}

#[tokio::test]
async fn the_slot_of_a_dead_owner_is_taken_by_the_next_acquire() {
    let h = Harness::new();
    h.processes.set_present(300, EARLIER);
    let first = granted(
        h.app
            .acquire(acquire_request(
                "first",
                AcquireHolder::Process { pid: 300 },
                WaitMode::No,
            ))
            .await
            .unwrap(),
    );
    h.processes.set_absent(300);

    let second = granted(
        h.app
            .acquire(acquire_request(
                "second",
                heartbeat_within(3600),
                WaitMode::No,
            ))
            .await
            .unwrap(),
    );

    let first_lease = h.store.lease(first).unwrap();
    assert_eq!(
        ended(&first_lease).end(),
        LeaseEnd::Expired(LeaseExpiry::OwnerGone)
    );
    assert!(matches!(
        the_job(&h.store, "first").state(),
        JobState::Expired { .. }
    ));
    active(&h.store.lease(second).unwrap());
    assert_eq!(
        event_kinds(&h.store),
        ["queued", "granted", "expired", "queued", "granted"]
    );
}

#[tokio::test]
async fn a_lease_born_between_the_read_and_the_write_is_not_reclaimed() {
    let a = Harness::new();
    let b = a.another_process(101);
    b.processes.set_present(300, EARLIER);
    let gate = a.processes.hold_observations();
    let acquire = a
        .app
        .acquire(acquire_request("a", heartbeat_within(3600), WaitMode::No));
    let driver = async {
        // `a` has read the store and is waiting for its observation; `b` takes
        // the slot now, so `a` has no observation of its holder.
        gate.arrived().await;
        let report = b
            .app
            .acquire(acquire_request(
                "b",
                AcquireHolder::Process { pid: 300 },
                WaitMode::No,
            ))
            .await
            .unwrap();
        gate.open();
        granted(report)
    };

    let (report, b_lease) = tokio::join!(acquire, driver);

    let report = report.unwrap();
    assert!(
        matches!(
            report,
            AcquireReport::Busy {
                reason: WaitReason::NoFreeSlot { .. },
                ..
            }
        ),
        "{report:?}"
    );
    active(&a.store.lease(b_lease).unwrap());
    assert!(!event_kinds(&a.store).contains(&"expired"));
}

#[tokio::test]
async fn an_acquire_that_does_not_wait_leaves_its_job_queued_and_granted() {
    let h = Harness::new();

    let report = h
        .app
        .acquire(acquire_request("a", heartbeat_within(3600), WaitMode::No))
        .await
        .unwrap();

    let lease = granted(report);
    active(&h.store.lease(lease).unwrap());
    assert!(matches!(
        the_job(&h.store, "a").state(),
        JobState::Running { .. }
    ));
    assert_eq!(event_kinds(&h.store), ["queued", "granted"]);
}

#[tokio::test]
async fn an_acquire_that_does_not_wait_and_finds_no_slot_leaves_queued_and_cancelled() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;

    let report = h
        .app
        .acquire(acquire_request(
            "late",
            heartbeat_within(3600),
            WaitMode::No,
        ))
        .await
        .unwrap();

    let AcquireReport::Busy { ahead, reason } = report else {
        panic!("{report:?}");
    };
    assert_eq!(ahead, 0);
    assert_eq!(
        reason,
        WaitReason::NoFreeSlot {
            holders: vec![owner("holder")]
        }
    );
    let JobState::Cancelled { reason, .. } = the_job(&h.store, "late").state().clone() else {
        panic!("the job was not cancelled");
    };
    assert_eq!(reason, CancelReason::NoWait);
    assert_eq!(
        event_kinds(&h.store),
        ["queued", "granted", "queued", "cancelled"]
    );
    assert!(h.status().await.unwrap().waiting.is_empty());
}

#[tokio::test]
async fn a_free_slot_is_granted_although_a_wait_is_ahead() {
    let h = Harness::with_settings(settings_with_capacity(3));
    h.occupy("short-1", 5).await;
    h.occupy("short-2", 5).await;
    h.occupy("long", 3600).await;
    leave_waiting(&h, run_request("cargo", &["build"])).await;
    // The two short leases are overdue now, so two slots are free and one wait
    // is ahead.
    h.clock.advance(secs(10));

    let report = h
        .app
        .acquire(acquire_request(
            "late",
            heartbeat_within(3600),
            WaitMode::No,
        ))
        .await
        .unwrap();

    granted(report);
    assert!(matches!(
        the_job(&h.store, "agent").state(),
        JobState::Queued { .. }
    ));
}

#[tokio::test]
async fn one_name_acquiring_twice_holds_two_separate_leases() {
    let h = Harness::with_settings(settings_with_capacity(2));

    let first = h.occupy("same", 3600).await;
    let second = h.occupy("same", 3600).await;

    assert_ne!(first, second);
    let leases = h.store.leases();
    assert_eq!(leases.len(), 2);
    assert!(leases.iter().all(|lease| matches!(lease, Lease::Active(_))));
}

#[tokio::test]
async fn a_ttl_is_the_limit_of_the_lease() {
    let h = Harness::new();

    let lease = h.occupy("a", 5).await;

    let stored = h.store.lease(lease).unwrap();
    assert_eq!(active(&stored).terms().heartbeat_within(), secs(5));
}

#[tokio::test]
async fn a_process_that_is_not_there_is_an_error_and_nothing_is_written() {
    let h = Harness::new();

    let result = h
        .app
        .acquire(acquire_request(
            "a",
            AcquireHolder::Process { pid: 999 },
            WaitMode::No,
        ))
        .await;

    assert!(
        matches!(result, Err(AcquireError::Identify(IdentifyError::NotFound))),
        "{result:?}"
    );
    assert_eq!(h.store.snapshot(), (Vec::new(), Vec::new(), Vec::new()));
    assert_eq!(h.store.writes(), 0);
}

#[tokio::test]
async fn a_process_that_cannot_be_read_is_an_error_and_nothing_is_written() {
    let h = Harness::new();
    h.processes.set_unreadable(999);

    let result = h
        .app
        .acquire(acquire_request(
            "a",
            AcquireHolder::Process { pid: 999 },
            WaitMode::No,
        ))
        .await;

    assert!(
        matches!(
            result,
            Err(AcquireError::Identify(IdentifyError::Unreadable(_)))
        ),
        "{result:?}"
    );
    assert_eq!(h.store.snapshot(), (Vec::new(), Vec::new(), Vec::new()));
}

#[tokio::test]
async fn a_waiting_acquire_gets_the_slot_when_the_holder_expires() {
    let h = Harness::new();
    h.occupy("holder", 5).await;

    let report = h
        .app
        .acquire(acquire_request(
            "late",
            heartbeat_within(3600),
            WaitMode::Wait { timeout: None },
        ))
        .await
        .unwrap();

    active(&h.store.lease(granted(report)).unwrap());
    assert!(matches!(
        the_job(&h.store, "late").state(),
        JobState::Running { .. }
    ));
}

#[tokio::test]
async fn a_waiting_acquire_stops_at_its_deadline() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;

    let report = h
        .app
        .acquire(acquire_request(
            "late",
            heartbeat_within(3600),
            WaitMode::Wait {
                timeout: Some(WaitLimit::Within(secs(5))),
            },
        ))
        .await
        .unwrap();

    assert!(
        matches!(
            report,
            AcquireReport::Cancelled {
                end: WaitEnd::Timeout,
                ..
            }
        ),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_waiting_acquire_stops_at_a_signal() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    h.signals.push(Signal::Interrupt);

    let report = h
        .app
        .acquire(acquire_request(
            "late",
            heartbeat_within(3600),
            WaitMode::Wait { timeout: None },
        ))
        .await
        .unwrap();

    assert!(
        matches!(
            report,
            AcquireReport::Cancelled {
                end: WaitEnd::Signal(Signal::Interrupt),
                ..
            }
        ),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_manual_lease_is_released_with_its_result() {
    let h = Harness::new();
    let lease = h.occupy("a", 3600).await;

    let decision = h.app.release(lease, Some("done".to_owned())).await.unwrap();

    assert!(
        matches!(decision, ReleaseDecision::Released { .. }),
        "{decision:?}"
    );
    let job = the_job(&h.store, "a");
    let JobState::Finished { end, .. } = job.state() else {
        panic!("the job is {:?}", job.state());
    };
    assert_eq!(
        *end,
        JobEnd::Released {
            result: Some("done".to_owned())
        }
    );
    assert_eq!(ended(&the_lease(&h.store, "a")).end(), LeaseEnd::Released);
    assert_eq!(event_kinds(&h.store), ["queued", "granted", "finished"]);
}

#[tokio::test]
async fn releasing_twice_and_releasing_nothing_are_told_apart() {
    let h = Harness::new();
    let lease = h.occupy("a", 3600).await;
    h.app.release(lease, None).await.unwrap();

    let again = h.app.release(lease, None).await.unwrap();
    let unknown = h
        .app
        .release(LeaseId::new(Uuid::from_u128(999)), None)
        .await
        .unwrap();

    assert!(
        matches!(again, ReleaseDecision::AlreadyReleased),
        "{again:?}"
    );
    assert!(matches!(unknown, ReleaseDecision::NotFound), "{unknown:?}");
}

#[tokio::test]
async fn a_lease_that_ran_out_is_released_as_already_expired() {
    let h = Harness::new();
    let lease = h.occupy("a", 5).await;
    h.clock.advance(secs(10));

    let decision = h.app.release(lease, None).await.unwrap();

    assert!(
        matches!(
            decision,
            ReleaseDecision::AlreadyExpired(LeaseExpiry::HeartbeatOverdue)
        ),
        "{decision:?}"
    );
}

#[tokio::test]
async fn a_running_commands_lease_is_not_released_from_outside_but_may_be_renewed() {
    let h = Harness::new();
    h.processes.set_present(4242, EARLIER);
    h.runner
        .script_child(ChildScript::exits(4242, secs(3600), 0));
    h.clock.set_auto(false);
    let run = h.app.run(run_request("sleep", &["3600"]));
    let driver = async {
        // The command runs: a run sends no heartbeat, so it sleeps on no clock
        // while its child runs, and the child is what is waited for.
        h.runner.until_started().await;
        let lease = active(&the_lease(&h.store, "agent")).id();
        let released = h.app.release(lease, None).await.unwrap();
        let renewed = h.app.heartbeat(lease).await.unwrap();
        h.runner.children()[0].finish(ChildExit::Exited(0));
        (released, renewed)
    };

    let (report, (released, renewed)) = tokio::join!(run, driver);

    assert!(
        matches!(released, ReleaseDecision::NotReleasable),
        "{released:?}"
    );
    assert!(
        matches!(renewed, HeartbeatDecision::Renewed(_)),
        "{renewed:?}"
    );
    assert!(
        matches!(report.unwrap(), RunReport::Ran(ChildExit::Exited(0))),
        "the child's end is the result"
    );
}

#[tokio::test]
async fn a_heartbeat_moves_the_deadline() {
    let h = Harness::new();
    let lease = h.occupy("a", 60).await;
    h.clock.advance(secs(10));

    let decision = h.app.heartbeat(lease).await.unwrap();

    let HeartbeatDecision::Renewed(renewed) = decision else {
        panic!("{decision:?}");
    };
    assert_eq!(renewed.heartbeat_at(), START.saturating_add(secs(10)));
    let stored = h.store.lease(lease).unwrap();
    assert_eq!(active(&stored).heartbeat_at(), renewed.heartbeat_at());
}

#[tokio::test]
async fn a_late_heartbeat_does_not_bring_a_lease_back() {
    let h = Harness::new();
    let lease = h.occupy("a", 5).await;
    h.clock.advance(secs(10));

    let decision = h.app.heartbeat(lease).await.unwrap();

    assert!(
        matches!(
            decision,
            HeartbeatDecision::Ended(LeaseEnd::Expired(LeaseExpiry::HeartbeatOverdue))
        ),
        "{decision:?}"
    );
    ended(&h.store.lease(lease).unwrap());
}

#[tokio::test]
async fn a_heartbeat_for_an_unknown_lease_finds_nothing() {
    let h = Harness::new();

    let decision = h
        .app
        .heartbeat(LeaseId::new(Uuid::from_u128(999)))
        .await
        .unwrap();

    assert!(
        matches!(decision, HeartbeatDecision::NotFound),
        "{decision:?}"
    );
}
