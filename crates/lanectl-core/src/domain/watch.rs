//! What the daemon sees and does, and the record that it is running.
//!
//! These are records of the daemon's own life. They have no job, so they are
//! kept apart from [`event::Event`](super::event::Event), whose rule is one
//! event per change of one job; a [`WatchEvent`] is never about a job, and a
//! job's history never mentions the daemon.
//!
//! ```text
//!   DaemonStarted ──> (rounds, each moving DaemonBeat::beat_at) ──> DaemonStopped
//!                      │ the guard, when a sighting changes
//!                      ├──> StraySeen (flagged) ... StrayCleared (ended, with the reason)
//!                      ├──> StopAsked (a request to stop was sent) ... ProcessStopped (it is gone)
//!                      │    | StopDenied (it could not be asked)
//!                      │    (each of these five carries the Place its sighting was first seen at,
//!                      │     and the Origin of its sighting: a stray of its own, or below a stray)
//!                      │ the health check, when a resource's state changes
//!                      ├──> GaugeAlert (first or repeated) ... GaugeRecovered
//!                      ├──> ProbeFailing ... ProbeBack
//!                      │ the reaction loop, for each order it takes (an alert's, or a schedule's)
//!                      ├──> ReactionRan (a command, and how it ended) | ReactionSkipped (and why)
//!                      │    | ReactionPreempted (an order cut short by a critical alert, and by which)
//!                      │    | ReactionAbandoned (a reclaim left running at the stop)
//!                      │    | ReactionTimedOut (a reaction stopped because its time limit came)
//!                      │ the reclaim of space (`lanectl clean`, a `do = "clean"` of an alert or a schedule)
//!                      ├──> SpaceRemoved (each occupant it tried, what came of it, what the disk freed)
//!                      │    then SpaceReclaimed (the need, how many it tried, what the disk freed, how long it took)
//!                      │    then NeedUnmet (only when less is free than it was to leave)
//!                      │ the census, for what it found
//!                      ├──> DiskUnaccounted (a large directory, new or grown)
//!                      │ an older history
//!                      ├──> Retired (an event of a kind this version no longer has: its kind and time)
//!                      │ `lanectl keep` and `lanectl unkeep`, and the keep round of the slow loop
//!                      │ `lanectl worktrees`, and a schedule's `{ do = "worktrees" }`
//!                      ├──> WorktreeRemoved (a git worktree that was removed; never a dry run, a
//!                      │    refusal of git or a worktree that was kept: those are in the report)
//!                      ├──> WorkspaceKept (a place declared, and how it ends)
//!                      │    | WorkspaceUnkept (a declaration taken back, or lapsed after its idle span)
//!                      │ the push loop, for each command of a push rule that did not deliver
//!                      └──> PushFailed (the event's Seq, the rule, and PushFailure: not started, failed,
//!                           timed out or end unknown; WatchKind::push_standing keeps it from being pushed)
//!
//!   DaemonBeat { holder, started_at, beat_at }   the running daemon, and its last round
//!
//!   DaemonRun { of: RunOf { holder, started_at }, version, program: ProgramSeen }
//!        │         made with DaemonStarted, in the same write, and kept for as long as the daemon runs
//!        └─ program: ProgramSeen { shown, mark: Read(text) | Missing | Unread }
//!              ProgramMatch::of(recorded, mark now) ──> Same | Replaced | Gone | Unknown
//! ```
//!
//! # Invariants
//!
//! - A [`DaemonBeat`] always names a process: it is made from a
//!   [`ProcessIdentity`], the daemon's own.
//! - A [`DaemonRun`] holds the daemon's program and version and which daemon
//!   wrote it, and nothing about its settings: the daemon answers `status`
//!   itself, so its settings are the ones it runs with.
//! - A [`Mark`] says only whether two files are the same or not: how it is made
//!   (size and time, or anything else) is the adapter's, and this module
//!   compares. A file that is not there ([`Mark::Missing`]) and a file that
//!   could not be read ([`Mark::Unread`]) are different marks.
//!   [`ProgramMatch::of`] is the one place that decides whether a program
//!   file is still the one the daemon started as.
//! - The beat is not a lock: it says when the daemon started and last
//!   finished a round, and nothing in it decides whether a daemon may start.
//! - The time of the last round never moves backwards, whatever the clock
//!   does.
//! - A [`Seq`] is the place of an event in the order they were appended in; the
//!   store gives it and nothing here makes one up. Whether a push rule may name
//!   a kind of event is [`WatchKind::push_standing`], in one `match` that has no
//!   wildcard, so a kind that is added has to be classified.

use std::fmt;

use super::census::DirPath;
use super::cleanup::{KeepEnd, KeepPath};
use super::guard::{Origin, Place, SightingEnd, StopKind};
use super::health::{
    Alarm, Bytes, GaugeId, ReactionOwner, ReactionWhat, ReadingNote, ScheduleName, SkipReason,
};
use super::ids::{OwnerName, PushName, RecipeName};
use super::job::{ChildExit, CommandLine, RunOutcome, SpawnFailure};
use super::names::named;
use super::owner::{Evidence, Owner, ProcessIdentity};
use super::space::{Band, Kind, Pressure, RemovalOutcome};
use super::time::{Span, Timestamp};
use super::worktree::{BranchName, ProjectName};

