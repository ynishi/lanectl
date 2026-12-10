//! The requests and answers of the daemon's endpoints for its clients, and the
//! one way each is turned into the domain's values and back.
//!
//! ```text
//!   client: domain value ──From──> wire type ──serde──> JSON ──> server
//!   server: JSON ──axum's Json / serde──> wire type ──TryFrom──> domain value ──> the use case
//!           the answer: domain value ──From──> wire type ──> JSON (or one SSE event)
//! ```
//!
//! # Invariants
//!
//! - The types are the schema: what a request may hold is what its type can
//!   be read from (axum refuses any other body), and `GET /schema` is made
//!   from them. A value that reads but is not a valid domain value (a name the
//!   domain refuses, an id that is not a UUID) is refused by the `TryFrom`,
//!   never repaired.
//! - Nothing is decided here. A conversion carries a value across, field for
//!   field.
//! - Times are microseconds since the epoch and lengths are microseconds, as
//!   the JSON of the commands has them.

use std::path::PathBuf;

use lanectl::app::ports::{LineAnswer, LineAsk, LineWait};
use lanectl::app::{
    CleanRun, FreeSpaceRequest, HistoryRequest, InboxMode, InboxRequest, KeepRequest, LogRequest,
    UnkeepRequest, Untracked, WaitEnd, WaiterGone,
};
use lanectl::domain::cleanup::KeepEnd;
use lanectl::domain::guard::{Nesting, NestingUnknown};
use lanectl::domain::history::{LogFilter, LogKind, RecordLimit};
use lanectl::domain::ids::{
    InvalidName, JobId, LeaseId, OwnerName, OwnerQuery, ResourceClass, WorkspaceKey,
};
use lanectl::domain::job::{
    ChildExit, CommandLine, JobSpec, Priority, RunOutcome, Signal, SpawnFailure, TerminationSignal,
    WaiterExpiry, Work,
};
use lanectl::domain::lease::{LeaseEnd, LeaseExpiry, LeaseTerms};
use lanectl::domain::owner::{Evidence, Owner, ProcessIdentity};
use lanectl::domain::queue::{HoldLimit, LinePosition, Overrun, Voice, WaitLimit, WaitReason};
use lanectl::domain::space::Pressure;
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watched::Watched;
use lanectl::domain::worktree::ProjectName;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A value of a request that reads, and is not a valid domain value.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Invalid(String);

impl From<InvalidName> for Invalid {
    fn from(error: InvalidName) -> Self {
        Self(error.to_string())
    }
}

fn uuid_of(text: &str) -> Result<Uuid, Invalid> {
    Uuid::parse_str(text).map_err(|error| Invalid(format!("{text:?} is not a UUID: {error}")))
}

pub(super) fn lease_of(text: &str) -> Result<LeaseId, Invalid> {
    Ok(LeaseId::new(uuid_of(text)?))
}

fn job_of(text: &str) -> Result<JobId, Invalid> {
    Ok(JobId::new(uuid_of(text)?))
}

pub(super) fn lease_text(lease: LeaseId) -> String {
    lease.as_uuid().to_string()
}

/// A process: its id and when it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct ProcessWire {
    pid: u32,
    started_at_micros: i64,
}

impl From<ProcessIdentity> for ProcessWire {
    fn from(process: ProcessIdentity) -> Self {
        Self {
            pid: process.pid(),
            started_at_micros: process.started_at().as_micros(),
        }
    }
}

impl From<ProcessWire> for ProcessIdentity {
    fn from(wire: ProcessWire) -> Self {
        Self::new(wire.pid, Timestamp::from_micros(wire.started_at_micros))
    }
}

/// What shows that an owner is alive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum EvidenceWire {
    /// These processes, at least one.
    Processes { processes: Vec<ProcessWire> },
    /// A heartbeat alone.
    HeartbeatOnly,
}

/// The name of an owner: one somebody chose, or the one lanectl gives a `run`
/// that names no owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "standing", rename_all = "snake_case")]
pub(super) enum OwnerNameWire {
    /// A name somebody chose.
    Named { name: String },
    /// `run-<pid>`, the name of a `run` with no `--owner`.
    UnnamedRun { pid: u32 },
}

impl From<&OwnerName> for OwnerNameWire {
    fn from(name: &OwnerName) -> Self {
        match name.unnamed_run_pid() {
            Some(pid) => Self::UnnamedRun { pid },
            None => Self::Named {
                name: name.as_str().to_owned(),
            },
        }
    }
}

impl TryFrom<OwnerNameWire> for OwnerName {
    type Error = Invalid;

    fn try_from(wire: OwnerNameWire) -> Result<Self, Invalid> {
        match wire {
            OwnerNameWire::Named { name } => Ok(Self::new(name)?),
            OwnerNameWire::UnnamedRun { pid } => Ok(Self::unnamed_run(pid)),
        }
    }
}

