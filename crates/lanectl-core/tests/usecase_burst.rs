//! A slot above a lane's capacity: `acquire` takes one only while the health
//! check last found the memory pressure normal, readable and read recently, and
//! only one each `burst_settle`. The amount of memory and swap does not decide
//! it.
//!
//! The records of the health check are planted in the store, as a daemon would
//! have left them; the clock is moved by the test.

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

use std::collections::{BTreeMap, BTreeSet};

use common::{EARLIER, Harness, START, acquire_request, secs, settings, settings_with_burst};
use lanectl_core::app::settings::{
    PartialLane, PartialMemory, PartialPressure, PartialStage, PartialSwap,
};
use lanectl_core::app::{AcquireHolder, AcquireReport, WaitMode};
use lanectl_core::domain::event::Event;
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::health::{
    Bytes, GaugeId, GaugeRecord, GaugeState, LadderState, Level, Subject,
};
use lanectl_core::domain::ids::{LaneName, LeaseId, ResourceClass};
use lanectl_core::domain::lane::{Capacity, Slot};
use lanectl_core::domain::queue::WaitReason;
use lanectl_core::domain::time::{Span, Timestamp};

const GIB: u64 = 1024 * 1024 * 1024;
const TICK: Span = Span::from_secs(60);

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

fn build() -> ResourceClass {
    ResourceClass::new("build").unwrap()
}

/// A process whose `local` lane has a capacity of 1 and a burst of 3 for
/// `build`, with a memory pressure rule (the one the burst reads) and a memory
/// and a swap rule (which it does not look at), a health interval of 60 s and
/// the guard off.
fn watched() -> Harness {
    Harness::with_settings(settings(|args| {
        args.lanes.insert(
            LaneName::new("local").unwrap(),
            PartialLane {
                kind: None,
                capacities: [(build(), 1)].into(),
                bursts: [(build(), 3)].into(),
            },
        );
        args.health.pressure = Some(PartialPressure {
            hold: Some(secs(60)),
            on_alert: Some(vec![]),
            critical: Some(PartialStage {
                hold: None,
                on_alert: Some(vec![]),
            }),
        });
        args.health.memory = Some(PartialMemory {
            below: Some(gib(2).into()),
            recover_above: Some(gib(3).into()),
            hold: Some(secs(60)),
            on_alert: Some(vec![]),
            critical: None,
        });
        args.health.swap = Some(PartialSwap {
            above: Some(gib(8)),
            recover_below: Some(gib(6)),
            hold: Some(secs(60)),
            on_alert: Some(vec![]),
            critical: None,
        });
        args.timing.daemon_tick = Some(TICK);
        args.guard.mode = Some(GuardMode::Off);
    }))
}

/// A record of `subject` that is normal and readable, last read at `read_at`.
fn normal(subject: Subject, read_at: Timestamp) -> GaugeRecord {
    GaugeRecord {
        read_at: Some(read_at),
        ..GaugeRecord::new(subject)
    }
}

/// A record of `subject` alerting at `level`, last read at `read_at`.
fn alerting_at(subject: Subject, level: Level, read_at: Timestamp) -> GaugeRecord {
    GaugeRecord {
        ladder: LadderState::normal().with(
            level,
            GaugeState::Alerting {
                since: read_at,
                notified_at: read_at,
            },
        ),
        ..normal(subject, read_at)
    }
}

/// A record of `subject` alerting at its first level, last read at `read_at`.
fn alerting(subject: Subject, read_at: Timestamp) -> GaugeRecord {
    alerting_at(subject, Level::Warning, read_at)
}

/// An `acquire` of `name` held by heartbeats, that does not wait.
async fn acquire(h: &Harness, name: &str) -> AcquireReport {
    h.app
        .acquire(acquire_request(
            name,
            AcquireHolder::Heartbeat { ttl: secs(3600) },
            WaitMode::No,
        ))
        .await
        .unwrap()
}