/// One thing the daemon did or saw, with its time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum WatchEvent {
    /// The daemon started.
    DaemonStarted {
        /// When it started.
        at: Timestamp,
    },
    /// The daemon ended on a signal.
    DaemonStopped {
        /// When it stopped.
        at: Timestamp,
    },
    /// The guard flagged a build that no lease covers, after it had been seen
    /// so for the confirming time.
    StraySeen {
        /// When it was flagged.
        at: Timestamp,
        /// The process.
        process: ProcessIdentity,
        /// The recipe whose heavy pattern it matched.
        recipe: RecipeName,
        /// Where it was found when it was first seen, copied from the
        /// sighting when the event is made.
        place: Place,
        /// How the process came to be followed, copied from the sighting.
        origin: Origin,
    },
    /// A flagged build is no longer outside a lease, or the guard no longer
    /// follows it.
    StrayCleared {
        /// When the sighting ended.
        at: Timestamp,
        /// The process.
        process: ProcessIdentity,
        /// Why it ended.
        reason: SightingEnd,
        /// Where it was found when it was first seen.
        place: Place,
        /// How the process came to be followed, copied from the sighting.
        origin: Origin,
    },
    /// The guard asked a build that no lease covers to stop, and the request
    /// was sent.
    StopAsked {
        /// When the request was recorded.
        at: Timestamp,
        /// The process.
        process: ProcessIdentity,
        /// How it was asked.
        kind: StopKind,
        /// Where it was found when it was first seen.
        place: Place,
        /// How the process came to be followed, copied from the sighting.
        origin: Origin,
    },
    /// The guard could not ask a build to stop: it was not allowed to, or the
    /// process is not one that may be a target.
    StopDenied {
        /// When the answer was recorded.
        at: Timestamp,
        /// The process.
        process: ProcessIdentity,
        /// How it was to be asked.
        kind: StopKind,
        /// Where it was found when it was first seen.
        place: Place,
        /// How the process came to be followed, copied from the sighting.
        origin: Origin,
    },
    /// A build the guard asked to stop is gone.
    ProcessStopped {
        /// When the guard saw that it was gone.
        at: Timestamp,
        /// The process.
        process: ProcessIdentity,
        /// The last kind of stop it was asked.
        by: StopKind,
        /// Where it was found when it was first seen.
        place: Place,
        /// How the process came to be followed, copied from the sighting.
        origin: Origin,
    },
    /// A resource has been short for its holding time, or still is at the
    /// repeat interval.
    GaugeAlert {
        /// When the reading was taken.
        at: Timestamp,
        /// Which resource, and which level of its rule.
        alarm: Alarm,
        /// What was read, as an event writes it down.
        reading: ReadingNote,
        /// Whether this repeats an alert already recorded for the same
        /// shortage.
        repeat: bool,
    },
    /// A resource that was alerting is past its leaving limit.
    GaugeRecovered {
        /// When the reading was taken.
        at: Timestamp,
        /// Which resource, and which level of its rule.
        alarm: Alarm,
        /// What was read, as an event writes it down.
        reading: ReadingNote,
    },
    /// A resource could not be read for its holding time.
    ProbeFailing {
        /// When the failing was reported.
        at: Timestamp,
        /// Which resource.
        gauge: GaugeId,
    },
    /// A resource whose failing was reported could be read again.
    ProbeBack {
        /// When it was read.
        at: Timestamp,
        /// Which resource.
        gauge: GaugeId,
    },
    /// A command an alert or a schedule asked for was run.
    ReactionRan {
        /// When it ended, or when it could not be started.
        at: Timestamp,
        /// Whose order asked for it: the resource whose alert, or the schedule.
        owner: ReactionOwner,
        /// The command.
        command: CommandLine,
        /// How it ended, or that it was never started.
        outcome: RunOutcome,
    },
    /// An order that an alert or a schedule made was not run.
    ReactionSkipped {
        /// When it was left out.
        at: Timestamp,
        /// Whose order it was.
        owner: ReactionOwner,
        /// Why.
        reason: SkipReason,
    },
    /// An order that was running was cut short because a critical alert is
    /// waiting: what it was running was told to stop, and the steps it had not
    /// started are left out (one [`ReactionSkipped`](WatchEvent::ReactionSkipped)
    /// with [`SkipReason::Preempted`] says so, when there are any). An alert's
    /// order is made again at the next round while its level alerts; a
    /// schedule's waits for its next period.
    ReactionPreempted {
        /// When the order was found cut short.
        at: Timestamp,
        /// Whose order it was.
        owner: ReactionOwner,
        /// The critical alert whose order cut it short.
        by: Alarm,
    },
    /// A cleaning that was running when the daemon was told to stop was given
    /// up, because the grace period was over. Its hold on the workspace is left
    /// to end by itself.
    ReactionAbandoned {
        /// When it was given up.
        at: Timestamp,
        /// Whose order asked for it.
        owner: ReactionOwner,
    },
    /// A reaction ran as long as its time limit allows and was told to stop: a
    /// command is sent the signal of a stop, a cleaning is cancelled. How a
    /// command ended is a [`ReactionRan`](WatchEvent::ReactionRan) of its own.
    ReactionTimedOut {
        /// When it was recorded: once the reaction the limit stopped had
        /// ended (a command after its grace period at most, a cleaning once
        /// it returned), not the moment the limit came.
        at: Timestamp,
        /// Whose order asked for it.
        owner: ReactionOwner,
        /// What was stopped.
        what: ReactionWhat,
    },
    /// Someone asked that the build output of a place stay (`lanectl keep`).
    /// A place declared again by the same owner is another event, with the new
    /// end.
    WorkspaceKept {
        /// When it was declared.
        at: Timestamp,
        /// The place.
        path: KeepPath,
        /// Who asked.
        by: OwnerName,
        /// How it ends.
        end: KeepEnd,
    },
    /// A declaration that the build output of a place stays was removed:
    /// its owner took it back (`lanectl unkeep`), or the daemon found that
    /// its place had gone unused for its idle span. Only a declaration that
    /// was there is an event.
    WorkspaceUnkept {
        /// When it was removed.
        at: Timestamp,
        /// The place.
        path: KeepPath,
        /// Whose declaration was removed.
        by: OwnerName,
        /// `None` when its owner took it back; the idle span of the keep when
        /// the daemon removed it because its place went unused for that long.
        lapsed: Option<Span>,
    },
    /// A git worktree was removed. Only a removal that happened is an event:
    /// what a dry run would remove, what was kept and what git refused are in
    /// the report of the run, not here.
    WorktreeRemoved {
        /// When git had removed it.
        at: Timestamp,
        /// The project it belonged to.
        project: ProjectName,
        /// Where it was, as git showed it.
        path: String,
        /// The branch it had checked out, when it had one (the branch is not
        /// removed).
        branch: Option<BranchName>,
    },
    /// A push rule's command could not be run for an event, or did not end
    /// well. The event is not delivered again.
    PushFailed {
        /// When it was recorded.
        at: Timestamp,
        /// The event the command was run for.
        seq: Seq,
        /// The rule whose command it was.
        rule: PushName,
        /// What went wrong.
        why: PushFailure,
    },
    /// The census found a large directory, new or grown by the census's
    /// `min_growth` since it was last reported. The census only reads: nothing
    /// is removed for it.
    DiskUnaccounted {
        /// When the census was made.
        at: Timestamp,
        /// The directory.
        dir: DirPath,
        /// What it holds.
        residual: Bytes,
        /// What it was when it was last reported; none when it is new.
        reported_before: Option<Bytes>,
    },
    /// A reclaim of space removed an occupant, or part of it, or could not.
    /// One event for each occupant it picked and tried; a dry run and a
    /// survey remove nothing and have none.
    SpaceRemoved {
        /// When the removal ended.
        at: Timestamp,
        /// Where the occupant was.
        location: String,
        /// What it was.
        kind: Kind,
        /// Its band when it was picked.
        band: Band,
        /// What the disk says the removal freed (the free space after it less
        /// before it); none when that could not be read, and in a record an
        /// earlier version wrote (it wrote a size it measured instead).
        #[cfg_attr(feature = "infra", serde(default))]
        freed: Option<Bytes>,
        /// What came of the removal.
        outcome: RemovalOutcome,
    },
    /// A reclaim of space ended: what was wanted, what it picked, and what
    /// the disk says was freed. A reclaim that found nothing needed is one
    /// too, with nothing picked.
    SpaceReclaimed {
        /// When it ended.
        at: Timestamp,
        /// How far it was allowed to reach.
        pressure: Pressure,
        /// How much was wanted.
        need: Bytes,
        /// How many occupants it tried to remove: it stops as soon as the
        /// disk has what was wanted.
        picked: u32,
        /// What the disk says was freed; none when the free space could not
        /// be read before and after.
        freed: Option<Bytes>,
        /// How long it took, from its start to its end; none in a record an
        /// earlier version wrote.
        #[cfg_attr(feature = "infra", serde(default))]
        took: Option<Span>,
    },
    /// A reclaim of space ended with less free space than it was to leave:
    /// the bands its pressure reaches ran out, or what it picked could not
    /// all be removed. Recorded after its [`SpaceReclaimed`](Self::SpaceReclaimed).
    NeedUnmet {
        /// When it was found.
        at: Timestamp,
        /// How far the reclaim was allowed to reach.
        pressure: Pressure,
        /// How much was wanted.
        need: Bytes,
        /// How much is still short.
        short: Bytes,
    },
    /// An event of a kind this version no longer has (the cleaning of
    /// workspaces, the sweeps, the holdings and the work copies of earlier
    /// versions), as the store reads it from an older history: its kind and
    /// its time, and nothing else. Nothing makes one now.
    Retired {
        /// When it happened.
        at: Timestamp,
        /// The kind it was written with.
        kind: String,
    },
}