/// An owner: its name and what shows it is alive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct OwnerWire {
    name: OwnerNameWire,
    evidence: EvidenceWire,
}

impl From<&Owner> for OwnerWire {
    fn from(owner: &Owner) -> Self {
        let evidence = match owner.evidence() {
            Evidence::HeartbeatOnly => EvidenceWire::HeartbeatOnly,
            evidence @ Evidence::Processes { .. } => EvidenceWire::Processes {
                processes: evidence.identities().map(|id| (*id).into()).collect(),
            },
        };
        Self {
            name: owner.name().into(),
            evidence,
        }
    }
}

impl TryFrom<OwnerWire> for Owner {
    type Error = Invalid;

    fn try_from(wire: OwnerWire) -> Result<Self, Invalid> {
        let evidence = match wire.evidence {
            EvidenceWire::HeartbeatOnly => Evidence::HeartbeatOnly,
            EvidenceWire::Processes { processes } => {
                Evidence::processes(processes.into_iter().map(Into::into).collect())
                    .ok_or_else(|| Invalid("an owner with no process".to_owned()))?
            }
        };
        Ok(Self::new(wire.name.try_into()?, evidence))
    }
}

/// The work of a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum WorkWire {
    /// A command lanectl runs.
    Command { program: String, args: Vec<String> },
    /// Work the caller runs itself.
    Manual { what: String },
}

/// How long a call waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum LimitWire {
    /// At most this long.
    Within { micros: u64 },
    /// Until it ends some other way.
    Unlimited,
}

impl From<WaitLimit> for LimitWire {
    fn from(limit: WaitLimit) -> Self {
        match limit {
            WaitLimit::Within(span) => Self::Within {
                micros: span.as_micros(),
            },
            WaitLimit::Unlimited => Self::Unlimited,
        }
    }
}

impl From<LimitWire> for WaitLimit {
    fn from(wire: LimitWire) -> Self {
        match wire {
            LimitWire::Within { micros } => Self::Within(Span::from_micros(micros)),
            LimitWire::Unlimited => Self::Unlimited,
        }
    }
}

impl From<HoldLimit> for LimitWire {
    fn from(limit: HoldLimit) -> Self {
        match limit {
            HoldLimit::Within(span) => Self::Within {
                micros: span.as_micros(),
            },
            HoldLimit::Unlimited => Self::Unlimited,
        }
    }
}

impl From<LimitWire> for HoldLimit {
    fn from(wire: LimitWire) -> Self {
        match wire {
            LimitWire::Within { micros } => Self::Within(Span::from_micros(micros)),
            LimitWire::Unlimited => Self::Unlimited,
        }
    }
}

/// Whether a call for a slot waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum WaitWire {
    /// It is refused when no slot is free.
    NoWait,
    /// It waits within `limit`.
    Until { limit: LimitWire },
}

/// `POST /line`: a job that is to get into the line, with the lease it will
/// hold. `call` is the caller's own name for the call, which `POST /stop`
/// names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct LineRequest {
    pub(super) call: String,
    owner: OwnerWire,
    work: WorkWire,
    workspace: String,
    class: String,
    priority: i8,
    holder: OwnerWire,
    heartbeat_within_micros: u64,
    job: String,
    lease: String,
    wait: WaitWire,
    /// How long the slot of a run may be held.
    hold: LimitWire,
}

impl LineRequest {
    /// The request of `ask`, under the call `call`.
    pub(super) fn of(call: String, ask: &LineAsk) -> Self {
        let spec = &ask.spec;
        let work = match spec.work() {
            Work::Command(command) => WorkWire::Command {
                program: command.program().to_owned(),
                args: command.args().to_vec(),
            },
            Work::Manual { what } => WorkWire::Manual { what: what.clone() },
        };
        Self {
            call,
            owner: spec.owner().into(),
            work,
            workspace: spec.workspace().as_str().to_owned(),
            class: spec.class().as_str().to_owned(),
            priority: spec.priority().get(),
            holder: (&ask.holder).into(),
            heartbeat_within_micros: ask.terms.heartbeat_within().as_micros(),
            job: ask.job.as_uuid().to_string(),
            lease: lease_text(ask.lease),
            wait: match ask.wait {
                LineWait::NoWait => WaitWire::NoWait,
                LineWait::Until(limit) => WaitWire::Until {
                    limit: limit.into(),
                },
            },
            hold: ask.hold.into(),
        }
    }

    /// The ask this request carries.
    pub(super) fn into_ask(self) -> Result<LineAsk, Invalid> {
        let work = match self.work {
            WorkWire::Command { program, args } => Work::Command(CommandLine::new(program, args)),
            WorkWire::Manual { what } => Work::Manual { what },
        };
        Ok(LineAsk {
            spec: JobSpec::new(
                self.owner.try_into()?,
                work,
                WorkspaceKey::new(self.workspace)?,
                ResourceClass::new(self.class)?,
                Priority::new(self.priority),
            ),
            holder: self.holder.try_into()?,
            terms: LeaseTerms::new(Span::from_micros(self.heartbeat_within_micros)),
            job: job_of(&self.job)?,
            lease: lease_of(&self.lease)?,
            wait: match self.wait {
                WaitWire::NoWait => LineWait::NoWait,
                WaitWire::Until { limit } => LineWait::Until(limit.into()),
            },
            hold: self.hold.into(),
        })
    }
}

