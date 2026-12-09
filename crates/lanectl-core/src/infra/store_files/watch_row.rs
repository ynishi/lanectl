//! A watch event as a record of the watch log.
//!
//! ```text
//!   WatchEvent ──WatchRow::from_event──> (at, kind, detail, sweep_path, sweep_holding) ──> appended (seq is assigned)
//! ```
//!
//! `kind` names the variant. `detail` is absent for `daemon_started` and
//! `daemon_stopped`, and otherwise a JSON document of the fields the variant
//! has besides its time:
//!
//! | kind | detail |
//! |---|---|
//! | `stray_seen` | the process (`pid`, `started_at`), the recipe and the place |
//! | `stray_cleared` | the process, the reason and the place |
//! | `stop_asked`, `stop_denied` | the process, how it was asked (`graceful` or `forced`) and the place |
//! | `process_stopped` | the process, the last kind of stop it was asked and the place |
//! | `gauge_alert` | the resource, what was read, and whether it repeats an alert |
//! | `gauge_recovered` | the resource and what was read |
//! | `probe_failing`, `probe_back` | the resource |
//! | `reaction_ran` | whose order (the resource, or the schedule), the command and how it ended |
//! | `reaction_skipped` | whose order and why (the name of [`SkipLabel`]: `busy` (a schedule's only), `shutting_down`, `unchecked`, `preempted`, `too_soon` with `again_at`, or `not_quiet` with `busy`, the kind of reason, and its `count` when it has one) |
//! | `reaction_preempted` | whose order was cut short, and the alarm of the critical alert that cut it short (`by_resource`, and `by_level` when its level is not the first) |
//! | `reaction_abandoned` | whose order |
//! | `reaction_timed_out` | whose order, and what was stopped (`do`: `command` with its `program` and `args`, `clean`, or `worktrees` with its `project` when it was for one) |
//! | `artifacts_purged` | the workspace, each directory removed with its recipe, its place (a path below the workspace, left out for the workspace itself) and bytes, and whether it was a dry run |
//! | `artifact_kept` | the workspace and what was left alone: the workspace and why, a refused hold and why, one directory (with its place) and why, or one directory that failed; never a workspace kept for the mode being off, for a recent use, for a keep, for no clue to its use or for another volume, and never a directory kept for a boundary (a reason the record does not keep, [`KeepReason::recorded`], is refused when it is written; a record of `other_volume`, which an earlier version wrote, is still read) |
//! | `clean_tool_ran` | the workspace, the place the tool was run for (left out for the workspace itself), the program, and how it ended (`exited` with its code, `signaled`, `stopped` with its cause `budget` or `cancelled`, `not_started`, `end_unknown`); a dry run starts no tool and has no record. A cleaning cut short is an `artifact_kept` of kind `stopped` with the same cause names |
//! | `sweep_ran` | the sweep and how its program ended (the same document as a tool's `end`); a dry run starts nothing and has no record |
//! | `sweep_removed` | the sweep and `end`, how its own removal ended, tagged by `how`: `done` (`removed`, `absent`, and, when there are any, `kept_mounts` and `left`: the `count` of names a listing left and the first of them as `first`, each with its `name` and `why`), `unlisted` (with the `refusal`), `refused` (the `entry`, the `refusal` and how many were `removed` before), `failed` (the `entry`, the `failure` and `removed`) or `stopped` (`stop`: `budget`, `cancelled` or `no_room`, and `removed`); a refusal is tagged by `kind` (`moved`, `not_a_directory`, `too_shallow`, `link` or `other_volume` with the `part`, `unreadable`); a dry run removes nothing and has no record |
//! | `sweep_skipped` | the sweep and why it did not run: the kind of reason (`SweepSkipKind`'s name), with what it carries (the `in_use` tag, the number of builds that run, the `cause` of a stop, or for `unplaced` the `place`: the `problem` (`missing`, `not_plain_dir`, `unknown`, or `overlaps` with the `other` it overlaps: a `holding` with its `name`, or a `guarded` directory with its `dir`)); never a mode that is off (a reason that is not recorded is refused when it is written) |
//! | `workspace_kept` | the place, who asked (`by`) and how it ends: `until` (empty when it does not end at a time), and `idle`, the span in microseconds the place may go unused, only for a keep that lapses so (a record written before such keeps has none; a record with both is refused when it is read) |
//! | `workspace_unkept` | the place and whose declaration was removed (`by`), and `lapsed`, the idle span in microseconds, only when the daemon removed it because its place went unused that long (left out when its owner took it back, as in every record written before) |
//! | `worktree_removed` | the project, the path git showed and the branch it had (left out when none) |
//! | `push_failed` | the `seq` of the event the command was run for, the rule's name, and why: `not_started` with its `failure`, `failed` or `timed_out` with the `end` (`exited` with its code, or `signaled`), or `end_unknown` |
//! | `disk_unaccounted` | the directory, its `residual` in bytes, and `reported_before`, the residual it was last reported at (left out when it is new) |
//! | `holding_warned` | the holding, the `change` (`entered` or `left`), the `size` that was read and the `high` and `low` marks of the cap, in bytes |
//! | `work_copy_removed` | the holding, the `root` that was removed (as the holding writes it) and its `size` in bytes; never a dry run |
//!
//! The fields `sweep_path` and `sweep_holding` of the record say by which path a
//! sweep ran, for `sweep_ran`, `sweep_removed` and `sweep_skipped` only: `sweep_path` is `free`
//! (no holding names the sweep, `sweep_holding` is absent) or `holding` (and
//! `sweep_holding` is the name of the holding). A record written before the
//! fields existed has neither and reads as `free`. A `free` record with a holding,
//! a `holding` record without one, a holding with no path, a path that is neither,
//! and any of the two fields on a record of another kind are refused when the
//! record is read.
//!
//! Whose order a reaction event answers is one of two fields, never both and
//! never neither: `resource` for a watched resource (as it always was), or
//! `schedule` for a schedule. A record with both or neither is refused when it is
//! read. A resource is the name of a thing watched (`disk`, `disk:data`,
//! `memory`, `swap`); the level of its rule is a field `level` that a record has
//! only for a level that is not the first (`critical`), so a record of the first
//! level is what it was before levels existed. A `level` with a schedule, or
//! without a resource, is refused when it is read. The same two fields name
//! the alarm of a `gauge_alert` and a `gauge_recovered`; a `probe_failing` and
//! a `probe_back` have the resource only.
//!
//! The place of the five guard events is a nested document `place` (the name,
//! and `cwd` and `workspace` when there are any, as the domain's `Place` has
//! them). An event written before places were kept has none, and so does one
//! whose place was not recorded: both are read as `Place::NotRecorded`.
//!
//! The origin of the five guard events is a nested document `origin` that only
//! an event of a process below a stray has: its `kind` (`below`) and the root
//! (`root_pid`, `root_started_at`, `root_since`, as the fields of a sighting
//! name them). An event of a stray of its own has none, as every event written
//! before the origin has none, and both are read as `Origin::Itself`.
//!
//! # Invariants
//!
//! - Records are only appended; `seq` gives the order they were appended in.
//! - The documents are DTOs of this module; the domain types carry no serde.
//!   A document with a field it does not know is refused when it is read; the
//!   one exception is the `sweep_skipped` document, whose reason is flattened
//!   into it (serde cannot refuse unknown fields there).
//! - A `sweep_removed` document that could not have been written (more names
//!   kept than the cap or than were counted, an entry that is not a plain
//!   relative path) is refused when it is read, as an unknown tag is.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, SpawnFailureDto, Tag, name, span_column, time, timestamp, to_json};
use super::keep_row::end_columns;
use crate::domain::cleanup::{
    EntryRefusal, KeepReason, Kept, LeftBehind, LeftTally, LeftWhy, RecordedKeep, RemovalEnd,
    RemovalFailure, RemovalStop, Removed, SkipReason as DirSkip, SweepEntry, SweepSkip, ToolEnd,
};
use crate::domain::guard::{
    MisfitColumn, Origin, OriginKind, Place, PlaceKind, TableName, Unsure, Unsures,
};
use crate::domain::health::{
    Alarm, BusyWhy, Bytes, OwnerFields, ReactionOwner, ReadingNote, SkipKind, SkipLabel, SkipReason,
};
use crate::domain::holding::{GuardedDir, OverlapWith, PlaceProblem, SizeCap, WarnChange};
use crate::domain::ids::{HoldingName, SweepName, WorkspaceKey};
use crate::domain::job::{ChildExit, RunOutcome, SpawnFailure};
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::InUse;
use crate::domain::watch::{PushFailure, SkipRecord, SweepPath, WatchEvent};

/// What a `stray_seen` record says: which process, and the recipe it matched.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeenDetail {
    pid: u32,
    started_at: i64,
    recipe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<PlaceDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<OriginDto>,
}

/// What a `stray_cleared` record says: which process, and why its sighting ended.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClearedDetail {
    pid: u32,
    started_at: i64,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<PlaceDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<OriginDto>,
}

/// What a `stop_asked` or a `stop_denied` record says: which process, and how it
/// was asked.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StopDetail {
    pid: u32,
    started_at: i64,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<PlaceDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<OriginDto>,
}

/// What a `process_stopped` record says: which process, and the last kind of stop
/// it was asked.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoppedDetail {
    pid: u32,
    started_at: i64,
    by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<PlaceDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<OriginDto>,
}