/// The place of a watch event in the order they were appended in. The store
/// assigns it; it only grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Seq(i64);

impl Seq {
    /// The place before every event.
    pub const ZERO: Self = Self(0);

    /// The event at place `number`.
    pub const fn new(number: i64) -> Self {
        Self(number)
    }

    /// The number.
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for Seq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// Why the command of a push rule did not deliver an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum PushFailure {
    /// The command could not be started.
    NotStarted(SpawnFailure),
    /// It ended with a status other than 0, or by a signal nobody sent.
    Failed(ChildExit),
    /// Its time limit came; it was told to stop, and ended this way.
    TimedOut(ChildExit),
    /// How it ended could not be learned.
    EndUnknown,
}

/// Whether the push loop may run a command for an event of a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushStanding {
    /// A rule may name the kind.
    Pushable,
    /// The event is the daemon's own start or stop: a command run for it
    /// would be started by a daemon that is not there when it stops.
    OwnLife,
    /// The event is the result of a push: running a command for it would make
    /// a loop.
    PushResult,
}

named! {
    /// The kind of a [`WatchEvent`], without what the event carries.
    ///
    /// This is the one place the names of the kinds are spelt. The name of a
    /// kind is the `kind` the store writes an event with (a test of the store
    /// checks each) and what
    /// `log --kind` takes, so [`name`](Self::name) never changes for a kind
    /// that exists. [`ALL`](Self::ALL) lists the kinds in the order the record
    /// lists them.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub enum WatchKind {
        /// [`WatchEvent::DaemonStarted`].
        DaemonStarted => "daemon_started",
        /// [`WatchEvent::DaemonStopped`].
        DaemonStopped => "daemon_stopped",
        /// [`WatchEvent::StraySeen`].
        StraySeen => "stray_seen",
        /// [`WatchEvent::StrayCleared`].
        StrayCleared => "stray_cleared",
        /// [`WatchEvent::StopAsked`].
        StopAsked => "stop_asked",
        /// [`WatchEvent::StopDenied`].
        StopDenied => "stop_denied",
        /// [`WatchEvent::ProcessStopped`].
        ProcessStopped => "process_stopped",
        /// [`WatchEvent::GaugeAlert`].
        GaugeAlert => "gauge_alert",
        /// [`WatchEvent::GaugeRecovered`].
        GaugeRecovered => "gauge_recovered",
        /// [`WatchEvent::ProbeFailing`].
        ProbeFailing => "probe_failing",
        /// [`WatchEvent::ProbeBack`].
        ProbeBack => "probe_back",
        /// [`WatchEvent::ReactionRan`].
        ReactionRan => "reaction_ran",
        /// [`WatchEvent::ReactionSkipped`].
        ReactionSkipped => "reaction_skipped",
        /// [`WatchEvent::ReactionAbandoned`].
        ReactionAbandoned => "reaction_abandoned",
        /// [`WatchEvent::ReactionTimedOut`].
        ReactionTimedOut => "reaction_timed_out",
        /// [`WatchEvent::WorkspaceKept`].
        WorkspaceKept => "workspace_kept",
        /// [`WatchEvent::WorkspaceUnkept`].
        WorkspaceUnkept => "workspace_unkept",
        /// [`WatchEvent::WorktreeRemoved`].
        WorktreeRemoved => "worktree_removed",
        /// [`WatchEvent::PushFailed`].
        PushFailed => "push_failed",
        /// [`WatchEvent::DiskUnaccounted`].
        DiskUnaccounted => "disk_unaccounted",
        /// [`WatchEvent::ReactionPreempted`].
        ReactionPreempted => "reaction_preempted",
        /// [`WatchEvent::SpaceRemoved`].
        SpaceRemoved => "space_removed",
        /// [`WatchEvent::SpaceReclaimed`].
        SpaceReclaimed => "space_reclaimed",
        /// [`WatchEvent::NeedUnmet`].
        NeedUnmet => "need_unmet",
        /// [`WatchEvent::Retired`].
        Retired => "retired",
    }
}