/// Why a job has no slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum ReasonWire {
    NoFreeSlot { holders: Vec<OwnerNameWire> },
    BehindOthers,
    NoCapableLane,
    LaneOff,
    WorkspaceBeingCleaned,
    ResourcesShort,
    ResourcesUnknown,
    BurstSettling { until_micros: i64 },
}

impl From<&WaitReason> for ReasonWire {
    fn from(reason: &WaitReason) -> Self {
        match reason {
            WaitReason::NoFreeSlot { holders } => Self::NoFreeSlot {
                holders: holders.iter().map(Into::into).collect(),
            },
            WaitReason::BehindOthers => Self::BehindOthers,
            WaitReason::NoCapableLane => Self::NoCapableLane,
            WaitReason::LaneOff => Self::LaneOff,
            WaitReason::WorkspaceBeingCleaned => Self::WorkspaceBeingCleaned,
            WaitReason::ResourcesShort => Self::ResourcesShort,
            WaitReason::ResourcesUnknown => Self::ResourcesUnknown,
            WaitReason::BurstSettling { until } => Self::BurstSettling {
                until_micros: until.as_micros(),
            },
        }
    }
}

impl TryFrom<ReasonWire> for WaitReason {
    type Error = Invalid;

    fn try_from(wire: ReasonWire) -> Result<Self, Invalid> {
        Ok(match wire {
            ReasonWire::NoFreeSlot { holders } => Self::NoFreeSlot {
                holders: holders
                    .into_iter()
                    .map(OwnerName::try_from)
                    .collect::<Result<_, _>>()?,
            },
            ReasonWire::BehindOthers => Self::BehindOthers,
            ReasonWire::NoCapableLane => Self::NoCapableLane,
            ReasonWire::LaneOff => Self::LaneOff,
            ReasonWire::WorkspaceBeingCleaned => Self::WorkspaceBeingCleaned,
            ReasonWire::ResourcesShort => Self::ResourcesShort,
            ReasonWire::ResourcesUnknown => Self::ResourcesUnknown,
            ReasonWire::BurstSettling { until_micros } => Self::BurstSettling {
                until: Timestamp::from_micros(until_micros),
            },
        })
    }
}

/// Where a job stands in the line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct PositionWire {
    ahead: usize,
    reason: ReasonWire,
}

impl From<&LinePosition> for PositionWire {
    fn from(position: &LinePosition) -> Self {
        Self {
            ahead: position.ahead,
            reason: (&position.reason).into(),
        }
    }
}

impl TryFrom<PositionWire> for LinePosition {
    type Error = Invalid;

    fn try_from(wire: PositionWire) -> Result<Self, Invalid> {
        Ok(Self::new(wire.ahead, wire.reason.try_into()?))
    }
}

/// A signal lanectl passes on or stops on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum SignalWire {
    Interrupt,
    Terminate,
    Hangup,
}

impl From<Signal> for SignalWire {
    fn from(signal: Signal) -> Self {
        match signal {
            Signal::Interrupt => Self::Interrupt,
            Signal::Terminate => Self::Terminate,
            Signal::Hangup => Self::Hangup,
        }
    }
}

impl From<SignalWire> for Signal {
    fn from(wire: SignalWire) -> Self {
        match wire {
            SignalWire::Interrupt => Self::Interrupt,
            SignalWire::Terminate => Self::Terminate,
            SignalWire::Hangup => Self::Hangup,
        }
    }
}

/// Why a wait stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum EndWire {
    Timeout,
    Signal { signal: SignalWire },
}

impl From<WaitEnd> for EndWire {
    fn from(end: WaitEnd) -> Self {
        match end {
            WaitEnd::Timeout => Self::Timeout,
            WaitEnd::Signal(signal) => Self::Signal {
                signal: signal.into(),
            },
        }
    }
}

impl From<EndWire> for WaitEnd {
    fn from(wire: EndWire) -> Self {
        match wire {
            EndWire::Timeout => Self::Timeout,
            EndWire::Signal { signal } => Self::Signal(signal.into()),
        }
    }
}

/// Why a waiting job was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum WaiterExpiryWire {
    OwnerGone,
    OwnerReplaced,
    SeenStale,
}

/// A place in the line that was gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum GoneWire {
    Dropped { why: WaiterExpiryWire },
    NotFound,
}