/// The place of a guard event, as a document. A document of an event written
/// before places were kept has none, and a place that was not recorded is
/// written as none, so both read as [`Place::NotRecorded`].
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceDto {
    place: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

impl PlaceDto {
    fn from_domain(place: &Place) -> Option<Self> {
        match place {
            Place::NotRecorded => None,
            Place::Recorded(_) => Some(Self {
                place: place.name().to_owned(),
                cwd: place.cwd().map(|cwd| cwd.as_str().to_owned()),
                workspace: place.workspace().map(|key| key.as_str().to_owned()),
            }),
        }
    }

    fn into_domain(found: Option<Self>) -> Result<Place, RowError> {
        let Some(dto) = found else {
            return Ok(Place::NotRecorded);
        };
        let kind = PlaceKind::from_name(&dto.place).ok_or_else(|| RowError::Tag {
            column: "detail",
            value: dto.place.clone(),
        })?;
        let workspace = dto
            .workspace
            .map(|text| name(text, "detail", WorkspaceKey::new))
            .transpose()?;
        Place::from_parts(kind, dto.cwd, workspace).map_err(|MisfitColumn(column)| {
            RowError::Shape {
                column,
                state: dto.place.clone(),
            }
        })
    }
}

/// The origin of a guard event, as a document: left out for a stray of its own,
/// so that its detail is what it always was, and for a process below a stray the
/// kind (`below`) and the root, named as the fields of a sighting name them. A
/// document without it reads as [`Origin::Itself`].
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OriginDto {
    kind: String,
    root_pid: u32,
    root_started_at: i64,
    root_since: i64,
}

impl OriginDto {
    fn from_domain(origin: Origin) -> Option<Self> {
        let root = origin.root()?;
        Some(Self {
            kind: origin.name().to_owned(),
            root_pid: root.pid(),
            root_started_at: time(root.started_at()),
            root_since: time(origin.root_since()?),
        })
    }

    fn into_domain(found: Option<Self>) -> Result<Origin, RowError> {
        let Some(dto) = found else {
            return Ok(Origin::Itself);
        };
        let kind = OriginKind::from_name(&dto.kind).ok_or_else(|| RowError::Tag {
            column: "detail",
            value: dto.kind.clone(),
        })?;
        Origin::from_parts(
            kind,
            Some(dto.root_pid),
            Some(timestamp(dto.root_started_at)),
            Some(timestamp(dto.root_since)),
        )
        .map_err(|MisfitColumn(column)| RowError::Shape {
            column,
            state: dto.kind.clone(),
        })
    }
}

/// What was read, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ReadingDto {
    DiskFree {
        volume: String,
        free: u64,
    },
    MemoryAvailable {
        bytes: u64,
    },
    SwapUsed {
        bytes: u64,
    },
    ProcessMemory {
        group: String,
        bytes: u64,
        count: u32,
        unread: u32,
    },
}

impl ReadingDto {
    fn from_domain(note: &ReadingNote) -> Self {
        match note {
            ReadingNote::DiskFree { volume, free } => Self::DiskFree {
                volume: volume.as_str().to_owned(),
                free: free.get(),
            },
            ReadingNote::MemoryAvailable(bytes) => Self::MemoryAvailable { bytes: bytes.get() },
            ReadingNote::SwapUsed(bytes) => Self::SwapUsed { bytes: bytes.get() },
            ReadingNote::ProcessMemory {
                group,
                resident,
                count,
                unread,
            } => Self::ProcessMemory {
                group: group.as_str().to_owned(),
                bytes: resident.get(),
                count: *count,
                unread: *unread,
            },
        }
    }

    fn into_domain(self) -> Result<ReadingNote, RowError> {
        use crate::domain::health::{Bytes, GroupName, VolumeName};
        Ok(match self {
            Self::DiskFree { volume, free } => ReadingNote::DiskFree {
                volume: super::codes::name(volume, "detail", VolumeName::new)?,
                free: Bytes::new(free),
            },
            Self::MemoryAvailable { bytes } => ReadingNote::MemoryAvailable(Bytes::new(bytes)),
            Self::SwapUsed { bytes } => ReadingNote::SwapUsed(Bytes::new(bytes)),
            Self::ProcessMemory {
                group,
                bytes,
                count,
                unread,
            } => ReadingNote::ProcessMemory {
                group: GroupName::new(group.clone()).map_err(|_| RowError::Tag {
                    column: "detail",
                    value: group,
                })?,
                resident: Bytes::new(bytes),
                count,
                unread,
            },
        })
    }
}

/// What a `gauge_alert` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AlertDetail {
    resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    reading: ReadingDto,
    repeat: bool,
}

/// What a `gauge_recovered` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveredDetail {
    resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    reading: ReadingDto,
}

/// What a `probe_failing` or `probe_back` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeDetail {
    resource: String,
}

/// How a command ended, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum OutcomeDto {
    Exited { code: i32 },
    Signaled { signal: u8 },
    NotStarted { failure: SpawnFailureDto },
}

impl OutcomeDto {
    fn from_domain(outcome: &RunOutcome) -> Self {
        match outcome {
            RunOutcome::Completed(ChildExit::Exited(code)) => Self::Exited { code: *code },
            RunOutcome::Completed(ChildExit::Signaled(signal)) => Self::Signaled {
                signal: signal.get(),
            },
            RunOutcome::NotStarted(failure) => Self::NotStarted {
                failure: match failure {
                    SpawnFailure::NotFound => SpawnFailureDto::NotFound,
                    SpawnFailure::NotExecutable => SpawnFailureDto::NotExecutable,
                    SpawnFailure::Other => SpawnFailureDto::Other,
                },
            },
        }
    }

    fn into_domain(self) -> Result<RunOutcome, RowError> {
        use crate::domain::job::TerminationSignal;
        Ok(match self {
            Self::Exited { code } => RunOutcome::Completed(ChildExit::Exited(code)),
            Self::Signaled { signal } => {
                let signal = TerminationSignal::new(signal).map_err(|source| RowError::Signal {
                    column: "detail",
                    source,
                })?;
                RunOutcome::Completed(ChildExit::Signaled(signal))
            }
            Self::NotStarted { failure } => RunOutcome::NotStarted(match failure {
                SpawnFailureDto::NotFound => SpawnFailure::NotFound,
                SpawnFailureDto::NotExecutable => SpawnFailure::NotExecutable,
                SpawnFailureDto::Other => SpawnFailure::Other,
            }),
        })
    }
}

/// What a `reaction_ran` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RanDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule: Option<String>,
    program: String,
    args: Vec<String>,
    outcome: OutcomeDto,
}

/// What a `reaction_timed_out` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimedOutDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule: Option<String>,
    #[serde(rename = "do")]
    action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    /// The project a removal of worktrees was for; left out when it was for
    /// every project, and for every other reaction, so their text is what it
    /// was before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
}

/// What a `worktree_removed` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorktreeRemovedDetail {
    project: String,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
}

/// What a `work_copy_removed` record says: the holding, the root that was removed
/// and what it took.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkCopyRemovedDetail {
    holding: String,
    root: String,
    size: u64,
}

/// What a `disk_unaccounted` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnaccountedDetail {
    dir: String,
    residual: u64,
    /// What the directory was when it was last reported; left out when it is
    /// new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reported_before: Option<u64>,
}

/// What a `holding_warned` record says: the holding, whether the warning entered
/// or left (`change`), the size that was read and the two marks of the cap.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WarnedDetail {
    holding: String,
    change: WarnChangeDto,
    size: u64,
    high: u64,
    low: u64,
}

/// Whether a warning entered or left, as a document.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WarnChangeDto {
    Entered,
    Left,
}

impl WarnedDetail {
    fn of(holding: &HoldingName, change: &WarnChange) -> Self {
        let (kind, size, cap) = match change {
            WarnChange::Entered { size, cap } => (WarnChangeDto::Entered, size, cap),
            WarnChange::Left { size, cap } => (WarnChangeDto::Left, size, cap),
        };
        Self {
            holding: holding.as_str().to_owned(),
            change: kind,
            size: size.get(),
            high: cap.high().get(),
            low: cap.low().get(),
        }
    }

    /// The holding and the change this document says; marks that are not a cap
    /// are a record no census writes.
    fn into_domain(self) -> Result<(HoldingName, WarnChange), RowError> {
        let holding = name(self.holding, "detail", HoldingName::new)?;
        let cap = SizeCap::new(Bytes::new(self.high), Bytes::new(self.low)).map_err(|error| {
            RowError::Shape {
                column: "detail",
                state: error.to_string(),
            }
        })?;
        let size = Bytes::new(self.size);
        let change = match self.change {
            WarnChangeDto::Entered => WarnChange::Entered { size, cap },
            WarnChangeDto::Left => WarnChange::Left { size, cap },
        };
        Ok((holding, change))
    }
}

/// The two fields that say by which path a sweep ran: `sweep_path` is the
/// name of its [`SweepPathKind`], and `sweep_holding` the holding when there is
/// one. An event that is not about a sweep has neither.
fn sweep_columns(path: &SweepPath) -> (Option<String>, Option<String>) {
    (
        Some(path.kind().name().to_owned()),
        path.holding().map(|holding| holding.as_str().to_owned()),
    )
}

/// How a child that a push rule started ended, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ExitDto {
    Exited { code: i32 },
    Signaled { signal: u8 },
}

impl ExitDto {
    fn from_domain(exit: ChildExit) -> Self {
        match exit {
            ChildExit::Exited(code) => Self::Exited { code },
            ChildExit::Signaled(signal) => Self::Signaled {
                signal: signal.get(),
            },
        }
    }

    fn into_domain(self) -> Result<ChildExit, RowError> {
        use crate::domain::job::TerminationSignal;
        Ok(match self {
            Self::Exited { code } => ChildExit::Exited(code),
            Self::Signaled { signal } => {
                ChildExit::Signaled(TerminationSignal::new(signal).map_err(|source| {
                    RowError::Signal {
                        column: "detail",
                        source,
                    }
                })?)
            }
        })
    }
}

/// Why a push did not deliver, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PushWhyDto {
    NotStarted { failure: SpawnFailureDto },
    Failed { end: ExitDto },
    TimedOut { end: ExitDto },
    EndUnknown,
}

