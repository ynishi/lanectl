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
//!                      │    | ReactionAbandoned (a cleaning left running at the stop)
//!                      │    | ReactionTimedOut (a reaction stopped because its time limit came)
//!                      │ the cleanup, for each workspace it looks at
//!                      ├──> ArtifactsPurged (what was removed, or would be)
//!                      │    | ArtifactKept (and why; not for a mode that is off, a recent use, a keep,
//!                      │      no clue to the use, another volume or a boundary: Kept::is_recorded)
//!                      │    | CleanToolRan (a tool run for a workspace, and how it ended)
//!                      │    | SweepRan (a sweep's program, and how it ended)
//!                      │    | SweepRemoved (what a sweep that removes did itself, and how it ended)
//!                      │    | SweepSkipped (a sweep that did not run, and why; not for a mode that is off)
//!                      │      (all say by which path: the cleanup's own list of sweeps, or the holding that names the sweep)
//!                      │ the census, for what it found
//!                      ├──> DiskUnaccounted (a directory under no root of the ledger, new or grown)
//!                      │    | HoldingWarned (a transcript or a log went above its cap, or came back)
//!                      │ the cleaning, for a work copy of the ledger that it removed
//!                      ├──> WorkCopyRemoved (the holding, its root and what it took; never a dry run
//!                      │    or a copy that was kept: those are in the report)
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
//!   DaemonBeat { holder, started_at, beat_at }
//!        │
//!        └─ state(observations) ──> Owner::assess(holder) ──> DaemonState { Running | NotRunning | Unknown }
//!
//!   DaemonRun { of: RunOf { holder, started_at }, version, program: ProgramSeen }
//!        │         written with DaemonStarted, in the same write, beside what the settings
//!        │         were built from (a value of `app`, not of this module); replaced at every start
//!        ├─ belongs_to(beat) ──> whether this record was written by the daemon the beat names
//!        └─ program: ProgramSeen { shown, mark: Read(text) | Missing | Unread }
//!              ProgramMatch::of(recorded, mark now) ──> Same | Replaced | Gone | Unknown
//!              Caller::of(recorded, here)           ──> SameFile | Another | Unknown
//!                    (here: Named(program) | Unnamed)
//!   Withheld { NotOwner | CouldNotTighten }   why a daemon did not record what its settings were built from
//! ```
//!
//! # Invariants
//!
//! - A [`DaemonBeat`] always names a process: it is made from a
//!   [`ProcessIdentity`], so whether the daemon is running is asked of the same
//!   evidence as whether a lease holder is alive.
//! - A [`DaemonRun`] holds the daemon's program and version and which daemon
//!   wrote it, and nothing about its settings: what they were built from is a
//!   value of `app`, kept beside it. [`DaemonRun::belongs_to`] is the one
//!   place that says whether a stored record is the running daemon's (a daemon
//!   of an older lanectl writes a beat and no record, so the record of the
//!   daemon before it can stand beside a newer beat).
//! - A [`Mark`] says only whether two files are the same or not: how it is made
//!   (size and time, or anything else) is the adapter's, and this module
//!   compares. A file that is not there ([`Mark::Missing`]) and a file that
//!   could not be read ([`Mark::Unread`]) are different marks.
//!   [`ProgramMatch::of`] and [`Caller::of`] are the one place each of the two
//!   questions about a program is decided.
//! - [`DaemonBeat::state`] has no liveness rule of its own. It calls
//!   [`Owner::assess`] on the holder and renames the answer, so a process that
//!   could not be read is [`DaemonState::Unknown`] here exactly as it is
//!   [`OwnerState::Unknown`] for a lease.
//! - The beat is a record, not a lock: it says what the daemon last wrote, and
//!   nothing in it decides whether a daemon may start.
//! - The time of the last round never moves backwards, whatever the clock
//!   does.
//! - A [`Seq`] is the place of an event in the order they were appended in; the
//!   store gives it and nothing here makes one up. Whether a push rule may name
//!   a kind of event is [`WatchKind::push_standing`], in one `match` that has no
//!   wildcard, so a kind that is added has to be classified.