impl From<WaiterGone> for GoneWire {
    fn from(gone: WaiterGone) -> Self {
        match gone {
            WaiterGone::Dropped(why) => Self::Dropped {
                why: match why {
                    WaiterExpiry::OwnerGone => WaiterExpiryWire::OwnerGone,
                    WaiterExpiry::OwnerReplaced => WaiterExpiryWire::OwnerReplaced,
                    WaiterExpiry::SeenStale => WaiterExpiryWire::SeenStale,
                },
            },
            WaiterGone::NotFound => Self::NotFound,
        }
    }
}

impl From<GoneWire> for WaiterGone {
    fn from(wire: GoneWire) -> Self {
        match wire {
            GoneWire::Dropped { why } => Self::Dropped(match why {
                WaiterExpiryWire::OwnerGone => WaiterExpiry::OwnerGone,
                WaiterExpiryWire::OwnerReplaced => WaiterExpiry::OwnerReplaced,
                WaiterExpiryWire::SeenStale => WaiterExpiry::SeenStale,
            }),
            GoneWire::NotFound => Self::NotFound,
        }
    }
}

/// What a wait for a slot says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum VoiceWire {
    Began {
        position: PositionWire,
    },
    NewReason {
        position: PositionWire,
    },
    NewHolders {
        position: PositionWire,
    },
    Still {
        position: PositionWire,
        waited_micros: u64,
    },
    Granted {
        waited_micros: u64,
    },
}

impl VoiceWire {
    /// What a voice says on the wire; nothing for a quiet one.
    pub(super) fn of(voice: &Voice) -> Option<Self> {
        Some(match voice {
            Voice::Began(position) => Self::Began {
                position: position.into(),
            },
            Voice::NewReason(position) => Self::NewReason {
                position: position.into(),
            },
            Voice::NewHolders(position) => Self::NewHolders {
                position: position.into(),
            },
            Voice::Still { position, waited } => Self::Still {
                position: position.into(),
                waited_micros: waited.as_micros(),
            },
            Voice::Granted { waited } => Self::Granted {
                waited_micros: waited.as_micros(),
            },
            Voice::Quiet => return None,
        })
    }
}

impl TryFrom<VoiceWire> for Voice {
    type Error = Invalid;

    fn try_from(wire: VoiceWire) -> Result<Self, Invalid> {
        Ok(match wire {
            VoiceWire::Began { position } => Self::Began(position.try_into()?),
            VoiceWire::NewReason { position } => Self::NewReason(position.try_into()?),
            VoiceWire::NewHolders { position } => Self::NewHolders(position.try_into()?),
            VoiceWire::Still {
                position,
                waited_micros,
            } => Self::Still {
                position: position.try_into()?,
                waited: Span::from_micros(waited_micros),
            },
            VoiceWire::Granted { waited_micros } => Self::Granted {
                waited: Span::from_micros(waited_micros),
            },
        })
    }
}

/// One event of `POST /line`. The notes come first; one of the others ends
/// the wait. After `granted`, the stream of a command's job stays open while
/// the command runs: the lease is held for as long as it does, and the
/// stream carries the [`KeptEvent`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum LineEvent {
    /// What the wait says.
    Note { voice: VoiceWire },
    /// The slot is held under this lease.
    Granted { lease: String },
    /// No slot was free and the call does not wait.
    Refused { position: PositionWire },
    /// The wait stopped.
    Cancelled { end: EndWire, last: PositionWire },
    /// No slot can come by waiting.
    Unservable { position: PositionWire },
    /// The place in the line was gone.
    Gone { gone: GoneWire },
    /// The daemon failed; the messages of the failure and its causes.
    Failed { error: Vec<String> },
}

impl From<&LineAnswer> for LineEvent {
    fn from(answer: &LineAnswer) -> Self {
        match answer {
            LineAnswer::Granted(lease) => Self::Granted {
                lease: lease_text(*lease),
            },
            LineAnswer::Refused { ahead, reason } => Self::Refused {
                position: PositionWire {
                    ahead: *ahead,
                    reason: reason.into(),
                },
            },
            LineAnswer::Cancelled { end, last } => Self::Cancelled {
                end: (*end).into(),
                last: last.into(),
            },
            LineAnswer::Unservable(position) => Self::Unservable {
                position: position.into(),
            },
            LineAnswer::Gone(gone) => Self::Gone {
                gone: (*gone).into(),
            },
        }
    }
}

/// `POST /run/back`: a run whose daemon restarted offers its lease again, with
/// the limit it was granted under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct RunBackRequest {
    pub(super) lease: String,
    pub(super) hold: LimitWire,
}

/// An event on the stream of a run once it holds its slot (after `granted` of
/// `POST /line`, or `held` of `POST /run/back`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum KeptEvent {
    /// The slot was held past its limit: the command is to stop and give it
    /// back. Sent once.
    OverLimit { limit_micros: u64, held_micros: u64 },
}