impl WatchKind {
    /// Whether a push rule may name this kind. The one place that says so:
    /// the rules that match an event and the check of a rule's kinds both
    /// ask it, and a kind added to the enum has to be put in one of the three
    /// here.
    pub const fn push_standing(self) -> PushStanding {
        match self {
            Self::DaemonStarted | Self::DaemonStopped => PushStanding::OwnLife,
            Self::PushFailed => PushStanding::PushResult,
            Self::StraySeen
            | Self::StrayCleared
            | Self::StopAsked
            | Self::StopDenied
            | Self::ProcessStopped
            | Self::GaugeAlert
            | Self::GaugeRecovered
            | Self::ProbeFailing
            | Self::ProbeBack
            | Self::ReactionRan
            | Self::ReactionSkipped
            | Self::ReactionPreempted
            | Self::ReactionAbandoned
            | Self::ReactionTimedOut
            | Self::WorkspaceKept
            | Self::WorkspaceUnkept
            | Self::WorktreeRemoved
            | Self::DiskUnaccounted
            | Self::SpaceRemoved
            | Self::SpaceReclaimed
            | Self::NeedUnmet
            | Self::Retired => PushStanding::Pushable,
        }
    }
}

impl WatchEvent {
    /// A schedule's order that the reaction loop could not take, because it
    /// was busy. The one place a [`SkipReason::Busy`] is made for an owner: an
    /// alert's order is made again at every round while its level alerts, so
    /// it is not said; only a schedule has this.
    pub fn schedule_busy(at: Timestamp, name: ScheduleName) -> Self {
        Self::ReactionSkipped {
            at,
            owner: ReactionOwner::Schedule(name),
            reason: SkipReason::Busy,
        }
    }

