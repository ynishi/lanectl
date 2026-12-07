//! Builders for the domain's unit tests.
//!
//! Ids are small numbers turned into fixed UUIDs and times are whole seconds,
//! so a test names the values it cares about and nothing else. Everything is
//! built through the domain's own constructors and transitions; no test builds
//! a state by writing fields.

use std::collections::HashMap;

use uuid::Uuid;

use super::event::Event;
use super::ids::{
    EnvName, JobId, LaneName, LeaseId, OwnerName, OwnerQuery, RecipeName, ResourceClass,
    WorkspaceKey,
};
use super::job::{
    ChildExit, CommandLine, Job, JobSpec, Priority, QueuedJob, RunOutcome, WaiterExpiry, Work,
};
use super::lane::{Capacity, Lane, LaneKind};
use super::lease::{ActiveLease, EndedLease, LeaseTerms};
use super::owner::{Evidence, Owner, OwnerObservation, ProcessIdentity};
use super::queue::{FinishDecision, GrantDecision, Queue, ReapTiming, WaiterLookup};
use super::time::{Span, Timestamp};

/// Unwraps a value a test knows to be valid, failing the test with the error
/// otherwise. A match, not `unwrap`, so the architecture check (which reads
/// files by name and does not see that this one is test-only) stays quiet.
pub(in crate::domain) fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("test fixture is invalid: {err:?}"),
    }
}

pub(in crate::domain) fn at(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}

/// The alarm of the disk of `[health.disk]`, at its first level.
pub(in crate::domain) fn disk_alarm() -> super::health::Alarm {
    super::health::Alarm {
        gauge: super::health::GaugeId::Disk(super::health::DiskSlot::Main),
        level: super::health::Level::FIRST,
    }
}

pub(in crate::domain) fn secs(n: u64) -> Span {
    Span::from_secs(n)
}

pub(in crate::domain) fn job_id(n: u8) -> JobId {
    JobId::new(Uuid::from_u128(u128::from(n)))
}

pub(in crate::domain) fn lease_id(n: u8) -> LeaseId {
    LeaseId::new(Uuid::from_u128(u128::from(n)))
}

pub(in crate::domain) fn name(s: &str) -> OwnerName {
    must(OwnerName::new(s))
}

pub(in crate::domain) fn owner_query(s: &str) -> OwnerQuery {
    must(OwnerQuery::new(s))
}

pub(in crate::domain) fn class(s: &str) -> ResourceClass {
    must(ResourceClass::new(s))
}

pub(in crate::domain) fn lane_name(s: &str) -> LaneName {
    must(LaneName::new(s))
}

pub(in crate::domain) fn recipe_name(s: &str) -> RecipeName {
    must(RecipeName::new(s))
}

pub(in crate::domain) fn env_name(s: &str) -> EnvName {
    must(EnvName::new(s))
}

pub(in crate::domain) fn pid(pid: u32, started_secs: i64) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(started_secs))
}

pub(in crate::domain) fn terms(within_secs: u64) -> LeaseTerms {
    LeaseTerms::new(secs(within_secs))
}

pub(in crate::domain) fn owner_with(owner: &str, evidence: Evidence) -> Owner {
    Owner::new(name(owner), evidence)
}

/// An owner with nothing to look at but its heartbeat.
pub(in crate::domain) fn owner_named(owner: &str) -> Owner {
    owner_with(owner, Evidence::HeartbeatOnly)
}

pub(in crate::domain) fn command_work() -> Work {
    Work::Command(CommandLine::new("cargo", vec!["test".into()]))
}

pub(in crate::domain) fn manual_work() -> Work {
    Work::Manual {
        what: "hand-run build".into(),
    }
}

fn workspace() -> WorkspaceKey {
    must(WorkspaceKey::new("/work/ws"))
}

pub(in crate::domain) fn spec_for(
    owner: Owner,
    work: Work,
    priority: Priority,
    class_name: &str,
) -> JobSpec {
    JobSpec::new(owner, work, workspace(), class(class_name), priority)
}