impl From<Overrun> for KeptEvent {
    fn from(overrun: Overrun) -> Self {
        Self::OverLimit {
            limit_micros: overrun.limit.as_micros(),
            held_micros: overrun.held.as_micros(),
        }
    }
}

impl From<KeptEvent> for Overrun {
    fn from(event: KeptEvent) -> Self {
        match event {
            KeptEvent::OverLimit {
                limit_micros,
                held_micros,
            } => Self {
                limit: Span::from_micros(limit_micros),
                held: Span::from_micros(held_micros),
            },
        }
    }
}

/// The one event of `POST /run/back`; after `held` the stream stays open while
/// the command runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum RunBackEvent {
    /// The lease is the run's again.
    Held,
    /// The lease is not held any more; the command goes on without it.
    Gone,
    /// The daemon failed.
    Failed { error: Vec<String> },
}

/// `POST /stop`: the signal the command of a call received.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct StopRequest {
    pub(super) call: String,
    pub(super) signal: SignalWire,
}

/// An answer that says only that it was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub(super) struct DoneDto {}

/// Why it is not known whether a run is inside a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum NestingUnknownWire {
    ListUnreadable,
    SelfUnreadable,
    SelfNotListed,
}

/// `POST /nesting`: is this process inside the slot of a lease of the class?
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct NestingRequest {
    /// The process the command runs as; none when it could not read itself.
    pub(super) own: Option<ProcessWire>,
    pub(super) class: String,
}

/// The answer of `POST /nesting`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum NestingWire {
    Inside {
        lease: String,
        holder: OwnerNameWire,
    },
    Outside,
    Unknown {
        why: NestingUnknownWire,
    },
}

impl From<&Nesting> for NestingWire {
    fn from(nesting: &Nesting) -> Self {
        match nesting {
            Nesting::Inside { lease, holder } => Self::Inside {
                lease: lease_text(*lease),
                holder: holder.into(),
            },
            Nesting::Outside => Self::Outside,
            Nesting::Unknown(why) => Self::Unknown {
                why: match why {
                    NestingUnknown::ListUnreadable => NestingUnknownWire::ListUnreadable,
                    NestingUnknown::SelfUnreadable => NestingUnknownWire::SelfUnreadable,
                    NestingUnknown::SelfNotListed => NestingUnknownWire::SelfNotListed,
                },
            },
        }
    }
}

impl TryFrom<NestingWire> for Nesting {
    type Error = Invalid;

    fn try_from(wire: NestingWire) -> Result<Self, Invalid> {
        Ok(match wire {
            NestingWire::Inside { lease, holder } => Self::Inside {
                lease: lease_of(&lease)?,
                holder: holder.try_into()?,
            },
            NestingWire::Outside => Self::Outside,
            NestingWire::Unknown { why } => Self::Unknown(match why {
                NestingUnknownWire::ListUnreadable => NestingUnknown::ListUnreadable,
                NestingUnknownWire::SelfUnreadable => NestingUnknown::SelfUnreadable,
                NestingUnknownWire::SelfNotListed => NestingUnknown::SelfNotListed,
            }),
        })
    }
}

/// Why a lease ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum LeaseEndWire {
    Finished,
    Released,
    Expired { why: LeaseExpiryWire },
}

/// Why a lease expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum LeaseExpiryWire {
    OwnerGone,
    OwnerReplaced,
    HeartbeatOverdue,
}

impl From<LeaseEnd> for LeaseEndWire {
    fn from(end: LeaseEnd) -> Self {
        match end {
            LeaseEnd::Finished => Self::Finished,
            LeaseEnd::Released => Self::Released,
            LeaseEnd::Expired(why) => Self::Expired {
                why: match why {
                    LeaseExpiry::OwnerGone => LeaseExpiryWire::OwnerGone,
                    LeaseExpiry::OwnerReplaced => LeaseExpiryWire::OwnerReplaced,
                    LeaseExpiry::HeartbeatOverdue => LeaseExpiryWire::HeartbeatOverdue,
                },
            },
        }
    }
}

impl From<LeaseEndWire> for LeaseEnd {
    fn from(wire: LeaseEndWire) -> Self {
        match wire {
            LeaseEndWire::Finished => Self::Finished,
            LeaseEndWire::Released => Self::Released,
            LeaseEndWire::Expired { why } => Self::Expired(match why {
                LeaseExpiryWire::OwnerGone => LeaseExpiry::OwnerGone,
                LeaseExpiryWire::OwnerReplaced => LeaseExpiry::OwnerReplaced,
                LeaseExpiryWire::HeartbeatOverdue => LeaseExpiry::HeartbeatOverdue,
            }),
        }
    }
}

/// `POST /child`: the child of a run joins the holder of its lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct ChildRequest {
    pub(super) lease: String,
    pub(super) child: ProcessWire,
}

/// The answer of `POST /child`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum ChildWire {
    Attached,
    LeaseEnded { end: LeaseEndWire },
    LeaseNotFound,
    NotWritten { error: Vec<String> },
}

