//! What a wait says while it waits, and the waits that are not made: the order
//! of the notes, `Still` at its interval, a busy store that moves nothing, a
//! wait that waiting cannot end (cancelled as unservable, whether the call waits
//! or not), and the one event `job_waiting` a change of the kind of reason
//! leaves in the record.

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

use common::EARLIER;
use common::listing::mine;
use common::{
    Failure, Harness, Recorder, acquire_request, event_kinds, leave_waiting, owner, run_request,
    secs, the_job,
};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::ports::WaitNote;
use lanectl_core::app::{AcquireHolder, AcquireReport, RunReport, RunRequest, WaitEnd, WaitMode};
use lanectl_core::domain::cleanup::WorkspaceGroup;
use lanectl_core::domain::event::{Event, JobWaiting};
use lanectl_core::domain::ids::ResourceClass;
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::job::{CancelReason, JobState, Priority, Signal};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::{
    HoldDecision, LinePosition, Queue, Voice, WaitKind, WaitLimit, WaitReason,
};

/// A process that is in its own listing, with no holder above it: a call that
/// is outside every slot, as far as it can tell.
fn harness() -> Harness {
    let h = Harness::new();
    h.processes
        .set_listing(vec![mine(100, None, "lanectl", &["run"])]);
    h
}

fn held_by(names: &[&str], ahead: usize) -> LinePosition {
    LinePosition::new(
        ahead,
        WaitReason::NoFreeSlot {
            holders: names.iter().map(|name| owner(name)).collect(),
        },
    )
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

fn waiting_events(h: &Harness, name: &str) -> Vec<JobWaiting> {
    let job = the_job(&h.store, name).id();
    h.store
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::JobWaiting {
                job: of, waiting, ..
            } if of == job => Some(waiting),
            _ => None,
        })
        .collect()
}

fn run_for(wait: u64) -> RunRequest {
    RunRequest {
        wait_timeout: Some(WaitLimit::Within(secs(wait))),
        ..run_request("cargo", &["build"])
    }
}