use std::collections::HashMap;
use std::fmt;

use super::census::DirPath;
use super::cleanup::{
    KeepEnd, KeepPath, Kept, PlaceDir, RemovalEnd, Removed, SweepSkip, SweepSkipKind, ToolEnd,
    ToolProgram,
};
use super::guard::{Origin, Place, SightingEnd, StopKind};
use super::health::{
    Alarm, Bytes, GaugeId, ReactionOwner, ReactionWhat, ReadingNote, ScheduleName, SkipReason,
};
use super::holding::{HoldingRoot, WarnChange};
use super::ids::{HoldingName, OwnerName, PushName, RecipeName, SweepName, WorkspaceKey};
use super::job::{ChildExit, CommandLine, RunOutcome, SpawnFailure};
use super::names::named;
use super::owner::{Evidence, Owner, OwnerObservation, OwnerState, ProcessIdentity};
use super::time::{Span, Timestamp};
use super::worktree::{BranchName, ProjectName};

/// One thing the daemon did or saw, with its time.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// order comes back to be run after the one that cut it; a schedule's waits
    /// for its next period.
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
    /// A cleaning removed directories of a workspace, or, in a dry run, found
    /// what it would remove. One event for each workspace that had any.
    ArtifactsPurged {
        /// When the removal ended.
        at: Timestamp,
        /// The workspace.
        workspace: WorkspaceKey,
        /// What was removed, in the order of the rules. Only what was removed
        /// (or would be, in a dry run): a directory that could not be
        /// removed is an [`ArtifactKept`](WatchEvent::ArtifactKept).
        removed: Vec<Removed>,
        /// Whether nothing was removed because it was a dry run.
        dry_run: bool,
    },
    /// A cleaning left something alone: a whole workspace, or one directory of
    /// it. One event for each thing and its reason; a directory that is not
    /// there is not one, and neither is a workspace kept because cleaning is
    /// off, because it was used recently, because of a keep, because nothing
    /// says whether it is in use or because it is on another volume, or a
    /// directory kept for a boundary ([`Kept::is_recorded`]): the report of a run
    /// lists those, the record does not, so that a cleaning that a disk alert
    /// repeats does not add an event for every workspace each time.
    ArtifactKept {
        /// When it was decided.
        at: Timestamp,
        /// The workspace.
        workspace: WorkspaceKey,
        /// What was left alone and why.
        reason: Kept,
    },
    /// A cleaning ran a tool for a workspace, or tried to, and this is how it
    /// ended. One event for each run; a dry run starts nothing, so it has none.
    CleanToolRan {
        /// When it ended.
        at: Timestamp,
        /// The workspace.
        workspace: WorkspaceKey,
        /// The place it was run for (the workspace itself for a tool of the
        /// whole workspace).
        place: PlaceDir,
        /// The program.
        program: ToolProgram,
        /// How it ended.
        end: ToolEnd,
    },
    /// A cleaning ran a sweep's program, or tried to, and this is how it
    /// ended. One event for each run; a dry run starts nothing, so it has none.
    SweepRan {
        /// When it ended.
        at: Timestamp,
        /// The sweep.
        name: SweepName,
        /// Which path ran it: the cleanup's own, or the holding that names it.
        path: SweepPath,
        /// How it ended.
        end: ToolEnd,
    },
    /// A cleaning carried out a sweep that removes (`remove` or `empty`) itself,
    /// and this is how it ended. One event for each run that was started under a
    /// stored hold, also when it was stopped before the first item; a dry run
    /// removes nothing, so it has none.
    SweepRemoved {
        /// When it ended.
        at: Timestamp,
        /// The sweep.
        name: SweepName,
        /// Which path ran it: the cleanup's own, or the holding that names it.
        path: SweepPath,
        /// How it ended.
        end: RemovalEnd,
    },
    /// A cleaning did not run a sweep, and this is why. Not recorded for a mode
    /// that is off ([`SweepSkip::is_recorded`]): that is said at every run and
    /// the report lists it.
    SweepSkipped {
        /// When it was decided.
        at: Timestamp,
        /// The sweep.
        name: SweepName,
        /// Which path would have run it: the cleanup's own, or the holding that
        /// names it.
        path: SweepPath,
        /// Why it did not run.
        why: SkipRecord,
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
    /// The census found a directory under no root of the ledger, new or grown
    /// by the census's `min_growth` since it was last reported. The census only
    /// reads: nothing is removed for it.
    DiskUnaccounted {
        /// When the census was made.
        at: Timestamp,
        /// The directory.
        dir: DirPath,
        /// What no holding accounts for in it.
        residual: Bytes,
        /// What it was when it was last reported; none when it is new.
        reported_before: Option<Bytes>,
    },
    /// A warning about a holding began or ended: a transcript or a log went above
    /// its high mark, or came back to its low mark. The cap and the size are in
    /// the change.
    HoldingWarned {
        /// When the census was made.
        at: Timestamp,
        /// The holding.
        holding: HoldingName,
        /// Whether the warning entered or left, with the size and the cap.
        change: WarnChange,
    },
    /// A work copy of the ledger was removed whole. Only a removal that
    /// happened is an event: what a dry run would remove, and a copy that was
    /// kept, are in the report of the run, not here.
    WorkCopyRemoved {
        /// When it had been removed.
        at: Timestamp,
        /// The holding.
        holding: HoldingName,
        /// The root that was removed, as the holding writes it.
        root: HoldingRoot,
        /// What the root took when it was walked.
        size: Bytes,
    },
}

