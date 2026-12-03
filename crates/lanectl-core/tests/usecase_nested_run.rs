//! `run` called from inside the slot of another: it takes no slot and makes no
//! job when the nearest holder above it holds a lease of its class, and takes
//! its place in the line when the class differs, when a cleaning is nearer,
//! when no holder is above it, and, saying so, when it could not be told.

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

use common::listing::{identity, mine};
use common::{
    ChildScript, EARLIER, Harness, Recorder, StartFailure, acquire_request, event_kinds, owner,
    run_request, secs, settings, signaled,
};
use lanectl_core::app::ports::WaitNote;
use lanectl_core::app::settings::PartialLane;
use lanectl_core::app::{AcquireHolder, AcquireReport, RunReport, RunRequest, WaitEnd, WaitMode};
use lanectl_core::domain::guard::NestingUnknown;
use lanectl_core::domain::ids::{LaneName, LeaseId, OwnerName, ResourceClass, WorkspaceKey};
use lanectl_core::domain::job::{ChildExit, Signal, SpawnFailure};
use lanectl_core::domain::queue::{
    HoldDecision, LinePosition, Queue, Voice, WaitLimit, WaitReason,
};

/// The process that holds the outer lease.
const OUTER: u32 = 50;
/// A process between the holder and the `run`.
const MIDDLE: u32 = 60;
/// The `run` itself: the process the harness runs as.
const SELF: u32 = 100;
const CHILD: u32 = 4242;

/// Capacity 1 for the classes `build` and `test`.
fn two_classes() -> Harness {
    Harness::with_settings(settings(|args| {
        args.lanes.insert(
            LaneName::new("local").unwrap(),
            PartialLane {
                kind: None,
                capacities: [
                    (ResourceClass::new("build").unwrap(), 1),
                    (ResourceClass::new("test").unwrap(), 1),
                ]
                .into(),
                bursts: [].into(),
            },
        );
    }))
}

/// A lease of `class` held by the process `OUTER`, and the listing of the
/// chain below it: `OUTER`, a shell, and the `run`.
async fn held_above(h: &Harness, class: &str) -> LeaseId {
    h.processes.set_present(OUTER, EARLIER);
    let mut request = acquire_request("outer", AcquireHolder::Process { pid: OUTER }, WaitMode::No);
    request.class = Some(ResourceClass::new(class).unwrap());
    let AcquireReport::Granted { lease } = h.app.acquire(request).await.unwrap() else {
        panic!("the outer slot was not free");
    };
    h.processes.set_listing(vec![
        mine(OUTER, Some(1), "agent", &[]),
        mine(MIDDLE, Some(OUTER), "zsh", &[]),
        mine(SELF, Some(MIDDLE), "lanectl", &["run"]),
    ]);
    lease
}

fn child_exits(h: &Harness, code: i32) {
    h.processes.set_present(CHILD, EARLIER);
    // Nothing sleeps while a nested child runs, so the fake clock would never
    // end a child that runs for a time.
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(0), code));
}

fn short_wait() -> RunRequest {
    RunRequest {
        wait_timeout: Some(WaitLimit::Within(secs(5))),
        ..run_request("cargo", &["build"])
    }
}

#[tokio::test]
async fn a_run_below_a_lease_of_its_class_takes_no_slot_and_makes_no_job() {
    let h = two_classes();
    let lease = held_above(&h, "build").await;
    child_exits(&h, 7);
    let notices = Recorder::default();

    let report = h
        .app
        .run_with(run_request("cargo", &["build"]), &notices)
        .await
        .unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(7))),
        "the child's own end: {report:?}"
    );
    assert_eq!(h.runner.spawned().len(), 1);
    assert_eq!(
        notices.notes(),
        vec![WaitNote::Nested {
            lease,
            holder: owner("outer")
        }]
    );
    // Only the outer job and lease: nothing was queued, granted or recorded.
    assert_eq!(h.store.jobs().len(), 1);
    assert_eq!(h.store.leases().len(), 1);
    assert_eq!(event_kinds(&h.store), ["queued", "granted"]);
}

#[tokio::test]
async fn a_nested_command_that_cannot_start_says_so_and_records_nothing() {
    let h = two_classes();
    held_above(&h, "build").await;
    h.runner.script_failure(StartFailure::NotFound);

    let report = h
        .app
        .run(run_request("no-such-program", &[]))
        .await
        .unwrap();

    assert!(
        matches!(
            report,
            RunReport::NotStarted {
                failure: SpawnFailure::NotFound,
                ..
            }
        ),
        "{report:?}"
    );
    assert_eq!(event_kinds(&h.store), ["queued", "granted"]);
}