impl PushWhyDto {
    fn from_domain(why: PushFailure) -> Self {
        match why {
            PushFailure::NotStarted(failure) => Self::NotStarted {
                failure: match failure {
                    SpawnFailure::NotFound => SpawnFailureDto::NotFound,
                    SpawnFailure::NotExecutable => SpawnFailureDto::NotExecutable,
                    SpawnFailure::Other => SpawnFailureDto::Other,
                },
            },
            PushFailure::Failed(exit) => Self::Failed {
                end: ExitDto::from_domain(exit),
            },
            PushFailure::TimedOut(exit) => Self::TimedOut {
                end: ExitDto::from_domain(exit),
            },
            PushFailure::EndUnknown => Self::EndUnknown,
        }
    }

    fn into_domain(self) -> Result<PushFailure, RowError> {
        Ok(match self {
            Self::NotStarted { failure } => PushFailure::NotStarted(match failure {
                SpawnFailureDto::NotFound => SpawnFailure::NotFound,
                SpawnFailureDto::NotExecutable => SpawnFailure::NotExecutable,
                SpawnFailureDto::Other => SpawnFailure::Other,
            }),
            Self::Failed { end } => PushFailure::Failed(end.into_domain()?),
            Self::TimedOut { end } => PushFailure::TimedOut(end.into_domain()?),
            Self::EndUnknown => PushFailure::EndUnknown,
        })
    }
}

/// What a `push_failed` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushFailedDetail {
    seq: i64,
    rule: String,
    why: PushWhyDto,
}

/// What a `reaction_skipped` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkippedDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule: Option<String>,
    reason: String,
    /// When the interval of a `too_soon` reason is over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    again_at: Option<i64>,
    /// The kind of reason of a `not_quiet` reason (`SkipKind`'s name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    busy: Option<String>,
    /// How many there were, for a `not_quiet` reason that counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    count: Option<u64>,
}

impl SkippedDetail {
    /// The document of a skipped order or step. The names are the domain's
    /// ([`SkipLabel::name`], [`SkipKind::name`]).
    fn of(owner: &ReactionOwner, reason: &SkipReason) -> Result<Self, RowError> {
        let OwnerFields {
            resource,
            level,
            schedule,
        } = owner.to_fields();
        let mut detail = Self {
            resource,
            level,
            schedule,
            reason: reason.label().name().to_owned(),
            again_at: None,
            busy: None,
            count: None,
        };
        match reason {
            SkipReason::Busy
            | SkipReason::ShuttingDown
            | SkipReason::Unchecked
            | SkipReason::Preempted => {}
            SkipReason::TooSoon { again_at } => {
                detail.again_at = Some(time(*again_at));
            }
            SkipReason::NotQuiet(why) => {
                detail.busy = Some(why.kind().name().to_owned());
                detail.count = why
                    .count()
                    .map(|count| {
                        u64::try_from(count).map_err(|_| RowError::Range { column: "detail" })
                    })
                    .transpose()?;
            }
        }
        Ok(detail)
    }

    /// The reason this document says.
    fn into_reason(self) -> Result<SkipReason, RowError> {
        let shape = |column: &'static str| RowError::Shape {
            column,
            state: self.reason.clone(),
        };
        let label = SkipLabel::from_name(&self.reason).ok_or_else(|| RowError::Tag {
            column: "detail",
            value: self.reason.clone(),
        })?;
        match label {
            SkipLabel::Busy => Ok(SkipReason::Busy),
            SkipLabel::ShuttingDown => Ok(SkipReason::ShuttingDown),
            SkipLabel::Unchecked => Ok(SkipReason::Unchecked),
            SkipLabel::Preempted => Ok(SkipReason::Preempted),
            SkipLabel::TooSoon => Ok(SkipReason::TooSoon {
                again_at: timestamp(self.again_at.ok_or_else(|| shape("again_at"))?),
            }),
            SkipLabel::NotQuiet => {
                let kind = self.busy.as_deref().ok_or_else(|| shape("busy"))?;
                let kind = SkipKind::from_name(kind).ok_or_else(|| RowError::Tag {
                    column: "detail",
                    value: kind.to_owned(),
                })?;
                let count = self
                    .count
                    .map(|count| {
                        usize::try_from(count).map_err(|_| RowError::Range { column: "detail" })
                    })
                    .transpose()?;
                BusyWhy::from_parts(kind, count)
                    .map(SkipReason::NotQuiet)
                    .ok_or_else(|| shape("count"))
            }
        }
    }
}

/// Declares the reasons for keeping a workspace that the store has spelt, and
/// makes [`StoredKeep`] from that one table: the enum, `of` (from the reason
/// the domain records) and `reason` (back to the domain's reason), and its
/// [`Tag`].
///
/// `recorded` lists the reasons the domain records ([`RecordedKeep`]), each
/// with its spelling. `written_before` lists a reason a version wrote that is
/// not recorded now: its records are still read. A reason is never taken out of
/// this table once a version has written its spelling: when the domain stops
/// recording a reason, its line moves from `recorded` to `written_before`,
/// and a line left in `recorded` that `RecordedKeep` no longer has does not
/// compile.
macro_rules! stored_keeps {
    (
        recorded: [$($recorded:ident => $recorded_tag:literal),+ $(,)?];
        written_before: [$($before:ident => $before_tag:literal),+ $(,)?]
    ) => {
        /// A reason for keeping a workspace that a version of the store has
        /// written, and so one a record may hold.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum StoredKeep {
            $($recorded,)+
            $($before,)+
        }

        impl StoredKeep {
            /// The spelling of a reason the domain records.
            fn of(kept: RecordedKeep) -> Self {
                match kept {
                    $( RecordedKeep::$recorded => Self::$recorded, )+
                }
            }

            /// The domain's reason this spelling stands for.
            fn reason(self) -> KeepReason {
                match self {
                    $( Self::$recorded => KeepReason::$recorded, )+
                    $( Self::$before => KeepReason::$before, )+
                }
            }
        }

        impl Tag for StoredKeep {
            fn tag(&self) -> &'static str {
                match self {
                    $( Self::$recorded => $recorded_tag, )+
                    $( Self::$before => $before_tag, )+
                }
            }

            fn from_tag(column: &'static str, text: &str) -> Result<Self, RowError> {
                super::codes::find_tag(column, text)
            }

            fn all() -> Vec<Self> {
                vec![$( Self::$recorded, )+ $( Self::$before, )+]
            }
        }

        const _: () = assert!($crate::domain::names::distinct(
            &[$($recorded_tag,)+ $($before_tag,)+]
        ));
    };
}

// A spelling a version has written is never taken out: move its line to
// `written_before` when the domain stops recording the reason.
stored_keeps! {
    recorded: [
        ActivityUnknown => "activity_unknown",
        VolumeUnknown => "volume_unknown",
        Busy => "busy",
        BusyUnknown => "busy_unknown",
    ];
    written_before: [
        OtherVolume => "other_volume",
    ]
}

tags!(InUse {
    (InUse::Leased) => "leased",
    (InUse::Waiting) => "waiting",
    (InUse::AlreadyHeld) => "already_held",
});

tags!(DirSkip {
    (DirSkip::Absent) => "absent",
    (DirSkip::Unreadable) => "unreadable",
    (DirSkip::Redirected) => "redirected",
    (DirSkip::Elsewhere) => "elsewhere",
    (DirSkip::MarkerMissing) => "marker_missing",
    (DirSkip::TagMissing) => "tag_missing",
    (DirSkip::HoldsBoundary) => "holds_boundary",
});

/// What a `reaction_abandoned` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AbandonedDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule: Option<String>,
}

/// What a `reaction_preempted` record says: whose order was cut short, and the
/// critical alert whose order cut it short.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreemptedDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule: Option<String>,
    /// The resource of the alarm that cut it short.
    by_resource: String,
    /// The level of that alarm, for a level that is not the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by_level: Option<String>,
}

/// One directory a cleaning removed, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemovedDto {
    recipe: String,
    /// The place the directory is beside, relative to the workspace. Left out
    /// for the workspace itself, as every record written before places was.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    place: String,
    dir: String,
    bytes: u64,
}

/// How a run of a cleaning tool ended, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ToolEndDto {
    Exited { code: i32 },
    Signaled { signal: u8 },
    Stopped { cause: String },
    NotStarted { failure: SpawnFailureDto },
    DirectoryGone,
    EndUnknown,
}

impl ToolEndDto {
    fn from_domain(end: &ToolEnd) -> Self {
        match end {
            ToolEnd::Exited(code) => Self::Exited { code: *code },
            ToolEnd::Signaled(signal) => Self::Signaled {
                signal: signal.get(),
            },
            ToolEnd::Stopped(cause) => Self::Stopped {
                cause: cause.name().to_owned(),
            },
            ToolEnd::NotStarted(failure) => Self::NotStarted {
                failure: match failure {
                    SpawnFailure::NotFound => SpawnFailureDto::NotFound,
                    SpawnFailure::NotExecutable => SpawnFailureDto::NotExecutable,
                    SpawnFailure::Other => SpawnFailureDto::Other,
                },
            },
            ToolEnd::DirectoryGone => Self::DirectoryGone,
            ToolEnd::EndUnknown => Self::EndUnknown,
        }
    }

    fn into_domain(self) -> Result<ToolEnd, RowError> {
        use crate::domain::cleanup::StopCause;
        use crate::domain::job::TerminationSignal;
        Ok(match self {
            Self::Exited { code } => ToolEnd::Exited(code),
            Self::Signaled { signal } => {
                let signal = TerminationSignal::new(signal).map_err(|source| RowError::Signal {
                    column: "detail",
                    source,
                })?;
                ToolEnd::Signaled(signal)
            }
            Self::Stopped { cause } => {
                ToolEnd::Stopped(StopCause::from_name(&cause).ok_or(RowError::Tag {
                    column: "detail",
                    value: cause,
                })?)
            }
            Self::NotStarted { failure } => ToolEnd::NotStarted(match failure {
                SpawnFailureDto::NotFound => SpawnFailure::NotFound,
                SpawnFailureDto::NotExecutable => SpawnFailure::NotExecutable,
                SpawnFailureDto::Other => SpawnFailure::Other,
            }),
            Self::DirectoryGone => ToolEnd::DirectoryGone,
            Self::EndUnknown => ToolEnd::EndUnknown,
        })
    }
}

