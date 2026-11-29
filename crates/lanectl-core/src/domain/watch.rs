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
//!                      │    | ReactionAbandoned (a cleaning left running at the stop)
//!                      │    | ReactionTimedOut (a reaction stopped because its time limit came)
//!                      │ the cleanup, for each workspace it looks at
//!                      ├──> ArtifactsPurged (what was removed, or would be)
//!                      │    | ArtifactKept (and why; not for a mode that is off, a recent use, a keep,
//!                      │      no clue to the use, another volume or a boundary: Kept::is_recorded)
//!                      │    | CleanToolRan (a tool run for a workspace, and how it ended)
//!                      │    | SweepRan (a sweep's program, and how it ended)
//!                      │    | SweepSkipped (a sweep that did not run, and why; not for a mode that is off)
//!                      │ `lanectl keep` and `lanectl unkeep`
//!                      │ `lanectl worktrees`, and a schedule's `{ do = "worktrees" }`
//!                      ├──> WorktreeRemoved (a git worktree that was removed; never a dry run, a
//!                      │    refusal of git or a worktree that was kept: those are in the report)
//!                      └──> WorkspaceKept (a place declared, and until when)
//!                           | WorkspaceUnkept (a declaration taken back)
//!
//!   DaemonBeat { holder, started_at, beat_at }
//!        │
//!        └─ state(observations) ──> Owner::assess(holder) ──> DaemonState { Running | NotRunning | Unknown }
//! ```
//!
//! # Invariants
//!
//! - A [`DaemonBeat`] always names a process: it is made from a
//!   [`ProcessIdentity`], so whether the daemon is running is asked of the same
//!   evidence as whether a lease holder is alive.
//! - [`DaemonBeat::state`] has no liveness rule of its own. It calls
//!   [`Owner::assess`] on the holder and renames the answer, so a process that
//!   could not be read is [`DaemonState::Unknown`] here exactly as it is
//!   [`OwnerState::Unknown`] for a lease.
//! - The beat is a record, not a lock: it says what the daemon last wrote, and
//!   nothing in it decides whether a daemon may start.
//! - The time of the last round never moves backwards, whatever the clock
//!   does.

use std::collections::HashMap;

use super::cleanup::{KeepPath, Kept, PlaceDir, Removed, SweepSkip, ToolEnd, ToolProgram};
use super::guard::{Origin, Place, SightingEnd, StopKind};
use super::health::{Alarm, GaugeId, ReactionOwner, ReactionWhat, ReadingNote, SkipReason};
use super::ids::{OwnerName, RecipeName, SweepName, WorkspaceKey};
use super::job::{CommandLine, RunOutcome};
use super::owner::{Evidence, Owner, OwnerObservation, OwnerState, ProcessIdentity};
use super::time::Timestamp;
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
        /// How it ended.
        end: ToolEnd,
    },
    /// A cleaning did not run a sweep, and this is why. Not recorded for a mode
    /// that is off ([`SweepSkip::is_recorded`]): that is said at every run and
    /// the report lists it.
    SweepSkipped {
        /// When it was decided.
        at: Timestamp,
        /// The sweep.
        name: SweepName,
        /// Why it did not run.
        why: SweepSkip,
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
        /// When it ends; `None` when it does not.
        until: Option<Timestamp>,
    },
    /// Someone took back their word that the build output of a place stays
    /// (`lanectl unkeep`). Only a declaration that was there is an event.
    WorkspaceUnkept {
        /// When it was taken back.
        at: Timestamp,
        /// The place.
        path: KeepPath,
        /// Whose declaration was removed.
        by: OwnerName,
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
}

impl WatchEvent {
    /// The name of every kind of watch event, as the record keeps it.
    pub const KINDS: [&'static str; 23] = [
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

    /// The name of this event's kind, one of [`WatchEvent::KINDS`].
    pub fn kind(&self) -> &'static str {
        match self {
            Self::DaemonStarted { .. } => "daemon_started",
            Self::DaemonStopped { .. } => "daemon_stopped",
            Self::StraySeen { .. } => "stray_seen",
            Self::StrayCleared { .. } => "stray_cleared",
            Self::StopAsked { .. } => "stop_asked",
            Self::StopDenied { .. } => "stop_denied",
            Self::ProcessStopped { .. } => "process_stopped",
            Self::GaugeAlert { .. } => "gauge_alert",
            Self::GaugeRecovered { .. } => "gauge_recovered",
            Self::ProbeFailing { .. } => "probe_failing",
            Self::ProbeBack { .. } => "probe_back",
            Self::ReactionRan { .. } => "reaction_ran",
            Self::ReactionSkipped { .. } => "reaction_skipped",
            Self::ReactionAbandoned { .. } => "reaction_abandoned",
            Self::ReactionTimedOut { .. } => "reaction_timed_out",
            Self::ArtifactsPurged { .. } => "artifacts_purged",
            Self::ArtifactKept { .. } => "artifact_kept",
            Self::CleanToolRan { .. } => "clean_tool_ran",
            Self::SweepRan { .. } => "sweep_ran",
            Self::SweepSkipped { .. } => "sweep_skipped",
            Self::WorkspaceKept { .. } => "workspace_kept",
            Self::WorkspaceUnkept { .. } => "workspace_unkept",
            Self::WorktreeRemoved { .. } => "worktree_removed",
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
            | Self::ReactionAbandoned { at, .. }
            | Self::ReactionTimedOut { at, .. }
            | Self::ArtifactsPurged { at, .. }
            | Self::ArtifactKept { at, .. }
            | Self::CleanToolRan { at, .. }
            | Self::SweepRan { at, .. }
            | Self::SweepSkipped { at, .. }
            | Self::WorkspaceKept { at, .. }
            | Self::WorkspaceUnkept { at, .. }
            | Self::WorktreeRemoved { at, .. } => *at,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::{Bytes, DiskSlot, Level};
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
                end: ToolEnd::Exited(0),
            },
            WatchEvent::SweepSkipped {
                at: at(19),
                name: SweepName::new("caches").unwrap(),
                why: SweepSkip::BuildsUnknown,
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
            until: None,
        };
        let unkept = WatchEvent::WorkspaceUnkept {
            at: at(21),
            path: KeepPath::new("/work/ws").unwrap(),
            by: name("user"),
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
        let mut kinds: Vec<&str> = events
            .iter()
            .chain([
                &started, &stopped, &seen, &cleared, &kept, &unkept, &timed_out, &removed,
            ])
            .map(WatchEvent::kind)
            .collect();
        kinds.sort_unstable();
        let mut named = WatchEvent::KINDS.to_vec();
        named.sort_unstable();
        assert_eq!(kinds, named, "every kind is named once");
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
