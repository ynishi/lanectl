//! The JSON of `clean`, and of the holds in `status`.

use lanectl::app::{
    CleanEnd, CleanReport, HoldingRun, RemoveOutcome, RemovePlanView, WorkCopyRun, WorkspaceReport,
};
use lanectl::domain::cleanup::{
    EntryRefusal, KeepReason, KeepRef, Kept, LeftTally, PlaceDir, RemovalEnd, RemovalSpec,
    RemovalStop, Removed, SkipReason, SweepAction, SweepResult, SweepRun, SweepSkip, ToolBy,
    ToolEnd, ToolResult, ToolRun,
};
use lanectl::domain::guard::{InsideDoubt, Unsure};
use lanectl::domain::holding::{
    Action, HolderDoubt, KeepWhy, OverlapWith, PlaceProblem, ReclaimDecision, StayWhy,
};
use lanectl::domain::job::SpawnFailure;
use lanectl::domain::queue::{Cleaning, InUse};
use lanectl::domain::worktree::Inner;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::keep::KeepDto;

/// Why a workspace was left alone, as a tag. The two reasons that name a keep
/// carry it (`keep`), as the workspace was judged against it; no other reason
/// has the field.
#[derive(Debug, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
enum KeepReasonDto {
    ModeOff,
    Declared { keep: KeepDto },
    KeepUnknown { keep: KeepDto },
    ActivityUnknown,
    NotTracked,
    RecentlyUsed,
    OtherVolume,
    VolumeUnknown,
    Busy,
    BusyUnknown,
}

impl KeepReasonDto {
    /// `reason`, with the keep it names told from `report`.
    fn of(reason: &KeepReason, report: &WorkspaceReport) -> Self {
        match reason {
            KeepReason::ModeOff => Self::ModeOff,
            KeepReason::Declared(reference) => Self::Declared {
                keep: KeepDto::named(reference, &report.keeps),
            },
            KeepReason::KeepUnknown(reference) => Self::KeepUnknown {
                keep: KeepDto::named(reference, &report.keeps),
            },
            KeepReason::ActivityUnknown => Self::ActivityUnknown,
            KeepReason::NotTracked => Self::NotTracked,
            KeepReason::RecentlyUsed => Self::RecentlyUsed,
            KeepReason::OtherVolume => Self::OtherVolume,
            KeepReason::VolumeUnknown => Self::VolumeUnknown,
            KeepReason::Busy => Self::Busy,
            KeepReason::BusyUnknown => Self::BusyUnknown,
        }
    }
}

/// What in the queue stopped a hold, as a tag.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum InUseDto {
    Leased,
    Waiting,
    AlreadyHeld,
}

impl From<InUse> for InUseDto {
    fn from(why: InUse) -> Self {
        match why {
            InUse::Leased => Self::Leased,
            InUse::Waiting => Self::Waiting,
            InUse::AlreadyHeld => Self::AlreadyHeld,
        }
    }
}

/// Why a directory was not selected, as a tag.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SkipReasonDto {
    Absent,
    Unreadable,
    Redirected,
    Elsewhere,
    MarkerMissing,
    TagMissing,
    HoldsBoundary,
}

impl From<SkipReason> for SkipReasonDto {
    fn from(why: SkipReason) -> Self {
        match why {
            SkipReason::Absent => Self::Absent,
            SkipReason::Unreadable => Self::Unreadable,
            SkipReason::Redirected => Self::Redirected,
            SkipReason::Elsewhere => Self::Elsewhere,
            SkipReason::MarkerMissing => Self::MarkerMissing,
            SkipReason::TagMissing => Self::TagMissing,
            SkipReason::HoldsBoundary => Self::HoldsBoundary,
        }
    }
}

/// The place of a directory as the JSON shows it: a path relative to the
/// workspace, and not there at all for the workspace itself, so that the
/// output of a workspace with no place below it is what it always was.
fn place_text(place: &PlaceDir) -> Option<String> {
    (!place.is_root()).then(|| place.as_str().to_owned())
}

/// What was left alone and why.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum KeptDto {
    Workspace {
        #[serde(flatten)]
        reason: KeepReasonDto,
    },
    InUse {
        why: InUseDto,
    },
    OwnProcessUnreadable,
    Directory {
        recipe: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        dir: String,
        why: SkipReasonDto,
    },
    Failed {
        recipe: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        dir: String,
    },
    ToolWouldReach {
        #[serde(skip_serializing_if = "Option::is_none")]
        place: Option<String>,
    },
    MeansUnknown,
    Stopped {
        cause: &'static str,
    },
}

impl KeptDto {
    /// What was left alone in `report`, with the keep a reason names.
    fn of(kept: &Kept, report: &WorkspaceReport) -> Self {
        match kept {
            Kept::Workspace(reason) => Self::Workspace {
                reason: KeepReasonDto::of(reason, report),
            },
            Kept::InUse(why) => Self::InUse { why: (*why).into() },
            Kept::OwnProcessUnreadable => Self::OwnProcessUnreadable,
            Kept::Directory {
                recipe,
                place,
                dir,
                why,
            } => Self::Directory {
                recipe: recipe.to_string(),
                place: place_text(place),
                dir: dir.to_string(),
                why: (*why).into(),
            },
            Kept::Failed { recipe, place, dir } => Self::Failed {
                recipe: recipe.to_string(),
                place: place_text(place),
                dir: dir.to_string(),
            },
            Kept::ToolWouldReach { place } => Self::ToolWouldReach {
                place: place_text(place),
            },
            Kept::MeansUnknown => Self::MeansUnknown,
            Kept::Stopped(cause) => Self::Stopped {
                cause: cause.name(),
            },
        }
    }
}