/// What a `clean_tool_ran` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolRanDetail {
    workspace: String,
    /// The place the tool was run for, left out for the workspace itself.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    place: String,
    program: String,
    end: ToolEndDto,
}

/// What a `sweep_ran` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SweepRanDetail {
    sweep: String,
    end: ToolEndDto,
}

/// What a `sweep_removed` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SweepRemovedDetail {
    sweep: String,
    end: RemovalEndDto,
}

/// How the removal of a sweep ended, as a document tagged by `how`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case", deny_unknown_fields)]
enum RemovalEndDto {
    Done {
        removed: u32,
        absent: u32,
        #[serde(default, skip_serializing_if = "is_zero_count")]
        kept_mounts: u32,
        #[serde(default, skip_serializing_if = "LeftDto::is_none")]
        left: LeftDto,
    },
    Unlisted {
        refusal: EntryRefusalDto,
    },
    Refused {
        entry: String,
        refusal: EntryRefusalDto,
        removed: u32,
    },
    Failed {
        entry: String,
        failure: String,
        removed: u32,
    },
    Stopped {
        stop: String,
        removed: u32,
    },
}

fn is_zero_count(count: &u32) -> bool {
    *count == 0
}

/// What a listing left behind: how many, and the first of them.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LeftDto {
    count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    first: Vec<LeftBehindDto>,
}

impl LeftDto {
    fn is_none(&self) -> bool {
        self.count == 0 && self.first.is_empty()
    }
}

/// One name a listing left behind, and why (the name of [`LeftWhy`]).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LeftBehindDto {
    name: String,
    why: String,
}

/// Why an entry was not removed, as a document tagged by `kind`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum EntryRefusalDto {
    Moved,
    NotADirectory,
    TooShallow,
    Link { part: String },
    OtherVolume { part: String },
    Unreadable,
}

impl EntryRefusalDto {
    fn from_domain(why: &EntryRefusal) -> Self {
        match why {
            EntryRefusal::Moved => Self::Moved,
            EntryRefusal::NotADirectory => Self::NotADirectory,
            EntryRefusal::TooShallow => Self::TooShallow,
            EntryRefusal::Link { part } => Self::Link { part: part.clone() },
            EntryRefusal::OtherVolume { part } => Self::OtherVolume { part: part.clone() },
            EntryRefusal::Unreadable => Self::Unreadable,
        }
    }

    fn into_domain(self) -> EntryRefusal {
        match self {
            Self::Moved => EntryRefusal::Moved,
            Self::NotADirectory => EntryRefusal::NotADirectory,
            Self::TooShallow => EntryRefusal::TooShallow,
            Self::Link { part } => EntryRefusal::Link { part },
            Self::OtherVolume { part } => EntryRefusal::OtherVolume { part },
            Self::Unreadable => EntryRefusal::Unreadable,
        }
    }
}

/// The word of a stop that is not a cleaning's own: the hold has too little
/// time left.
const NO_ROOM: &str = "no_room";

/// An entry as a stored document spells it: a text that is not a plain
/// relative path is a record that could not have been written.
fn entry_of(raw: &str) -> Result<SweepEntry, RowError> {
    SweepEntry::parse(raw).map_err(|error| RowError::Shape {
        column: "detail",
        state: format!("a sweep entry that is not a plain relative path: {error}"),
    })
}

impl RemovalEndDto {
    fn from_domain(end: &RemovalEnd) -> Self {
        match end {
            RemovalEnd::Done {
                removed,
                absent,
                left,
                kept_mounts,
            } => Self::Done {
                removed: *removed,
                absent: *absent,
                kept_mounts: *kept_mounts,
                left: LeftDto {
                    count: left.count(),
                    first: left
                        .first()
                        .iter()
                        .map(|behind| LeftBehindDto {
                            name: behind.name.clone(),
                            why: behind.why.name().to_owned(),
                        })
                        .collect(),
                },
            },
            RemovalEnd::Unlisted(why) => Self::Unlisted {
                refusal: EntryRefusalDto::from_domain(why),
            },
            RemovalEnd::Refused {
                entry,
                why,
                removed,
            } => Self::Refused {
                entry: entry.as_str().to_owned(),
                refusal: EntryRefusalDto::from_domain(why),
                removed: *removed,
            },
            RemovalEnd::Failed {
                entry,
                kind,
                removed,
            } => Self::Failed {
                entry: entry.as_str().to_owned(),
                failure: kind.name().to_owned(),
                removed: *removed,
            },
            RemovalEnd::Stopped { why, removed } => Self::Stopped {
                stop: match why {
                    RemovalStop::Stopped(cause) => cause.name().to_owned(),
                    RemovalStop::NoRoom => NO_ROOM.to_owned(),
                },
                removed: *removed,
            },
        }
    }

    fn into_domain(self) -> Result<RemovalEnd, RowError> {
        use crate::domain::cleanup::StopCause;
        Ok(match self {
            Self::Done {
                removed,
                absent,
                kept_mounts,
                left,
            } => {
                let first = left
                    .first
                    .into_iter()
                    .map(|behind| {
                        let why = LeftWhy::from_name(&behind.why).ok_or(RowError::Tag {
                            column: "detail",
                            value: behind.why,
                        })?;
                        Ok(LeftBehind {
                            name: behind.name,
                            why,
                        })
                    })
                    .collect::<Result<Vec<_>, RowError>>()?;
                let left = LeftTally::recorded(left.count, first).ok_or(RowError::Shape {
                    column: "detail",
                    state: "sweep_removed that keeps more names than it counted or than it may"
                        .to_owned(),
                })?;
                RemovalEnd::Done {
                    removed,
                    absent,
                    left,
                    kept_mounts,
                }
            }
            Self::Unlisted { refusal } => RemovalEnd::Unlisted(refusal.into_domain()),
            Self::Refused {
                entry,
                refusal,
                removed,
            } => RemovalEnd::Refused {
                entry: entry_of(&entry)?,
                why: refusal.into_domain(),
                removed,
            },
            Self::Failed {
                entry,
                failure,
                removed,
            } => RemovalEnd::Failed {
                entry: entry_of(&entry)?,
                kind: RemovalFailure::from_name(&failure).ok_or(RowError::Tag {
                    column: "detail",
                    value: failure,
                })?,
                removed,
            },
            Self::Stopped { stop, removed } => RemovalEnd::Stopped {
                why: if stop == NO_ROOM {
                    RemovalStop::NoRoom
                } else {
                    RemovalStop::Stopped(StopCause::from_name(&stop).ok_or(RowError::Tag {
                        column: "detail",
                        value: stop,
                    })?)
                },
                removed,
            },
        })
    }
}

impl SweepRemovedDetail {
    fn of(sweep: &SweepName, end: &RemovalEnd) -> Self {
        Self {
            sweep: sweep.as_str().to_owned(),
            end: RemovalEndDto::from_domain(end),
        }
    }
}

/// What a `sweep_skipped` record says: the sweep, and the reason it did not run
/// as one flat document (the reason's own fields beside `sweep`).
///
/// It does not refuse a field it does not know, as the other documents do:
/// serde cannot do that for a document with a flattened part.
#[derive(Debug, Serialize, Deserialize)]
struct SweepSkippedDetail {
    sweep: String,
    #[serde(flatten)]
    why: SweepSkippedWhy,
}

/// Why a sweep did not run, as a document tagged by the kind of reason. Each
/// variant has the fields of its own kind and no other. The variant names are
/// the names of the domain's `SweepSkipKind` table, which a test compares one
/// by one.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
enum SweepSkippedWhy {
    ModeOff,
    DiscoveryIncomplete,
    OtherVolume,
    VolumeUnknown,
    /// A sweep that removes was not started on a directory that is not a
    /// plain one apart from every other root.
    Unplaced {
        place: PlaceProblemDto,
    },
    OwnProcessUnreadable,
    InUse {
        in_use: String,
    },
    BuildsRunning {
        builds: u64,
    },
    /// A record of an earlier version has neither field: no doubt was recorded.
    BuildsUnknown {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unsure: Vec<UnsureRow>,
        #[serde(default, skip_serializing_if = "is_zero")]
        more: usize,
    },
    Stopped {
        cause: String,
    },
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// What is wrong with where the directory of a sweep that removes stands, as a
/// document tagged by `problem`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "problem", rename_all = "snake_case", deny_unknown_fields)]
enum PlaceProblemDto {
    Missing,
    NotPlainDir,
    Overlaps { other: OverlapDto },
    Unknown,
}

/// What the directory overlaps, as a document tagged by `kind`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum OverlapDto {
    Holding { name: String },
    Workspace { key: String },
    Guarded { dir: String },
}

impl PlaceProblemDto {
    fn from_domain(problem: &PlaceProblem) -> Self {
        match problem {
            PlaceProblem::Missing => Self::Missing,
            PlaceProblem::NotPlainDir => Self::NotPlainDir,
            PlaceProblem::Overlaps(OverlapWith::Holding(holding)) => Self::Overlaps {
                other: OverlapDto::Holding {
                    name: holding.as_str().to_owned(),
                },
            },
            PlaceProblem::Overlaps(OverlapWith::Workspace(key)) => Self::Overlaps {
                other: OverlapDto::Workspace {
                    key: key.as_str().to_owned(),
                },
            },
            PlaceProblem::Overlaps(OverlapWith::Guarded(dir)) => Self::Overlaps {
                other: OverlapDto::Guarded {
                    dir: dir.name().to_owned(),
                },
            },
            PlaceProblem::Unknown => Self::Unknown,
        }
    }

