//! A wait that is asked not to give up because of time: it goes on past the
//! default limit, it ends by a slot, a signal or a position that cannot
//! change, it says that it goes on without a deadline, and it never sleeps
//! longer than one poll interval.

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

use common::listing::mine;
use common::{
    ChildScript, EARLIER, Harness, Recorder, START, acquire_request, run_request, secs, the_job,
};
use lanectl_core::app::ports::{Clock, WaitNote};
use lanectl_core::app::{AcquireHolder, AcquireReport, RunReport, RunRequest, WaitEnd, WaitMode};
use lanectl_core::domain::ids::ResourceClass;
use lanectl_core::domain::job::{CancelReason, ChildExit, JobState, Signal};
use lanectl_core::domain::queue::{Voice, WaitLimit, WaitReason};

const CHILD: u32 = 4242;
const HOUR: u64 = 3600;

/// A process that is in its own listing, with no holder above it.
fn harness() -> Harness {
    let h = Harness::new();
    h.processes
        .set_listing(vec![mine(100, None, "lanectl", &["run"])]);
    h
}

fn unlimited() -> RunRequest {
    RunRequest {
        wait_timeout: Some(WaitLimit::Unlimited),
        ..run_request("cargo", &["build"])
    }
}

fn voices(notices: &Recorder) -> Vec<Voice> {
    notices
        .notes()
        .into_iter()
        .map(|note| match note {
            WaitNote::Voice(voice) => voice,
            other => panic!("not a voice: {other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn a_wait_without_a_limit_goes_on_past_the_default_limit_and_ends_by_a_signal() {
    let h = harness();
    // Held for a hundred hours, so only the signal ends the wait.
    h.occupy("holder", 100 * HOUR).await;
    h.signals.push_after(secs(5 * HOUR), Signal::Terminate);

    let report = h.app.run(unlimited()).await.unwrap();

    let RunReport::Cancelled { end, .. } = report else {
        panic!("{report:?}");
    };
    assert_eq!(end, WaitEnd::Signal(Signal::Terminate));
    // The setting's limit is an hour; the wait went on to the fifth.
    assert_eq!(h.clock.now(), START.saturating_add(secs(5 * HOUR)));
    let JobState::Cancelled { reason, .. } = the_job(&h.store, "agent").state().clone() else {
        panic!("the job was not cancelled");
    };
    assert_eq!(reason, CancelReason::Signal(Signal::Terminate));
}

#[tokio::test]
async fn a_wait_with_a_limit_in_time_still_ends_at_it() {
    let h = harness();
    h.occupy("holder", 100 * HOUR).await;
    let request = RunRequest {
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
    assert_eq!(h.clock.now(), START.saturating_add(secs(5)));
}

#[tokio::test]
async fn a_wait_without_a_limit_ends_when_the_slot_comes_free_even_after_the_default_limit() {
    let h = harness();
    // The holder's heartbeat is overdue after two hours: the lease is then
    // reclaimed and the waiting job gets the slot.
    h.occupy("holder", 2 * HOUR).await;
    h.runner.script_child(ChildScript::exits(CHILD, secs(0), 0));
    h.processes.set_present(CHILD, EARLIER);

    let report = h.app.run(unlimited()).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    assert!(h.clock.now() > START.saturating_add(secs(HOUR)));
}

#[tokio::test]
async fn an_acquire_without_a_limit_waits_past_the_default_limit_and_is_granted() {
    let h = harness();
    h.occupy("holder", 2 * HOUR).await;
    let request = acquire_request(
        "late",
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::Wait {
            timeout: Some(WaitLimit::Unlimited),
        },
    );

    let report = h.app.acquire(request).await.unwrap();

    assert!(
        matches!(report, AcquireReport::Granted { .. }),
        "{report:?}"
    );
    assert!(h.clock.now() > START.saturating_add(secs(HOUR)));
}

#[tokio::test]
async fn an_acquire_with_a_limit_in_time_ends_at_it() {
    let h = harness();
    h.occupy("holder", 100 * HOUR).await;
    let request = acquire_request(
        "late",
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::Wait {
            timeout: Some(WaitLimit::Within(secs(5))),
        },
    );

    let report = h.app.acquire(request).await.unwrap();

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
    assert_eq!(h.clock.now(), START.saturating_add(secs(5)));
}

#[tokio::test]
async fn a_wait_without_a_limit_for_a_class_no_lane_runs_ends_as_unservable_at_once() {
    let h = harness();
    let request = RunRequest {
        class: Some(ResourceClass::new("gpu").unwrap()),
        wait_timeout: Some(WaitLimit::Unlimited),
        ..run_request("cargo", &["build"])
    };

    let report = h.app.run(request).await.unwrap();

    let RunReport::Unservable(position) = report else {
        panic!("{report:?}");
    };
    assert_eq!(position.reason, WaitReason::NoCapableLane);
    assert_eq!(h.clock.now(), START);
}

#[tokio::test]
async fn an_acquire_without_a_limit_for_a_class_no_lane_runs_ends_as_unservable_at_once() {
    let h = harness();
    let mut request = acquire_request(
        "late",
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::Wait {
            timeout: Some(WaitLimit::Unlimited),
        },
    );
    request.class = Some(ResourceClass::new("gpu").unwrap());

    let report = h.app.acquire(request).await.unwrap();

    assert!(matches!(report, AcquireReport::Unservable(_)), "{report:?}");
    assert_eq!(h.clock.now(), START);
}

#[tokio::test]
async fn a_wait_without_a_limit_says_that_it_goes_on_at_every_interval() {
    let h = harness();
    h.occupy("holder", 100 * HOUR).await;
    h.signals.push_after(secs(150), Signal::Terminate);
    let notices = Recorder::default();

    let report = h.app.run_with(unlimited(), &notices).await.unwrap();

    assert!(matches!(report, RunReport::Cancelled { .. }), "{report:?}");
    let voices = voices(&notices);
    assert_eq!(voices.len(), 3, "{voices:?}");
    assert!(matches!(voices[0], Voice::Began(_)));
    assert!(matches!(
        voices[1],
        Voice::Still { waited, .. } if waited == secs(60)
    ));
    assert!(matches!(
        voices[2],
        Voice::Still { waited, .. } if waited == secs(120)
    ));
}

#[tokio::test]
async fn a_wait_without_a_limit_never_sleeps_longer_than_one_poll_interval() {
    let h = harness();
    h.occupy("holder", 100 * HOUR).await;
    h.signals.push_after(secs(30), Signal::Terminate);

    h.app.run(unlimited()).await.unwrap();

    let sleeps = h.clock.sleeps();
    assert!(!sleeps.is_empty());
    assert!(sleeps.iter().all(|nap| *nap == secs(2)), "{sleeps:?}");
}