    /// The kind of this event.
    pub fn kind(&self) -> WatchKind {
        match self {
            Self::DaemonStarted { .. } => WatchKind::DaemonStarted,
            Self::DaemonStopped { .. } => WatchKind::DaemonStopped,
            Self::StraySeen { .. } => WatchKind::StraySeen,
            Self::StrayCleared { .. } => WatchKind::StrayCleared,
            Self::StopAsked { .. } => WatchKind::StopAsked,
            Self::StopDenied { .. } => WatchKind::StopDenied,
            Self::ProcessStopped { .. } => WatchKind::ProcessStopped,
            Self::GaugeAlert { .. } => WatchKind::GaugeAlert,
            Self::GaugeRecovered { .. } => WatchKind::GaugeRecovered,
            Self::ProbeFailing { .. } => WatchKind::ProbeFailing,
            Self::ProbeBack { .. } => WatchKind::ProbeBack,
            Self::ReactionRan { .. } => WatchKind::ReactionRan,
            Self::ReactionSkipped { .. } => WatchKind::ReactionSkipped,
            Self::ReactionPreempted { .. } => WatchKind::ReactionPreempted,
            Self::ReactionAbandoned { .. } => WatchKind::ReactionAbandoned,
            Self::ReactionTimedOut { .. } => WatchKind::ReactionTimedOut,
            Self::WorkspaceKept { .. } => WatchKind::WorkspaceKept,
            Self::WorkspaceUnkept { .. } => WatchKind::WorkspaceUnkept,
            Self::WorktreeRemoved { .. } => WatchKind::WorktreeRemoved,
            Self::PushFailed { .. } => WatchKind::PushFailed,
            Self::DiskUnaccounted { .. } => WatchKind::DiskUnaccounted,
            Self::SpaceRemoved { .. } => WatchKind::SpaceRemoved,
            Self::SpaceReclaimed { .. } => WatchKind::SpaceReclaimed,
            Self::NeedUnmet { .. } => WatchKind::NeedUnmet,
            Self::Retired { .. } => WatchKind::Retired,
        }
    }

    /// Where the process this event is about was found, for the events of the
    /// guard that have a process; `None` for every other event.
    pub fn place(&self) -> Option<&Place> {
        match self {
            Self::StraySeen { place, .. }
            | Self::StrayCleared { place, .. }
            | Self::StopAsked { place, .. }
            | Self::StopDenied { place, .. }
            | Self::ProcessStopped { place, .. } => Some(place),
            _ => None,
        }
    }

    /// How the process this event is about came to be followed, for the events
    /// of the guard that have a process; `None` for every other event.
    pub fn origin(&self) -> Option<Origin> {
        match self {
            Self::StraySeen { origin, .. }
            | Self::StrayCleared { origin, .. }
            | Self::StopAsked { origin, .. }
            | Self::StopDenied { origin, .. }
            | Self::ProcessStopped { origin, .. } => Some(*origin),
            _ => None,
        }
    }

    /// When it happened.
    pub fn at(&self) -> Timestamp {
        match self {
            Self::DaemonStarted { at }
            | Self::DaemonStopped { at }
            | Self::StraySeen { at, .. }
            | Self::StrayCleared { at, .. }
            | Self::StopAsked { at, .. }
            | Self::StopDenied { at, .. }
            | Self::ProcessStopped { at, .. }
            | Self::GaugeAlert { at, .. }
            | Self::GaugeRecovered { at, .. }
            | Self::ProbeFailing { at, .. }
            | Self::ProbeBack { at, .. }
            | Self::ReactionRan { at, .. }
            | Self::ReactionSkipped { at, .. }
            | Self::ReactionPreempted { at, .. }
            | Self::ReactionAbandoned { at, .. }
            | Self::ReactionTimedOut { at, .. }
            | Self::WorkspaceKept { at, .. }
            | Self::WorkspaceUnkept { at, .. }
            | Self::WorktreeRemoved { at, .. }
            | Self::PushFailed { at, .. }
            | Self::DiskUnaccounted { at, .. }
            | Self::SpaceRemoved { at, .. }
            | Self::SpaceReclaimed { at, .. }
            | Self::NeedUnmet { at, .. }
            | Self::Retired { at, .. } => *at,
        }
    }
}

/// The daemon that runs: its process, when it started, and when it last
/// finished a round.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct DaemonBeat {
    holder: Owner,
    started_at: Timestamp,
    beat_at: Timestamp,
}

impl DaemonBeat {
    /// The beat of a daemon that starts now: its last round is the start.
    pub fn start(name: OwnerName, process: ProcessIdentity, now: Timestamp) -> Self {
        Self {
            holder: Owner::new(name, Evidence::process(process)),
            started_at: now,
            beat_at: now,
        }
    }