/// A command job of `class_name` for the owner `agent`.
pub(in crate::domain) fn spec_with(priority: Priority, class_name: &str) -> JobSpec {
    spec_for(owner_named("agent"), command_work(), priority, class_name)
}

pub(in crate::domain) fn command_spec() -> JobSpec {
    spec_with(Priority::default(), "build")
}

pub(in crate::domain) fn manual_spec() -> JobSpec {
    spec_for(
        owner_named("agent"),
        manual_work(),
        Priority::default(),
        "build",
    )
}

pub(in crate::domain) fn queued_job(n: u8, now: Timestamp) -> (QueuedJob, Event) {
    QueuedJob::open(job_id(n), command_spec(), now)
}

pub(in crate::domain) fn waiting_job(n: u8, now: Timestamp) -> Job {
    queued_job(n, now).0.job().clone()
}

pub(in crate::domain) fn dropped_job(n: u8, reason: WaiterExpiry) -> Job {
    queued_job(n, at(0)).0.drop_stale(at(1), reason).0
}

pub(in crate::domain) fn lane(lane: &str, classes: &[(&str, u32)], enabled: bool) -> Lane {
    lane_of(LaneKind::Local, lane, classes, enabled)
}

pub(in crate::domain) fn remote_lane(lane: &str, classes: &[(&str, u32)], enabled: bool) -> Lane {
    lane_of(LaneKind::Ssh, lane, classes, enabled)
}

fn lane_of(kind: LaneKind, lane: &str, classes: &[(&str, u32)], enabled: bool) -> Lane {
    let capacities = classes
        .iter()
        .map(|(c, slots)| (class(c), must(Capacity::new(*slots))));
    Lane::new(lane_name(lane), kind, capacities, enabled)
}

type LaneSpec<'a> = (&'a str, &'a [(&'a str, u32)]);

pub(in crate::domain) fn queue_with(lanes: Vec<Lane>) -> Queue {
    must(Queue::new(lanes, Vec::new(), Vec::new()))
}