/// How a run of a tool ended, as a tag with what it carries.
#[derive(Debug, Serialize)]
#[serde(tag = "end", rename_all = "snake_case")]
enum ToolEndDto {
    Exited { code: i32 },
    Signaled { signal: u8 },
    Stopped { cause: &'static str },
    NotStarted { failure: &'static str },
    DirectoryGone,
    EndUnknown,
}

impl From<ToolEnd> for ToolEndDto {
    fn from(end: ToolEnd) -> Self {
        match end {
            ToolEnd::Exited(code) => Self::Exited { code },
            ToolEnd::Signaled(signal) => Self::Signaled {
                signal: signal.get(),
            },
            ToolEnd::Stopped(cause) => Self::Stopped {
                cause: cause.name(),
            },
            ToolEnd::NotStarted(failure) => Self::NotStarted {
                failure: match failure {
                    SpawnFailure::NotFound => "not_found",
                    SpawnFailure::NotExecutable => "not_executable",
                    SpawnFailure::Other => "other",
                },
            },
            ToolEnd::DirectoryGone => Self::DirectoryGone,
            ToolEnd::EndUnknown => Self::EndUnknown,
        }
    }
}

/// What came of one run of a tool: how it ended, or that it would run in a dry
/// run (and was not started).
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ToolResultDto {
    WouldRun { would_run: bool },
    Ran(ToolEndDto),
}

/// One run of a tool, or one that would run.
#[derive(Debug, Serialize)]
struct ToolRunDto {
    /// The recipe whose means is the tool; none for a target rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    recipe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<String>,
    program: String,
    args: Vec<String>,
    #[serde(flatten)]
    result: ToolResultDto,
}

impl From<&ToolRun> for ToolRunDto {
    fn from(run: &ToolRun) -> Self {
        Self {
            recipe: match &run.by {
                ToolBy::Target => None,
                ToolBy::Recipe(recipe) => Some(recipe.to_string()),
            },
            place: place_text(&run.place),
            program: run.program.to_string(),
            args: run.args.clone(),
            result: match run.result {
                ToolResult::WouldRun => ToolResultDto::WouldRun { would_run: true },
                ToolResult::Ran(end) => ToolResultDto::Ran(end.into()),
            },
        }
    }
}

/// Why a sweep did not run, tagged by the kind of reason; each kind has the
/// fields of its own and no other. The tags are the names of the domain's
/// `SweepSkipKind` table, which a test compares one by one.
#[derive(Debug, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
enum SweepSkipDto {
    ModeOff,
    DiscoveryIncomplete,
    OtherVolume,
    VolumeUnknown,
    Unplaced { place: PlaceProblemDto },
    OwnProcessUnreadable,
    InUse { in_use: InUseDto },
    BuildsRunning { builds: usize },
    BuildsUnknown { unsure: Vec<UnsureDto>, more: usize },
    Stopped { cause: &'static str },
}

impl From<&SweepSkip> for SweepSkipDto {
    fn from(skip: &SweepSkip) -> Self {
        match skip {
            SweepSkip::ModeOff => Self::ModeOff,
            SweepSkip::DiscoveryIncomplete => Self::DiscoveryIncomplete,
            SweepSkip::OtherVolume => Self::OtherVolume,
            SweepSkip::VolumeUnknown => Self::VolumeUnknown,
            SweepSkip::Unplaced(problem) => Self::Unplaced {
                place: problem.into(),
            },
            SweepSkip::OwnProcessUnreadable => Self::OwnProcessUnreadable,
            SweepSkip::InUse(why) => Self::InUse {
                in_use: (*why).into(),
            },
            SweepSkip::BuildsRunning(count) => Self::BuildsRunning { builds: *count },
            SweepSkip::BuildsUnknown(unsures) => Self::BuildsUnknown {
                unsure: unsures.shown().iter().map(UnsureDto::from).collect(),
                more: unsures.more(),
            },
            SweepSkip::Stopped(cause) => Self::Stopped {
                cause: cause.name(),
            },
        }
    }
}

/// One reason it could not be told whether a build runs, tagged by its kind.
/// The words are this boundary's own, fixed by a test of the JSON.
#[derive(Debug, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
enum UnsureDto {
    Command {
        pid: u32,
        started_at_micros: i64,
        name: Option<String>,
    },
    Listing,
}

impl From<&Unsure> for UnsureDto {
    fn from(unsure: &Unsure) -> Self {
        match unsure {
            Unsure::Command { process, name } => Self::Command {
                pid: process.pid(),
                started_at_micros: process.started_at().as_micros(),
                name: name.for_output(),
            },
            Unsure::Listing => Self::Listing,
        }
    }
}

/// What is wrong with where the directory a sweep frees space on stands,
/// tagged by the kind of problem.
#[derive(Debug, Serialize)]
#[serde(tag = "problem", rename_all = "snake_case")]
enum PlaceProblemDto {
    Missing,
    NotPlainDir,
    Overlaps {
        /// `holding`, `workspace`, or the guarded directory: `home`, `config`
        /// or `state`.
        with: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        holding: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
    },
    Unknown,
}

impl From<&PlaceProblem> for PlaceProblemDto {
    fn from(problem: &PlaceProblem) -> Self {
        match problem {
            PlaceProblem::Missing => Self::Missing,
            PlaceProblem::NotPlainDir => Self::NotPlainDir,
            PlaceProblem::Overlaps(OverlapWith::Holding(holding)) => Self::Overlaps {
                with: "holding",
                holding: Some(holding.to_string()),
                workspace: None,
            },
            PlaceProblem::Overlaps(OverlapWith::Workspace(key)) => Self::Overlaps {
                with: "workspace",
                holding: None,
                workspace: Some(key.to_string()),
            },
            PlaceProblem::Overlaps(OverlapWith::Guarded(dir)) => Self::Overlaps {
                with: dir.name(),
                holding: None,
                workspace: None,
            },
            PlaceProblem::Unknown => Self::Unknown,
        }
    }
}

/// What a sweep does, tagged by its kind. A program sweep also keeps `program`
/// and `args` at the top of the sweep, as before `remove` and `empty` were
/// there; a future version will have them in the action only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::cli) enum SweepActionDto {
    Program { program: String, args: Vec<String> },
    Remove { entries: Vec<String> },
    Empty,
}

impl From<&SweepAction> for SweepActionDto {
    fn from(action: &SweepAction) -> Self {
        match action {
            SweepAction::Program { program, args } => Self::Program {
                program: program.to_string(),
                args: args.clone(),
            },
            SweepAction::Remove(RemovalSpec::Entries(entries)) => Self::Remove {
                entries: entries.as_slice().iter().map(ToString::to_string).collect(),
            },
            SweepAction::Remove(RemovalSpec::Contents) => Self::Empty,
        }
    }
}

/// Why one entry may not be removed, tagged by the kind of refusal.
#[derive(Debug, Serialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
enum EntryRefusalDto {
    Moved,
    NotADirectory,
    TooShallow,
    Link { part: String },
    OtherVolume { part: String },
    Unreadable,
}

impl From<&EntryRefusal> for EntryRefusalDto {
    fn from(refusal: &EntryRefusal) -> Self {
        match refusal {
            EntryRefusal::Moved => Self::Moved,
            EntryRefusal::NotADirectory => Self::NotADirectory,
            EntryRefusal::TooShallow => Self::TooShallow,
            EntryRefusal::Link { part } => Self::Link { part: part.clone() },
            EntryRefusal::OtherVolume { part } => Self::OtherVolume { part: part.clone() },
            EntryRefusal::Unreadable => Self::Unreadable,
        }
    }
}

/// A name a removal left in the directory it emptied.
#[derive(Debug, Serialize)]
struct LeftBehindDto {
    name: String,
    why: &'static str,
}

/// What a removal left behind: how many names, and the first of them.
#[derive(Debug, Serialize)]
struct LeftDto {
    count: u32,
    first: Vec<LeftBehindDto>,
}

impl From<&LeftTally> for LeftDto {
    fn from(left: &LeftTally) -> Self {
        Self {
            count: left.count(),
            first: left
                .first()
                .iter()
                .map(|behind| LeftBehindDto {
                    name: behind.name.clone(),
                    why: behind.why.name(),
                })
                .collect(),
        }
    }
}

/// How a sweep that removes itself ended, as a tag with what it carries.
#[derive(Debug, Serialize)]
#[serde(tag = "end", rename_all = "snake_case")]
enum RemovalEndDto {
    Removed {
        removed: u32,
        absent: u32,
        left: LeftDto,
        kept_mounts: u32,
    },
    Unlisted {
        #[serde(flatten)]
        refusal: EntryRefusalDto,
    },
    Refused {
        entry: String,
        #[serde(flatten)]
        refusal: EntryRefusalDto,
        removed: u32,
    },
    Failed {
        entry: String,
        failure: &'static str,
        removed: u32,
    },
    Stopped {
        /// `budget`, `cancelled` or `no_room`.
        cause: &'static str,
        removed: u32,
    },
}

impl From<&RemovalEnd> for RemovalEndDto {
    fn from(end: &RemovalEnd) -> Self {
        match end {
            RemovalEnd::Done {
                removed,
                absent,
                left,
                kept_mounts,
            } => Self::Removed {
                removed: *removed,
                absent: *absent,
                left: left.into(),
                kept_mounts: *kept_mounts,
            },
            RemovalEnd::Unlisted(why) => Self::Unlisted {
                refusal: why.into(),
            },
            RemovalEnd::Refused {
                entry,
                why,
                removed,
            } => Self::Refused {
                entry: entry.to_string(),
                refusal: why.into(),
                removed: *removed,
            },
            RemovalEnd::Failed {
                entry,
                kind,
                removed,
            } => Self::Failed {
                entry: entry.to_string(),
                failure: kind.name(),
                removed: *removed,
            },
            RemovalEnd::Stopped { why, removed } => Self::Stopped {
                cause: match why {
                    RemovalStop::Stopped(cause) => cause.name(),
                    RemovalStop::NoRoom => "no_room",
                },
                removed: *removed,
            },
        }
    }
}

/// What came of one sweep: how it ended, that it would run in a dry run (and
/// was not started), or why it did not run.
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum SweepResultDto {
    WouldRun { would_run: bool },
    Ran(ToolEndDto),
    Removed(RemovalEndDto),
    Skipped { skipped: SweepSkipDto },
}

/// One sweep, with what came of it. A program sweep keeps its `program` and
/// `args` at the top, beside `action`; one that removes has only `action`.
#[derive(Debug, Serialize)]
pub(super) struct SweepRunDto {
    name: String,
    action: SweepActionDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Vec<String>>,
    #[serde(flatten)]
    result: SweepResultDto,
}

impl From<&SweepRun> for SweepRunDto {
    fn from(run: &SweepRun) -> Self {
        let (program, args) = top_level_program(&run.action);
        Self {
            name: run.name.to_string(),
            action: (&run.action).into(),
            program,
            args,
            result: match &run.result {
                SweepResult::WouldRun => SweepResultDto::WouldRun { would_run: true },
                SweepResult::Ran(end) => SweepResultDto::Ran((*end).into()),
                SweepResult::Removed(end) => SweepResultDto::Removed(end.into()),
                SweepResult::Skipped(why) => SweepResultDto::Skipped {
                    skipped: why.into(),
                },
            },
        }
    }
}

/// The `program` and `args` a program sweep keeps at the top of its JSON; none
/// for a sweep that removes.
pub(super) fn top_level_program(action: &SweepAction) -> (Option<String>, Option<Vec<String>>) {
    match action {
        SweepAction::Program { program, args } => (Some(program.to_string()), Some(args.clone())),
        SweepAction::Remove(_) => (None, None),
    }
}

/// A keep that kept a holding, as the path of the line of the settings or the
/// id of the declaration.
fn keep_ref_name(keep: &KeepRef) -> String {
    match keep {
        KeepRef::Settings(path) => path.to_string(),
        KeepRef::Declared(id) => id.to_string(),
    }
}

/// Why a holding of the ledger was kept, tagged by the kind of reason.
#[derive(Debug, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
enum HoldingKeptDto {
    Kept {
        keep: String,
    },
    KeepInside {
        keeps: Vec<String>,
    },
    KeepUnknown {
        keep: String,
    },
    NotRead {
        fact: &'static str,
    },
    Unreadable {
        fact: &'static str,
    },
    Busy {
        in_use: Vec<String>,
    },
    RecentlyWritten {
        at_micros: i64,
        idle_until_micros: i64,
    },
    NothingWritten,
    UnderCap {
        size_bytes: u64,
        high_bytes: u64,
    },
}

impl From<&KeepWhy> for HoldingKeptDto {
    fn from(why: &KeepWhy) -> Self {
        match why {
            KeepWhy::Kept(keep) => Self::Kept {
                keep: keep_ref_name(keep),
            },
            KeepWhy::KeepInside(keeps) => Self::KeepInside {
                keeps: keeps.iter().map(keep_ref_name).collect(),
            },
            KeepWhy::KeepUnknown(keep) => Self::KeepUnknown {
                keep: keep_ref_name(keep),
            },
            KeepWhy::NotRead(fact) => Self::NotRead { fact: fact.name() },
            KeepWhy::Unreadable(fact) => Self::Unreadable { fact: fact.name() },
            KeepWhy::Busy(volumes) => Self::Busy {
                in_use: volumes.iter().map(ToString::to_string).collect(),
            },
            KeepWhy::RecentlyWritten { at, idle_until } => Self::RecentlyWritten {
                at_micros: at.as_micros(),
                idle_until_micros: idle_until.as_micros(),
            },
            KeepWhy::NothingWritten => Self::NothingWritten,
            KeepWhy::UnderCap { size, high } => Self::UnderCap {
                size_bytes: size.get(),
                high_bytes: high.get(),
            },
        }
    }
}

/// One holding of the ledger that may be reclaimed, and what came of it.
#[derive(Debug, Serialize)]
pub(super) struct HoldingRunDto {
    holding: String,
    /// `keep` or `reclaim`.
    decision: &'static str,
    /// Only for a holding that was kept.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    kept: Option<HoldingKeptDto>,
    /// The volumes of a container store that run, only for one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    volumes: Vec<String>,
    /// The volumes of a container store that were left because a container
    /// uses them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    held_back: Vec<String>,
    /// The sweep that reclaims it: its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    sweep: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sweeps: Vec<SweepRunDto>,
}

impl From<&HoldingRun> for HoldingRunDto {
    fn from(run: &HoldingRun) -> Self {
        let (decision, kept, volumes, held_back, sweep) = match &run.decision {
            ReclaimDecision::Keep(why) => (
                "keep",
                Some(HoldingKeptDto::from(why)),
                Vec::new(),
                Vec::new(),
                None,
            ),
            ReclaimDecision::Reclaim(Action::Sweep(sweep)) => (
                "reclaim",
                None,
                Vec::new(),
                Vec::new(),
                Some(sweep.to_string()),
            ),
            ReclaimDecision::Reclaim(Action::SweepVolumes {
                sweep,
                volumes,
                held_back,
            }) => (
                "reclaim",
                None,
                volumes.iter().map(ToString::to_string).collect(),
                held_back.iter().map(ToString::to_string).collect(),
                Some(sweep.to_string()),
            ),
        };
        Self {
            holding: run.holding.to_string(),
            decision,
            kept,
            volumes,
            held_back,
            sweep,
            sweeps: run.swept.iter().map(SweepRunDto::from).collect(),
        }
    }
}

/// Why a work copy of the ledger stays, tagged by the kind of reason; each kind
/// has the fields of its own and no other.
#[derive(Debug, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
enum StayWhyDto {
    Missing,
    NotPlainDir,
    Overlaps {
        /// `holding`, `workspace`, or the guarded directory: `home`, `config`
        /// or `state`.
        with: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        holding: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
    },
    PlaceUnknown,
    Kept {
        keep: String,
    },
    KeepInside {
        keeps: Vec<String>,
    },
    KeepUnknown {
        keep: String,
    },
    OtherVolume,
    VolumeUnknown,
    Unreadable,
    InnerWorkTree {
        /// `some`, `unknown`, `timed_out`, `cancelled` or `none`.
        inner: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<u32>,
    },
    ProcessesInside {
        count: u32,
    },
    InsideUnknown {
        /// `listing`, `owners` or `unplaced`.
        doubt: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        unplaced: Option<usize>,
    },
    HolderActive,
    HolderUnknown {
        doubt: &'static str,
    },
    HolderUnread,
    InGrace {
        ended_micros: i64,
        until_micros: i64,
    },
    KeyUnread,
    NotHeld,
    RootMoved,
    NoRoom,
}

impl From<&StayWhy> for StayWhyDto {
    fn from(why: &StayWhy) -> Self {
        match why {
            StayWhy::Missing => Self::Missing,
            StayWhy::NotPlainDir => Self::NotPlainDir,
            StayWhy::Overlaps(OverlapWith::Holding(holding)) => Self::Overlaps {
                with: "holding",
                holding: Some(holding.to_string()),
                workspace: None,
            },
            StayWhy::Overlaps(OverlapWith::Workspace(key)) => Self::Overlaps {
                with: "workspace",
                holding: None,
                workspace: Some(key.to_string()),
            },
            StayWhy::Overlaps(OverlapWith::Guarded(dir)) => Self::Overlaps {
                with: dir.name(),
                holding: None,
                workspace: None,
            },
            StayWhy::PlaceUnknown => Self::PlaceUnknown,
            StayWhy::Kept(keep) => Self::Kept {
                keep: keep_ref_name(keep),
            },
            StayWhy::KeepInside(keeps) => Self::KeepInside {
                keeps: keeps.iter().map(keep_ref_name).collect(),
            },
            StayWhy::KeepUnknown(keep) => Self::KeepUnknown {
                keep: keep_ref_name(keep),
            },
            StayWhy::OtherVolume => Self::OtherVolume,
            StayWhy::VolumeUnknown => Self::VolumeUnknown,
            StayWhy::Unreadable => Self::Unreadable,
            StayWhy::InnerWorkTree(Inner::Some { count }) => Self::InnerWorkTree {
                inner: "some",
                count: Some(*count),
            },
            StayWhy::InnerWorkTree(Inner::Unknown) => Self::InnerWorkTree {
                inner: "unknown",
                count: None,
            },
            StayWhy::InnerWorkTree(Inner::TimedOut) => Self::InnerWorkTree {
                inner: "timed_out",
                count: None,
            },
            StayWhy::InnerWorkTree(Inner::Cancelled) => Self::InnerWorkTree {
                inner: "cancelled",
                count: None,
            },
            StayWhy::InnerWorkTree(Inner::None) => Self::InnerWorkTree {
                inner: "none",
                count: None,
            },
            StayWhy::ProcessesInside(count) => Self::ProcessesInside { count: *count },
            StayWhy::InsideUnknown(InsideDoubt::Listing) => Self::InsideUnknown {
                doubt: "listing",
                unplaced: None,
            },
            StayWhy::InsideUnknown(InsideDoubt::Owners) => Self::InsideUnknown {
                doubt: "owners",
                unplaced: None,
            },
            StayWhy::InsideUnknown(InsideDoubt::Unplaced(own)) => Self::InsideUnknown {
                doubt: "unplaced",
                unplaced: Some(own.len()),
            },
            StayWhy::HolderActive => Self::HolderActive,
            StayWhy::HolderUnknown(HolderDoubt::NoJob) => Self::HolderUnknown { doubt: "no_job" },
            StayWhy::HolderUnread => Self::HolderUnread,
            StayWhy::InGrace { ended, until } => Self::InGrace {
                ended_micros: ended.as_micros(),
                until_micros: until.as_micros(),
            },
            StayWhy::KeyUnread => Self::KeyUnread,
            StayWhy::NotHeld => Self::NotHeld,
            StayWhy::RootMoved => Self::RootMoved,
            StayWhy::NoRoom => Self::NoRoom,
        }
    }
}

/// How the removal of a candidate came out, tagged.
#[derive(Debug, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum RemoveOutcomeDto {
    Removed { unplaced: u32 },
    WouldRemove,
    Refused { in_use: InUseDto },
    Replanned { stays: StayWhyDto },
    OwnProcessUnreadable,
    StoreUnread,
    Failed { error: String },
}

impl From<&RemoveOutcome> for RemoveOutcomeDto {
    fn from(outcome: &RemoveOutcome) -> Self {
        match outcome {
            RemoveOutcome::Removed { unplaced } => Self::Removed {
                unplaced: *unplaced,
            },
            RemoveOutcome::WouldRemove => Self::WouldRemove,
            RemoveOutcome::Refused(why) => Self::Refused {
                in_use: (*why).into(),
            },
            RemoveOutcome::Replanned(why) => Self::Replanned { stays: why.into() },
            RemoveOutcome::OwnProcessUnreadable => Self::OwnProcessUnreadable,
            RemoveOutcome::StoreUnread => Self::StoreUnread,
            RemoveOutcome::Failed(words) => Self::Failed {
                error: words.clone(),
            },
        }
    }
}

/// One work copy of the ledger, and what came of it.
#[derive(Debug, Serialize)]
pub(super) struct WorkCopyRunDto {
    holding: String,
    /// `candidate` or `keep`.
    plan: &'static str,
    /// The root of a candidate.
    #[serde(skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    /// What a candidate took when it was walked.
    #[serde(skip_serializing_if = "Option::is_none")]
    size_bytes: Option<u64>,
    /// Why a copy that stays, stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    stays: Option<StayWhyDto>,
    /// What came of a candidate.
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<RemoveOutcomeDto>,
}

impl From<&WorkCopyRun> for WorkCopyRunDto {
    fn from(run: &WorkCopyRun) -> Self {
        let (plan, root, size_bytes, stays) = match &run.plan {
            RemovePlanView::Candidate { root, size } => {
                ("candidate", Some(root.to_string()), Some(size.get()), None)
            }
            RemovePlanView::Keep(why) => ("keep", None, None, Some(StayWhyDto::from(why))),
        };
        Self {
            holding: run.holding.to_string(),
            plan,
            root,
            size_bytes,
            stays,
            outcome: run.outcome.as_ref().map(RemoveOutcomeDto::from),
        }
    }
}

/// One directory removed, or that would be.
#[derive(Debug, Serialize)]
struct RemovedDto {
    recipe: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<String>,
    dir: String,
    bytes: u64,
}

impl From<&Removed> for RemovedDto {
    fn from(removed: &Removed) -> Self {
        Self {
            recipe: removed.recipe.to_string(),
            place: place_text(&removed.place),
            dir: removed.dir.to_string(),
            bytes: removed.bytes.get(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct WorkspaceDto {
    workspace: String,
    removed: Vec<RemovedDto>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ToolRunDto>,
    kept: Vec<KeptDto>,
}

impl From<&WorkspaceReport> for WorkspaceDto {
    fn from(report: &WorkspaceReport) -> Self {
        Self {
            workspace: report.workspace.to_string(),
            removed: report.removed.iter().map(RemovedDto::from).collect(),
            tools: report.tools.iter().map(ToolRunDto::from).collect(),
            kept: report
                .kept
                .iter()
                .map(|kept| KeptDto::of(kept, report))
                .collect(),
        }
    }
}

/// The JSON of `clean`. With the mode `dry_run`, `removed` lists what would be
/// removed.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum CleanDto {
    Clean {
        mode: &'static str,
        workspaces: Vec<WorkspaceDto>,
        unreadable: Vec<String>,
        /// Only there when the ledger has a cache or a container store.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        holdings: Vec<HoldingRunDto>,
        /// Only there when the ledger has a work copy (and the mode inspects).
        #[serde(skip_serializing_if = "Vec::is_empty")]
        work_copies: Vec<WorkCopyRunDto>,
        /// Only there when the settings name a sweep that no holding names.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        sweeps: Vec<SweepRunDto>,
        /// Only there when a signal cancelled the cleaning.
        #[serde(skip_serializing_if = "Option::is_none")]
        cancelled: Option<bool>,
    },
}

impl From<&CleanReport> for CleanDto {
    fn from(report: &CleanReport) -> Self {
        Self::Clean {
            mode: report.mode.name(),
            workspaces: report.workspaces.iter().map(WorkspaceDto::from).collect(),
            unreadable: report.unreadable.iter().map(ToString::to_string).collect(),
            holdings: report.holdings.iter().map(HoldingRunDto::from).collect(),
            work_copies: report
                .work_copies
                .iter()
                .map(WorkCopyRunDto::from)
                .collect(),
            sweeps: report.sweeps.iter().map(SweepRunDto::from).collect(),
            cancelled: match report.end {
                CleanEnd::Finished => None,
                CleanEnd::Cancelled => Some(true),
            },
        }
    }
}

/// A workspace held for a cleaning, as `status` shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(in crate::cli) struct CleaningDto {
    pub(in crate::cli) workspace: String,
    pub(in crate::cli) overlapping: Vec<String>,
    pub(in crate::cli) holder: String,
    pub(in crate::cli) pid: Option<u32>,
    pub(in crate::cli) began_at_micros: i64,
    pub(in crate::cli) until_micros: i64,
}

impl From<&Cleaning> for CleaningDto {
    fn from(cleaning: &Cleaning) -> Self {
        Self {
            workspace: cleaning.target().to_string(),
            overlapping: cleaning
                .group()
                .overlapping()
                .iter()
                .map(ToString::to_string)
                .collect(),
            holder: cleaning.holder().name().to_string(),
            pid: cleaning
                .holder()
                .evidence()
                .identities()
                .next()
                .map(|process| process.pid()),
            began_at_micros: cleaning.began_at().as_micros(),
            until_micros: cleaning.until().as_micros(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::json_of;
    use crate::cli::exit::CliOutcome;
    use lanectl::app::{CleanReport, HoldingRun, WorkspaceReport};
    use lanectl::domain::cleanup::{
        ArtifactDir, CleanMode, KeepReason, Keeps, Kept, PlaceDir, Removed, ScanDir, SkipReason,
    };
    use lanectl::domain::health::Bytes;
    use lanectl::domain::holding::{KeepWhy, ReclaimDecision};
    use lanectl::domain::ids::{KeepId, RecipeName, WorkspaceKey};
    use lanectl::domain::queue::InUse;
    use serde_json::json;

    fn removed(dir: &str, bytes: u64) -> Removed {
        Removed {
            recipe: RecipeName::new("cargo").unwrap(),
            place: PlaceDir::root(),
            dir: ArtifactDir::new(dir).unwrap(),
            bytes: Bytes::new(bytes),
        }
    }

    fn workspace(path: &str, removed: Vec<Removed>, kept: Vec<Kept>) -> WorkspaceReport {
        WorkspaceReport {
            workspace: WorkspaceKey::new(path).unwrap(),
            removed,
            kept,
            keeps: Keeps::default(),
            tools: Vec::new(),
        }
    }

    #[test]
    fn a_workspace_kept_for_a_keep_carries_the_keep_it_was_judged_against() {
        use lanectl::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath, KeepRef};
        use lanectl::domain::ids::OwnerName;
        use lanectl::domain::time::Timestamp;
        let declared = DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(1)),
            path: KeepPath::new("/w/a").unwrap(),
            owner: OwnerName::new("alpha").unwrap(),
            at: Timestamp::from_micros(1_000_000),
            end: KeepEnd::At(Timestamp::from_micros(9_000_000)),
        };
        let line = KeepPath::new("/w/b").unwrap();
        let mut kept = workspace(
            "/w/a",
            Vec::new(),
            vec![
                Kept::Workspace(KeepReason::Declared(KeepRef::Declared(declared.id))),
                Kept::Workspace(KeepReason::Declared(KeepRef::Settings(line.clone()))),
                Kept::Workspace(KeepReason::KeepUnknown(KeepRef::Declared(declared.id))),
                Kept::Workspace(KeepReason::KeepUnknown(KeepRef::Settings(line.clone()))),
                Kept::Workspace(KeepReason::KeepUnknown(KeepRef::Declared(KeepId::new(
                    uuid::Uuid::from_u128(9),
                )))),
                Kept::Workspace(KeepReason::Declared(KeepRef::Declared(KeepId::new(
                    uuid::Uuid::from_u128(8),
                )))),
            ],
        );
        kept.keeps = Keeps::new([declared.clone()], [line]);
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![kept],
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let json = json_of(CliOutcome::Clean(report));
        assert_eq!(
            json["workspaces"][0]["kept"],
            json!([
                {
                    "kind": "workspace",
                    "reason": "declared",
                    "keep": {
                        "origin": "declared",
                        "id": declared.id.to_string(),
                        "path": "/w/a",
                        "owner": "alpha",
                        "at_micros": 1_000_000,
                        "until_micros": 9_000_000,
                    },
                },
                {
                    "kind": "workspace",
                    "reason": "declared",
                    "keep": {"origin": "settings", "path": "/w/b"},
                },
                {
                    "kind": "workspace",
                    "reason": "keep_unknown",
                    "keep": {
                        "origin": "declared",
                        "id": declared.id.to_string(),
                        "path": "/w/a",
                        "owner": "alpha",
                        "at_micros": 1_000_000,
                        "until_micros": 9_000_000,
                    },
                },
                {
                    "kind": "workspace",
                    "reason": "keep_unknown",
                    "keep": {"origin": "settings", "path": "/w/b"},
                },
                {
                    "kind": "workspace",
                    "reason": "keep_unknown",
                    "keep": {"origin": "unlisted", "id": uuid::Uuid::from_u128(9).to_string()},
                },
                {
                    "kind": "workspace",
                    "reason": "declared",
                    "keep": {"origin": "unlisted", "id": uuid::Uuid::from_u128(8).to_string()},
                },
            ])
        );
    }

    #[test]
    fn clean_lists_each_workspace_with_what_was_removed_and_what_was_kept_and_why() {
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![
                workspace("/w/a", vec![removed("target", 1_500)], Vec::new()),
                workspace(
                    "/w/b",
                    Vec::new(),
                    vec![
                        Kept::Workspace(KeepReason::RecentlyUsed),
                        Kept::InUse(InUse::Leased),
                        Kept::OwnProcessUnreadable,
                        Kept::Directory {
                            recipe: RecipeName::new("gradle").unwrap(),
                            place: PlaceDir::root(),
                            dir: ArtifactDir::new(".gradle").unwrap(),
                            why: SkipReason::Redirected,
                        },
                        Kept::Failed {
                            recipe: RecipeName::new("gradle").unwrap(),
                            place: PlaceDir::root(),
                            dir: ArtifactDir::new("build").unwrap(),
                        },
                    ],
                ),
            ],
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        assert_eq!(
            json_of(CliOutcome::Clean(report)),
            json!({
                "outcome": "clean",
                "mode": "dry_run",
                "unreadable": [],
                "workspaces": [
                    {
                        "workspace": "/w/a",
                        "removed": [{"recipe": "cargo", "dir": "target", "bytes": 1500}],
                        "kept": [],
                    },
                    {
                        "workspace": "/w/b",
                        "removed": [],
                        "kept": [
                            {"kind": "workspace", "reason": "recently_used"},
                            {"kind": "in_use", "why": "leased"},
                            {"kind": "own_process_unreadable"},
                            {"kind": "directory", "recipe": "gradle", "dir": ".gradle", "why": "redirected"},
                            {"kind": "failed", "recipe": "gradle", "dir": "build"},
                        ],
                    },
                ],
            })
        );
    }

    #[test]
    fn a_directory_that_was_gone_and_a_workspace_whose_means_could_not_be_told_have_their_own_names()
     {
        use lanectl::domain::cleanup::{ToolBy, ToolEnd, ToolProgram, ToolResult, ToolRun};
        use lanectl::domain::job::SpawnFailure;
        let ran = |end| ToolRun {
            by: ToolBy::Target,
            place: PlaceDir::new("web").unwrap(),
            program: ToolProgram::new("/opt/tools/bin/cleaner").unwrap(),
            args: vec!["/w/a/web".to_owned()],
            result: ToolResult::Ran(end),
        };
        let mut reported = workspace("/w/a", Vec::new(), vec![Kept::MeansUnknown]);
        reported.tools = vec![
            ran(ToolEnd::DirectoryGone),
            ran(ToolEnd::NotStarted(SpawnFailure::NotFound)),
        ];
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: vec![reported],
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let json = json_of(CliOutcome::Clean(report));
        let tool = |end: serde_json::Value| {
            let mut run = json!({
                "place": "web",
                "program": "/opt/tools/bin/cleaner",
                "args": ["/w/a/web"],
            });
            run.as_object_mut()
                .unwrap()
                .extend(end.as_object().unwrap().clone());
            run
        };
        assert_eq!(
            json["workspaces"][0]["tools"],
            json!([
                tool(json!({"end": "directory_gone"})),
                tool(json!({"end": "not_started", "failure": "not_found"})),
            ])
        );
        assert_eq!(
            json["workspaces"][0]["kept"],
            json!([{"kind": "means_unknown"}])
        );
    }

    #[test]
    fn each_sweep_says_how_it_ended_that_it_would_run_or_why_it_did_not_and_none_means_no_key() {
        use lanectl::domain::cleanup::{
            StopCause, SweepAction, SweepResult, SweepRun, SweepSkip, ToolEnd, ToolProgram,
        };
        use lanectl::domain::ids::SweepName;
        let sweep = |name: &str, result| SweepRun {
            name: SweepName::new(name).unwrap(),
            action: SweepAction::Program {
                program: ToolProgram::new("/opt/tools/bin/free-caches").unwrap(),
                args: vec!["--all".to_owned()],
            },
            result,
        };
        let report = |sweeps| CleanReport {
            mode: CleanMode::On,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps,
            end: lanectl::app::CleanEnd::Finished,
        };
        let json = json_of(CliOutcome::Clean(report(vec![
            sweep("ran", SweepResult::Ran(ToolEnd::Exited(0))),
            sweep(
                "stopped",
                SweepResult::Ran(ToolEnd::Stopped(StopCause::Budget)),
            ),
            sweep("would", SweepResult::WouldRun),
            sweep("builds", SweepResult::Skipped(SweepSkip::BuildsRunning(2))),
            sweep(
                "held",
                SweepResult::Skipped(SweepSkip::InUse(InUse::Waiting)),
            ),
            sweep(
                "late",
                SweepResult::Skipped(SweepSkip::Stopped(StopCause::Cancelled)),
            ),
            sweep("volume", SweepResult::Skipped(SweepSkip::OtherVolume)),
        ])));
        let base = |name: &str| {
            json!({
                "name": name,
                "action": {"kind": "program", "program": "/opt/tools/bin/free-caches", "args": ["--all"]},
                "program": "/opt/tools/bin/free-caches",
                "args": ["--all"],
            })
        };
        let with = |name: &str, extra: serde_json::Value| {
            let mut one = base(name);
            one.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            one
        };
        assert_eq!(
            json["sweeps"],
            json!([
                with("ran", json!({"end": "exited", "code": 0})),
                with("stopped", json!({"end": "stopped", "cause": "budget"})),
                with("would", json!({"would_run": true})),
                with(
                    "builds",
                    json!({"skipped": {"why": "builds_running", "builds": 2}})
                ),
                with(
                    "held",
                    json!({"skipped": {"why": "in_use", "in_use": "waiting"}})
                ),
                with(
                    "late",
                    json!({"skipped": {"why": "stopped", "cause": "cancelled"}})
                ),
                with("volume", json!({"skipped": {"why": "other_volume"}})),
            ])
        );
        let none = json_of(CliOutcome::Clean(report(Vec::new())));
        assert!(none.get("sweeps").is_none(), "{none}");
    }

    #[test]
    fn the_tag_of_every_sweep_reason_is_the_name_the_domain_gives_its_kind() {
        use lanectl::domain::cleanup::{StopCause, SweepSkip, SweepSkipKind};
        use lanectl::domain::guard::Unsure;
        // A match on the kind: a kind added to the domain's table has to be
        // given here before this compiles.
        let of_kind = |kind| match kind {
            SweepSkipKind::ModeOff => SweepSkip::ModeOff,
            SweepSkipKind::DiscoveryIncomplete => SweepSkip::DiscoveryIncomplete,
            SweepSkipKind::OtherVolume => SweepSkip::OtherVolume,
            SweepSkipKind::VolumeUnknown => SweepSkip::VolumeUnknown,
            SweepSkipKind::Unplaced => {
                SweepSkip::Unplaced(lanectl::domain::holding::PlaceProblem::Missing)
            }
            SweepSkipKind::OwnProcessUnreadable => SweepSkip::OwnProcessUnreadable,
            SweepSkipKind::InUse => SweepSkip::InUse(InUse::Leased),
            SweepSkipKind::BuildsRunning => SweepSkip::BuildsRunning(1),
            SweepSkipKind::BuildsUnknown => SweepSkip::BuildsUnknown(
                lanectl::domain::guard::Unsures::of(vec![Unsure::Listing]).unwrap(),
            ),
            SweepSkipKind::Stopped => SweepSkip::Stopped(StopCause::Budget),
        };
        for kind in SweepSkipKind::ALL {
            let skip = of_kind(kind);
            assert_eq!(skip.kind(), kind);
            let dto = super::SweepSkipDto::from(&skip);
            let json = serde_json::to_value(&dto).unwrap();
            assert_eq!(json["why"], kind.name(), "{kind:?}");
            // Only the fields of its own kind, and nothing for a kind with none.
            let extra = json.as_object().unwrap().len() - 1;
            let expected = match kind {
                SweepSkipKind::InUse
                | SweepSkipKind::BuildsRunning
                | SweepSkipKind::Stopped
                | SweepSkipKind::Unplaced => 1,
                SweepSkipKind::BuildsUnknown => 2,
                _ => 0,
            };
            assert_eq!(extra, expected, "{json}");
        }
    }

    #[test]
    fn a_sweep_that_removes_has_its_action_and_no_program_and_says_how_it_ended() {
        use lanectl::domain::cleanup::{
            EntryRefusal, LeftTally, RemovalEnd, RemovalFailure, RemovalSpec, RemovalStop,
            StopCause, SweepAction, SweepEntry, SweepResult, SweepRun, SweepSkip,
        };
        use lanectl::domain::holding::{GuardedDir, OverlapWith, PlaceProblem};
        use lanectl::domain::ids::{SweepName, WorkspaceKey};
        let entries = |raws: &[&str]| {
            SweepAction::Remove(
                RemovalSpec::entries(
                    raws.iter()
                        .map(|raw| SweepEntry::parse(raw).unwrap())
                        .collect(),
                )
                .unwrap(),
            )
        };
        let sweep = |name: &str, action, result| SweepRun {
            name: SweepName::new(name).unwrap(),
            action,
            result,
        };
        let removing = |name: &str, end| {
            sweep(
                name,
                entries(&["8.12/transforms", "build-cache-1"]),
                SweepResult::Removed(end),
            )
        };
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: vec![
                removing(
                    "done",
                    RemovalEnd::Done {
                        removed: 2,
                        absent: 0,
                        left: LeftTally::default(),
                        kept_mounts: 1,
                    },
                ),
                removing(
                    "refused",
                    RemovalEnd::Refused {
                        entry: SweepEntry::parse("8.12/transforms").unwrap(),
                        why: EntryRefusal::Link {
                            part: "8.12".to_owned(),
                        },
                        removed: 0,
                    },
                ),
                removing(
                    "failed",
                    RemovalEnd::Failed {
                        entry: SweepEntry::parse("build-cache-1").unwrap(),
                        kind: RemovalFailure::PermissionDenied,
                        removed: 1,
                    },
                ),
                removing("no-room", RemovalStop::NoRoom.not_started()),
                removing(
                    "late",
                    RemovalStop::Stopped(StopCause::Budget).not_started(),
                ),
                removing("unlisted", RemovalEnd::Unlisted(EntryRefusal::Moved)),
                sweep(
                    "emptying",
                    SweepAction::Remove(RemovalSpec::Contents),
                    SweepResult::WouldRun,
                ),
                sweep(
                    "unplaced",
                    entries(&["a"]),
                    SweepResult::Skipped(SweepSkip::Unplaced(PlaceProblem::Overlaps(
                        OverlapWith::Guarded(GuardedDir::Home),
                    ))),
                ),
                sweep(
                    "in-workspace",
                    entries(&["a"]),
                    SweepResult::Skipped(SweepSkip::Unplaced(PlaceProblem::Overlaps(
                        OverlapWith::Workspace(WorkspaceKey::new("/work/a").unwrap()),
                    ))),
                ),
            ],
            end: lanectl::app::CleanEnd::Finished,
        };
        let json = json_of(CliOutcome::Clean(report));
        let action = json!({"kind": "remove", "entries": ["8.12/transforms", "build-cache-1"]});
        let sweeps = json["sweeps"].as_array().unwrap();
        for one in sweeps {
            assert!(one.get("program").is_none(), "{one}");
            assert!(one.get("args").is_none(), "{one}");
        }
        assert_eq!(
            sweeps[0],
            json!({
                "name": "done", "action": action,
                "end": "removed", "removed": 2, "absent": 0,
                "left": {"count": 0, "first": []}, "kept_mounts": 1,
            })
        );
        assert_eq!(
            sweeps[1],
            json!({
                "name": "refused", "action": action,
                "end": "refused", "entry": "8.12/transforms",
                "refusal": "link", "part": "8.12", "removed": 0,
            })
        );
        assert_eq!(
            sweeps[2],
            json!({
                "name": "failed", "action": action,
                "end": "failed", "entry": "build-cache-1",
                "failure": "permission_denied", "removed": 1,
            })
        );
        assert_eq!(
            sweeps[3],
            json!({
                "name": "no-room", "action": action,
                "end": "stopped", "cause": "no_room", "removed": 0,
            })
        );
        assert_eq!(
            sweeps[4],
            json!({
                "name": "late", "action": action,
                "end": "stopped", "cause": "budget", "removed": 0,
            })
        );
        assert_eq!(
            sweeps[5],
            json!({
                "name": "unlisted", "action": action,
                "end": "unlisted", "refusal": "moved",
            })
        );
        assert_eq!(
            sweeps[6],
            json!({"name": "emptying", "action": {"kind": "empty"}, "would_run": true})
        );
        assert_eq!(
            sweeps[7],
            json!({
                "name": "unplaced",
                "action": {"kind": "remove", "entries": ["a"]},
                "skipped": {
                    "why": "unplaced",
                    "place": {"problem": "overlaps", "with": "home"},
                },
            })
        );
        assert_eq!(
            sweeps[8],
            json!({
                "name": "in-workspace",
                "action": {"kind": "remove", "entries": ["a"]},
                "skipped": {
                    "why": "unplaced",
                    "place": {
                        "problem": "overlaps",
                        "with": "workspace",
                        "workspace": "/work/a",
                    },
                },
            })
        );
    }

    #[test]
    fn what_a_listing_left_behind_is_counted_and_the_first_names_are_shown_with_why() {
        use lanectl::domain::cleanup::{
            LeftBehind, LeftTally, LeftWhy, RemovalEnd, RemovalSpec, SweepAction, SweepResult,
            SweepRun,
        };
        use lanectl::domain::ids::SweepName;
        let left = LeftTally::recorded(
            3,
            vec![LeftBehind {
                name: "current".to_owned(),
                why: LeftWhy::Link,
            }],
        )
        .unwrap();
        let run = SweepRun {
            name: SweepName::new("go-build").unwrap(),
            action: SweepAction::Remove(RemovalSpec::Contents),
            result: SweepResult::Removed(RemovalEnd::Done {
                removed: 14,
                absent: 0,
                left,
                kept_mounts: 0,
            }),
        };
        let json = serde_json::to_value(super::SweepRunDto::from(&run)).unwrap();
        assert_eq!(
            json["left"],
            json!({"count": 3, "first": [{"name": "current", "why": "link"}]})
        );
        assert_eq!(json["action"], json!({"kind": "empty"}));
    }

    #[test]
    fn a_build_that_could_not_be_told_names_each_doubt_with_the_words_of_its_kind() {
        use lanectl::domain::cleanup::SweepSkip;
        use lanectl::domain::guard::{TableName, Unsure, Unsures};
        use lanectl::domain::owner::ProcessIdentity;
        use lanectl::domain::time::Timestamp;
        let command = |pid, name: &str| Unsure::Command {
            process: ProcessIdentity::new(pid, Timestamp::from_micros(1_700_000_000_000_000)),
            name: TableName::of(name),
        };
        let skip = SweepSkip::BuildsUnknown(
            Unsures::recorded(vec![command(9711, "rustc"), command(9712, "")], 4).unwrap(),
        );
        let listing = serde_json::to_value(super::SweepSkipDto::from(&SweepSkip::BuildsUnknown(
            Unsures::of(vec![Unsure::Listing]).unwrap(),
        )))
        .unwrap();
        assert_eq!(
            listing,
            json!({"why": "builds_unknown", "unsure": [{"why": "listing"}], "more": 0})
        );
        let json = serde_json::to_value(super::SweepSkipDto::from(&skip)).unwrap();
        assert_eq!(
            json,
            json!({
                "why": "builds_unknown",
                "unsure": [
                    {"why": "command", "pid": 9711, "started_at_micros": 1_700_000_000_000_000_i64, "name": "rustc"},
                    {"why": "command", "pid": 9712, "started_at_micros": 1_700_000_000_000_000_i64, "name": null},
                ],
                "more": 4,
            })
        );
    }

    #[test]
    fn a_clean_of_nothing_is_an_empty_list() {
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        assert_eq!(
            json_of(CliOutcome::Clean(report)),
            json!({"outcome": "clean", "mode": "on", "workspaces": [], "unreadable": []})
        );
    }

    #[test]
    fn a_place_below_the_workspace_a_new_reason_and_an_unreadable_directory_are_in_the_json() {
        let nested = PlaceDir::new("crates/x").unwrap();
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![workspace(
                "/w/a",
                vec![Removed {
                    place: nested.clone(),
                    ..removed("target", 7)
                }],
                vec![
                    Kept::Workspace(KeepReason::ActivityUnknown),
                    Kept::Workspace(KeepReason::NotTracked),
                    Kept::Directory {
                        recipe: RecipeName::new("cargo").unwrap(),
                        place: nested.clone(),
                        dir: ArtifactDir::new("target").unwrap(),
                        why: SkipReason::HoldsBoundary,
                    },
                    Kept::Failed {
                        recipe: RecipeName::new("cargo").unwrap(),
                        place: nested,
                        dir: ArtifactDir::new("target").unwrap(),
                    },
                ],
            )],
            unreadable: vec![ScanDir::new("/w/secret").unwrap()],
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        assert_eq!(
            json_of(CliOutcome::Clean(report)),
            json!({
                "outcome": "clean",
                "mode": "dry_run",
                "unreadable": ["/w/secret"],
                "workspaces": [{
                    "workspace": "/w/a",
                    "removed": [{"recipe": "cargo", "place": "crates/x", "dir": "target", "bytes": 7}],
                    "kept": [
                        {"kind": "workspace", "reason": "activity_unknown"},
                        {"kind": "workspace", "reason": "not_tracked"},
                        {"kind": "directory", "recipe": "cargo", "place": "crates/x", "dir": "target", "why": "holds_boundary"},
                        {"kind": "failed", "recipe": "cargo", "place": "crates/x", "dir": "target"},
                    ],
                }],
            })
        );
    }

    #[test]
    fn a_holding_that_was_kept_says_why_and_one_that_was_reclaimed_says_which_volumes() {
        use lanectl::domain::holding::{ContainerVolume, FactKind};
        use lanectl::domain::ids::HoldingName;
        let kept = HoldingRun {
            holding: HoldingName::new("gradle-cache").unwrap(),
            decision: ReclaimDecision::Keep(KeepWhy::Unreadable(FactKind::Size)),
            swept: Vec::new(),
        };
        let busy = HoldingRun {
            holding: HoldingName::new("docker").unwrap(),
            decision: ReclaimDecision::Keep(KeepWhy::Busy(vec![
                ContainerVolume::new("a").unwrap(),
            ])),
            swept: Vec::new(),
        };
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: vec![kept, busy],
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let json = json_of(CliOutcome::Clean(report));
        assert_eq!(
            json["holdings"],
            json!([
                {"holding": "gradle-cache", "decision": "keep", "why": "unreadable", "fact": "size"},
                {"holding": "docker", "decision": "keep", "why": "busy", "in_use": ["a"]},
            ])
        );
    }

    #[test]
    fn a_work_copy_says_whether_it_is_a_candidate_what_came_of_it_and_why_it_stays() {
        use lanectl::app::{RemoveOutcome, RemovePlanView, WorkCopyRun};
        use lanectl::domain::guard::InsideDoubt;
        use lanectl::domain::holding::{
            GuardedDir, HolderDoubt, HoldingRoot, OverlapWith, StayWhy,
        };
        use lanectl::domain::ids::HoldingName;
        use lanectl::domain::time::Timestamp;
        use lanectl::domain::worktree::Inner;
        let run = |name: &str, plan, outcome| WorkCopyRun {
            holding: HoldingName::new(name).unwrap(),
            plan,
            outcome,
        };
        let candidate = RemovePlanView::Candidate {
            root: HoldingRoot::new("/work/copies/one").unwrap(),
            size: Bytes::new(3 << 30),
        };
        let stays = RemovePlanView::Keep;
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: vec![
                run(
                    "one",
                    candidate.clone(),
                    Some(RemoveOutcome::Removed { unplaced: 2 }),
                ),
                run(
                    "two",
                    candidate.clone(),
                    Some(RemoveOutcome::Replanned(StayWhy::ProcessesInside(1))),
                ),
                run(
                    "three",
                    candidate.clone(),
                    Some(RemoveOutcome::Refused(InUse::Leased)),
                ),
                run(
                    "four",
                    candidate.clone(),
                    Some(RemoveOutcome::Failed("could not be removed".to_owned())),
                ),
                run("five", candidate, Some(RemoveOutcome::WouldRemove)),
                run("six", stays(StayWhy::Missing), None),
                run(
                    "seven",
                    stays(StayWhy::Overlaps(OverlapWith::Holding(
                        HoldingName::new("cache").unwrap(),
                    ))),
                    None,
                ),
                run(
                    "eight",
                    stays(StayWhy::Overlaps(OverlapWith::Guarded(GuardedDir::Home))),
                    None,
                ),
                run(
                    "nine",
                    stays(StayWhy::InnerWorkTree(Inner::Some { count: 2 })),
                    None,
                ),
                run(
                    "ten",
                    stays(StayWhy::InsideUnknown(InsideDoubt::Listing)),
                    None,
                ),
                run(
                    "eleven",
                    stays(StayWhy::HolderUnknown(HolderDoubt::NoJob)),
                    None,
                ),
                run(
                    "twelve",
                    stays(StayWhy::InGrace {
                        ended: Timestamp::from_micros(1_000_000),
                        until: Timestamp::from_micros(601_000_000),
                    }),
                    None,
                ),
            ],
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let json = json_of(CliOutcome::Clean(report));
        let root = "/work/copies/one";
        assert_eq!(
            json["work_copies"],
            json!([
                {"holding": "one", "plan": "candidate", "root": root, "size_bytes": 3_221_225_472_u64,
                 "outcome": {"result": "removed", "unplaced": 2}},
                {"holding": "two", "plan": "candidate", "root": root, "size_bytes": 3_221_225_472_u64,
                 "outcome": {"result": "replanned", "stays": {"why": "processes_inside", "count": 1}}},
                {"holding": "three", "plan": "candidate", "root": root, "size_bytes": 3_221_225_472_u64,
                 "outcome": {"result": "refused", "in_use": "leased"}},
                {"holding": "four", "plan": "candidate", "root": root, "size_bytes": 3_221_225_472_u64,
                 "outcome": {"result": "failed", "error": "could not be removed"}},
                {"holding": "five", "plan": "candidate", "root": root, "size_bytes": 3_221_225_472_u64,
                 "outcome": {"result": "would_remove"}},
                {"holding": "six", "plan": "keep", "stays": {"why": "missing"}},
                {"holding": "seven", "plan": "keep", "stays": {"why": "overlaps", "with": "holding", "holding": "cache"}},
                {"holding": "eight", "plan": "keep", "stays": {"why": "overlaps", "with": "home"}},
                {"holding": "nine", "plan": "keep", "stays": {"why": "inner_work_tree", "inner": "some", "count": 2}},
                {"holding": "ten", "plan": "keep", "stays": {"why": "inside_unknown", "doubt": "listing"}},
                {"holding": "eleven", "plan": "keep", "stays": {"why": "holder_unknown", "doubt": "no_job"}},
                {"holding": "twelve", "plan": "keep", "stays": {"why": "in_grace", "ended_micros": 1_000_000, "until_micros": 601_000_000}},
            ])
        );
    }

    #[test]
    fn a_clean_without_a_work_copy_has_no_work_copies_in_its_json() {
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let json = json_of(CliOutcome::Clean(report));
        assert!(json.get("work_copies").is_none(), "{json}");
    }
}