impl ChildWire {
    /// The answer for what attaching came to.
    pub(super) fn of(untracked: Option<&Untracked>) -> Self {
        match untracked {
            None => Self::Attached,
            Some(Untracked::LeaseEnded(end)) => Self::LeaseEnded { end: (*end).into() },
            Some(Untracked::LeaseNotFound) => Self::LeaseNotFound,
            Some(Untracked::NotWritten(error)) => Self::NotWritten {
                error: super::error::causes(error),
            },
            Some(Untracked::Unidentified(error)) => Self::NotWritten {
                error: super::error::causes(error),
            },
            Some(Untracked::NotRecorded(error)) => Self::NotWritten {
                error: super::error::causes(error),
            },
        }
    }
}

/// How a run's command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum OutcomeWire {
    Exited { code: i32 },
    Signaled { signal: u8 },
    NotStarted { failure: SpawnFailureWire },
}

/// Why a command could not be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum SpawnFailureWire {
    NotFound,
    NotExecutable,
    Other,
}

impl From<RunOutcome> for OutcomeWire {
    fn from(outcome: RunOutcome) -> Self {
        match outcome {
            RunOutcome::Completed(ChildExit::Exited(code)) => Self::Exited { code },
            RunOutcome::Completed(ChildExit::Signaled(signal)) => Self::Signaled {
                signal: signal.get(),
            },
            RunOutcome::NotStarted(failure) => Self::NotStarted {
                failure: match failure {
                    SpawnFailure::NotFound => SpawnFailureWire::NotFound,
                    SpawnFailure::NotExecutable => SpawnFailureWire::NotExecutable,
                    SpawnFailure::Other => SpawnFailureWire::Other,
                },
            },
        }
    }
}

impl TryFrom<OutcomeWire> for RunOutcome {
    type Error = Invalid;

    fn try_from(wire: OutcomeWire) -> Result<Self, Invalid> {
        Ok(match wire {
            OutcomeWire::Exited { code } => Self::Completed(ChildExit::Exited(code)),
            OutcomeWire::Signaled { signal } => Self::Completed(ChildExit::Signaled(
                TerminationSignal::new(signal).map_err(|error| Invalid(error.to_string()))?,
            )),
            OutcomeWire::NotStarted { failure } => Self::NotStarted(match failure {
                SpawnFailureWire::NotFound => SpawnFailure::NotFound,
                SpawnFailureWire::NotExecutable => SpawnFailure::NotExecutable,
                SpawnFailureWire::Other => SpawnFailure::Other,
            }),
        })
    }
}

/// `POST /finish`: the end of a run's command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct FinishRequest {
    pub(super) lease: String,
    pub(super) outcome: OutcomeWire,
}

/// `POST /release`: a manual lease given back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct ReleaseRequest {
    pub(super) lease: String,
    pub(super) result: Option<String>,
}

/// `POST /heartbeat`: the holder of a lease is alive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct HeartbeatRequest {
    pub(super) lease: String,
}

/// What a command shows of its result, made by the daemon: its JSON and the
/// exit code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct RenderedDto {
    /// The JSON the command prints; none for a result that has no JSON.
    pub(super) json: Option<String>,
    /// The exit code.
    pub(super) code: u8,
}

impl RenderedDto {
    /// What the command shows of `outcome`.
    ///
    /// # Errors
    ///
    /// The serializer's, when the JSON cannot be made.
    pub(super) fn of(outcome: super::exit::CliOutcome) -> Result<Self, serde_json::Error> {
        let json = super::dto::to_json(&outcome)?;
        let code = super::exit::exit_code(&Ok(outcome));
        Ok(Self { json, code })
    }
}

/// What `wait` follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum WatchedWire {
    Job { job: String },
    Lease { lease: String },
    Owner { owner: String },
}

impl From<&Watched> for WatchedWire {
    fn from(watched: &Watched) -> Self {
        match watched {
            Watched::Job(job) => Self::Job {
                job: job.as_uuid().to_string(),
            },
            Watched::Lease(lease) => Self::Lease {
                lease: lease_text(*lease),
            },
            Watched::Owner(owner) => Self::Owner {
                owner: owner.as_str().to_owned(),
            },
        }
    }
}

impl TryFrom<WatchedWire> for Watched {
    type Error = Invalid;

    fn try_from(wire: WatchedWire) -> Result<Self, Invalid> {
        Ok(match wire {
            WatchedWire::Job { job } => Self::Job(job_of(&job)?),
            WatchedWire::Lease { lease } => Self::Lease(lease_of(&lease)?),
            WatchedWire::Owner { owner } => Self::Owner(OwnerQuery::new(owner)?),
        })
    }
}

/// `POST /wait`: follow jobs until they end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct WaitRequest {
    pub(super) call: String,
    pub(super) watched: WatchedWire,
    /// How long to wait; the setting's when left out.
    pub(super) limit: Option<LimitWire>,
}