    /// The beat after a round that finished at `now`. The time never moves
    /// backwards: a clock that stepped back leaves the last round where it
    /// was.
    #[must_use]
    pub fn round(self, now: Timestamp) -> Self {
        Self {
            beat_at: self.beat_at.max(now),
            ..self
        }
    }

    /// The daemon as an owner: its name and the process that proves it runs.
    pub fn holder(&self) -> &Owner {
        &self.holder
    }

    /// The process of the daemon.
    pub fn process(&self) -> Option<ProcessIdentity> {
        self.holder.evidence().identities().next().copied()
    }

    /// When the daemon started.
    pub fn started_at(&self) -> Timestamp {
        self.started_at
    }

    /// When the daemon last finished a round; the start time before the first.
    pub fn beat_at(&self) -> Timestamp {
        self.beat_at
    }
}

/// What a file looked like when it was looked at, as an adapter makes it. Two
/// marks are equal when the adapter takes the files to be the same.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Mark {
    /// The file was read; this is what it looked like.
    Read(String),
    /// There was no such file.
    Missing,
    /// The file could not be looked at (the reason is the adapter's to log).
    Unread,
}

/// The program a daemon runs as: the path it is shown by, and what the file
/// looked like when the daemon started.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ProgramSeen {
    /// The path of the executable, as text.
    pub shown: String,
    /// What the file looked like.
    pub mark: Mark,
}

/// Whether the program a daemon started as is the file there is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ProgramMatch {
    /// The file looks as it did when the daemon started.
    Same,
    /// The file looks different: it was replaced after the daemon started, and
    /// the daemon still runs the old program.
    Replaced,
    /// There is no file there now: the daemon runs a program that is gone.
    Gone,
    /// Nothing can be said: one of the two could not be looked at, or the file
    /// was not there when the daemon started.
    Unknown,
}

impl ProgramMatch {
    /// Compares what the daemon recorded of its program with the `now` mark of
    /// the same path. A file that was missing at the start, or either mark that
    /// could not be read, is [`ProgramMatch::Unknown`]; the file missing now is
    /// [`ProgramMatch::Gone`].
    pub fn of(recorded: &ProgramSeen, now: &Mark) -> Self {
        match (&recorded.mark, now) {
            (Mark::Unread | Mark::Missing, _) | (_, Mark::Unread) => Self::Unknown,
            (Mark::Read(_), Mark::Missing) => Self::Gone,
            (Mark::Read(then), Mark::Read(now)) if then == now => Self::Same,
            (Mark::Read(_), Mark::Read(_)) => Self::Replaced,
        }
    }
}

/// Which daemon a [`DaemonRun`] was written by: the same two values the beat
/// of that daemon starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct RunOf {
    /// The daemon's name and process.
    pub holder: Owner,
    /// When it started.
    pub started_at: Timestamp,
}

/// What a daemon recorded about itself when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct DaemonRun {
    /// The daemon that wrote it.
    pub of: RunOf,
    /// The version of the program.
    pub version: String,
    /// The program, and what it looked like.
    pub program: ProgramSeen,
}

