//! Values for the tests of the file store: a job and a lease in every state
//! and variant, made through `domain::restore` as the store itself makes them,
//! one watch event of every kind, a store in a temporary directory that can be
//! opened again, and the editing of its files for what the port cannot do.

use std::path::{Path, PathBuf};

use tempfile::TempDir;
use uuid::Uuid;

use super::{FileStore, HISTORY_DIR, STATE_FILE};
use crate::domain::census::DirPath;
use crate::domain::cleanup::{
    KeepEnd, KeepPath, Kept, PlaceDir, RemovalEnd, RemovalStop, ToolEnd, ToolProgram,
};
use crate::domain::event::{Event, JobWaiting};
use crate::domain::guard::{Origin, Place, SightingEnd, StopKind};
use crate::domain::health::{
    Alarm, Bytes, DiskSlot, GaugeId, Level, ReactionOwner, ReactionWhat, ReadingNote, SkipReason,
};
use crate::domain::holding::{HoldingRoot, SizeCap, WarnChange};
use crate::domain::ids::{
    HoldingName, JobId, LaneName, LeaseId, OwnerName, PushName, RecipeName, ResourceClass,
    SweepName, WorkspaceKey,
};
use crate::domain::job::{
    CancelReason, ChildExit, CommandLine, Job, JobEnd, JobSpec, Priority, RunOutcome, Signal,
    SpawnFailure, TerminationSignal, WaiterExpiry, Work, WorkKind,
};
use crate::domain::lease::{Lease, LeaseExpiry};
use crate::domain::owner::{Evidence, Owner, ProcessIdentity};
use crate::domain::queue::WaitKind;
use crate::domain::restore::{self, JobRecord, JobStatus, LeaseRecord, LeaseStatus};
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::{PushFailure, Seq, SkipRecord, SweepPath, WatchEvent};
use crate::domain::worktree::ProjectName;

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

/// A store in a temporary directory.
pub(super) struct Opened {
    pub(super) dir: TempDir,
    pub(super) handle: FileStore,
}

impl Opened {
    /// Opens the files again, as a daemon that starts does: what a read
    /// gives after this is what the files held.
    pub(super) fn reopen(&mut self) {
        self.handle = FileStore::open(self.dir.path()).unwrap();
    }

    /// The state file of the store.
    pub(super) fn state_file(&self) -> PathBuf {
        self.dir.path().join(STATE_FILE)
    }

    /// The first history file of `stream` (`jobs`, `events` or `watch`).
    pub(super) fn history_file(&self, stream: &str) -> PathBuf {
        self.dir
            .path()
            .join(HISTORY_DIR)
            .join(format!("{stream}.000001.jsonl"))
    }
}

/// A new, empty store.
pub(super) fn opened() -> Opened {
    let dir = tempfile::tempdir().unwrap();
    let handle = FileStore::open(dir.path()).unwrap();
    Opened { dir, handle }
}

/// Changes `state.json` at `path` with `change`, as something other than the
/// store could.
pub(super) async fn edit_state(path: &Path, change: impl FnOnce(&mut serde_json::Value)) {
    let text = tokio::fs::read_to_string(path).await.unwrap();
    let mut state: serde_json::Value = serde_json::from_str(&text).unwrap();
    change(&mut state);
    tokio::fs::write(path, serde_json::to_vec_pretty(&state).unwrap())
        .await
        .unwrap();
}