/// Which path ran a sweep: the cleanup's own list of sweeps, or the holding
/// that names it. A sweep runs by one path only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepPath {
    /// No holding names it: the cleanup runs it as it is.
    Free,
    /// This holding names it.
    Holding(HoldingName),
}

named! {
    /// The kinds of [`SweepPath`], without the holding. The name is the one the
    /// record keeps in its `sweep_path` column.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SweepPathKind {
        /// [`SweepPath::Free`].
        Free => "free",
        /// [`SweepPath::Holding`].
        Holding => "holding",
    }
}

impl SweepPath {
    /// The kind, without the holding.
    pub const fn kind(&self) -> SweepPathKind {
        match self {
            Self::Free => SweepPathKind::Free,
            Self::Holding(_) => SweepPathKind::Holding,
        }
    }

    /// The holding that names the sweep, if one does.
    pub const fn holding(&self) -> Option<&HoldingName> {
        match self {
            Self::Free => None,
            Self::Holding(name) => Some(name),
        }
    }
}

/// Why a sweep did not run, as the record keeps it.
///
/// A record written by an earlier version says that whether a build runs could
/// not be told and nothing more; that is [`SkipRecord::BuildsUnknownUnrecorded`],
/// a value of the record and not of the decision ([`SweepSkip`] always has a
/// doubt to name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipRecord {
    /// The reason, as the decision gave it.
    Known(SweepSkip),
    /// Whether a build runs could not be told, and the record names no doubt.
    BuildsUnknownUnrecorded,
}

impl SkipRecord {
    /// The record of a skip.
    pub fn of(skip: &SweepSkip) -> Self {
        Self::Known(skip.clone())
    }

    /// The kind, without what it carries.
    pub const fn kind(&self) -> SweepSkipKind {
        match self {
            Self::Known(skip) => skip.kind(),
            Self::BuildsUnknownUnrecorded => SweepSkipKind::BuildsUnknown,
        }
    }
}