    fn into_domain(self) -> Result<PlaceProblem, RowError> {
        Ok(match self {
            Self::Missing => PlaceProblem::Missing,
            Self::NotPlainDir => PlaceProblem::NotPlainDir,
            Self::Overlaps {
                other: OverlapDto::Holding { name: holding },
            } => PlaceProblem::Overlaps(OverlapWith::Holding(name(
                holding,
                "detail",
                HoldingName::new,
            )?)),
            Self::Overlaps {
                other: OverlapDto::Workspace { key },
            } => PlaceProblem::Overlaps(OverlapWith::Workspace(name(
                key,
                "detail",
                WorkspaceKey::new,
            )?)),
            Self::Overlaps {
                other: OverlapDto::Guarded { dir },
            } => PlaceProblem::Overlaps(OverlapWith::Guarded(GuardedDir::from_name(&dir).ok_or(
                RowError::Tag {
                    column: "detail",
                    value: dir,
                },
            )?)),
            Self::Unknown => PlaceProblem::Unknown,
        })
    }
}

/// One doubt of a `builds_unknown` reason, as a document tagged by its kind.
/// Its words are fixed here, as the words of the command line's JSON are
/// fixed there; a test compares each with its text.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case", deny_unknown_fields)]
enum UnsureRow {
    Command {
        pid: u32,
        started_at_micros: i64,
        name: Option<String>,
    },
    Listing {},
}

impl From<&Unsure> for UnsureRow {
    fn from(unsure: &Unsure) -> Self {
        match unsure {
            Unsure::Command { process, name } => Self::Command {
                pid: process.pid(),
                started_at_micros: time(process.started_at()),
                name: name.for_output(),
            },
            Unsure::Listing => Self::Listing {},
        }
    }
}

impl From<UnsureRow> for Unsure {
    fn from(row: UnsureRow) -> Self {
        match row {
            UnsureRow::Command {
                pid,
                started_at_micros,
                name,
            } => Self::Command {
                process: ProcessIdentity::new(pid, timestamp(started_at_micros)),
                name: TableName::of(name.as_deref().unwrap_or("")),
            },
            UnsureRow::Listing {} => Self::Listing,
        }
    }
}

impl SweepSkippedWhy {
    fn from_record(why: &SkipRecord) -> Result<Self, RowError> {
        match why {
            SkipRecord::Known(skip) => Self::from_domain(skip),
            SkipRecord::BuildsUnknownUnrecorded => Ok(Self::BuildsUnknown {
                unsure: Vec::new(),
                more: 0,
            }),
        }
    }

    fn from_domain(why: &SweepSkip) -> Result<Self, RowError> {
        Ok(match why {
            SweepSkip::ModeOff => Self::ModeOff,
            SweepSkip::DiscoveryIncomplete => Self::DiscoveryIncomplete,
            SweepSkip::OtherVolume => Self::OtherVolume,
            SweepSkip::VolumeUnknown => Self::VolumeUnknown,
            SweepSkip::Unplaced(problem) => Self::Unplaced {
                place: PlaceProblemDto::from_domain(problem),
            },
            SweepSkip::OwnProcessUnreadable => Self::OwnProcessUnreadable,
            SweepSkip::InUse(reason) => Self::InUse {
                in_use: reason.tag().to_owned(),
            },
            SweepSkip::BuildsRunning(count) => Self::BuildsRunning {
                builds: u64::try_from(*count).map_err(|_| RowError::Range { column: "detail" })?,
            },
            SweepSkip::BuildsUnknown(unsures) => Self::BuildsUnknown {
                unsure: unsures.shown().iter().map(UnsureRow::from).collect(),
                more: unsures.more(),
            },
            SweepSkip::Stopped(cause) => Self::Stopped {
                cause: cause.name().to_owned(),
            },
        })
    }

    fn into_domain(self) -> Result<SkipRecord, RowError> {
        use crate::domain::cleanup::StopCause;
        let skip = match self {
            Self::ModeOff => SweepSkip::ModeOff,
            Self::DiscoveryIncomplete => SweepSkip::DiscoveryIncomplete,
            Self::OtherVolume => SweepSkip::OtherVolume,
            Self::VolumeUnknown => SweepSkip::VolumeUnknown,
            Self::Unplaced { place } => SweepSkip::Unplaced(place.into_domain()?),
            Self::OwnProcessUnreadable => SweepSkip::OwnProcessUnreadable,
            Self::InUse { in_use } => SweepSkip::InUse(InUse::from_tag("detail", &in_use)?),
            Self::BuildsRunning { builds } => SweepSkip::BuildsRunning(
                usize::try_from(builds).map_err(|_| RowError::Range { column: "detail" })?,
            ),
            Self::BuildsUnknown { unsure, more } => {
                let listings = unsure
                    .iter()
                    .filter(|row| matches!(row, UnsureRow::Listing {}))
                    .count();
                // A listing stands alone, with nothing counted beside it; no
                // record is written otherwise.
                if listings > 0 && (listings > 1 || unsure.len() > 1 || more > 0) {
                    return Err(RowError::Shape {
                        column: "detail",
                        state: "builds_unknown that mixes the listing with other doubts".to_owned(),
                    });
                }
                let shown: Vec<Unsure> = unsure.into_iter().map(Unsure::from).collect();
                if shown.is_empty() && more == 0 {
                    return Ok(SkipRecord::BuildsUnknownUnrecorded);
                }
                let unsures = Unsures::recorded(shown, more).ok_or(RowError::Shape {
                    column: "detail",
                    state: "builds_unknown that counts doubts it does not name".to_owned(),
                })?;
                SweepSkip::BuildsUnknown(unsures)
            }
            Self::Stopped { cause } => {
                SweepSkip::Stopped(StopCause::from_name(&cause).ok_or(RowError::Tag {
                    column: "detail",
                    value: cause,
                })?)
            }
        };
        Ok(SkipRecord::Known(skip))
    }
}

impl SweepSkippedDetail {
    /// The document of a skip that is recorded.
    fn of(sweep: &SweepName, why: &SkipRecord) -> Result<Self, RowError> {
        if let SkipRecord::Known(skip) = why
            && !skip.is_recorded()
        {
            return Err(RowError::NotRecorded { column: "detail" });
        }
        Ok(Self {
            sweep: sweep.as_str().to_owned(),
            why: SweepSkippedWhy::from_record(why)?,
        })
    }

    fn into_domain(self) -> Result<SkipRecord, RowError> {
        self.why.into_domain()
    }
}

/// What an `artifacts_purged` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PurgedDetail {
    workspace: String,
    removed: Vec<RemovedDto>,
    dry_run: bool,
}

/// What a cleaning left alone, as a document.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum KeptDto {
    Workspace {
        reason: String,
    },
    InUse {
        why: String,
    },
    OwnProcessUnreadable,
    Directory {
        recipe: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        place: String,
        dir: String,
        why: String,
    },
    Failed {
        recipe: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        place: String,
        dir: String,
    },
    MeansUnknown,
    Stopped {
        cause: String,
    },
}

impl KeptDto {
    /// The document of `kept`. A workspace kept for a reason the record does
    /// not keep ([`KeepReason::recorded`]) has no document.
    fn from_domain(kept: &Kept) -> Result<Self, RowError> {
        Ok(match kept {
            Kept::Workspace(reason) => Self::Workspace {
                reason: StoredKeep::of(
                    reason
                        .recorded()
                        .ok_or(RowError::NotRecorded { column: "detail" })?,
                )
                .tag()
                .to_owned(),
            },
            Kept::InUse(why) => Self::InUse {
                why: why.tag().to_owned(),
            },
            Kept::OwnProcessUnreadable => Self::OwnProcessUnreadable,
            Kept::Directory {
                recipe,
                place,
                dir,
                why,
            } => Self::Directory {
                recipe: recipe.as_str().to_owned(),
                place: place.as_str().to_owned(),
                dir: dir.as_str().to_owned(),
                why: why.tag().to_owned(),
            },
            Kept::Failed { recipe, place, dir } => Self::Failed {
                recipe: recipe.as_str().to_owned(),
                place: place.as_str().to_owned(),
                dir: dir.as_str().to_owned(),
            },
            // A tool that was not run for a boundary is said at every run, so
            // the record does not keep it ([`Kept::is_recorded`]).
            Kept::ToolWouldReach { .. } => {
                return Err(RowError::NotRecorded { column: "detail" });
            }
            Kept::MeansUnknown => Self::MeansUnknown,
            Kept::Stopped(cause) => Self::Stopped {
                cause: cause.name().to_owned(),
            },
        })
    }

    fn into_domain(self) -> Result<Kept, RowError> {
        use super::codes::name;
        use crate::domain::cleanup::{ArtifactDir, PlaceDir, StopCause};
        use crate::domain::ids::RecipeName;
        let directory = |text: String| {
            ArtifactDir::new(text).map_err(|_| RowError::Tag {
                column: "detail",
                value: "dir".to_owned(),
            })
        };
        let place = |text: String| {
            PlaceDir::new(text).map_err(|_| RowError::Tag {
                column: "detail",
                value: "place".to_owned(),
            })
        };
        Ok(match self {
            Self::Workspace { reason } => {
                Kept::Workspace(StoredKeep::from_tag("detail", &reason)?.reason())
            }
            Self::InUse { why } => Kept::InUse(InUse::from_tag("detail", &why)?),
            Self::OwnProcessUnreadable => Kept::OwnProcessUnreadable,
            Self::Directory {
                recipe,
                place: at,
                dir,
                why,
            } => Kept::Directory {
                recipe: name(recipe, "detail", RecipeName::new)?,
                place: place(at)?,
                dir: directory(dir)?,
                why: DirSkip::from_tag("detail", &why)?,
            },
            Self::Failed {
                recipe,
                place: at,
                dir,
            } => Kept::Failed {
                recipe: name(recipe, "detail", RecipeName::new)?,
                place: place(at)?,
                dir: directory(dir)?,
            },
            Self::MeansUnknown => Kept::MeansUnknown,
            Self::Stopped { cause } => {
                Kept::Stopped(StopCause::from_name(&cause).ok_or(RowError::Tag {
                    column: "detail",
                    value: cause,
                })?)
            }
        })
    }
}

/// What an `artifact_kept` record says.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptDetail {
    workspace: String,
    because: KeptDto,
}