fn of_class(class: &str) -> RunRequest {
    RunRequest {
        class: Some(ResourceClass::new(class).unwrap()),
        ..run_request("cargo", &["build"])
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn a_wait_says_why_at_its_start_and_that_it_goes_on_at_every_interval() {
    let h = harness();
    h.occupy("holder", 3600).await;
    let notices = Recorder::default();

    let report = h.app.run_with(run_for(150), &notices).await.unwrap();

    let RunReport::Cancelled { end, last } = report else {
        panic!("{report:?}");
    };
    assert_eq!(end, WaitEnd::Timeout);
    assert_eq!(last, held_by(&["holder"], 0));
    // Nothing is said at the polls between: the first line, then one at each
    // minute, and none for the last 30 seconds.
    assert_eq!(
        voices(&notices),
        vec![
            Voice::Began(held_by(&["holder"], 0)),
            Voice::Still {
                position: held_by(&["holder"], 0),
                waited: secs(60)
            },
            Voice::Still {
                position: held_by(&["holder"], 0),
                waited: secs(120)
            },
        ]
    );
}

#[tokio::test]
async fn acquire_that_waits_says_what_run_says() {
    let h = harness();
    h.occupy("holder", 3600).await;
    let notices = Recorder::default();
    let request = acquire_request(
        "late",
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::Wait {
            timeout: Some(WaitLimit::Within(secs(70))),
        },
    );

    let report = h.app.acquire_with(request, &notices).await.unwrap();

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
    assert_eq!(
        voices(&notices),
        vec![
            Voice::Began(held_by(&["holder"], 0)),
            Voice::Still {
                position: held_by(&["holder"], 0),
                waited: secs(60)
            },
        ]
    );
}

#[tokio::test]
async fn a_call_that_does_not_wait_says_nothing_and_leaves_no_waiting_event() {
    let h = harness();
    h.occupy("holder", 3600).await;
    let notices = Recorder::default();
    let request = acquire_request(
        "late",
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::No,
    );

    let report = h.app.acquire_with(request, &notices).await.unwrap();

    assert!(matches!(report, AcquireReport::Busy { .. }), "{report:?}");
    assert!(notices.notes().is_empty());
    assert_eq!(
        event_kinds(&h.store),
        ["queued", "granted", "queued", "cancelled"]
    );
}

#[tokio::test]
async fn a_store_that_is_busy_at_a_poll_says_nothing_and_does_not_move_the_interval() {
    let h = harness();
    h.occupy("holder", 3600).await;
    // The writes: the holder's slot (1), the entry into the line (2), then one
    // for each poll, two seconds apart. The poll at 60 seconds is the 32nd.
    h.store.fail_write(32, Failure::Busy);
    let notices = Recorder::default();

    let report = h.app.run_with(run_for(100), &notices).await.unwrap();

    assert!(matches!(report, RunReport::Cancelled { .. }), "{report:?}");
    // The busy poll told nothing, so the next one, two seconds later, tells
    // that the wait has lasted 62 seconds.
    assert_eq!(
        voices(&notices),
        vec![
            Voice::Began(held_by(&["holder"], 0)),
            Voice::Still {
                position: held_by(&["holder"], 0),
                waited: secs(62)
            },
        ]
    );
}

#[tokio::test]
async fn a_change_of_holders_is_told_at_once_and_is_not_recorded() {
    let h = harness();
    let first = h.occupy("holder-a", 3600).await;
    h.clock.set_auto(false);
    let notices = Recorder::default();
    let run = h.app.run_with(run_for(3000), &notices);
    let driver = async {
        until("the first note", || notices.notes().len() == 1).await;
        // A job of a higher priority takes the slot when the first holder lets
        // it go, so the waiting job is held up by another holder.
        h.app.release(first, None).await.unwrap();
        let mut request = acquire_request(
            "holder-b",
            AcquireHolder::Heartbeat { ttl: secs(3600) },
            WaitMode::No,
        );
        request.priority = Some(Priority::new(5));
        let report = h.app.acquire(request).await.unwrap();
        assert!(
            matches!(report, AcquireReport::Granted { .. }),
            "{report:?}"
        );
        h.clock.advance(secs(2));
        until("the second note", || notices.notes().len() == 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (report, ()) = tokio::join!(run, driver);

    assert!(matches!(report.unwrap(), RunReport::Cancelled { .. }));
    assert_eq!(
        voices(&notices),
        vec![
            Voice::Began(held_by(&["holder-a"], 0)),
            Voice::NewHolders(held_by(&["holder-b"], 0)),
        ]
    );
    // One event for the wait, the beginning; the change of holders adds none.
    assert_eq!(
        waiting_events(&h, "agent"),
        vec![JobWaiting {
            kind: WaitKind::NoFreeSlot,
            ahead: 0
        }]
    );
}

#[tokio::test]
async fn a_change_of_the_kind_of_reason_is_told_at_once_and_recorded() {
    let h = harness();
    let first = h.occupy("holder", 3600).await;
    // A job of a higher priority waits in front, and nobody polls for it.
    leave_waiting(
        &h,
        RunRequest {
            owner: owner("front"),
            priority: Some(Priority::new(5)),
            ..run_request("cargo", &["test"])
        },
    )
    .await;
    h.clock.set_auto(false);
    let notices = Recorder::default();
    let run = h.app.run_with(run_for(3000), &notices);
    let driver = async {
        until("the first note", || notices.notes().len() == 1).await;
        // The slot is free, and the job in front will take it.
        h.app.release(first, None).await.unwrap();
        h.clock.advance(secs(2));
        until("the second note", || notices.notes().len() == 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (report, ()) = tokio::join!(run, driver);

    let RunReport::Cancelled { end, last } = report.unwrap() else {
        panic!("not cancelled");
    };
    assert_eq!(end, WaitEnd::Signal(Signal::Terminate));
    assert_eq!(last, LinePosition::new(1, WaitReason::BehindOthers));
    assert_eq!(
        voices(&notices),
        vec![
            Voice::Began(held_by(&["holder"], 1)),
            Voice::NewReason(LinePosition::new(1, WaitReason::BehindOthers)),
        ]
    );
    assert_eq!(
        waiting_events(&h, "agent"),
        vec![
            JobWaiting {
                kind: WaitKind::NoFreeSlot,
                ahead: 1
            },
            JobWaiting {
                kind: WaitKind::BehindOthers,
                ahead: 1
            },
        ]
    );
}

#[tokio::test]
async fn a_slot_that_waiting_cannot_give_is_unservable_for_a_run_and_it_does_not_wait() {
    let h = harness();
    let notices = Recorder::default();

    let report = h.app.run_with(of_class("gpu"), &notices).await.unwrap();

    let RunReport::Unservable(position) = report else {
        panic!("{report:?}");
    };
    assert_eq!(position, LinePosition::new(0, WaitReason::NoCapableLane));
    assert!(h.runner.spawned().is_empty());
    assert!(h.clock.sleeps().is_empty(), "it did not wait");
    assert!(notices.notes().is_empty());
    let JobState::Cancelled { reason, .. } = the_job(&h.store, "agent").state().clone() else {
        panic!("the job was not cancelled");
    };
    assert_eq!(reason, CancelReason::Unservable);
    assert_eq!(event_kinds(&h.store), ["queued", "cancelled"]);
    assert!(h.app.status().await.unwrap().waiting.is_empty());
}

#[tokio::test]
async fn a_slot_that_waiting_cannot_give_is_unservable_for_an_acquire_that_waits_or_not() {
    for wait in [
        WaitMode::No,
        WaitMode::Wait {
            timeout: Some(WaitLimit::Within(secs(600))),
        },
    ] {
        let h = harness();
        let mut request = acquire_request("late", AcquireHolder::Heartbeat { ttl: secs(60) }, wait);
        request.class = Some(ResourceClass::new("gpu").unwrap());

        let report = h.app.acquire(request).await.unwrap();

        let AcquireReport::Unservable(position) = report else {
            panic!("{wait:?} gave {report:?}");
        };
        assert_eq!(position, LinePosition::new(0, WaitReason::NoCapableLane));
        assert!(h.clock.sleeps().is_empty(), "{wait:?} did not wait");
        let JobState::Cancelled { reason, .. } = the_job(&h.store, "late").state().clone() else {
            panic!("the job was not cancelled");
        };
        assert_eq!(reason, CancelReason::Unservable, "{wait:?}");
    }
}

#[tokio::test]
async fn a_wait_for_a_hold_that_gives_way_to_a_class_no_lane_runs_ends_as_unservable() {
    let h = harness();
    // The workspace is held for a cleaning, so the first placement says the
    // hold, which may end; the class has no lane, which shows once it ends.
    let holder = ProcessIdentity::new(777, EARLIER);
    h.processes.set_present(777, EARLIER);
    let now = h.clock.now();
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let HoldDecision::Held(hold) = queue.hold_for_cleaning(
        WorkspaceGroup::alone(WorkspaceKey::new("/work/main").unwrap()),
        owner("lanectl-clean"),
        holder,
        now,
        now.saturating_add(secs(10)),
    ) else {
        panic!("not held");
    };
    h.store.plant_cleaning(hold);
    let notices = Recorder::default();

    let report = h
        .app
        .run_with(
            RunRequest {
                wait_timeout: Some(WaitLimit::Within(secs(600))),
                ..of_class("gpu")
            },
            &notices,
        )
        .await
        .unwrap();

    let RunReport::Unservable(position) = report else {
        panic!("{report:?}");
    };
    assert_eq!(position, LinePosition::new(0, WaitReason::NoCapableLane));
    assert!(h.runner.spawned().is_empty());
    let JobState::Cancelled { reason, .. } = the_job(&h.store, "agent").state().clone() else {
        panic!("the job was not cancelled");
    };
    assert_eq!(reason, CancelReason::Unservable);
    assert_eq!(
        voices(&notices),
        vec![Voice::Began(LinePosition::new(
            0,
            WaitReason::WorkspaceBeingCleaned
        ))]
    );
}

#[tokio::test]
async fn a_busy_acquire_is_only_a_slot_that_is_not_free_now() {
    let h = harness();
    h.occupy("holder", 3600).await;
    let request = acquire_request(
        "late",
        AcquireHolder::Heartbeat { ttl: secs(60) },
        WaitMode::No,
    );

    let report = h.app.acquire(request).await.unwrap();

    let AcquireReport::Busy { reason, .. } = report else {
        panic!("{report:?}");
    };
    assert_eq!(
        reason.outlook(),
        lanectl_core::domain::queue::WaitOutlook::MayEnd
    );
}

#[tokio::test]
async fn a_run_and_an_acquire_without_notices_are_the_calls_with_a_silent_one() {
    let h = harness();
    h.occupy("holder", 3600).await;
    let report = h.app.run(run_for(5)).await.unwrap();
    assert!(matches!(report, RunReport::Cancelled { .. }), "{report:?}");
    let notices = Recorder::default();
    let h = harness();
    h.occupy("holder", 3600).await;
    h.app.run_with(run_for(5), &notices).await.unwrap();
    assert_eq!(voices(&notices).len(), 1, "only the beginning in 5 seconds");
}

#[tokio::test]
async fn a_slot_that_comes_after_a_wait_is_said_with_how_long_it_took_and_is_not_recorded() {
    let h = harness();
    // The holder's lease is overdue after 5 seconds, so the slot comes free.
    h.occupy("holder", 5).await;
    h.runner
        .script_child(common::ChildScript::exits(4242, secs(0), 0));
    h.processes.set_present(4242, EARLIER);
    let notices = Recorder::default();

    let report = h.app.run_with(run_for(60), &notices).await.unwrap();

    assert!(matches!(report, RunReport::Ran(_)), "{report:?}");
    let voices = voices(&notices);
    assert_eq!(voices.len(), 2, "{voices:?}");
    assert!(matches!(voices[0], Voice::Began(_)), "{voices:?}");
    assert!(
        matches!(voices[1], Voice::Granted { waited } if waited >= secs(5)),
        "{voices:?}"
    );
    assert_eq!(waiting_events(&h, "agent").len(), 1, "only the beginning");
}

#[tokio::test]
async fn an_acquire_that_waits_says_the_slot_came_and_a_slot_free_at_once_says_nothing() {
    let h = harness();
    h.occupy("holder", 5).await;
    let notices = Recorder::default();
    let request = acquire_request(
        "late",
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::Wait {
            timeout: Some(WaitLimit::Within(secs(60))),
        },
    );

    let report = h.app.acquire_with(request, &notices).await.unwrap();

    assert!(
        matches!(report, AcquireReport::Granted { .. }),
        "{report:?}"
    );
    assert!(matches!(
        voices(&notices).last(),
        Some(Voice::Granted { .. })
    ));

    let h = harness();
    let notices = Recorder::default();
    let request = acquire_request(
        "first",
        AcquireHolder::Heartbeat { ttl: secs(600) },
        WaitMode::Wait {
            timeout: Some(WaitLimit::Within(secs(60))),
        },
    );
    h.app.acquire_with(request, &notices).await.unwrap();
    assert!(notices.notes().is_empty(), "{:?}", notices.notes());
}