/// The place of a watch event in the order they were appended in. The store
/// assigns it; it only grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    /// kind is what the store keeps in the `kind` column and what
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
        /// [`WatchEvent::ArtifactsPurged`].
        ArtifactsPurged => "artifacts_purged",
        /// [`WatchEvent::ArtifactKept`].
        ArtifactKept => "artifact_kept",
        /// [`WatchEvent::CleanToolRan`].
        CleanToolRan => "clean_tool_ran",
        /// [`WatchEvent::SweepRan`].
        SweepRan => "sweep_ran",
        /// [`WatchEvent::SweepSkipped`].
        SweepSkipped => "sweep_skipped",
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
        /// [`WatchEvent::HoldingWarned`].
        HoldingWarned => "holding_warned",
        /// [`WatchEvent::WorkCopyRemoved`].
        WorkCopyRemoved => "work_copy_removed",
        /// [`WatchEvent::SweepRemoved`].
        SweepRemoved => "sweep_removed",
        /// [`WatchEvent::ReactionPreempted`].
        ReactionPreempted => "reaction_preempted",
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
            | Self::ArtifactsPurged
            | Self::ArtifactKept
            | Self::CleanToolRan
            | Self::SweepRan
            | Self::SweepRemoved
            | Self::SweepSkipped
            | Self::WorkspaceKept
            | Self::WorkspaceUnkept
            | Self::WorktreeRemoved
            | Self::DiskUnaccounted
            | Self::HoldingWarned
            | Self::WorkCopyRemoved => PushStanding::Pushable,
        }
    }
}

impl WatchEvent {
    /// A schedule's order that the reaction loop could not take, because it
    /// was busy. The one place a [`SkipReason::Busy`] is made for an owner: an
    /// alert's order is kept for the loop and never skipped for being busy, so
    /// only a schedule has this.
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
            Self::ArtifactsPurged { .. } => WatchKind::ArtifactsPurged,
            Self::ArtifactKept { .. } => WatchKind::ArtifactKept,
            Self::CleanToolRan { .. } => WatchKind::CleanToolRan,
            Self::SweepRan { .. } => WatchKind::SweepRan,
            Self::SweepRemoved { .. } => WatchKind::SweepRemoved,
            Self::SweepSkipped { .. } => WatchKind::SweepSkipped,
            Self::WorkspaceKept { .. } => WatchKind::WorkspaceKept,
            Self::WorkspaceUnkept { .. } => WatchKind::WorkspaceUnkept,
            Self::WorktreeRemoved { .. } => WatchKind::WorktreeRemoved,
            Self::PushFailed { .. } => WatchKind::PushFailed,
            Self::DiskUnaccounted { .. } => WatchKind::DiskUnaccounted,
            Self::HoldingWarned { .. } => WatchKind::HoldingWarned,
            Self::WorkCopyRemoved { .. } => WatchKind::WorkCopyRemoved,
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
            | Self::ArtifactsPurged { at, .. }
            | Self::ArtifactKept { at, .. }
            | Self::CleanToolRan { at, .. }
            | Self::SweepRan { at, .. }
            | Self::SweepRemoved { at, .. }
            | Self::SweepSkipped { at, .. }
            | Self::WorkspaceKept { at, .. }
            | Self::WorkspaceUnkept { at, .. }
            | Self::WorktreeRemoved { at, .. }
            | Self::PushFailed { at, .. }
            | Self::DiskUnaccounted { at, .. }
            | Self::HoldingWarned { at, .. }
            | Self::WorkCopyRemoved { at, .. } => *at,
        }
    }
}

/// Whether the daemon is running, as far as the process table can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonState {
    /// The process that wrote the beat is there.
    Running,
    /// The process that wrote the beat is gone, or its id belongs to another
    /// process now.
    NotRunning,
    /// The process could not be read, so nothing is known.
    Unknown,
}

/// The record that a daemon started, and when it last finished a round.
#[derive(Debug, Clone, PartialEq, Eq)]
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

    /// Puts a beat together from its stored parts, for
    /// [`restore`](super::restore), which has checked them.
    #[cfg(any(feature = "infra", test))]
    pub(in crate::domain) fn from_parts(
        holder: Owner,
        started_at: Timestamp,
        beat_at: Timestamp,
    ) -> Self {
        Self {
            holder,
            started_at,
            beat_at,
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

    /// Whether the daemon is running, from what was observed of its process.
    pub fn state(&self, observations: &HashMap<ProcessIdentity, OwnerObservation>) -> DaemonState {
        match self.holder.assess(observations) {
            OwnerState::Alive => DaemonState::Running,
            OwnerState::Gone | OwnerState::Replaced => DaemonState::NotRunning,
            OwnerState::Unknown => DaemonState::Unknown,
        }
    }
}

/// What a file looked like when it was looked at, as an adapter makes it. Two
/// marks are equal when the adapter takes the files to be the same.
#[derive(Debug, Clone, PartialEq, Eq)]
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
pub struct ProgramSeen {
    /// The path of the executable, as text.
    pub shown: String,
    /// What the file looked like.
    pub mark: Mark,
}

/// Whether the program a daemon started as is the file there is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Whether the lanectl that asks is the same file as the daemon's program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    /// It is run from the path the daemon was started from.
    SameFile,
    /// It is run from another path.
    Another,
    /// The program that asks could not be named, so nothing can be said.
    Unknown,
}