impl DaemonRun {
    /// The record of the daemon whose beat is `beat`.
    pub fn of_beat(beat: &DaemonBeat, version: String, program: ProgramSeen) -> Self {
        Self {
            of: RunOf {
                holder: beat.holder().clone(),
                started_at: beat.started_at(),
            },
            version,
            program,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::{DiskSlot, Level};
    use crate::domain::job::ChildExit;
    use crate::domain::testkit::{at, name, pid};

    fn warning(gauge: GaugeId) -> Alarm {
        Alarm {
            gauge,
            level: Level::Warning,
        }
    }

    fn disk_owner() -> ReactionOwner {
        ReactionOwner::Gauge(warning(GaugeId::Disk(DiskSlot::Main)))
    }

    fn beat() -> DaemonBeat {
        DaemonBeat::start(name("lanectl-daemon"), pid(7, 10), at(100))
    }

    #[test]
    fn every_watch_event_reports_its_time() {
        assert_eq!(WatchEvent::DaemonStarted { at: at(1) }.at(), at(1));
        assert_eq!(WatchEvent::DaemonStopped { at: at(2) }.at(), at(2));
        let seen = WatchEvent::StraySeen {
            at: at(3),
            process: pid(5, 1),
            recipe: crate::domain::testkit::recipe_name("cargo"),
            place: Place::NotRecorded,
            origin: Origin::Itself,
        };
        assert_eq!(seen.at(), at(3));
        let cleared = WatchEvent::StrayCleared {
            at: at(4),
            process: pid(5, 1),
            reason: SightingEnd::ExitedItself,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        };
        assert_eq!(cleared.at(), at(4));
        let reading = ReadingNote::MemoryAvailable(Bytes::new(1));
        let events = [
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
                owner: disk_owner(),
                command: CommandLine::new("true", Vec::new()),
                outcome: RunOutcome::Completed(ChildExit::Exited(0)),
            },
            WatchEvent::ReactionSkipped {
                at: at(10),
                owner: disk_owner(),
                reason: SkipReason::Busy,
            },
            WatchEvent::ReactionAbandoned {
                at: at(11),
                owner: disk_owner(),
            },
            WatchEvent::StopAsked {
                at: at(12),
                process: pid(5, 1),
                kind: StopKind::Graceful,
                place: Place::NotRecorded,
                origin: Origin::Itself,
            },
            WatchEvent::StopDenied {
                at: at(13),
                process: pid(5, 1),
                kind: StopKind::Forced,
                place: Place::NotRecorded,
                origin: Origin::Itself,
            },
            WatchEvent::ProcessStopped {
                at: at(14),
                process: pid(5, 1),
                by: StopKind::Forced,
                place: Place::NotRecorded,
                origin: Origin::Itself,
            },
        ];
        for (event, secs) in events.iter().zip(5..) {
            assert_eq!(event.at(), at(secs));
        }
        let started = WatchEvent::DaemonStarted { at: at(1) };
        let stopped = WatchEvent::DaemonStopped { at: at(2) };
        let kept = WatchEvent::WorkspaceKept {
            at: at(15),
            path: KeepPath::new("/work/ws").unwrap(),
            by: name("user"),
            end: KeepEnd::Never,
        };
        let unkept = WatchEvent::WorkspaceUnkept {
            at: at(16),
            path: KeepPath::new("/work/ws").unwrap(),
            by: name("user"),
            lapsed: None,
        };
        let timed_out = WatchEvent::ReactionTimedOut {
            at: at(17),
            owner: disk_owner(),
            what: ReactionWhat::Clean,
        };
        let removed = WatchEvent::WorktreeRemoved {
            at: at(18),
            project: ProjectName::new("webapp").unwrap(),
            path: "/work/trees/a".to_owned(),
            branch: None,
        };
        let push_failed = WatchEvent::PushFailed {
            at: at(19),
            seq: Seq::new(7),
            rule: PushName::new("tell-agents").unwrap(),
            why: PushFailure::EndUnknown,
        };
        let unaccounted = WatchEvent::DiskUnaccounted {
            at: at(20),
            dir: DirPath::new("/home/me/.cache").unwrap(),
            residual: Bytes::new(3 << 30),
            reported_before: None,
        };
        let preempted = WatchEvent::ReactionPreempted {
            at: at(21),
            owner: disk_owner(),
            by: warning(GaugeId::Swap),
        };
        let space_removed = WatchEvent::SpaceRemoved {
            at: at(22),
            location: "/work/ws/target".to_owned(),
            kind: Kind::CargoTarget,
            band: Band::Stale,
            freed: Some(Bytes::new(2 << 30)),
            outcome: RemovalOutcome::Removed,
        };
        let reclaimed = WatchEvent::SpaceReclaimed {
            at: at(23),
            pressure: Pressure::Warning,
            need: Bytes::new(4 << 30),
            picked: 1,
            freed: Some(Bytes::new(2 << 30)),
            took: Some(Span::from_secs(12)),
        };
        let unmet = WatchEvent::NeedUnmet {
            at: at(24),
            pressure: Pressure::Warning,
            need: Bytes::new(4 << 30),
            short: Bytes::new(2 << 30),
        };
        let retired = WatchEvent::Retired {
            at: at(25),
            kind: "sweep_ran".to_owned(),
        };
        let mut every: Vec<&WatchEvent> = events
            .iter()
            .chain([
                &started,
                &stopped,
                &seen,
                &cleared,
                &kept,
                &unkept,
                &timed_out,
                &removed,
                &push_failed,
                &unaccounted,
                &preempted,
                &space_removed,
                &reclaimed,
                &unmet,
                &retired,
            ])
            .collect();
        every.sort_by_key(|event| event.at());
        let times: Vec<Timestamp> = every.iter().map(|event| event.at()).collect();
        let expected: Vec<Timestamp> = (1..=25).map(at).collect();
        assert_eq!(times, expected, "one event for each time 1 to 25");
        let kinds: Vec<WatchKind> = every.into_iter().map(WatchEvent::kind).collect();
        let mut sorted = kinds;
        sorted.sort_unstable();
        let mut all = WatchKind::ALL.to_vec();
        all.sort_unstable();
        assert_eq!(sorted, all, "the sample has every kind once");
    }

    /// The names the store keeps and `log --kind` takes, in the order of
    /// [`WatchKind::ALL`]. They are written out here on purpose: this list is
    /// what fixes the stored names, so a change to `WatchKind::name` has to
    /// change it too. The kinds of the old cleaning are gone; the store reads
    /// an event of one as [`WatchEvent::Retired`].
    const STORED_NAMES: [&str; 25] = [
        "daemon_started",
        "daemon_stopped",
        "stray_seen",
        "stray_cleared",
        "stop_asked",
        "stop_denied",
        "process_stopped",
        "gauge_alert",
        "gauge_recovered",
        "probe_failing",
        "probe_back",
        "reaction_ran",
        "reaction_skipped",
        "reaction_abandoned",
        "reaction_timed_out",
        "workspace_kept",
        "workspace_unkept",
        "worktree_removed",
        "push_failed",
        "disk_unaccounted",
        "reaction_preempted",
        "space_removed",
        "space_reclaimed",
        "need_unmet",
        "retired",
    ];

    #[test]
    fn the_names_of_the_kinds_are_the_names_the_store_keeps() {
        let names: Vec<&str> = WatchKind::ALL.iter().map(|kind| kind.name()).collect();
        assert_eq!(names, STORED_NAMES);
    }

    #[test]
    fn only_a_schedule_is_ever_skipped_for_being_busy() {
        let name = ScheduleName::new("free").unwrap();
        assert_eq!(
            WatchEvent::schedule_busy(at(5), name.clone()),
            WatchEvent::ReactionSkipped {
                at: at(5),
                owner: ReactionOwner::Schedule(name),
                reason: SkipReason::Busy,
            }
        );
    }

    #[test]
    fn only_the_daemon_s_own_life_and_the_result_of_a_push_cannot_be_pushed() {
        for kind in WatchKind::ALL {
            let expected = match kind {
                WatchKind::DaemonStarted | WatchKind::DaemonStopped => PushStanding::OwnLife,
                WatchKind::PushFailed => PushStanding::PushResult,
                _ => PushStanding::Pushable,
            };
            assert_eq!(kind.push_standing(), expected, "{kind:?}");
        }
    }

    #[test]
    fn a_kind_is_read_back_from_its_name_and_an_unknown_name_is_no_kind() {
        for kind in WatchKind::ALL {
            assert_eq!(WatchKind::from_name(kind.name()), Some(kind));
        }
        assert_eq!(WatchKind::from_name("job_queued"), None);
        assert_eq!(WatchKind::from_name(""), None);
        assert_eq!(WatchKind::from_name("Daemon_Started"), None);
    }

    #[test]
    fn a_new_beat_names_its_process_and_has_its_start_as_the_last_round() {
        let beat = beat();
        assert_eq!(beat.holder().name().as_str(), "lanectl-daemon");
        assert_eq!(beat.process(), Some(pid(7, 10)));
        assert_eq!(beat.started_at(), at(100));
        assert_eq!(beat.beat_at(), at(100));
    }

    #[test]
    fn a_round_moves_the_last_round_and_not_the_start() {
        let beat = beat().round(at(160));
        assert_eq!(beat.started_at(), at(100));
        assert_eq!(beat.beat_at(), at(160));
    }

    #[test]
    fn a_clock_that_stepped_back_leaves_the_last_round_where_it_was() {
        let beat = beat().round(at(160)).round(at(120));
        assert_eq!(beat.beat_at(), at(160));
    }

    fn seen_program(mark: Mark) -> ProgramSeen {
        ProgramSeen {
            shown: "/abs/path/bin/lanectl".to_owned(),
            mark,
        }
    }

    #[test]
    fn a_record_names_the_daemon_of_its_beat() {
        let run = DaemonRun::of_beat(
            &beat(),
            "0.1.0".to_owned(),
            seen_program(Mark::Read("1:2".to_owned())),
        );
        assert_eq!(run.of.holder, *beat().holder());
        assert_eq!(run.of.started_at, beat().started_at());
    }

    #[test]
    fn a_program_whose_file_looks_the_same_is_the_same() {
        let recorded = seen_program(Mark::Read("1:2".to_owned()));
        assert_eq!(
            ProgramMatch::of(&recorded, &Mark::Read("1:2".to_owned())),
            ProgramMatch::Same
        );
    }

    #[test]
    fn a_program_whose_file_looks_different_was_replaced() {
        let recorded = seen_program(Mark::Read("1:2".to_owned()));
        assert_eq!(
            ProgramMatch::of(&recorded, &Mark::Read("1:3".to_owned())),
            ProgramMatch::Replaced
        );
    }

    #[test]
    fn a_program_whose_file_is_not_there_now_is_gone() {
        let recorded = seen_program(Mark::Read("1:2".to_owned()));
        assert_eq!(
            ProgramMatch::of(&recorded, &Mark::Missing),
            ProgramMatch::Gone
        );
    }

    #[test]
    fn a_program_is_unknown_when_either_mark_could_not_be_read() {
        let read = seen_program(Mark::Read("1:2".to_owned()));
        let unread = seen_program(Mark::Unread);
        assert_eq!(
            ProgramMatch::of(&read, &Mark::Unread),
            ProgramMatch::Unknown
        );
        assert_eq!(
            ProgramMatch::of(&unread, &Mark::Read("1:2".to_owned())),
            ProgramMatch::Unknown
        );
        assert_eq!(
            ProgramMatch::of(&unread, &Mark::Missing),
            ProgramMatch::Unknown
        );
    }

    #[test]
    fn a_program_that_was_missing_at_the_start_is_unknown_and_not_gone() {
        let missing = seen_program(Mark::Missing);
        assert_eq!(
            ProgramMatch::of(&missing, &Mark::Missing),
            ProgramMatch::Unknown
        );
        assert_eq!(
            ProgramMatch::of(&missing, &Mark::Read("1:2".to_owned())),
            ProgramMatch::Unknown
        );
    }
}