/// What a `workspace_kept` record says: the place, who asked and how it ends
/// (`until`, or `idle` in microseconds, which a record written before idle keeps
/// does not have).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeepDetail {
    path: String,
    by: String,
    until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    idle: Option<i64>,
}

/// What a `workspace_unkept` record says: the place, whose word was removed, and
/// for a keep the daemon removed because its place went unused, its idle span
/// in microseconds (`lapsed`, left out when the owner took it back).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnkeepDetail {
    path: String,
    by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lapsed: Option<i64>,
}

fn removed_dto(removed: &Removed) -> RemovedDto {
    RemovedDto {
        recipe: removed.recipe.as_str().to_owned(),
        place: removed.place.as_str().to_owned(),
        dir: removed.dir.as_str().to_owned(),
        bytes: removed.bytes.get(),
    }
}

/// The fields that say which alarm an alert or a recovery is about: the
/// gauge's name, and the level's name when it is not the first level.
fn alarm_fields(alarm: &Alarm) -> (String, Option<String>) {
    let fields = alarm.to_fields();
    (fields.resource, fields.level)
}

/// One record of the watch log without its sequence number.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct WatchRow {
    pub(super) at: i64,
    pub(super) kind: String,
    /// The JSON text written by `to_json`, for the events that have a detail.
    #[serde(default, with = "super::codes::doc_opt")]
    pub(super) detail: Option<String>,
    /// The name of the [`SweepPathKind`](crate::domain::watch::SweepPathKind),
    /// for the events of a sweep only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sweep_path: Option<String>,
    /// The holding that names the sweep, for a sweep run by a holding only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sweep_holding: Option<String>,
}