/// One event of `POST /wait`: notes, then the end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum WaitEvent {
    /// What the wait says, in words.
    Note { text: String },
    /// The wait ended; what the command shows.
    Ended { shown: RenderedDto },
    /// The daemon failed.
    Failed { error: Vec<String> },
}

/// `POST /unread`: how many notes an owner has not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct UnreadRequest {
    pub(super) owner: String,
}

/// The answer of `POST /unread`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct UnreadDto {
    pub(super) count: u64,
}

fn limit_of(count: usize) -> Result<RecordLimit, Invalid> {
    RecordLimit::new(count).map_err(|error| Invalid(error.to_string()))
}

/// `POST /history`: the jobs `history` shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct HistoryRequestWire {
    /// How far back to look, from now.
    back_micros: u64,
    /// How many jobs that ended, the newest first.
    limit: usize,
    owner: Option<String>,
    /// An absolute path: the command made it so against its working directory.
    workspace: Option<PathBuf>,
}

impl From<&HistoryRequest> for HistoryRequestWire {
    fn from(request: &HistoryRequest) -> Self {
        Self {
            back_micros: request.back.as_micros(),
            limit: request.limit.get(),
            owner: request
                .owner
                .as_ref()
                .map(|owner| owner.as_str().to_owned()),
            workspace: request.workspace.clone(),
        }
    }
}

impl TryFrom<HistoryRequestWire> for HistoryRequest {
    type Error = Invalid;

    fn try_from(wire: HistoryRequestWire) -> Result<Self, Invalid> {
        Ok(Self {
            back: Span::from_micros(wire.back_micros),
            limit: limit_of(wire.limit)?,
            owner: wire.owner.map(OwnerQuery::new).transpose()?,
            workspace: wire.workspace,
        })
    }
}

/// `POST /disk`: the series of the free space `disk` shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct DiskRequestWire {
    /// How far back to look, from now.
    back_micros: u64,
}

impl From<&FreeSpaceRequest> for DiskRequestWire {
    fn from(request: &FreeSpaceRequest) -> Self {
        Self {
            back_micros: request.back.as_micros(),
        }
    }
}

impl From<DiskRequestWire> for FreeSpaceRequest {
    fn from(wire: DiskRequestWire) -> Self {
        Self {
            back: Span::from_micros(wire.back_micros),
        }
    }
}

/// `POST /log`: the events `log` shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct LogRequestWire {
    /// How far back to look, from now.
    back_micros: u64,
    /// How many events, the newest first.
    limit: usize,
    /// Only the events of this job.
    job: Option<String>,
    /// Only these kinds, by the names the record keeps; every kind when empty.
    kinds: Vec<String>,
}

impl From<&LogRequest> for LogRequestWire {
    fn from(request: &LogRequest) -> Self {
        Self {
            back_micros: request.back.as_micros(),
            limit: request.limit.get(),
            job: request.filter.job.map(|job| job.as_uuid().to_string()),
            kinds: request
                .filter
                .kinds
                .iter()
                .map(|kind| kind.name().to_owned())
                .collect(),
        }
    }
}

impl TryFrom<LogRequestWire> for LogRequest {
    type Error = Invalid;

    fn try_from(wire: LogRequestWire) -> Result<Self, Invalid> {
        let kinds = wire
            .kinds
            .iter()
            .map(|name| LogKind::parse(name).map_err(|error| Invalid(error.to_string())))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            back: Span::from_micros(wire.back_micros),
            limit: limit_of(wire.limit)?,
            filter: LogFilter {
                job: wire.job.as_deref().map(job_of).transpose()?,
                kinds,
            },
        })
    }
}

/// `POST /log/event`: the one event of the daemon at a place of the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct LogEventRequest {
    pub(super) seq: i64,
}

/// What `inbox` does with the notes it lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum InboxModeWire {
    Take,
    Peek,
    All,
}

/// `POST /inbox`: the notes of an owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct InboxRequestWire {
    owner: String,
    mode: InboxModeWire,
}

impl From<&InboxRequest> for InboxRequestWire {
    fn from(request: &InboxRequest) -> Self {
        Self {
            owner: request.owner.as_str().to_owned(),
            mode: match request.mode {
                InboxMode::Take => InboxModeWire::Take,
                InboxMode::Peek => InboxModeWire::Peek,
                InboxMode::All => InboxModeWire::All,
            },
        }
    }
}

impl TryFrom<InboxRequestWire> for InboxRequest {
    type Error = Invalid;

    fn try_from(wire: InboxRequestWire) -> Result<Self, Invalid> {
        Ok(Self {
            owner: OwnerQuery::new(wire.owner)?,
            mode: match wire.mode {
                InboxModeWire::Take => InboxMode::Take,
                InboxModeWire::Peek => InboxMode::Peek,
                InboxModeWire::All => InboxMode::All,
            },
        })
    }
}

