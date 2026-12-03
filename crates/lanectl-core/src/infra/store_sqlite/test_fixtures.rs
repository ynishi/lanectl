//! Values for the store tests: a job and a lease in every state and variant,
//! made through `domain::restore` as the store itself makes them, and raw
//! access to the database file for what the port cannot see.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use uuid::Uuid;

use super::{StoreDriver, StoreHandle, event_row, open};
use crate::domain::event::{Event, JobWaiting};
use crate::domain::health::{Alarm, DiskSlot, GaugeId, Level, ReactionOwner};
use crate::domain::ids::{JobId, LaneName, LeaseId, OwnerName, ResourceClass, WorkspaceKey};
use crate::domain::job::{
    CancelReason, ChildExit, CommandLine, Job, JobEnd, JobSpec, Priority, RunOutcome, Signal,
    SpawnFailure, TerminationSignal, WaiterExpiry, Work, WorkKind,
};
use crate::domain::lease::{Lease, LeaseExpiry};
use crate::domain::owner::{Evidence, Owner, ProcessIdentity};
use crate::domain::queue::WaitKind;
use crate::domain::restore::{self, JobRecord, JobStatus, LeaseRecord, LeaseStatus};
use crate::domain::time::{Span, Timestamp};

pub(super) fn at(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000 + 123)
}

/// The alarm of the first level of `gauge`.
pub(super) fn first(gauge: GaugeId) -> Alarm {
    Alarm {
        gauge,
        level: Level::FIRST,
    }
}

/// The owner of the orders of the first level of `gauge`.
pub(super) fn owner_of(gauge: GaugeId) -> ReactionOwner {
    ReactionOwner::Gauge(first(gauge))
}

/// The disk of `[health.disk]`.
pub(super) fn main_disk() -> GaugeId {
    GaugeId::Disk(DiskSlot::Main)
}

pub(super) fn job_id(n: u128) -> JobId {
    JobId::new(Uuid::from_u128(n))
}

pub(super) fn lease_id(n: u128) -> LeaseId {
    LeaseId::new(Uuid::from_u128(0x1000 + n))
}

/// A temporary directory with a store in it.
pub(super) struct Opened {
    pub(super) dir: TempDir,
    pub(super) handle: StoreHandle,
    pub(super) driver: StoreDriver,
}

impl Opened {
    pub(super) fn db(&self) -> PathBuf {
        self.dir.path().join("lanectl.db")
    }
}

pub(super) async fn opened(busy: Span) -> Opened {
    let dir = tempfile::tempdir().unwrap();
    let (handle, driver) = open(&dir.path().join("lanectl.db"), busy).await.unwrap();
    Opened {
        dir,
        handle,
        driver,
    }
}

/// A second store over the same file: another connection, as another
/// process would have.
pub(super) async fn another(db: &Path, busy: Span) -> (StoreHandle, StoreDriver) {
    open(db, busy).await.unwrap()
}

/// A connection to the file outside the store, for what the port hides.
pub(super) fn raw(db: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(db).unwrap()
}

/// The words a `CHECK (<column> IN (...))` of the table `table` lists.
pub(super) fn check_words(db: &Path, table: &str, column: &str) -> BTreeSet<String> {
    let sql: String = raw(db)
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = ?1",
            [table],
            |row| row.get(0),
        )
        .unwrap();
    let after = sql.split(&format!("{column} IN (")).nth(1).unwrap();
    let list = after.split(')').next().unwrap();
    list.split(',')
        .map(|word| word.trim().trim_matches('\'').to_owned())
        .collect()
}

/// The events in the file, in the order they were appended.
pub(super) fn stored_events(db: &Path) -> Vec<Event> {
    let conn = raw(db);
    let mut statement = conn
        .prepare("SELECT job_id, at, kind, detail FROM events ORDER BY seq")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .unwrap()
        .map(|row| {
            let (job, at, kind, detail) = row.unwrap();
            event_row::read::event(&job, at, &kind, detail.as_deref()).unwrap()
        })
        .collect()
}

fn owner(evidence: Evidence) -> Owner {
    Owner::new(OwnerName::new("agent-1").unwrap(), evidence)
}

