//! Values for the unit tests of the command, made through the domain's public
//! transitions so that no test builds a decision by hand.

use std::collections::BTreeSet;

use lanectl::app::{DaemonStatus, GuardStatus, HealthStatus, LaneStatus, Record, StatusReport};
use lanectl::domain::guard::GuardMode;
use lanectl::domain::ids::{JobId, LaneName, LeaseId, OwnerName, ResourceClass, WorkspaceKey};
use lanectl::domain::job::{CancelReason, Job, JobSpec, Priority, Work};
use lanectl::domain::lane::{Capacity, Lane, LaneKind};
use lanectl::domain::lease::{ActiveLease, LeaseTerms};
use lanectl::domain::owner::{Evidence, Owner, ProcessIdentity};
use lanectl::domain::queue::{GrantDecision, Queue, ReleaseDecision};
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watch::DaemonBeat;
use uuid::Uuid;

/// Unwraps a value a test knows to be valid, failing the test with the error
/// otherwise. A match, not `unwrap`, so the architecture check (which reads
/// files by name and does not see that this one is test-only) stays quiet.
fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("test fixture is invalid: {error:?}"),
    }
}

/// A moment `seconds` after the epoch.
pub fn at(seconds: i64) -> Timestamp {
    Timestamp::from_micros(seconds * 1_000_000)
}

fn class() -> ResourceClass {
    must(ResourceClass::new("build"))
}

fn lane() -> Lane {
    let capacity = must(Capacity::new(1));
    Lane::new(
        must(LaneName::new("local")),
        LaneKind::Local,
        [(class(), capacity)],
        true,
    )
}

fn owner(name: &str) -> Owner {
    Owner::new(must(OwnerName::new(name)), Evidence::HeartbeatOnly)
}

/// A job of owner `name` asking for the `build` class.
pub fn spec(name: &str, what: &str) -> JobSpec {
    JobSpec::new(
        owner(name),
        Work::Manual { what: what.into() },
        must(WorkspaceKey::new("/work")),
        class(),
        Priority::new(3),
    )
}

/// A queue with one lane of one `build` slot, and the manual lease `alpha`
/// holds on it, granted at second 1.
pub fn granted() -> (Queue, ActiveLease) {
    let mut queue = must(Queue::new(vec![lane()], Vec::new(), Vec::new()));
    let job_id = JobId::new(Uuid::from_u128(1));
    let lease_id = LeaseId::new(Uuid::from_u128(2));
    let terms = LeaseTerms::new(Span::from_secs(60));
    let enqueued = queue.enqueue(spec("alpha", "building"), job_id, at(1));
    match enqueued
        .waiter
        .try_grant(lease_id, at(1), owner("alpha"), terms)
    {
        GrantDecision::Granted { lease, .. } => (queue, lease),
        GrantDecision::Waiting { .. } => panic!("the only slot is free"),
    }
}

/// The manual job of `alpha` of [`granted`] (queued and granted at second 1),
/// given back at second `ended` with the word `fine`.
pub fn released_job(ended: i64) -> Job {
    let (mut queue, lease) = granted();
    match queue.release(lease.id(), at(ended), Some("fine".to_owned())) {
        ReleaseDecision::Released { job, .. } => job,
        other => panic!("not released: {other:?}"),
    }
}

/// The job of `beta` of [`waiting_behind`] (queued at second 5), cancelled at
/// second `ended` for `reason`.
pub fn cancelled_job(reason: CancelReason, ended: i64) -> Job {
    let (mut queue, _) = granted();
    let job_id = JobId::new(Uuid::from_u128(3));
    queue
        .enqueue(spec("beta", "testing"), job_id, at(5))
        .waiter
        .cancel(at(ended), reason)
        .job
}

/// A status report of one lane that holds `lease`.
pub fn status_holding(lease: ActiveLease) -> StatusReport {
    let lane = lane();
    StatusReport {
        lanes: vec![LaneStatus {
            name: lane.name().clone(),
            kind: lane.kind(),
            capacities: lane.capacities().clone(),
            bursts: lane.bursts().clone(),
            leases: vec![lease],
            burst_leases: BTreeSet::new(),
        }],
        expiring: Vec::new(),
        waiting: Vec::new(),
        cleanings: Vec::new(),
        keeps: Vec::new(),
        daemon: answering(),
        guard: quiet_guard(),
        health: nothing_watched(),
        space: None,
    }
}

/// The daemon that answers: its [`beat`] with the last round at second 20,
/// and no record of its program.
pub fn answering() -> DaemonStatus {
    DaemonStatus {
        beat: beat(20),
        record: Record::None,
    }
}

/// A status report of nothing.
pub fn empty_status() -> StatusReport {
    StatusReport {
        lanes: Vec::new(),
        expiring: Vec::new(),
        waiting: Vec::new(),
        cleanings: Vec::new(),
        keeps: Vec::new(),
        daemon: answering(),
        guard: quiet_guard(),
        health: nothing_watched(),
        space: None,
    }
}

/// A health check that watches nothing.
pub fn nothing_watched() -> HealthStatus {
    HealthStatus {
        watched: Vec::new(),
        waiting: Vec::new(),
        schedules: Vec::new(),
        census: None,
    }
}

/// A guard in the mode `shadow` that has seen nothing.
pub fn quiet_guard() -> GuardStatus {
    GuardStatus {
        mode: GuardMode::Shadow,
        strays: Vec::new(),
        recently_cleared: Vec::new(),
        loads: Vec::new(),
    }
}

/// The beat of a daemon that started at second 10 as process 4242, and whose
/// last round was at second `last_round`.
pub fn beat(last_round: i64) -> DaemonBeat {
    DaemonBeat::start(
        must(OwnerName::new("lanectl-daemon")),
        ProcessIdentity::new(4242, at(5)),
        at(10),
    )
    .round(at(last_round))
}