/// The program that asks, as far as it could be named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Here {
    /// The program that asks, by its path and what the file looks like.
    Named(ProgramSeen),
    /// It could not be named.
    Unnamed,
}

impl Caller {
    /// Compares the program the daemon recorded with `here`, the program that
    /// asks, by the path each is shown by. A program that could not be named is
    /// [`Caller::Unknown`], never [`Caller::Another`].
    pub fn of(recorded: &ProgramSeen, here: &Here) -> Self {
        match here {
            Here::Unnamed => Self::Unknown,
            Here::Named(here) if recorded.shown == here.shown => Self::SameFile,
            Here::Named(_) => Self::Another,
        }
    }
}

/// Why a daemon did not record what its settings were built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Withheld {
    /// The state directory or the store belongs to another user.
    NotOwner,
    /// The state directory or the store could be read by others, and could not
    /// be made private.
    CouldNotTighten,
}

/// Which daemon a [`DaemonRun`] was written by: the same two values the beat
/// of that daemon starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOf {
    /// The daemon's name and process.
    pub holder: Owner,
    /// When it started.
    pub started_at: Timestamp,
}

/// What a daemon recorded about itself when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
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

    /// Whether the daemon that `beat` names is the one that wrote this record
    /// (the same holder, the same start).
    pub fn belongs_to(&self, beat: &DaemonBeat) -> bool {
        self.of.holder == *beat.holder() && self.of.started_at == beat.started_at()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::cleanup::RemovalStop;
    use crate::domain::health::{DiskSlot, Level};
    use crate::domain::holding::SizeCap;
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

    fn seen(observation: OwnerObservation) -> HashMap<ProcessIdentity, OwnerObservation> {
        HashMap::from([(pid(7, 10), observation)])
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
            WatchEvent::ArtifactsPurged {
                at: at(12),
                workspace: WorkspaceKey::new("/work/ws").unwrap(),
                removed: Vec::new(),
                dry_run: true,
            },
            WatchEvent::ArtifactKept {
                at: at(13),
                workspace: WorkspaceKey::new("/work/ws").unwrap(),
                reason: Kept::OwnProcessUnreadable,
            },
            WatchEvent::StopAsked {
                at: at(14),
                process: pid(5, 1),
                kind: StopKind::Graceful,
                place: Place::NotRecorded,
                origin: Origin::Itself,
            },
            WatchEvent::StopDenied {
                at: at(15),
                process: pid(5, 1),
                kind: StopKind::Forced,
                place: Place::NotRecorded,
                origin: Origin::Itself,
            },
            WatchEvent::ProcessStopped {
                at: at(16),
                process: pid(5, 1),
                by: StopKind::Forced,
                place: Place::NotRecorded,
                origin: Origin::Itself,
            },
            WatchEvent::CleanToolRan {
                at: at(17),
                workspace: WorkspaceKey::new("/work/ws").unwrap(),
                place: PlaceDir::root(),
                program: ToolProgram::new("/opt/tools/bin/cleaner").unwrap(),
                end: ToolEnd::Exited(0),
            },
            WatchEvent::SweepRan {
                at: at(18),
                name: SweepName::new("caches").unwrap(),
                path: SweepPath::Free,
                end: ToolEnd::Exited(0),
            },
            WatchEvent::SweepSkipped {
                at: at(19),
                name: SweepName::new("caches").unwrap(),
                path: SweepPath::Holding(HoldingName::new("gradle-cache").unwrap()),
                why: SkipRecord::BuildsUnknownUnrecorded,
            },
        ];
        for (event, secs) in events.iter().zip(5..) {
            assert_eq!(event.at(), at(secs));
        }
        let started = WatchEvent::DaemonStarted { at: at(1) };
        let stopped = WatchEvent::DaemonStopped { at: at(2) };
        let kept = WatchEvent::WorkspaceKept {
            at: at(20),
            path: KeepPath::new("/work/ws").unwrap(),
            by: name("user"),
            end: KeepEnd::Never,
        };
        let unkept = WatchEvent::WorkspaceUnkept {
            at: at(21),
            path: KeepPath::new("/work/ws").unwrap(),
            by: name("user"),
            lapsed: None,
        };
        let timed_out = WatchEvent::ReactionTimedOut {
            at: at(22),
            owner: disk_owner(),
            what: ReactionWhat::Clean,
        };
        assert_eq!(timed_out.at(), at(22));
        let removed = WatchEvent::WorktreeRemoved {
            at: at(23),
            project: ProjectName::new("webapp").unwrap(),
            path: "/work/trees/a".to_owned(),
            branch: None,
        };
        assert_eq!(removed.at(), at(23));
        let push_failed = WatchEvent::PushFailed {
            at: at(24),
            seq: Seq::new(7),
            rule: PushName::new("tell-agents").unwrap(),
            why: PushFailure::EndUnknown,
        };
        assert_eq!(push_failed.at(), at(24));
        let unaccounted = WatchEvent::DiskUnaccounted {
            at: at(25),
            dir: DirPath::new("/home/me/.cache").unwrap(),
            residual: Bytes::new(3 << 30),
            reported_before: None,
        };
        assert_eq!(unaccounted.at(), at(25));
        let warned = WatchEvent::HoldingWarned {
            at: at(26),
            holding: HoldingName::new("claude-transcripts").unwrap(),
            change: WarnChange::Entered {
                size: Bytes::new(31 << 30),
                cap: SizeCap::new(Bytes::new(30 << 30), Bytes::new(20 << 30)).unwrap(),
            },
        };
        assert_eq!(warned.at(), at(26));
        let copy_removed = WatchEvent::WorkCopyRemoved {
            at: at(27),
            holding: HoldingName::new("agent-copy").unwrap(),
            root: HoldingRoot::new("/work/copies/agent-1").unwrap(),
            size: Bytes::new(3 << 30),
        };
        assert_eq!(copy_removed.at(), at(27));
        let sweep_removed = WatchEvent::SweepRemoved {
            at: at(28),
            name: SweepName::new("caches").unwrap(),
            path: SweepPath::Free,
            end: RemovalEnd::Stopped {
                why: RemovalStop::NoRoom,
                removed: 0,
            },
        };
        assert_eq!(sweep_removed.at(), at(28));
        let preempted = WatchEvent::ReactionPreempted {
            at: at(29),
            owner: disk_owner(),
            by: warning(GaugeId::Swap),
        };
        assert_eq!(preempted.at(), at(29));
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
                &warned,
                &copy_removed,
                &sweep_removed,
                &preempted,
            ])
            .collect();
        every.sort_by_key(|event| event.at());
        let kinds: Vec<WatchKind> = every.into_iter().map(WatchEvent::kind).collect();
        // The events above are one of each variant, by their times 1 to 29.
        assert_eq!(
            kinds,
            [
                WatchKind::DaemonStarted,
                WatchKind::DaemonStopped,
                WatchKind::StraySeen,
                WatchKind::StrayCleared,
                WatchKind::GaugeAlert,
                WatchKind::GaugeRecovered,
                WatchKind::ProbeFailing,
                WatchKind::ProbeBack,
                WatchKind::ReactionRan,
                WatchKind::ReactionSkipped,
                WatchKind::ReactionAbandoned,
                WatchKind::ArtifactsPurged,
                WatchKind::ArtifactKept,
                WatchKind::StopAsked,
                WatchKind::StopDenied,
                WatchKind::ProcessStopped,
                WatchKind::CleanToolRan,
                WatchKind::SweepRan,
                WatchKind::SweepSkipped,
                WatchKind::WorkspaceKept,
                WatchKind::WorkspaceUnkept,
                WatchKind::ReactionTimedOut,
                WatchKind::WorktreeRemoved,
                WatchKind::PushFailed,
                WatchKind::DiskUnaccounted,
                WatchKind::HoldingWarned,
                WatchKind::WorkCopyRemoved,
                WatchKind::SweepRemoved,
                WatchKind::ReactionPreempted,
            ]
        );
        let mut sorted = kinds;
        sorted.sort_unstable();
        let mut all = WatchKind::ALL.to_vec();
        all.sort_unstable();
        assert_eq!(sorted, all, "the sample has every kind once");
    }

    /// The names the store keeps and `log --kind` takes. They are written out
    /// here on purpose: this list is what fixes the stored names, so a change
    /// to `WatchKind::name` has to change it too.
    const STORED_NAMES: [&str; 23] = [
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
        "artifacts_purged",
        "artifact_kept",
        "clean_tool_ran",
        "sweep_ran",
        "sweep_skipped",
        "workspace_kept",
        "workspace_unkept",
        "worktree_removed",
    ];

    #[test]
    fn the_names_of_the_23_kinds_that_were_there_are_the_names_the_store_keeps() {
        let names: Vec<&str> = WatchKind::ALL
            .iter()
            .take(STORED_NAMES.len())
            .map(|kind| kind.name())
            .collect();
        assert_eq!(names, STORED_NAMES);
    }

    #[test]
    fn the_24th_kind_is_the_push_that_failed() {
        assert_eq!(WatchKind::ALL[23], WatchKind::PushFailed);
        assert_eq!(WatchKind::PushFailed.name(), "push_failed");
    }

    #[test]
    fn the_kinds_of_the_census_are_the_25th_and_the_26th() {
        assert_eq!(WatchKind::ALL[24], WatchKind::DiskUnaccounted);
        assert_eq!(WatchKind::DiskUnaccounted.name(), "disk_unaccounted");
        assert_eq!(WatchKind::ALL[25], WatchKind::HoldingWarned);
        assert_eq!(WatchKind::HoldingWarned.name(), "holding_warned");
    }

    #[test]
    fn the_27th_kind_is_the_work_copy_that_was_removed() {
        assert_eq!(WatchKind::ALL[26], WatchKind::WorkCopyRemoved);
        assert_eq!(WatchKind::WorkCopyRemoved.name(), "work_copy_removed");
        assert_eq!(
            WatchKind::WorkCopyRemoved.push_standing(),
            PushStanding::Pushable
        );
    }

    #[test]
    fn the_28th_kind_is_the_sweep_that_removed_itself() {
        assert_eq!(WatchKind::ALL[27], WatchKind::SweepRemoved);
        assert_eq!(WatchKind::SweepRemoved.name(), "sweep_removed");
        assert_eq!(
            WatchKind::SweepRemoved.push_standing(),
            PushStanding::Pushable
        );
    }

    #[test]
    fn the_29th_kind_is_the_order_that_was_cut_short() {
        assert_eq!(WatchKind::ALL[28], WatchKind::ReactionPreempted);
        assert_eq!(WatchKind::ReactionPreempted.name(), "reaction_preempted");
        assert_eq!(
            WatchKind::ReactionPreempted.push_standing(),
            PushStanding::Pushable
        );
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
    fn a_sweep_path_is_free_or_a_holding_and_the_names_are_the_ones_the_record_keeps() {
        let held = SweepPath::Holding(HoldingName::new("docker").unwrap());
        assert_eq!(SweepPath::Free.kind().name(), "free");
        assert_eq!(held.kind().name(), "holding");
        assert_eq!(SweepPath::Free.holding(), None);
        assert_eq!(held.holding().map(HoldingName::as_str), Some("docker"));
        for kind in SweepPathKind::ALL {
            assert_eq!(SweepPathKind::from_name(kind.name()), Some(kind));
        }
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

    #[test]
    fn the_daemon_is_running_while_its_process_is_there_with_its_start_time() {
        let present = OwnerObservation::Present { started_at: at(10) };
        assert_eq!(beat().state(&seen(present)), DaemonState::Running);
    }

    #[test]
    fn the_daemon_is_not_running_when_its_process_is_absent_or_replaced() {
        let replaced = OwnerObservation::Present { started_at: at(99) };
        assert_eq!(
            beat().state(&seen(OwnerObservation::Absent)),
            DaemonState::NotRunning
        );
        assert_eq!(beat().state(&seen(replaced)), DaemonState::NotRunning);
    }

    #[test]
    fn a_process_that_could_not_be_read_or_was_not_looked_at_is_unknown() {
        assert_eq!(
            beat().state(&seen(OwnerObservation::Unreadable)),
            DaemonState::Unknown
        );
        assert_eq!(beat().state(&HashMap::new()), DaemonState::Unknown);
    }

    fn seen_program(mark: Mark) -> ProgramSeen {
        ProgramSeen {
            shown: "/abs/path/bin/lanectl".to_owned(),
            mark,
        }
    }

    fn run_of(beat: &DaemonBeat) -> DaemonRun {
        DaemonRun::of_beat(
            beat,
            "0.1.0".to_owned(),
            seen_program(Mark::Read("1:2".to_owned())),
        )
    }

    #[test]
    fn a_record_belongs_to_the_beat_of_the_daemon_that_wrote_it() {
        assert!(run_of(&beat()).belongs_to(&beat()));
        assert!(run_of(&beat()).belongs_to(&beat().round(at(160))));
    }

    #[test]
    fn a_record_does_not_belong_to_the_beat_of_another_process() {
        let other = DaemonBeat::start(name("lanectl-daemon"), pid(8, 10), at(100));
        assert!(!run_of(&beat()).belongs_to(&other));
    }

    #[test]
    fn a_record_does_not_belong_to_the_beat_of_another_start() {
        let later = DaemonBeat::start(name("lanectl-daemon"), pid(7, 10), at(200));
        assert!(!run_of(&beat()).belongs_to(&later));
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

    #[test]
    fn the_caller_is_the_same_file_when_it_is_shown_by_the_same_path() {
        let recorded = seen_program(Mark::Read("1:2".to_owned()));
        let here = seen_program(Mark::Read("9:9".to_owned()));
        assert_eq!(Caller::of(&recorded, &Here::Named(here)), Caller::SameFile);
    }

    #[test]
    fn a_caller_that_could_not_be_named_is_unknown_and_not_another() {
        let recorded = seen_program(Mark::Read("1:2".to_owned()));
        assert_eq!(Caller::of(&recorded, &Here::Unnamed), Caller::Unknown);
    }

    #[test]
    fn the_caller_is_another_when_it_is_shown_by_another_path() {
        let recorded = seen_program(Mark::Read("1:2".to_owned()));
        let here = ProgramSeen {
            shown: "/abs/path/other/lanectl".to_owned(),
            mark: Mark::Read("1:2".to_owned()),
        };
        assert_eq!(Caller::of(&recorded, &Here::Named(here)), Caller::Another);
    }

    #[test]
    fn the_state_is_the_answer_of_assess_on_the_holder() {
        let cases = [
            OwnerObservation::Present { started_at: at(10) },
            OwnerObservation::Present { started_at: at(99) },
            OwnerObservation::Absent,
            OwnerObservation::Unreadable,
            OwnerObservation::NotObserved,
        ];
        for observation in cases {
            let map = seen(observation);
            let expected = match beat().holder().assess(&map) {
                OwnerState::Alive => DaemonState::Running,
                OwnerState::Gone | OwnerState::Replaced => DaemonState::NotRunning,
                OwnerState::Unknown => DaemonState::Unknown,
            };
            assert_eq!(beat().state(&map), expected, "{observation:?}");
        }
    }
}