/// How a declared keep ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum KeepEndWire {
    Never,
    At { at_micros: i64 },
    Idle { idle_micros: u64 },
}

impl From<KeepEnd> for KeepEndWire {
    fn from(end: KeepEnd) -> Self {
        match end {
            KeepEnd::Never => Self::Never,
            KeepEnd::At(at) => Self::At {
                at_micros: at.as_micros(),
            },
            KeepEnd::Idle(idle) => Self::Idle {
                idle_micros: idle.as_micros(),
            },
        }
    }
}

impl From<KeepEndWire> for KeepEnd {
    fn from(wire: KeepEndWire) -> Self {
        match wire {
            KeepEndWire::Never => Self::Never,
            KeepEndWire::At { at_micros } => Self::At(Timestamp::from_micros(at_micros)),
            KeepEndWire::Idle { idle_micros } => Self::Idle(Span::from_micros(idle_micros)),
        }
    }
}

/// `POST /keep`: a keep declared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct KeepRequestWire {
    /// An absolute path: the command made it so against its working directory.
    path: PathBuf,
    owner: String,
    end: KeepEndWire,
}

impl From<&KeepRequest> for KeepRequestWire {
    fn from(request: &KeepRequest) -> Self {
        Self {
            path: request.path.clone(),
            owner: request.owner.as_str().to_owned(),
            end: request.end.into(),
        }
    }
}

impl TryFrom<KeepRequestWire> for KeepRequest {
    type Error = Invalid;

    fn try_from(wire: KeepRequestWire) -> Result<Self, Invalid> {
        Ok(Self {
            path: wire.path,
            owner: OwnerName::new(wire.owner)?,
            end: wire.end.into(),
        })
    }
}

/// `POST /unkeep`: a keep taken back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct UnkeepRequestWire {
    /// An absolute path: the command made it so against its working directory.
    path: PathBuf,
    owner: String,
}

impl From<&UnkeepRequest> for UnkeepRequestWire {
    fn from(request: &UnkeepRequest) -> Self {
        Self {
            path: request.path.clone(),
            owner: request.owner.as_str().to_owned(),
        }
    }
}

impl TryFrom<UnkeepRequestWire> for UnkeepRequest {
    type Error = Invalid;

    fn try_from(wire: UnkeepRequestWire) -> Result<Self, Invalid> {
        Ok(Self {
            path: wire.path,
            owner: OwnerQuery::new(wire.owner)?,
        })
    }
}

/// `POST /clean`: a reclaim of space, run by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct CleanRequestWire {
    pub(super) call: String,
    /// Say what would be taken, and take nothing.
    pub(super) dry_run: bool,
    /// Show every resource of the scope in its band, and take nothing; wins
    /// over `dry_run`.
    #[serde(default)]
    pub(super) survey: bool,
    /// With `survey`: measure the space each resource takes too (the slow
    /// survey).
    #[serde(default)]
    pub(super) sizes: bool,
    /// Reclaim at the critical pressure (every band), not the warning one
    /// (only what is stale or idle).
    #[serde(default)]
    pub(super) critical: bool,
}

impl CleanRequestWire {
    /// What the reclaim is to do.
    pub(super) const fn run(&self) -> CleanRun {
        if self.survey {
            CleanRun::Survey { sizes: self.sizes }
        } else if self.dry_run {
            CleanRun::DryRun
        } else {
            CleanRun::Reclaim
        }
    }

    /// How far the reclaim may reach.
    pub(super) const fn pressure(&self) -> Pressure {
        if self.critical {
            Pressure::Critical
        } else {
            Pressure::Warning
        }
    }
}

/// `POST /worktrees`: a removal of the worktrees no longer used, run by the
/// daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct WorktreesRequestWire {
    pub(super) call: String,
    /// Only this project; every project when left out.
    pub(super) project: Option<String>,
    pub(super) dry_run: bool,
}

impl WorktreesRequestWire {
    /// The request of `call` for `project`.
    pub(super) fn of(call: String, project: Option<&ProjectName>, dry_run: bool) -> Self {
        Self {
            call,
            project: project.map(|name| name.as_str().to_owned()),
            dry_run,
        }
    }

    /// The project asked for.
    pub(super) fn project(&self) -> Result<Option<ProjectName>, Invalid> {
        self.project
            .as_ref()
            .map(|name| ProjectName::new(name.as_str()).map_err(|error| Invalid(error.to_string())))
            .transpose()
    }
}

/// One event of `POST /clean` and `POST /worktrees`: the end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum RemovalEvent {
    /// The removal ended; what the command shows.
    Ended { shown: RenderedDto },
    /// The removal failed, or the daemon stopped before it was done.
    Failed { error: Vec<String> },
}

/// `POST /config`: the settings the daemon was started with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(super) struct ConfigRequest {
    /// Name the layer each value came from.
    pub(super) origin: bool,
}