impl WatchRow {
    /// The record an event is appended as.
    pub(super) fn from_event(event: &WatchEvent) -> Result<Self, RowError> {
        let detail = match event {
            WatchEvent::DaemonStarted { .. } => None,
            WatchEvent::DaemonStopped { .. } => None,
            WatchEvent::StraySeen {
                process,
                recipe,
                place,
                origin,
                ..
            } => {
                let detail = SeenDetail {
                    pid: process.pid(),
                    started_at: time(process.started_at()),
                    recipe: recipe.as_str().to_owned(),
                    place: PlaceDto::from_domain(place),
                    origin: OriginDto::from_domain(*origin),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::StrayCleared {
                process,
                reason,
                place,
                origin,
                ..
            } => {
                let detail = ClearedDetail {
                    pid: process.pid(),
                    started_at: time(process.started_at()),
                    reason: reason.name(),
                    place: PlaceDto::from_domain(place),
                    origin: OriginDto::from_domain(*origin),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::StopAsked {
                process,
                kind,
                place,
                origin,
                ..
            } => {
                let detail = StopDetail {
                    pid: process.pid(),
                    started_at: time(process.started_at()),
                    kind: kind.name().to_owned(),
                    place: PlaceDto::from_domain(place),
                    origin: OriginDto::from_domain(*origin),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::StopDenied {
                process,
                kind,
                place,
                origin,
                ..
            } => {
                let detail = StopDetail {
                    pid: process.pid(),
                    started_at: time(process.started_at()),
                    kind: kind.name().to_owned(),
                    place: PlaceDto::from_domain(place),
                    origin: OriginDto::from_domain(*origin),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ProcessStopped {
                process,
                by,
                place,
                origin,
                ..
            } => {
                let detail = StoppedDetail {
                    pid: process.pid(),
                    started_at: time(process.started_at()),
                    by: by.name().to_owned(),
                    place: PlaceDto::from_domain(place),
                    origin: OriginDto::from_domain(*origin),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::GaugeAlert {
                alarm,
                reading,
                repeat,
                ..
            } => {
                let (resource, level) = alarm_fields(alarm);
                let detail = AlertDetail {
                    resource,
                    level,
                    reading: ReadingDto::from_domain(reading),
                    repeat: *repeat,
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::GaugeRecovered { alarm, reading, .. } => {
                let (resource, level) = alarm_fields(alarm);
                let detail = RecoveredDetail {
                    resource,
                    level,
                    reading: ReadingDto::from_domain(reading),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ProbeFailing { gauge, .. } => {
                let detail = ProbeDetail {
                    resource: gauge.name(),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ProbeBack { gauge, .. } => {
                let detail = ProbeDetail {
                    resource: gauge.name(),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ReactionRan {
                owner,
                command,
                outcome,
                ..
            } => {
                let OwnerFields {
                    resource,
                    level,
                    schedule,
                } = owner.to_fields();
                let detail = RanDetail {
                    resource,
                    level,
                    schedule,
                    program: command.program().to_owned(),
                    args: command.args().to_vec(),
                    outcome: OutcomeDto::from_domain(outcome),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ReactionSkipped { owner, reason, .. } => {
                let detail = SkippedDetail::of(owner, reason)?;
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ReactionPreempted { owner, by, .. } => {
                let OwnerFields {
                    resource,
                    level,
                    schedule,
                } = owner.to_fields();
                let (by_resource, by_level) = alarm_fields(by);
                let detail = PreemptedDetail {
                    resource,
                    level,
                    schedule,
                    by_resource,
                    by_level,
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ReactionAbandoned { owner, .. } => {
                let OwnerFields {
                    resource,
                    level,
                    schedule,
                } = owner.to_fields();
                let detail = AbandonedDetail {
                    resource,
                    level,
                    schedule,
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ReactionTimedOut { owner, what, .. } => {
                let OwnerFields {
                    resource,
                    level,
                    schedule,
                } = owner.to_fields();
                let detail = TimedOutDetail {
                    resource,
                    level,
                    schedule,
                    action: what.name().to_owned(),
                    program: what.command().map(|line| line.program().to_owned()),
                    args: what
                        .command()
                        .map(|line| line.args().to_vec())
                        .unwrap_or_default(),
                    project: what.project().map(|project| project.as_str().to_owned()),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::WorktreeRemoved {
                project,
                path,
                branch,
                ..
            } => {
                let detail = WorktreeRemovedDetail {
                    project: project.as_str().to_owned(),
                    path: path.clone(),
                    branch: branch.as_ref().map(|branch| branch.as_str().to_owned()),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::PushFailed { seq, rule, why, .. } => {
                let detail = PushFailedDetail {
                    seq: seq.get(),
                    rule: rule.as_str().to_owned(),
                    why: PushWhyDto::from_domain(*why),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::DiskUnaccounted {
                dir,
                residual,
                reported_before,
                ..
            } => {
                let detail = UnaccountedDetail {
                    dir: dir.as_str().to_owned(),
                    residual: residual.get(),
                    reported_before: reported_before.map(Bytes::get),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::HoldingWarned {
                holding, change, ..
            } => Some(to_json(&WarnedDetail::of(holding, change), "detail")?),
            WatchEvent::WorkCopyRemoved {
                holding,
                root,
                size,
                ..
            } => {
                let detail = WorkCopyRemovedDetail {
                    holding: holding.as_str().to_owned(),
                    root: root.as_str().to_owned(),
                    size: size.get(),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ArtifactsPurged {
                workspace,
                removed,
                dry_run,
                ..
            } => {
                let detail = PurgedDetail {
                    workspace: workspace.as_str().to_owned(),
                    removed: removed.iter().map(removed_dto).collect(),
                    dry_run: *dry_run,
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::ArtifactKept {
                workspace, reason, ..
            } => {
                let detail = KeptDetail {
                    workspace: workspace.as_str().to_owned(),
                    because: KeptDto::from_domain(reason)?,
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::CleanToolRan {
                workspace,
                place,
                program,
                end,
                ..
            } => {
                let detail = ToolRanDetail {
                    workspace: workspace.as_str().to_owned(),
                    place: place.as_str().to_owned(),
                    program: program.as_str().to_owned(),
                    end: ToolEndDto::from_domain(end),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::SweepRan { name, end, .. } => {
                let detail = SweepRanDetail {
                    sweep: name.as_str().to_owned(),
                    end: ToolEndDto::from_domain(end),
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::SweepRemoved { name, end, .. } => {
                let detail = SweepRemovedDetail::of(name, end);
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::SweepSkipped { name, why, .. } => {
                let detail = SweepSkippedDetail::of(name, why)?;
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::WorkspaceKept { path, by, end, .. } => {
                let (until, idle) = end_columns(*end, "detail")?;
                let detail = KeepDetail {
                    path: path.as_str().to_owned(),
                    by: by.as_str().to_owned(),
                    until,
                    idle,
                };
                Some(to_json(&detail, "detail")?)
            }
            WatchEvent::WorkspaceUnkept {
                path, by, lapsed, ..
            } => {
                let detail = UnkeepDetail {
                    path: path.as_str().to_owned(),
                    by: by.as_str().to_owned(),
                    lapsed: lapsed.map(|idle| span_column(idle, "detail")).transpose()?,
                };
                Some(to_json(&detail, "detail")?)
            }
        };
        let (sweep_path, sweep_holding) = match event {
            WatchEvent::SweepRan { path, .. }
            | WatchEvent::SweepRemoved { path, .. }
            | WatchEvent::SweepSkipped { path, .. } => sweep_columns(path),
            _ => (None, None),
        };
        Ok(Self {
            at: time(event.at()),
            kind: event.kind().name().to_owned(),
            detail,
            sweep_path,
            sweep_holding,
        })
    }

    /// The event this record holds.
    pub(super) fn into_event(self) -> Result<WatchEvent, RowError> {
        read::event_of_row(
            self.at,
            &self.kind,
            self.detail.as_deref(),
            self.sweep_path.as_deref(),
            self.sweep_holding.as_deref(),
        )
    }
}

/// Reading events back, for `log` and for the tests.
pub(super) mod read {
    use super::super::codes::{RowError, from_json, name, span, timestamp};
    use super::super::keep_row::end_of;
    use super::{
        AbandonedDetail, AlertDetail, ClearedDetail, KeepDetail, KeptDetail, OriginDto, PlaceDto,
        PreemptedDetail, ProbeDetail, PurgedDetail, PushFailedDetail, RanDetail, RecoveredDetail,
        SeenDetail, SkippedDetail, StopDetail, StoppedDetail, SweepRanDetail, SweepRemovedDetail,
        SweepSkippedDetail, TimedOutDetail, ToolRanDetail, UnaccountedDetail, UnkeepDetail,
        WarnedDetail, WorkCopyRemovedDetail, WorktreeRemovedDetail,
    };
    use crate::domain::census::DirPath;
    use crate::domain::cleanup::{ArtifactDir, KeepPath, PlaceDir, Removed, ToolProgram};
    use crate::domain::guard::{SightingEnd, StopKind};
    use crate::domain::health::{
        Alarm, Bytes, GaugeId, InvalidAlarmFields, InvalidOwnerFields, ReactionOwner, ReactionWhat,
    };
    use crate::domain::holding::HoldingRoot;
    use crate::domain::ids::{
        HoldingName, OwnerName, PushName, RecipeName, SweepName, WorkspaceKey,
    };
    use crate::domain::job::CommandLine;
    use crate::domain::owner::ProcessIdentity;
    use crate::domain::watch::{Seq, SweepPath, SweepPathKind, WatchEvent, WatchKind};
    use crate::domain::worktree::{BranchName, ProjectName};

    /// A stored project name; a text that is not one is a record that does not
    /// have the shape of its kind.
    fn project_of(raw: String) -> Result<ProjectName, RowError> {
        ProjectName::new(raw.clone()).map_err(|_| RowError::Shape {
            column: "detail",
            state: raw,
        })
    }

    /// The resource a document names.
    fn gauge(text: &str) -> Result<GaugeId, RowError> {
        GaugeId::from_name(text).map_err(|_| RowError::Tag {
            column: "detail",
            value: text.to_owned(),
        })
    }

    /// The alarm a document names: its resource, and its level when it has
    /// one.
    fn alarm(resource: &str, level: Option<&str>) -> Result<Alarm, RowError> {
        Alarm::from_fields(resource, level).map_err(|error| match error {
            InvalidAlarmFields::Gauge(_) => RowError::Tag {
                column: "detail",
                value: resource.to_owned(),
            },
            InvalidAlarmFields::Level(value) => RowError::Tag {
                column: "detail",
                value,
            },
        })
    }

    /// Whose order a reaction document names: exactly one of the resource and
    /// the schedule, and a level only with a resource.
    fn owner_of(
        resource_name: Option<&str>,
        level: Option<&str>,
        schedule: Option<&str>,
    ) -> Result<ReactionOwner, RowError> {
        ReactionOwner::from_fields(resource_name, level, schedule).map_err(|error| match error {
            InvalidOwnerFields::Both
            | InvalidOwnerFields::Neither
            | InvalidOwnerFields::LevelWithSchedule
            | InvalidOwnerFields::LevelWithoutResource => RowError::Shape {
                column: "detail",
                state: error.to_string(),
            },
            InvalidOwnerFields::UnknownResource(value)
            | InvalidOwnerFields::UnknownLevel(value) => RowError::Tag {
                column: "detail",
                value,
            },
            InvalidOwnerFields::BadSchedule(source) => RowError::ScheduleName {
                column: "detail",
                source,
            },
        })
    }

    /// The kind of stop a document names.
    fn kind_of(text: &str) -> Result<StopKind, RowError> {
        StopKind::from_name(text).ok_or_else(|| RowError::Tag {
            column: "detail",
            value: text.to_owned(),
        })
    }

    /// The path a sweep ran by, from the two fields that say it. A record written
    /// before the fields existed has neither, and a sweep no holding names ran
    /// by the cleanup's own list. A path that is `free` with a holding, a
    /// `holding` without one, a holding with no path and a path that is no kind
    /// are records no census or cleaning writes.
    fn sweep_path_of(path: Option<&str>, holding: Option<&str>) -> Result<SweepPath, RowError> {
        let shape = |state: &str| RowError::Shape {
            column: "sweep_holding",
            state: state.to_owned(),
        };
        let Some(path) = path else {
            return match holding {
                None => Ok(SweepPath::Free),
                Some(_) => Err(shape("a holding without a path")),
            };
        };
        let kind = SweepPathKind::from_name(path).ok_or_else(|| RowError::Tag {
            column: "sweep_path",
            value: path.to_owned(),
        })?;
        match (kind, holding) {
            (SweepPathKind::Free, None) => Ok(SweepPath::Free),
            (SweepPathKind::Free, Some(_)) => Err(shape("a free sweep with a holding")),
            (SweepPathKind::Holding, None) => Err(shape("a holding path without a holding")),
            (SweepPathKind::Holding, Some(holding)) => Ok(SweepPath::Holding(name(
                holding.to_owned(),
                "sweep_holding",
                HoldingName::new,
            )?)),
        }
    }

    /// The event a stored record of any kind holds, with its `detail` and the two
    /// fields that say by which path a sweep ran. A record that is not about a
    /// sweep has neither field.
    pub(in crate::infra::store_files) fn event_of_row(
        at: i64,
        kind: &str,
        detail: Option<&str>,
        sweep_path: Option<&str>,
        sweep_holding: Option<&str>,
    ) -> Result<WatchEvent, RowError> {
        let document = || {
            detail.ok_or(RowError::Shape {
                column: "detail",
                state: kind.to_owned(),
            })
        };
        let when = timestamp(at);
        let Some(kind) = WatchKind::from_name(kind) else {
            return Err(RowError::Tag {
                column: "kind",
                value: kind.to_owned(),
            });
        };
        if !matches!(
            kind,
            WatchKind::SweepRan | WatchKind::SweepRemoved | WatchKind::SweepSkipped
        ) && (sweep_path.is_some() || sweep_holding.is_some())
        {
            return Err(RowError::Shape {
                column: "sweep_path",
                state: kind.name().to_owned(),
            });
        }
        match kind {
            WatchKind::DaemonStarted => Ok(WatchEvent::DaemonStarted { at: when }),
            WatchKind::DaemonStopped => Ok(WatchEvent::DaemonStopped { at: when }),
            WatchKind::StraySeen => {
                let seen: SeenDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StraySeen {
                    at: when,
                    process: ProcessIdentity::new(seen.pid, timestamp(seen.started_at)),
                    recipe: name(seen.recipe, "detail", RecipeName::new)?,
                    place: PlaceDto::into_domain(seen.place)?,
                    origin: OriginDto::into_domain(seen.origin)?,
                })
            }
            WatchKind::StrayCleared => {
                let cleared: ClearedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StrayCleared {
                    at: when,
                    process: ProcessIdentity::new(cleared.pid, timestamp(cleared.started_at)),
                    reason: SightingEnd::from_name(&cleared.reason).ok_or_else(|| {
                        RowError::Tag {
                            column: "detail",
                            value: cleared.reason.clone(),
                        }
                    })?,
                    place: PlaceDto::into_domain(cleared.place)?,
                    origin: OriginDto::into_domain(cleared.origin)?,
                })
            }
            WatchKind::StopAsked => {
                let stop: StopDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StopAsked {
                    at: when,
                    process: ProcessIdentity::new(stop.pid, timestamp(stop.started_at)),
                    kind: kind_of(&stop.kind)?,
                    place: PlaceDto::into_domain(stop.place)?,
                    origin: OriginDto::into_domain(stop.origin)?,
                })
            }
            WatchKind::StopDenied => {
                let stop: StopDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::StopDenied {
                    at: when,
                    process: ProcessIdentity::new(stop.pid, timestamp(stop.started_at)),
                    kind: kind_of(&stop.kind)?,
                    place: PlaceDto::into_domain(stop.place)?,
                    origin: OriginDto::into_domain(stop.origin)?,
                })
            }
            WatchKind::ProcessStopped => {
                let stopped: StoppedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ProcessStopped {
                    at: when,
                    process: ProcessIdentity::new(stopped.pid, timestamp(stopped.started_at)),
                    by: kind_of(&stopped.by)?,
                    place: PlaceDto::into_domain(stopped.place)?,
                    origin: OriginDto::into_domain(stopped.origin)?,
                })
            }
            WatchKind::GaugeAlert => {
                let alert: AlertDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::GaugeAlert {
                    at: when,
                    alarm: alarm(&alert.resource, alert.level.as_deref())?,
                    reading: alert.reading.into_domain()?,
                    repeat: alert.repeat,
                })
            }
            WatchKind::GaugeRecovered => {
                let recovered: RecoveredDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::GaugeRecovered {
                    at: when,
                    alarm: alarm(&recovered.resource, recovered.level.as_deref())?,
                    reading: recovered.reading.into_domain()?,
                })
            }
            WatchKind::ProbeFailing => {
                let probe: ProbeDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ProbeFailing {
                    at: when,
                    gauge: gauge(&probe.resource)?,
                })
            }
            WatchKind::ProbeBack => {
                let probe: ProbeDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ProbeBack {
                    at: when,
                    gauge: gauge(&probe.resource)?,
                })
            }
            WatchKind::ReactionRan => {
                let ran: RanDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ReactionRan {
                    at: when,
                    owner: owner_of(
                        ran.resource.as_deref(),
                        ran.level.as_deref(),
                        ran.schedule.as_deref(),
                    )?,
                    command: CommandLine::new(ran.program, ran.args),
                    outcome: ran.outcome.into_domain()?,
                })
            }
            WatchKind::ReactionSkipped => {
                let skipped: SkippedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ReactionSkipped {
                    at: when,
                    owner: owner_of(
                        skipped.resource.as_deref(),
                        skipped.level.as_deref(),
                        skipped.schedule.as_deref(),
                    )?,
                    reason: skipped.into_reason()?,
                })
            }
            WatchKind::ReactionPreempted => {
                let preempted: PreemptedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ReactionPreempted {
                    at: when,
                    owner: owner_of(
                        preempted.resource.as_deref(),
                        preempted.level.as_deref(),
                        preempted.schedule.as_deref(),
                    )?,
                    by: alarm(&preempted.by_resource, preempted.by_level.as_deref())?,
                })
            }
            WatchKind::ReactionAbandoned => {
                let abandoned: AbandonedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ReactionAbandoned {
                    at: when,
                    owner: owner_of(
                        abandoned.resource.as_deref(),
                        abandoned.level.as_deref(),
                        abandoned.schedule.as_deref(),
                    )?,
                })
            }
            WatchKind::ReactionTimedOut => {
                let stopped: TimedOutDetail = from_json(document()?, "detail")?;
                let command = stopped
                    .program
                    .map(|program| CommandLine::new(program, stopped.args));
                let project = stopped.project.map(project_of).transpose()?;
                Ok(WatchEvent::ReactionTimedOut {
                    at: when,
                    owner: owner_of(
                        stopped.resource.as_deref(),
                        stopped.level.as_deref(),
                        stopped.schedule.as_deref(),
                    )?,
                    what: ReactionWhat::from_stored_with(&stopped.action, command, project)
                        .ok_or_else(|| RowError::Shape {
                            column: "detail",
                            state: stopped.action.clone(),
                        })?,
                })
            }
            WatchKind::WorktreeRemoved => {
                let removed: WorktreeRemovedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::WorktreeRemoved {
                    at: when,
                    project: project_of(removed.project)?,
                    path: removed.path,
                    branch: removed
                        .branch
                        .map(|raw| {
                            BranchName::new(raw.clone()).map_err(|_| RowError::Shape {
                                column: "detail",
                                state: raw,
                            })
                        })
                        .transpose()?,
                })
            }
            WatchKind::PushFailed => {
                let failed: PushFailedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::PushFailed {
                    at: when,
                    seq: Seq::new(failed.seq),
                    rule: name(failed.rule, "detail", PushName::new)?,
                    why: failed.why.into_domain()?,
                })
            }
            WatchKind::ArtifactsPurged => {
                let purged: PurgedDetail = from_json(document()?, "detail")?;
                let removed = purged
                    .removed
                    .into_iter()
                    .map(|dto| {
                        Ok(Removed {
                            recipe: name(dto.recipe, "detail", RecipeName::new)?,
                            place: PlaceDir::new(dto.place).map_err(|_| RowError::Tag {
                                column: "detail",
                                value: "place".to_owned(),
                            })?,
                            dir: ArtifactDir::new(dto.dir).map_err(|_| RowError::Tag {
                                column: "detail",
                                value: "dir".to_owned(),
                            })?,
                            bytes: Bytes::new(dto.bytes),
                        })
                    })
                    .collect::<Result<Vec<_>, RowError>>()?;
                Ok(WatchEvent::ArtifactsPurged {
                    at: when,
                    workspace: name(purged.workspace, "detail", WorkspaceKey::new)?,
                    removed,
                    dry_run: purged.dry_run,
                })
            }
            WatchKind::ArtifactKept => {
                let kept: KeptDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::ArtifactKept {
                    at: when,
                    workspace: name(kept.workspace, "detail", WorkspaceKey::new)?,
                    reason: kept.because.into_domain()?,
                })
            }
            WatchKind::CleanToolRan => {
                let ran: ToolRanDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::CleanToolRan {
                    at: when,
                    workspace: name(ran.workspace, "detail", WorkspaceKey::new)?,
                    place: PlaceDir::new(ran.place).map_err(|_| RowError::Tag {
                        column: "detail",
                        value: "place".to_owned(),
                    })?,
                    program: ToolProgram::new(ran.program).map_err(|_| RowError::Tag {
                        column: "detail",
                        value: "program".to_owned(),
                    })?,
                    end: ran.end.into_domain()?,
                })
            }
            WatchKind::SweepRan => {
                let ran: SweepRanDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::SweepRan {
                    at: when,
                    name: name(ran.sweep, "detail", SweepName::new)?,
                    path: sweep_path_of(sweep_path, sweep_holding)?,
                    end: ran.end.into_domain()?,
                })
            }
            WatchKind::SweepRemoved => {
                let removed: SweepRemovedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::SweepRemoved {
                    at: when,
                    name: name(removed.sweep, "detail", SweepName::new)?,
                    path: sweep_path_of(sweep_path, sweep_holding)?,
                    end: removed.end.into_domain()?,
                })
            }
            WatchKind::SweepSkipped => {
                let skipped: SweepSkippedDetail = from_json(document()?, "detail")?;
                let sweep = name(skipped.sweep.clone(), "detail", SweepName::new)?;
                Ok(WatchEvent::SweepSkipped {
                    at: when,
                    name: sweep,
                    path: sweep_path_of(sweep_path, sweep_holding)?,
                    why: skipped.into_domain()?,
                })
            }
            WatchKind::DiskUnaccounted => {
                let found: UnaccountedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::DiskUnaccounted {
                    at: when,
                    dir: name(found.dir, "detail", DirPath::new)?,
                    residual: Bytes::new(found.residual),
                    reported_before: found.reported_before.map(Bytes::new),
                })
            }
            WatchKind::HoldingWarned => {
                let warned: WarnedDetail = from_json(document()?, "detail")?;
                let (holding, change) = warned.into_domain()?;
                Ok(WatchEvent::HoldingWarned {
                    at: when,
                    holding,
                    change,
                })
            }
            WatchKind::WorkCopyRemoved => {
                let removed: WorkCopyRemovedDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::WorkCopyRemoved {
                    at: when,
                    holding: name(removed.holding, "detail", HoldingName::new)?,
                    root: name(removed.root, "detail", HoldingRoot::new)?,
                    size: Bytes::new(removed.size),
                })
            }
            WatchKind::WorkspaceKept => {
                let kept: KeepDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::WorkspaceKept {
                    at: when,
                    path: name(kept.path, "detail", KeepPath::new)?,
                    by: name(kept.by, "detail", OwnerName::restore)?,
                    end: end_of(kept.until, kept.idle, "detail")?,
                })
            }
            WatchKind::WorkspaceUnkept => {
                let unkept: UnkeepDetail = from_json(document()?, "detail")?;
                Ok(WatchEvent::WorkspaceUnkept {
                    at: when,
                    path: name(unkept.path, "detail", KeepPath::new)?,
                    by: name(unkept.by, "detail", OwnerName::restore)?,
                    lapsed: unkept.lapsed.map(|idle| span(idle, "detail")).transpose()?,
                })
            }
        }
    }
}

#[cfg(test)]
mod stored_keep_tests {
    use super::*;
    use crate::infra::store_files::codes::assert_tag_laws;

    #[test]
    fn the_stored_reasons_have_the_laws_of_every_tag() {
        assert_tag_laws::<StoredKeep>();
    }

    #[test]
    fn a_row_of_every_stored_reason_reads_including_one_the_record_no_longer_keeps() {
        for stored in StoredKeep::all() {
            let document = KeptDto::Workspace {
                reason: stored.tag().to_owned(),
            };
            assert_eq!(
                document.into_domain().unwrap(),
                Kept::Workspace(stored.reason()),
                "{stored:?}"
            );
        }
        let old = KeptDto::Workspace {
            reason: "other_volume".to_owned(),
        };
        assert_eq!(
            old.into_domain().unwrap(),
            Kept::Workspace(KeepReason::OtherVolume)
        );
    }

    #[test]
    fn a_reason_the_record_keeps_is_written_and_read_back_as_it_was() {
        let mut kept = 0;
        for stored in StoredKeep::all() {
            let reason = stored.reason();
            let Some(recorded) = reason.recorded() else {
                continue;
            };
            kept += 1;
            assert_eq!(StoredKeep::of(recorded), stored);
            let written = KeptDto::from_domain(&Kept::Workspace(reason.clone())).unwrap();
            assert_eq!(
                written.into_domain().unwrap(),
                Kept::Workspace(reason),
                "{stored:?}"
            );
        }
        assert!(kept > 0);
    }
}

#[cfg(test)]
mod sweep_why_tests {
    use super::*;
    use crate::domain::cleanup::{StopCause, SweepSkipKind};

    /// One reason of the given kind. A match on the kind, so a kind added to
    /// the domain's table has to be given here before this compiles.
    fn of_kind(kind: SweepSkipKind) -> SweepSkip {
        match kind {
            SweepSkipKind::ModeOff => SweepSkip::ModeOff,
            SweepSkipKind::DiscoveryIncomplete => SweepSkip::DiscoveryIncomplete,
            SweepSkipKind::OtherVolume => SweepSkip::OtherVolume,
            SweepSkipKind::VolumeUnknown => SweepSkip::VolumeUnknown,
            SweepSkipKind::Unplaced => SweepSkip::Unplaced(PlaceProblem::NotPlainDir),
            SweepSkipKind::OwnProcessUnreadable => SweepSkip::OwnProcessUnreadable,
            SweepSkipKind::InUse => SweepSkip::InUse(InUse::Waiting),
            SweepSkipKind::BuildsRunning => SweepSkip::BuildsRunning(2),
            SweepSkipKind::BuildsUnknown => SweepSkip::BuildsUnknown(
                Unsures::of(vec![Unsure::Listing]).expect("one doubt is not none"),
            ),
            SweepSkipKind::Stopped => SweepSkip::Stopped(StopCause::Budget),
        }
    }

    #[test]
    fn the_tag_of_every_reason_is_the_name_the_domain_gives_its_kind_and_reads_back() {
        for kind in SweepSkipKind::ALL {
            let why = of_kind(kind);
            assert_eq!(why.kind(), kind);
            let document = serde_json::to_value(SweepSkippedWhy::from_domain(&why).unwrap())
                .unwrap_or_else(|error| panic!("{kind:?}: {error}"));
            assert_eq!(document["why"], kind.name(), "{kind:?}");
            let back: SweepSkippedWhy = serde_json::from_value(document).unwrap();
            assert_eq!(
                back.into_domain().unwrap(),
                SkipRecord::Known(why),
                "{kind:?}"
            );
        }
    }
}