/// Changes the one line of the history file at `path` with `change`.
pub(super) async fn edit_line(path: &Path, change: impl FnOnce(&mut serde_json::Value)) {
    let text = tokio::fs::read_to_string(path).await.unwrap();
    let mut line: serde_json::Value = serde_json::from_str(text.trim_end()).unwrap();
    change(&mut line);
    let mut text = serde_json::to_string(&line).unwrap();
    text.push('\n');
    tokio::fs::write(path, text).await.unwrap();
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

pub(super) fn job_record(n: u128, spec: JobSpec, status: JobStatus) -> JobRecord {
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

pub(super) fn lease_record(
    n: u128,
    kind: WorkKind,
    evidence: Evidence,
    status: LeaseStatus,
) -> LeaseRecord {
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

/// An active lease `n` of a command, last beaten at 21.
pub(super) fn active_lease(n: u128) -> LeaseRecord {
    let mut active = lease_record(n, WorkKind::Command, processes(), LeaseStatus::Active);
    active.heartbeat_at = Some(at(21));
    active.heartbeat_within = Some(Span::from_micros(60_000_001));
    active
}

/// A lease `n` of a command that finished at 22.
pub(super) fn finished_lease(n: u128) -> LeaseRecord {
    let mut finished = lease_record(n, WorkKind::Command, processes(), LeaseStatus::Finished);
    finished.ended_at = Some(at(22));
    finished
}

/// One lease in every state, with every way of ending.
pub(super) fn every_lease() -> Vec<Lease> {
    let mut records = vec![active_lease(1)];
    let mut heartbeat_only = active_lease(2);
    heartbeat_only.holder = owner(Evidence::HeartbeatOnly);
    records.push(heartbeat_only);
    records.push(finished_lease(3));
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

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(1))
}

fn user() -> OwnerName {
    OwnerName::new("user").unwrap()
}

fn warning(gauge: GaugeId) -> Alarm {
    Alarm {
        gauge,
        level: Level::Warning,
    }
}

/// One watch event of every kind, at the times 1 to 29 in the order of
/// [`crate::domain::watch::WatchKind::ALL`]'s sample in the domain's tests.
pub(super) fn every_watch_event() -> Vec<WatchEvent> {
    let disk_owner = ReactionOwner::Gauge(warning(main_disk()));
    let reading = ReadingNote::MemoryAvailable(Bytes::new(1));
    let workspace = || WorkspaceKey::new("/work/ws").unwrap();
    let sweep = || SweepName::new("caches").unwrap();
    vec![
        WatchEvent::DaemonStarted { at: at(1) },
        WatchEvent::DaemonStopped { at: at(2) },
        WatchEvent::StraySeen {
            at: at(3),
            process: process(5),
            recipe: RecipeName::new("cargo").unwrap(),
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(4),
            process: process(5),
            reason: SightingEnd::ExitedItself,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::GaugeAlert {
            at: at(5),
            alarm: warning(GaugeId::Memory),
            reading: reading.clone(),
            repeat: false,
        },
        WatchEvent::GaugeRecovered {
            at: at(6),
            alarm: warning(GaugeId::Memory),
            reading,
        },
        WatchEvent::ProbeFailing {
            at: at(7),
            gauge: GaugeId::Swap,
        },
        WatchEvent::ProbeBack {
            at: at(8),
            gauge: GaugeId::Swap,
        },
        WatchEvent::ReactionRan {
            at: at(9),
            owner: disk_owner.clone(),
            command: CommandLine::new("true", Vec::new()),
            outcome: RunOutcome::Completed(ChildExit::Exited(0)),
        },
        WatchEvent::ReactionSkipped {
            at: at(10),
            owner: disk_owner.clone(),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionAbandoned {
            at: at(11),
            owner: disk_owner.clone(),
        },
        WatchEvent::ArtifactsPurged {
            at: at(12),
            workspace: workspace(),
            removed: Vec::new(),
            dry_run: true,
        },
        WatchEvent::ArtifactKept {
            at: at(13),
            workspace: workspace(),
            reason: Kept::OwnProcessUnreadable,
        },
        WatchEvent::StopAsked {
            at: at(14),
            process: process(5),
            kind: StopKind::Graceful,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StopDenied {
            at: at(15),
            process: process(5),
            kind: StopKind::Forced,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::ProcessStopped {
            at: at(16),
            process: process(5),
            by: StopKind::Forced,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::CleanToolRan {
            at: at(17),
            workspace: workspace(),
            place: PlaceDir::root(),
            program: ToolProgram::new("/opt/tools/bin/cleaner").unwrap(),
            end: ToolEnd::Exited(0),
        },
        WatchEvent::SweepRan {
            at: at(18),
            name: sweep(),
            path: SweepPath::Free,
            end: ToolEnd::Exited(0),
        },
        WatchEvent::SweepSkipped {
            at: at(19),
            name: sweep(),
            path: SweepPath::Holding(HoldingName::new("gradle-cache").unwrap()),
            why: SkipRecord::BuildsUnknownUnrecorded,
        },
        WatchEvent::WorkspaceKept {
            at: at(20),
            path: KeepPath::new("/work/ws").unwrap(),
            by: user(),
            end: KeepEnd::Never,
        },
        WatchEvent::WorkspaceUnkept {
            at: at(21),
            path: KeepPath::new("/work/ws").unwrap(),
            by: user(),
            lapsed: None,
        },
        WatchEvent::ReactionTimedOut {
            at: at(22),
            owner: disk_owner.clone(),
            what: ReactionWhat::Clean,
        },
        WatchEvent::WorktreeRemoved {
            at: at(23),
            project: ProjectName::new("webapp").unwrap(),
            path: "/work/trees/a".to_owned(),
            branch: None,
        },
        WatchEvent::PushFailed {
            at: at(24),
            seq: Seq::new(7),
            rule: PushName::new("tell-agents").unwrap(),
            why: PushFailure::EndUnknown,
        },
        WatchEvent::DiskUnaccounted {
            at: at(25),
            dir: DirPath::new("/home/me/.cache").unwrap(),
            residual: Bytes::new(3 << 30),
            reported_before: None,
        },
        WatchEvent::HoldingWarned {
            at: at(26),
            holding: HoldingName::new("claude-transcripts").unwrap(),
            change: WarnChange::Entered {
                size: Bytes::new(31 << 30),
                cap: SizeCap::new(Bytes::new(30 << 30), Bytes::new(20 << 30)).unwrap(),
            },
        },
        WatchEvent::WorkCopyRemoved {
            at: at(27),
            holding: HoldingName::new("agent-copy").unwrap(),
            root: HoldingRoot::new("/work/copies/agent-1").unwrap(),
            size: Bytes::new(3 << 30),
        },
        WatchEvent::SweepRemoved {
            at: at(28),
            name: sweep(),
            path: SweepPath::Free,
            end: RemovalEnd::Stopped {
                why: RemovalStop::NoRoom,
                removed: 0,
            },
        },
        WatchEvent::ReactionPreempted {
            at: at(29),
            owner: disk_owner,
            by: warning(GaugeId::Swap),
        },
    ]
}