fn granted(report: AcquireReport) -> LeaseId {
    match report {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}

fn busy(report: AcquireReport) -> WaitReason {
    match report {
        AcquireReport::Busy { ahead: 0, reason } => reason,
        other => panic!("not busy at the head of the line: {other:?}"),
    }
}

/// The slots of the grants that were recorded, in order.
fn granted_slots(h: &Harness) -> Vec<Slot> {
    h.store
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::LeaseGranted { slot, .. } => Some(slot),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_second_job_is_granted_above_the_capacity_while_the_pressure_is_normal() {
    let h = watched();
    h.store.plant_gauge_state(normal(Subject::Pressure, START));

    granted(acquire(&h, "first").await);
    granted(acquire(&h, "second").await);

    assert_eq!(granted_slots(&h), [Slot::Capacity, Slot::Burst]);
    let status = h.status().await.unwrap();
    assert_eq!(
        status.lanes[0].bursts,
        BTreeMap::from([(build(), Capacity::new(3).unwrap())])
    );
}

#[tokio::test]
async fn status_names_the_lease_granted_above_the_capacity_and_not_the_one_within_it() {
    let h = watched();
    h.store.plant_gauge_state(normal(Subject::Pressure, START));
    let within = granted(acquire(&h, "first").await);

    let before = h.status().await.unwrap();
    assert_eq!(before.lanes[0].leases.len(), 1);
    assert!(before.lanes[0].burst_leases.is_empty());

    let above = granted(acquire(&h, "second").await);
    let status = h.status().await.unwrap();
    let held: Vec<LeaseId> = status.lanes[0]
        .leases
        .iter()
        .map(|lease| lease.id())
        .collect();
    assert_eq!(held.len(), 2);
    assert!(held.contains(&within) && held.contains(&above));
    assert_eq!(status.lanes[0].burst_leases, BTreeSet::from([above]));
}

#[tokio::test]
async fn a_second_slot_above_the_capacity_waits_for_burst_settle() {
    let h = watched();
    h.store.plant_gauge_state(normal(Subject::Pressure, START));
    granted(acquire(&h, "first").await);
    granted(acquire(&h, "second").await);

    // The burst ceiling (3) has room and the pressure is normal, but the last
    // burst was just now: the job waits for `burst_settle`, and says when it
    // ends, not that the pressure is unknown.
    assert_eq!(
        busy(acquire(&h, "third").await),
        WaitReason::BurstSettling {
            until: START.saturating_add(secs(60))
        }
    );

    // `burst_settle` is 60 s by default; the reading is still recent.
    h.clock.advance(secs(60));
    granted(acquire(&h, "fourth").await);
    assert_eq!(
        granted_slots(&h),
        [Slot::Capacity, Slot::Burst, Slot::Burst]
    );
}

#[tokio::test]
async fn a_job_waits_at_the_capacity_when_the_pressure_is_elevated() {
    let h = watched();
    h.store
        .plant_gauge_state(alerting(Subject::Pressure, START));
    granted(acquire(&h, "first").await);

    assert_eq!(
        busy(acquire(&h, "second").await),
        WaitReason::ResourcesShort
    );
    assert_eq!(granted_slots(&h), [Slot::Capacity]);
}

#[tokio::test]
async fn a_job_waits_at_the_capacity_when_the_pressure_is_critical() {
    let h = watched();
    h.store
        .plant_gauge_state(alerting_at(Subject::Pressure, Level::Critical, START));
    granted(acquire(&h, "first").await);

    assert_eq!(
        busy(acquire(&h, "second").await),
        WaitReason::ResourcesShort
    );
    assert_eq!(granted_slots(&h), [Slot::Capacity]);
}

#[tokio::test]
async fn a_job_waits_at_the_capacity_when_the_reading_is_stale() {
    let h = watched();
    // Read long before three health intervals ago: a daemon that stopped.
    h.store
        .plant_gauge_state(normal(Subject::Pressure, EARLIER));
    granted(acquire(&h, "first").await);

    assert_eq!(
        busy(acquire(&h, "second").await),
        WaitReason::ResourcesUnknown
    );
    assert_eq!(granted_slots(&h), [Slot::Capacity]);
}

#[tokio::test]
async fn a_job_waits_at_the_capacity_when_the_pressure_was_never_read() {
    // The settings watch the pressure, as a burst needs, but no daemon has
    // read it: memory and swap that are normal do not stand in for it.
    let h = Harness::with_settings(settings_with_burst(1, 3));
    h.store.plant_gauge_state(normal(Subject::Memory, START));
    h.store.plant_gauge_state(normal(Subject::Swap, START));
    granted(acquire(&h, "first").await);

    assert_eq!(
        busy(acquire(&h, "second").await),
        WaitReason::ResourcesUnknown
    );
    assert_eq!(granted_slots(&h), [Slot::Capacity]);
}

#[tokio::test]
async fn memory_and_swap_that_alert_do_not_close_the_gate_while_the_pressure_is_normal() {
    let h = watched();
    h.store.plant_gauge_state(normal(Subject::Pressure, START));
    h.store.plant_gauge_state(alerting(Subject::Memory, START));
    h.store.plant_gauge_state(alerting(Subject::Swap, START));

    granted(acquire(&h, "first").await);
    granted(acquire(&h, "second").await);

    assert_eq!(granted_slots(&h), [Slot::Capacity, Slot::Burst]);
}

#[tokio::test]
async fn settings_with_a_burst_and_no_pressure_table_watch_the_pressure_and_open_the_gate() {
    // A settings file written before `[health.pressure]` existed: a burst and
    // no table. The pressure is watched anyway, so a normal reading opens the
    // gate.
    let sourced = settings_with_burst(1, 3);
    let watches = sourced.settings().health().watches();
    let h = Harness::with_settings(sourced);
    assert_eq!(
        watches.iter().map(|rule| rule.id()).collect::<Vec<_>>(),
        [GaugeId::Pressure]
    );
    h.store.plant_gauge_state(normal(Subject::Pressure, START));

    granted(acquire(&h, "first").await);
    granted(acquire(&h, "second").await);

    assert_eq!(granted_slots(&h), [Slot::Capacity, Slot::Burst]);
}