#[tokio::test]
async fn a_signal_reaches_a_nested_child_as_it_reaches_any_child() {
    let h = two_classes();
    held_above(&h, "build").await;
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0).dies_on_signal(signaled(15)));
    h.signals.push(Signal::Terminate);

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    let child = &h.runner.children()[0];
    assert_eq!(child.signals().len(), 1);
    assert!(child.killed_at().is_none());
    assert!(
        matches!(report, RunReport::Ran(ChildExit::Signaled(s)) if s.get() == 15),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_run_below_a_lease_of_another_class_takes_a_place_in_the_line_of_its_own() {
    let h = two_classes();
    held_above(&h, "test").await;
    child_exits(&h, 0);
    let notices = Recorder::default();

    let report = h
        .app
        .run_with(run_request("cargo", &["build"]), &notices)
        .await
        .unwrap();

    assert!(matches!(report, RunReport::Ran(ChildExit::Exited(0))));
    assert!(notices.notes().is_empty(), "{:?}", notices.notes());
    assert_eq!(h.store.jobs().len(), 2);
    assert_eq!(h.store.leases().len(), 2);
    assert_eq!(
        event_kinds(&h.store),
        ["queued", "granted", "queued", "granted", "finished"]
    );
}

#[tokio::test]
async fn a_lease_of_another_class_in_between_is_passed_over_for_the_one_of_its_class_above() {
    let h = two_classes();
    // build (OUTER) > test (MIDDLE) > this run, which wants build.
    let outer = held_above(&h, "build").await;
    h.processes.set_present(MIDDLE, EARLIER);
    let mut request = acquire_request(
        "middle",
        AcquireHolder::Process { pid: MIDDLE },
        WaitMode::No,
    );
    request.class = Some(ResourceClass::new("test").unwrap());
    let report = h.app.acquire(request).await.unwrap();
    assert!(
        matches!(report, AcquireReport::Granted { .. }),
        "{report:?}"
    );
    child_exits(&h, 0);
    let notices = Recorder::default();

    let report = h
        .app
        .run_with(run_request("cargo", &["build"]), &notices)
        .await
        .unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    assert_eq!(
        notices.notes(),
        vec![WaitNote::Nested {
            lease: outer,
            holder: owner("outer")
        }]
    );
    assert_eq!(h.store.leases().len(), 2, "no lease of its own");
}

#[tokio::test]
async fn a_run_below_no_holder_takes_a_place_in_the_line() {
    let h = two_classes();
    h.processes
        .set_listing(vec![mine(SELF, Some(1), "lanectl", &["run"])]);
    child_exits(&h, 0);

    let report = h.app.run(run_request("cargo", &["build"])).await.unwrap();

    assert!(matches!(report, RunReport::Ran(ChildExit::Exited(0))));
    assert_eq!(h.store.leases().len(), 1);
}

#[tokio::test]
async fn a_cleaning_that_is_nearer_than_the_lease_leaves_the_run_outside() {
    let h = two_classes();
    held_above(&h, "build").await;
    // The shell between the holder and the run is the holder of a cleaning.
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let group = lanectl_core::domain::cleanup::WorkspaceGroup::alone(
        WorkspaceKey::new("/work/cleaned").unwrap(),
    );
    let hold = queue.hold_for_cleaning(
        group,
        OwnerName::new("lanectl-clean").unwrap(),
        identity(MIDDLE),
        common::START,
        common::START.saturating_add(secs(100_000)),
    );
    let HoldDecision::Held(cleaning) = hold else {
        panic!("not held");
    };
    h.processes.set_present(MIDDLE, EARLIER);
    h.store.plant_cleaning(cleaning);
    let notices = Recorder::default();

    let report = h.app.run_with(short_wait(), &notices).await.unwrap();

    // It is not inside the slot of the lease, so it waits for a slot of its
    // own, and the only one is held.
    let RunReport::Cancelled { end, last } = report else {
        panic!("{report:?}");
    };
    assert_eq!(end, WaitEnd::Timeout);
    assert_eq!(
        last,
        LinePosition::new(
            0,
            WaitReason::NoFreeSlot {
                holders: vec![owner("outer")]
            }
        )
    );
    assert!(h.runner.spawned().is_empty());
    assert!(matches!(
        notices.notes().first(),
        Some(WaitNote::Voice(Voice::Began(_)))
    ));
}

#[tokio::test]
async fn what_could_not_be_read_is_said_and_the_run_waits_for_a_slot_of_its_own() {
    for why in [
        NestingUnknown::ListUnreadable,
        NestingUnknown::SelfUnreadable,
        NestingUnknown::SelfNotListed,
    ] {
        let h = two_classes();
        held_above(&h, "build").await;
        match why {
            NestingUnknown::ListUnreadable => h.processes.fail_listing(),
            NestingUnknown::SelfUnreadable => h.processes.clear_current(),
            NestingUnknown::SelfNotListed => {
                h.processes
                    .set_listing(vec![mine(OUTER, Some(1), "agent", &[])])
            }
        }
        let notices = Recorder::default();

        let report = h.app.run_with(short_wait(), &notices).await.unwrap();

        assert!(
            matches!(
                report,
                RunReport::Cancelled {
                    end: WaitEnd::Timeout,
                    ..
                }
            ),
            "{why:?}: {report:?}"
        );
        let notes = notices.notes();
        assert_eq!(notes[0], WaitNote::NestingUnknown(why), "{why:?}");
        assert!(
            matches!(notes[1], WaitNote::Voice(Voice::Began(_))),
            "{why:?}: {notes:?}"
        );
        assert!(h.runner.spawned().is_empty(), "{why:?}");
    }
}