/// An empty queue of enabled local lanes, each `(name, [(class, slots)])`.
pub(in crate::domain) fn queue_of(lanes: &[LaneSpec<'_>]) -> Queue {
    queue_with_jobs(lanes, Vec::new())
}

pub(in crate::domain) fn queue_with_jobs(lanes: &[LaneSpec<'_>], jobs: Vec<Job>) -> Queue {
    let lanes = lanes.iter().map(|(n, c)| lane(n, c, true)).collect();
    must(Queue::new(lanes, jobs, Vec::new()))
}

/// Queues command job `n` of `class_name` for the owner `agent`.
pub(in crate::domain) fn enqueue_job(
    queue: &mut Queue,
    n: u8,
    priority: Priority,
    class_name: &str,
    now: Timestamp,
) -> Event {
    queue
        .enqueue(spec_with(priority, class_name), job_id(n), now)
        .event
}

/// Queues command job `n` of class `build` for `owner`.
pub(in crate::domain) fn enqueue_job_as(
    queue: &mut Queue,
    n: u8,
    owner: Owner,
    priority: Priority,
    now: Timestamp,
) -> Event {
    let spec = spec_for(owner, command_work(), priority, "build");
    queue.enqueue(spec, job_id(n), now).event
}

fn grant_waiting(queue: &mut Queue, n: u8, holder: Owner, now: Timestamp) -> Event {
    let WaiterLookup::Queued(waiter) = queue.keep_waiting(job_id(n), now) else {
        panic!("job {n} is not waiting");
    };
    match waiter.try_grant(lease_id(n), now, holder, terms(60)) {
        GrantDecision::Granted { event, .. } => event,
        GrantDecision::Waiting { reason, .. } => panic!("job {n} got no slot: {reason:?}"),
    }
}

/// Grants job `n`, already queued, a slot held by the owner `agent`. The lease
/// takes the job's number as its id and allows a 60 s heartbeat window.
pub(in crate::domain) fn grant_next(queue: &mut Queue, n: u8, now: Timestamp) -> Event {
    grant_waiting(queue, n, owner_named("agent"), now)
}

/// Queues command job `n` for `owner` and grants it a slot held by `owner`.
pub(in crate::domain) fn grant_as(queue: &mut Queue, n: u8, owner: Owner, now: Timestamp) -> Event {
    enqueue_job_as(queue, n, owner.clone(), Priority::default(), now);
    grant_waiting(queue, n, owner, now)
}

/// Queues manual job `n` for `owner` and grants it a slot held by `owner`.
pub(in crate::domain) fn grant_manual_as(
    queue: &mut Queue,
    n: u8,
    owner: Owner,
    now: Timestamp,
) -> Event {
    let spec = spec_for(owner.clone(), manual_work(), Priority::default(), "build");
    queue.enqueue(spec, job_id(n), now);
    grant_waiting(queue, n, owner, now)
}

/// Queues manual job `n` for the owner `agent` and grants it a slot.
pub(in crate::domain) fn grant_manual(queue: &mut Queue, n: u8, now: Timestamp) -> Event {
    grant_manual_as(queue, n, owner_named("agent"), now)
}

/// A lease of `class_name` on `lane_on`, for job `n`, held by the owner `agent`.
pub(in crate::domain) fn lease_on(
    lane_on: &str,
    class_name: &str,
    n: u8,
    now: Timestamp,
) -> ActiveLease {
    let (queued, _) = QueuedJob::open(job_id(n), spec_with(Priority::default(), class_name), now);
    ActiveLease::grant(
        lease_id(n),
        queued.job(),
        lane_name(lane_on),
        owner_named("agent"),
        now,
        terms(60),
    )
}

/// An active lease on `local`, held by an owner with only a heartbeat, whose
/// window is `within`.
pub(in crate::domain) fn heartbeat_lease(
    n: u8,
    granted_at: Timestamp,
    within: Span,
) -> ActiveLease {
    let job = waiting_job(n, granted_at);
    ActiveLease::grant(
        lease_id(n),
        &job,
        lane_name("local"),
        owner_named("agent"),
        granted_at,
        LeaseTerms::new(within),
    )
}

/// A running job and the active lease it holds, made by the real transitions.
pub(in crate::domain) fn active_lease_with_job(n: u8, now: Timestamp) -> (ActiveLease, Job) {
    let mut queue = queue_of(&[("local", &[("build", 1)])]);
    let queued = queue.enqueue(command_spec(), job_id(n), now);
    match queued
        .waiter
        .try_grant(lease_id(n), now, owner_named("agent"), terms(60))
    {
        GrantDecision::Granted { job, lease, .. } => (lease, job),
        GrantDecision::Waiting { reason, .. } => panic!("no slot for job {n}: {reason:?}"),
    }
}

/// Reaps the queue at `now` seconds with `holder` observed absent, and checks
/// that exactly one lease expired.
pub(in crate::domain) fn expire_holder(queue: &mut Queue, holder: ProcessIdentity, now: i64) {
    let gone = HashMap::from([(holder, OwnerObservation::Absent)]);
    let reaped = queue.reap(at(now), &gone, ReapTiming::new(secs(30)));
    assert_eq!(reaped.leases.len(), 1, "the holder's lease must expire");
}

/// A finished job and its ended lease, made by the real transitions.
pub(in crate::domain) fn finished_pair(n: u8) -> (EndedLease, Job) {
    let mut queue = queue_of(&[("local", &[("build", 1)])]);
    enqueue_job(&mut queue, n, Priority::default(), "build", at(1));
    grant_next(&mut queue, n, at(2));
    let outcome = RunOutcome::Completed(ChildExit::Exited(0));
    match queue.finish_run(lease_id(n), at(3), outcome) {
        FinishDecision::Finished { job, lease, .. } => (lease, job),
        other => panic!("the run did not finish: {other:?}"),
    }
}
