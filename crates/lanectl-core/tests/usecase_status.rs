//! `status`: what it shows, that it writes nothing, and that what it promises a
//! waiting job is what the job's own next poll takes.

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

use std::collections::BTreeMap;

use common::{
    ChildScript, EARLIER, Harness, acquire_request, active, ended, leave_waiting, owner,
    run_request, secs, settings, the_lease,
};
use lanectl_core::app::settings::{PartialLane, PartialSettings};
use lanectl_core::app::{AcquireHolder, AcquireReport, RunReport, WaitMode};
use lanectl_core::domain::ids::{LaneName, LeaseId, ResourceClass};
use lanectl_core::domain::lane::LaneKind;
use lanectl_core::domain::lease::{Lease, LeaseExpiry};
use lanectl_core::domain::queue::{Placement, WaitReason};

fn lane(name: &str) -> LaneName {
    LaneName::new(name).unwrap()
}

fn two_more_lanes() -> lanectl_core::app::SourcedSettings {
    settings(|args: &mut PartialSettings| {
        for name in ["alpha", "beta"] {
            args.lanes.insert(
                lane(name),
                PartialLane {
                    kind: Some(LaneKind::Local),
                    capacities: BTreeMap::from([(ResourceClass::new("build").unwrap(), 1)]),
                    bursts: BTreeMap::new(),
                },
            );
        }
    })
}

async fn hold(h: &Harness, name: &str, pid: u32) -> LeaseId {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}

#[tokio::test]
async fn it_shows_each_lane_with_its_leases_and_the_line_with_its_reasons() {
    let h = Harness::new();
    h.occupy("holder", 3600).await;
    leave_waiting(&h, run_request("cargo", &["build"])).await;
    let before = h.store.snapshot();
    let writes = h.store.writes();

    let status = h.status().await.unwrap();

    assert_eq!(status.lanes.len(), 1);
    assert_eq!(status.lanes[0].name, lane("local"));
    assert_eq!(status.lanes[0].leases.len(), 1);
    assert_eq!(status.lanes[0].leases[0].holder().name().as_str(), "holder");
    assert!(status.expiring.is_empty());
    assert_eq!(status.waiting.len(), 1);
    assert_eq!(status.waiting[0].job.owner().name().as_str(), "agent");
    assert_eq!(
        status.waiting[0].placement,
        Placement::Waiting {
            ahead: 0,
            reason: WaitReason::NoFreeSlot {
                holders: vec![owner("holder")]
            }
        }
    );
    assert_eq!(h.store.snapshot(), before, "status changed the store");
    assert_eq!(h.store.writes(), writes, "status wrote");
}

#[tokio::test]
async fn a_lease_about_to_be_reclaimed_is_shown_with_its_reason_and_the_slot_it_frees() {
    let h = Harness::new();
    h.processes.set_present(300, EARLIER);
    let dead = hold(&h, "dead", 300).await;
    leave_waiting(&h, run_request("cargo", &["build"])).await;
    h.processes.set_absent(300);
    let before = h.store.snapshot();

    let status = h.status().await.unwrap();

    assert_eq!(status.expiring.len(), 1);
    assert_eq!(status.expiring[0].lease.id(), dead);
    assert_eq!(status.expiring[0].reason, LeaseExpiry::OwnerGone);
    assert!(status.lanes[0].leases.is_empty());
    assert_eq!(
        status.waiting[0].placement,
        Placement::Open {
            lane: lane("local")
        }
    );
    active(&h.store.lease(dead).unwrap());
    assert_eq!(h.store.snapshot(), before, "status changed the store");
}

#[tokio::test]
async fn the_lane_status_promises_a_waiting_job_is_the_lane_its_next_poll_takes() {
    let h = Harness::with_settings(two_more_lanes());
    // The lanes in name order are alpha, beta and local; one lease on each.
    hold(&h, "alive-a", 300).await;
    let dead = hold(&h, "dead-b", 301).await;
    hold(&h, "alive-c", 302).await;
    assert_eq!(
        match h.store.lease(dead).unwrap() {
            Lease::Active(lease) => lease.lane().clone(),
            Lease::Ended(_) => panic!("ended"),
        },
        lane("beta")
    );
    h.processes.set_present(4242, EARLIER);
    h.runner.script_child(ChildScript::exits(4242, secs(0), 0));
    h.clock.set_auto(false);
    let run = h.app.run(run_request("cargo", &["build"]));
    let driver = async {
        h.clock.until_sleeping().await;
        h.processes.set_absent(301);
        let status = h.status().await.unwrap();
        // Let the waiting run poll.
        h.clock.set_auto(true);
        status
    };

    let (report, status) = tokio::join!(run, driver);

    let promised = match &status.waiting[0].placement {
        Placement::Open { lane } => lane.clone(),
        other => panic!("not open: {other:?}"),
    };
    assert!(matches!(report.unwrap(), RunReport::Ran(_)));
    let taken = ended(&the_lease(&h.store, "agent")).lane().clone();
    assert_eq!(promised, lane("beta"));
    assert_eq!(taken, promised);
}