pub(super) fn processes() -> Evidence {
    Evidence::processes(vec![
        ProcessIdentity::new(4242, at(1)),
        ProcessIdentity::new(4243, at(2)),
    ])
    .unwrap()
}

pub(super) fn command_spec() -> JobSpec {
    JobSpec::new(
        owner(processes()),
        Work::Command(CommandLine::new(
            "cargo",
            vec!["build".into(), "--release".into(), "a b \"c\"".into()],
        )),
        WorkspaceKey::new("/work/space").unwrap(),
        ResourceClass::new("build").unwrap(),
        Priority::new(-3),
    )
}

pub(super) fn manual_spec() -> JobSpec {
    JobSpec::new(
        owner(Evidence::HeartbeatOnly),
        Work::Manual {
            what: "deploy the docs".into(),
        },
        WorkspaceKey::new("/other").unwrap(),
        ResourceClass::new("test").unwrap(),
        Priority::new(i8::MAX),
    )
}

fn job_record(n: u128, spec: JobSpec, status: JobStatus) -> JobRecord {
    JobRecord {
        id: job_id(n),
        spec,
        status,
        queued_at: at(10),
        seen_at: None,
        started_at: None,
        ended_at: None,
        lease: None,
        end: None,
        cancel_reason: None,
        waiter_expiry: None,
        lease_expiry: None,
    }
}

/// The same job queued, and then cancelled.
pub(super) fn queued_then_cancelled() -> (Job, Job) {
    let mut queued = job_record(1, manual_spec(), JobStatus::Queued);
    queued.seen_at = Some(at(11));
    let mut cancelled = job_record(1, manual_spec(), JobStatus::Cancelled);
    cancelled.ended_at = Some(at(12));
    cancelled.cancel_reason = Some(CancelReason::WaitTimeout);
    (
        restore::job(queued).unwrap(),
        restore::job(cancelled).unwrap(),
    )
}

fn ran(outcome: RunOutcome) -> JobEnd {
    JobEnd::Ran(outcome)
}

/// One job in every state, with every variant of every reason and end.
pub(super) fn every_job() -> Vec<Job> {
    let mut records = Vec::new();
    let mut next = 0;
    let mut push = |spec: JobSpec, status: JobStatus, fill: &dyn Fn(&mut JobRecord)| {
        next += 1;
        let mut record = job_record(next, spec, status);
        fill(&mut record);
        records.push(record);
    };
    push(command_spec(), JobStatus::Queued, &|r| {
        r.seen_at = Some(at(11))
    });
    push(manual_spec(), JobStatus::Running, &|r| {
        r.started_at = Some(at(12));
        r.lease = Some(lease_id(1));
    });
    for (spec, end) in every_end() {
        push(spec, JobStatus::Finished, &|r| {
            r.started_at = Some(at(12));
            r.ended_at = Some(at(13));
            r.end = Some(end.clone());
        });
    }
    for reason in every_cancel_reason() {
        push(manual_spec(), JobStatus::Cancelled, &|r| {
            r.ended_at = Some(at(13));
            r.cancel_reason = Some(reason);
        });
    }
    for reason in WAITER_EXPIRIES {
        push(command_spec(), JobStatus::Dropped, &|r| {
            r.ended_at = Some(at(13));
            r.waiter_expiry = Some(reason);
        });
    }
    for reason in lease_expiries() {
        push(command_spec(), JobStatus::Expired, &|r| {
            r.started_at = Some(at(12));
            r.ended_at = Some(at(13));
            r.lease_expiry = Some(reason);
        });
    }
    records
        .into_iter()
        .map(|record| restore::job(record).unwrap())
        .collect()
}

/// Every way a job ends, each with the kind of work it fits.
fn every_end() -> Vec<(JobSpec, JobEnd)> {
    let signaled = ChildExit::Signaled(TerminationSignal::new(9).unwrap());
    let command_ends = [
        ran(RunOutcome::Completed(ChildExit::Exited(0))),
        ran(RunOutcome::Completed(ChildExit::Exited(-7))),
        ran(RunOutcome::Completed(signaled)),
        ran(RunOutcome::NotStarted(SpawnFailure::NotFound)),
        ran(RunOutcome::NotStarted(SpawnFailure::NotExecutable)),
        ran(RunOutcome::NotStarted(SpawnFailure::Other)),
    ];
    let manual_ends = [
        JobEnd::Released {
            result: Some("done".into()),
        },
        JobEnd::Released { result: None },
    ];
    command_ends
        .into_iter()
        .map(|end| (command_spec(), end))
        .chain(manual_ends.into_iter().map(|end| (manual_spec(), end)))
        .collect()
}

const WAITER_EXPIRIES: [WaiterExpiry; 3] = [
    WaiterExpiry::OwnerGone,
    WaiterExpiry::OwnerReplaced,
    WaiterExpiry::SeenStale,
];

fn every_cancel_reason() -> [CancelReason; 6] {
    [
        CancelReason::Unservable,
        CancelReason::NoWait,
        CancelReason::WaitTimeout,
        CancelReason::Signal(Signal::Interrupt),
        CancelReason::Signal(Signal::Terminate),
        CancelReason::Signal(Signal::Hangup),
    ]
}

fn lease_expiries() -> [LeaseExpiry; 3] {
    [
        LeaseExpiry::OwnerGone,
        LeaseExpiry::OwnerReplaced,
        LeaseExpiry::HeartbeatOverdue,
    ]
}

fn lease_record(n: u128, kind: WorkKind, evidence: Evidence, status: LeaseStatus) -> LeaseRecord {
    LeaseRecord {
        id: lease_id(n),
        job: job_id(100 + n),
        lane: LaneName::new("local").unwrap(),
        class: ResourceClass::new("build").unwrap(),
        holder: owner(evidence),
        kind,
        granted_at: at(20),
        status,
        heartbeat_at: None,
        heartbeat_within: None,
        ended_at: None,
        expiry: None,
    }
}

/// One lease in every state, with every way of ending.
pub(super) fn every_lease() -> Vec<Lease> {
    let mut records = Vec::new();
    for (n, evidence) in [(1, processes()), (2, Evidence::HeartbeatOnly)] {
        let mut active = lease_record(n, WorkKind::Command, evidence, LeaseStatus::Active);
        active.heartbeat_at = Some(at(21));
        active.heartbeat_within = Some(Span::from_micros(60_000_001));
        records.push(active);
    }
    let mut finished = lease_record(3, WorkKind::Command, processes(), LeaseStatus::Finished);
    finished.ended_at = Some(at(22));
    records.push(finished);
    let mut released = lease_record(
        4,
        WorkKind::Manual,
        Evidence::HeartbeatOnly,
        LeaseStatus::Released,
    );
    released.ended_at = Some(at(22));
    records.push(released);
    for (n, reason) in (5..).zip(lease_expiries()) {
        let mut expired = lease_record(n, WorkKind::Manual, processes(), LeaseStatus::Expired);
        expired.ended_at = Some(at(22));
        expired.expiry = Some(reason);
        records.push(expired);
    }
    records
        .into_iter()
        .map(|record| restore::lease(record).unwrap())
        .collect()
}

pub(super) fn lease_key(lease: &Lease) -> LeaseId {
    match lease {
        Lease::Active(active) => active.id(),
        Lease::Ended(ended) => ended.id(),
    }
}

/// One event of each kind, for one job, in time order.
pub(super) fn every_event() -> Vec<Event> {
    let job = job_id(1);
    vec![
        Event::JobQueued { job, at: at(1) },
        Event::LeaseGranted {
            job,
            at: at(2),
            slot: crate::domain::lane::Slot::Capacity,
        },
        Event::JobFinished {
            job,
            at: at(3),
            end: ran(RunOutcome::Completed(ChildExit::Exited(2))),
        },
        Event::LeaseExpired {
            job,
            at: at(4),
            reason: LeaseExpiry::HeartbeatOverdue,
        },
        Event::JobCancelled {
            job,
            at: at(5),
            reason: CancelReason::Signal(Signal::Hangup),
        },
        Event::WaiterDropped {
            job,
            at: at(6),
            reason: WaiterExpiry::SeenStale,
        },
        Event::JobWaiting {
            job,
            at: at(7),
            waiting: JobWaiting {
                kind: WaitKind::NoFreeSlot,
                ahead: 3,
            },
        },
    ]
}
