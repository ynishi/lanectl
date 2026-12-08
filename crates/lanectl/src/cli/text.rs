//! The text a person or a script reads on stdout.
//!
//! ```text
//!   run         nothing: the command's own output is the output
//!   acquire     the lease id, alone on one line, so `LEASE=$(lanectl acquire ..)` works
//!   release     "released <id>" or "already released"
//!   heartbeat   "renewed <id>"
//!   status      each lane with its leases (`burst` after the class of one
//!               granted above the capacity), the leases the next command reclaims,
//!               and the line of waiting jobs with where each stands; then one
//!               line saying whether the daemon runs (a running daemon has up to
//!               two indented lines under it: its program, and whether the file
//!               was replaced since it started, and which settings its guard and
//!               health blocks are built with, with the settings that differ
//!               from this call's, ten at most and the rest counted), and the guard's block:
//!               the builds outside a lease, what was cleared lately and how
//!               many builds ran below each lease; then the health block: one
//!               line when nothing is watched, otherwise one line for each
//!               watched resource, and one line for each reaction of an alert
//!               that waits (its resource, what it does, what keeps it and
//!               since when)
//!   history     a table of jobs (when queued, owner, class, how long it waited and ran,
//!               how it stands or ended, the work) and one line of how many and how old,
//!               see [`history`]
//!   log         one line for each event of a job or of the daemon, oldest first
//!   wait        the lines of the jobs it followed, as `history` writes them, without
//!               the head and the last line
//!   daemon      nothing: it runs until a signal and has no result to print
//!   clean       each workspace that has something to say: the directories removed (or that
//!               would be, in a dry run) with their sizes and what was kept and why (a
//!               workspace a keep stands for says who asked and until when) and a line
//!               for each tool run (or that would run: program, arguments, the recipe or
//!               target rule, the place, and how it ended); a line
//!               for each directory under `cleanup.roots` that could not be read; a line
//!               for each sweep (`sweep <name>  <program and arguments>: ..`, how it ended,
//!               that it would run, or why it was not run; a sweep that removes itself says
//!               `remove <entries>: removed N, M absent`, `empty: removed N, left K (why)`,
//!               `would remove ..`, `refused <entry>: why` or `failed <entry>: why`);
//!               a line for each work copy of
//!               the ledger (`work copy <name> (<root>): removed, <size>`, or `would remove`,
//!               or `kept` and why: see [`work_copy`]); then
//!               one line with the total, or `nothing to remove`, `removed N work copies`
//!               (`work copy` for one; `would remove ..` in a dry run) when a copy was, and `ran N tools` or
//!               `ran N sweeps` (or `would run ..`) when there were any. `status` adds a block
//!               of the workspaces held for a cleaning, when there are any, and a block
//!               of the keeps in force (`keeps`), when there are any
//!   keep        `kept <path>  by <owner>[, until <time>]`, see [`keep`]
//!   unkeep      `unkept <path>  by <owner>` or `nothing to unkeep: ..`, and a line
//!               for each keep that still names the path
//!   service     install, uninstall and status: see [`service`]; `--print` shows each step
//!               of the plan in order
//!   config show one `key = value` per line, with `(origin)` after it if asked;
//!               with `--daemon`, the same lines for the daemon's settings, or one
//!               line saying why there are none
//! ```
//!
//! # Invariants
//!
//! - What did not go as asked (no slot, a lease that cannot be released) is
//!   not on stdout: it is explained on stderr (see [`super::explain`]), so a
//!   script that captures stdout never takes an explanation for a result.
//! - A line is made from the values the use case returned. Which lease
//!   expires, which job has a slot and why a job waits were decided by the
//!   domain; this module words them.
//! - Times are UTC to the second, `YYYY-MM-DDTHH:MM:SSZ`.

use std::fmt::Write as _;

use lanectl::app::settings::ConfigValue;
use lanectl::app::settings::key::CleanupKey;
use lanectl::app::{
    AcquireReport, CensusView, CleanReport, ConfigLine, DaemonStatus, ExpiringLease, GuardStatus,
    HealthStatus, HoldingRun, LaneStatus, LoadStatus, Record, RecordedSettings, ScheduleStatus,
    ScheduleView, SettingsFrom, StatusReport, WaitingEntry, WaitingReaction, WatchReport,
    WatchedStatus, Why, WorkspaceReport,
};
use lanectl::domain::census::WithheldWhy;
use lanectl::domain::cleanup::{
    ArtifactRule, CleanMode, CleanTool, EntryRefusal, KeepRef, Kept, LeftTally, LeftWhy,
    ParsedSweep, RemovalEnd, RemovalFailure, RemovalSpec, RemovalStop, ScanDir, SkipReason,
    StopCause, SweepAction, SweepEntry, SweepResult, SweepRun, SweepSkip, ToolBy, ToolEnd,
    ToolResult, ToolRun,
};
use lanectl::domain::guard::{
    NoPlace, Origin, Place, ProcessPattern, Sighting, SightingEnd, Stopping, Unsure, Whereabouts,
};
use lanectl::domain::health::{
    Bytes, Cadence, Doing, GaugeView, Level, Limit, ProbeView, ReactionTerms, ReactionWhat,
    Schedule, SkipKind, Subject, When,
};
use lanectl::domain::holding::{
    Action, ContainerVolume, KeepWhy, OverlapWith, PlaceProblem, ReclaimDecision,
};
use lanectl::domain::inbox::PushRule;
use lanectl::domain::job::{JobState, SpawnFailure, Work, WorkKind};
use lanectl::domain::lane::{LaneKind, Slot};
use lanectl::domain::lease::{ActiveLease, LeaseExpiry};
use lanectl::domain::queue::{
    Cleaning, HeartbeatDecision, InUse, Placement, ReleaseDecision, WaitReason,
};
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watch::{Caller, ProgramMatch, Withheld};

use super::error::causes;
use super::exit::{CliOutcome, DaemonConfig};

mod history;
mod keep;
mod service;
mod work_copy;
mod worktrees;

pub use self::history::{followed_text, jobs_text, outcome_text, watch_event_detail};

/// The lines of the jobs a `wait` followed: one for each, as `history` writes
/// them, and none when it followed nothing or stopped before they ended.
fn wait_text(report: &WatchReport) -> String {
    match report {
        WatchReport::Ended(rows) => history::rows_text(rows, false),
        WatchReport::NothingLive(row) => history::rows_text(std::slice::from_ref(row), false),
        WatchReport::Unknown | WatchReport::Stopped { .. } => String::new(),
    }
}

/// The text for stdout: every line ends with a newline, and the text is empty
/// when there is nothing to say.
pub fn stdout_text(outcome: &CliOutcome) -> String {
    match outcome {
        CliOutcome::Help(text) => format!("{}\n", text.trim_end()),
        CliOutcome::Run(_) => String::new(),
        CliOutcome::Acquire(AcquireReport::Granted { lease }) => format!("{lease}\n"),
        CliOutcome::Acquire(_) => String::new(),
        CliOutcome::Release(ReleaseDecision::Released { lease, .. }) => {
            format!("released {}\n", lease.id())
        }
        CliOutcome::Release(ReleaseDecision::AlreadyReleased) => "already released\n".to_owned(),
        CliOutcome::Release(_) => String::new(),
        CliOutcome::Heartbeat(HeartbeatDecision::Renewed(lease)) => {
            format!("renewed {}\n", lease.id())
        }
        CliOutcome::Heartbeat(_) => String::new(),
        CliOutcome::Status(report) => status_text(report),
        CliOutcome::History(report) => history::history_text(report),
        CliOutcome::Log(report) => history::log_text(report),
        CliOutcome::NoSuchWatchEvent(_) => String::new(),
        CliOutcome::Inbox(report) => history::inbox_text(report),
        CliOutcome::Wait { report, .. } => wait_text(report),
        CliOutcome::Daemon(_) => String::new(),
        CliOutcome::Clean(report) | CliOutcome::CleanCancelled { report, .. } => clean_text(report),
        CliOutcome::Worktrees(report) | CliOutcome::WorktreesCancelled { report, .. } => {
            worktrees::worktrees_text(report)
        }
        CliOutcome::Keep(declaration) => keep::declaration_text(declaration),
        CliOutcome::Unkeep(report) => keep::unkept_text(report),
        CliOutcome::ServiceInstall(report) => service::install_text(report),
        CliOutcome::ServiceUninstall(report) => service::uninstall_text(report),
        CliOutcome::ServiceStatus(state) => service::status_text(state),
        CliOutcome::ConfigShow(lines) => config_text(lines),
        CliOutcome::ConfigShowDaemon(shown) => daemon_config_text(shown),
    }
}

/// The name of a lane kind, as written in the settings file.
pub fn lane_kind(kind: LaneKind) -> &'static str {
    kind.name()
}

/// Why a job has no slot, in words.
pub fn wait_reason_text(reason: &WaitReason) -> String {
    match reason {
        WaitReason::NoFreeSlot { holders } if holders.is_empty() => "every slot is held".to_owned(),
        WaitReason::NoFreeSlot { holders } => {
            let names: Vec<String> = holders.iter().map(ToString::to_string).collect();
            format!("every slot is held (by {})", names.join(", "))
        }
        WaitReason::BehindOthers => "free slots are taken by the jobs ahead".to_owned(),
        WaitReason::NoCapableLane => "no lane runs this class".to_owned(),
        WaitReason::LaneOff => "every lane that runs this class is turned off".to_owned(),
        WaitReason::WorkspaceBeingCleaned => {
            "its workspace is held while build output is removed".to_owned()
        }
        WaitReason::ResourcesShort => {
            "every slot within the capacity is held, and memory or swap is short".to_owned()
        }
        WaitReason::ResourcesUnknown => {
            "every slot within the capacity is held, and memory and swap are not known to have room"
                .to_owned()
        }
        WaitReason::BurstSettling { until } => format!(
            "every slot within the capacity is held, and memory and swap have room; \
             a slot above the capacity was given just now, so the next one waits until {}",
            utc(*until)
        ),
    }
}

/// What stopped a workspace from being held, in words.
pub fn in_use_text(why: InUse) -> &'static str {
    match why {
        InUse::Leased => "a lease runs a job in it or in a workspace that overlaps it",
        InUse::Waiting => "a job waits for it or for a workspace that overlaps it",
        InUse::AlreadyHeld => "another cleaning holds it or a workspace that overlaps it",
    }
}

/// Why a directory is not removed, in words.
pub fn skip_reason_text(why: SkipReason) -> &'static str {
    match why {
        SkipReason::Absent => "it is not there",
        SkipReason::Unreadable => "it could not be looked at",
        SkipReason::Redirected => "it is a link, or not a directory",
        SkipReason::Elsewhere => "it is on another volume than the workspace",
        SkipReason::MarkerMissing => "the file that marks a build beside it is missing",
        SkipReason::TagMissing => "it has no valid CACHEDIR.TAG",
        SkipReason::HoldsBoundary => {
            "a keep, or another workspace, is inside it, or whether one is could not be told"
        }
    }
}

/// What was left alone in `report`, in words, without the workspace.
fn kept_text(kept: &Kept, report: &WorkspaceReport) -> String {
    match kept {
        Kept::Workspace(reason) => format!("kept: {}", keep::reason_text(reason, report)),
        Kept::InUse(why) => format!("kept: {}", in_use_text(*why)),
        Kept::OwnProcessUnreadable => {
            "kept: the process lanectl runs as could not be read, so it could not hold the workspace"
                .to_owned()
        }
        Kept::Directory {
            recipe,
            place,
            dir,
            why,
        } => {
            format!(
                "kept {} ({recipe}): {}",
                place.path_to(dir),
                skip_reason_text(*why)
            )
        }
        Kept::Failed { recipe, place, dir } => {
            format!(
                "kept {} ({recipe}): it could not be measured or removed",
                place.path_to(dir)
            )
        }
        Kept::ToolWouldReach { place } => format!(
            "no tool was run for {place}: a keep, or another work tree, is in it, or whether one is could not be told"
        ),
        Kept::MeansUnknown => format!(
            "kept: whether a tool of {} holds it could not be told (a directory could not be read), so it was not cleaned by any means; this is in the record",
            CleanupKey::Targets.key()
        ),
        Kept::Stopped(cause) => format!("stopped: {}", stop_cause_text(*cause)),
    }
}

/// Why the work of a workspace was cut short, in words. The name of the
/// setting is the key table's, not text written here.
pub fn stop_cause_text(cause: StopCause) -> String {
    match cause {
        StopCause::Budget => format!(
            "its time budget ({}) was over; what was not done is left for the next cleaning",
            CleanupKey::WorkBudget.key()
        ),
        StopCause::Cancelled => {
            "the cleaning was cancelled; what was not done is left for the next cleaning".to_owned()
        }
    }
}

/// How a run of a tool ended, in words.
pub fn tool_end_text(end: ToolEnd) -> String {
    match end {
        ToolEnd::Exited(0) => "ended with status 0".to_owned(),
        ToolEnd::Exited(code) => format!("failed: it ended with status {code}"),
        ToolEnd::Signaled(signal) => format!("failed: a signal ended it ({})", signal.get()),
        ToolEnd::Stopped(cause) => format!("stopped: {}", stop_cause_text(cause)),
        ToolEnd::NotStarted(SpawnFailure::NotFound) => {
            "could not be started: the program was not found".to_owned()
        }
        ToolEnd::NotStarted(SpawnFailure::NotExecutable) => {
            "could not be started: the program cannot be executed".to_owned()
        }
        ToolEnd::NotStarted(SpawnFailure::Other) => "could not be started".to_owned(),
        ToolEnd::DirectoryGone => {
            "could not be started: its directory is gone (the workspace or the place was removed since it was found)"
                .to_owned()
        }
        ToolEnd::EndUnknown => {
            "failed: how it ended could not be learned, so it was killed".to_owned()
        }
    }
}

/// One run of a tool: the program with its arguments, where, who asked for it,
/// and how it ended, or that it would run.
fn tool_text(run: &ToolRun) -> String {
    let mut command = run.program.to_string();
    for arg in &run.args {
        command.push(' ');
        command.push_str(arg);
    }
    let by = match &run.by {
        ToolBy::Target => "a target rule".to_owned(),
        ToolBy::Recipe(recipe) => recipe.to_string(),
    };
    let result = match run.result {
        ToolResult::WouldRun => "would run".to_owned(),
        ToolResult::Ran(end) => tool_end_text(end),
    };
    format!("tool {command}  (for {by}, in {}): {result}", run.place)
}

/// A directory under the roots that could not be read, in words: it was not
/// searched for work trees, and a workspace a job was run in is judged on its
/// own all the same. The name of the setting is the key table's, not text
/// written here.
fn unreadable_text(dir: &ScanDir) -> String {
    format!(
        "could not read {dir} ({}): it was not searched for work trees (a workspace a job was run in is still judged on its own)",
        CleanupKey::Roots.key()
    )
}

/// The text of `clean`: each workspace that has something to say, with the
/// directories removed (or that would be, in a dry run) and what was kept, and
/// a last line with the total.
fn clean_text(report: &CleanReport) -> String {
    let verb = match report.mode {
        CleanMode::On => "removed",
        CleanMode::DryRun | CleanMode::Off => "would remove",
    };
    let mut text = String::new();
    let (mut count, mut bytes) = (0_usize, 0_u64);
    let mut tools = 0_usize;
    for workspace in &report.workspaces {
        if workspace.removed.is_empty() && workspace.kept.is_empty() && workspace.tools.is_empty() {
            continue;
        }
        let _ = writeln!(text, "{}", workspace.workspace);
        for removed in &workspace.removed {
            count += 1;
            bytes = bytes.saturating_add(removed.bytes.get());
            let _ = writeln!(
                text,
                "  {verb} {} ({})  {}",
                removed.place.path_to(&removed.dir),
                removed.recipe,
                removed.bytes
            );
        }
        for run in &workspace.tools {
            tools += 1;
            let _ = writeln!(text, "  {}", tool_text(run));
        }
        for kept in &workspace.kept {
            let _ = writeln!(text, "  {}", kept_text(kept, workspace));
        }
    }
    for dir in &report.unreadable {
        let _ = writeln!(text, "{}", unreadable_text(dir));
    }
    let mut sweeps = 0_usize;
    for holding in &report.holdings {
        for line in holding_lines(holding) {
            let _ = writeln!(text, "{line}");
        }
        for run in &holding.swept {
            if sweep_counts(&run.result) {
                sweeps += 1;
            }
        }
    }
    let (mut copies, mut copy_bytes) = (0_usize, 0_u64);
    for run in &report.work_copies {
        let _ = writeln!(text, "{}", work_copy::work_copy_line(run));
        if let Some(size) = work_copy::removed_size(run) {
            copies += 1;
            copy_bytes = copy_bytes.saturating_add(size);
        }
    }
    for run in &report.sweeps {
        let _ = writeln!(text, "{}", sweep_text(run));
        if sweep_counts(&run.result) {
            sweeps += 1;
        }
    }
    if count == 0 && tools == 0 && sweeps == 0 && copies == 0 {
        text.push_str("nothing to remove\n");
    } else if count > 0 {
        let _ = writeln!(text, "{verb} {count} directories, {}", Bytes::new(bytes));
    }
    if copies > 0 {
        let noun = if copies == 1 {
            "work copy"
        } else {
            "work copies"
        };
        let _ = writeln!(text, "{verb} {copies} {noun}, {}", Bytes::new(copy_bytes));
    }
    let what = match report.mode {
        CleanMode::On => "ran",
        CleanMode::DryRun | CleanMode::Off => "would run",
    };
    if tools > 0 {
        let _ = writeln!(text, "{what} {tools} tools");
    }
    if sweeps > 0 {
        let _ = writeln!(text, "{what} {sweeps} sweeps");
    }
    text
}

/// What came of a holding of the ledger in a cleaning, in lines: why it was
/// kept, or what is reclaimed and how each sweep ended.
fn holding_lines(run: &HoldingRun) -> Vec<String> {
    let mut lines = match &run.decision {
        ReclaimDecision::Keep(why) => vec![format!(
            "holding {}: kept: {}",
            run.holding,
            keep_why_text(why)
        )],
        ReclaimDecision::Reclaim(Action::Sweep(sweep)) => {
            vec![format!(
                "holding {}: reclaim through sweep {sweep}",
                run.holding
            )]
        }
        ReclaimDecision::Reclaim(Action::SweepVolumes {
            sweep,
            volumes,
            held_back,
        }) => {
            let mut lines = vec![format!(
                "holding {}: reclaim {} through sweep {sweep}",
                run.holding,
                volume_list(volumes.as_slice())
            )];
            if !held_back.is_empty() {
                lines.push(format!("  left, in use: {}", volume_list(held_back)));
            }
            lines
        }
    };
    lines.extend(
        run.swept
            .iter()
            .map(|swept| format!("  {}", sweep_text(swept))),
    );
    lines
}

/// Volumes as a list of names.
fn volume_list(volumes: &[ContainerVolume]) -> String {
    let names: Vec<&str> = volumes.iter().map(ContainerVolume::as_str).collect();
    names.join(", ")
}

/// Why a holding was kept, in words.
fn keep_why_text(why: &KeepWhy) -> String {
    let keep = |keep: &KeepRef| match keep {
        KeepRef::Settings(path) => path.to_string(),
        KeepRef::Declared(id) => format!("declared keep {id}"),
    };
    match why {
        KeepWhy::Kept(by) => format!("a keep covers its root ({})", keep(by)),
        KeepWhy::KeepInside(inside) => format!(
            "a keep is inside it ({})",
            inside.iter().map(keep).collect::<Vec<_>>().join(", ")
        ),
        KeepWhy::KeepUnknown(by) => {
            format!(
                "whether a keep covers its root could not be told ({})",
                keep(by)
            )
        }
        KeepWhy::NotRead(fact) => format!("{} was not read", fact.name()),
        KeepWhy::Unreadable(fact) => format!("{} could not be read", fact.name()),
        KeepWhy::Busy(volumes) => {
            format!("every volume it names is in use ({})", volume_list(volumes))
        }
        KeepWhy::RecentlyWritten { at, idle_until } => format!(
            "something in it was written at {}, and it is left alone until {}",
            utc(*at),
            utc(*idle_until)
        ),
        KeepWhy::NothingWritten => "nothing in it has a time, so it cannot be told idle".to_owned(),
        KeepWhy::UnderCap { size, high } => format!("it takes {size}, not above {high}"),
    }
}

/// Why a sweep did not run, in words. The names of the settings are the key
/// table's, not text written here.
pub fn sweep_skip_text(why: &SweepSkip) -> String {
    match why {
        SweepSkip::ModeOff => "cleaning is off".to_owned(),
        SweepSkip::DiscoveryIncomplete => format!(
            "a directory under {} could not be read, so the workspaces are not all known",
            CleanupKey::Roots.key()
        ),
        SweepSkip::OtherVolume => {
            "the directory it frees space on is on another volume than the one that ran short"
                .to_owned()
        }
        SweepSkip::VolumeUnknown => {
            "which volume the directory it frees space on is on could not be told".to_owned()
        }
        SweepSkip::Unplaced(problem) => place_problem_text(problem),
        SweepSkip::OwnProcessUnreadable => {
            "the process lanectl runs as could not be read, so the workspaces could not be held"
                .to_owned()
        }
        SweepSkip::InUse(why) => format!(
            "not every known workspace could be held: {}",
            in_use_text(*why)
        ),
        SweepSkip::BuildsRunning(1) => "a build runs on the machine".to_owned(),
        SweepSkip::BuildsRunning(count) => format!("{count} builds run on the machine"),
        SweepSkip::BuildsUnknown(unsures) => format!(
            "{BUILDS_UNKNOWN_TEXT}: {}",
            unsures_text(unsures.shown(), unsures.more())
        ),
        SweepSkip::Stopped(cause) => format!("not started: {}", sweep_stop_text(*cause)),
    }
}

/// What a record of an earlier version says of a build that could not be told:
/// no reason is recorded, so none is given.
pub const BUILDS_UNKNOWN_TEXT: &str = "whether a build runs on the machine could not be told";

/// The reasons it could not be told whether a build runs: the processes whose
/// command could not be read, as `the command of pid 9711 (rustc) and of pid
/// 9712 could not be read`, and that the processes could not be listed. The
/// names are the process table's, shown as given but for their control
/// characters ([`table_name_text`]).
fn unsures_text(shown: &[Unsure], more: usize) -> String {
    let commands: Vec<String> = shown
        .iter()
        .filter_map(|unsure| match unsure {
            Unsure::Command { process, name } => Some(match name.for_output() {
                Some(name) => format!("pid {} ({})", process.pid(), table_name_text(&name)),
                None => format!("pid {}", process.pid()),
            }),
            Unsure::Listing => None,
        })
        .collect();
    let mut reasons = Vec::new();
    if let Some((last, rest)) = commands.split_last() {
        let mut list = String::from("the command of ");
        for (at, one) in rest.iter().enumerate() {
            if at > 0 {
                list.push_str(", of ");
            }
            list.push_str(one);
        }
        if !rest.is_empty() {
            list.push_str(" and of ");
        }
        list.push_str(last);
        list.push_str(" could not be read");
        reasons.push(list);
    }
    let listing = shown.iter().any(|unsure| matches!(unsure, Unsure::Listing));
    if listing {
        reasons.push("the processes could not be listed".to_owned());
    }
    let mut text = reasons.join("; ");
    if more > 0 && !listing {
        text.push_str(&format!(", and {more} more"));
    }
    text
}

/// A name the process table gave, with each control character escaped (`\n`,
/// `\u{1b}`): the name is whatever the process was started as, and a line
/// break or a terminal escape in it must not split a line of `log` or drive
/// the terminal.
fn table_name_text(name: &str) -> String {
    let mut text = String::with_capacity(name.len());
    for one in name.chars() {
        if one.is_control() {
            text.extend(one.escape_default());
        } else {
            text.push(one);
        }
    }
    text
}

/// Why a sweep was stopped or not started, in words: as for a workspace, but
/// the budget is the sweep's own (`cleanup.sweep_budget`).
fn sweep_stop_text(cause: StopCause) -> String {
    match cause {
        StopCause::Budget => format!(
            "its time budget ({}) was over; what was not done is left for the next cleaning",
            CleanupKey::SweepBudget.key()
        ),
        StopCause::Cancelled => stop_cause_text(cause),
    }
}

/// One sweep: its name, what it does (the program with its arguments, or what
/// it removes), and how it ended, that it would run, or why it did not.
///
/// ```text
///   sweep caches  /opt/tools/bin/free-caches --all: ended with status 0
///   sweep gradle  remove 8.12/transforms, build-cache-1: removed 2, 0 absent
///   sweep go-build  empty: removed 14, left 1 (link)
///   sweep gradle  would remove 8.12/transforms, build-cache-1
///   sweep go-build  would empty
///   sweep gradle  refused 8.12/transforms: 8.12 is a link
/// ```
fn sweep_text(run: &SweepRun) -> String {
    let name = &run.name;
    let head = match &run.action {
        SweepAction::Program { program, args } => {
            let mut command = program.to_string();
            for arg in args {
                command.push(' ');
                command.push_str(arg);
            }
            command
        }
        SweepAction::Remove(spec) => removal_head(spec),
    };
    let result = match &run.result {
        SweepResult::WouldRun => match &run.action {
            SweepAction::Program { .. } => format!("{head}: would run"),
            SweepAction::Remove(_) => format!("would {head}"),
        },
        SweepResult::Ran(ToolEnd::Stopped(cause)) => {
            format!("{head}: stopped: {}", sweep_stop_text(*cause))
        }
        SweepResult::Ran(end) => format!("{head}: {}", tool_end_text(*end)),
        SweepResult::Removed(end) => removal_end_text(&head, spec_of(&run.action), end),
        SweepResult::Skipped(why) => format!("{head}: not run: {}", sweep_skip_text(why)),
    };
    format!("sweep {name}  {result}")
}

/// What a sweep that removes is told to remove, as `remove a, b` or `empty`.
/// The directory it frees space on is not part of a report of a sweep, so
/// `empty` does not name it.
fn removal_head(spec: &RemovalSpec) -> String {
    match spec {
        RemovalSpec::Entries(entries) => {
            let shown: Vec<&str> = entries.as_slice().iter().map(SweepEntry::as_str).collect();
            format!("remove {}", shown.join(", "))
        }
        RemovalSpec::Contents => "empty".to_owned(),
    }
}

/// What a sweep that removes is told to remove; none for a program.
fn spec_of(action: &SweepAction) -> Option<&RemovalSpec> {
    match action {
        SweepAction::Program { .. } => None,
        SweepAction::Remove(spec) => Some(spec),
    }
}

/// How a sweep that removes itself ended, after its `head`.
fn removal_end_text(head: &str, spec: Option<&RemovalSpec>, end: &RemovalEnd) -> String {
    match end {
        RemovalEnd::Done {
            removed,
            absent,
            left,
            kept_mounts,
        } => {
            let mut text = format!("{head}: removed {removed}");
            if matches!(spec, Some(RemovalSpec::Entries(_))) || *absent > 0 {
                let _ = write!(text, ", {absent} absent");
            }
            if left.count() > 0 {
                let _ = write!(text, ", left {} ({})", left.count(), left_whys_text(left));
            }
            if *kept_mounts > 0 {
                let noun = if *kept_mounts == 1 { "mount" } else { "mounts" };
                let _ = write!(text, ", kept {kept_mounts} {noun} that were not crossed");
            }
            text
        }
        RemovalEnd::Unlisted(why) => {
            format!("{head}: not done: {}", entry_refusal_text(why))
        }
        RemovalEnd::Refused {
            entry,
            why,
            removed,
        } => format!(
            "refused {entry}: {}{}",
            entry_refusal_text(why),
            removed_before_text(*removed)
        ),
        RemovalEnd::Failed {
            entry,
            kind,
            removed,
        } => format!(
            "failed {entry}: {}{}",
            removal_failure_text(*kind),
            removed_before_text(*removed)
        ),
        RemovalEnd::Stopped { why, removed } => format!(
            "{head}: stopped: {}; removed {removed}",
            removal_stop_text(*why)
        ),
    }
}

/// How many were removed before the one that ended it, when any were.
fn removed_before_text(removed: u32) -> String {
    if removed == 0 {
        String::new()
    } else {
        format!(" (removed {removed} before it)")
    }
}

/// Why names of an emptied directory were left, each reason once, in the order
/// the first of them has them.
fn left_whys_text(left: &LeftTally) -> String {
    let mut whys: Vec<&'static str> = Vec::new();
    for behind in left.first() {
        let why = match behind.why {
            LeftWhy::NotUtf8 => "not UTF-8",
            LeftWhy::NotPlainName => "not a plain name",
            LeftWhy::Link => "link",
            LeftWhy::Mount => "another volume's mount",
            LeftWhy::Other => "neither a directory nor a file",
        };
        if !whys.contains(&why) {
            whys.push(why);
        }
    }
    whys.join(", ")
}

/// Why one entry, or the directory it is in, was refused, in words.
fn entry_refusal_text(why: &EntryRefusal) -> String {
    match why {
        EntryRefusal::Moved => {
            "the directory it frees space on is not where it was written: a link or a move changed its path"
                .to_owned()
        }
        EntryRefusal::NotADirectory => {
            "the directory it frees space on is not a directory".to_owned()
        }
        EntryRefusal::TooShallow => {
            "the directory it frees space on is too shallow (fewer than three parts) to be removed from"
                .to_owned()
        }
        EntryRefusal::Link { part } => format!("{part} is a link"),
        EntryRefusal::OtherVolume { part } => format!("{part} is on another volume"),
        EntryRefusal::Unreadable => "something on the way could not be looked at".to_owned(),
    }
}

/// What the file system said of an entry that failed, in words.
fn removal_failure_text(failure: RemovalFailure) -> &'static str {
    match failure {
        RemovalFailure::PermissionDenied => {
            "permission denied (a read-only directory is not changed to be removed)"
        }
        RemovalFailure::Busy => "it is in use",
        RemovalFailure::TooDeep => "the tree is deeper than lanectl walks",
        RemovalFailure::NoDescriptors => "lanectl has no file descriptors left",
        RemovalFailure::NotEmptied => {
            "a directory was not empty when it was removed: something wrote to it meanwhile"
        }
        RemovalFailure::Other => "the file system refused it",
    }
}

/// Why a removal went no further, in words.
fn removal_stop_text(why: RemovalStop) -> String {
    match why {
        RemovalStop::Stopped(cause) => sweep_stop_text(cause),
        RemovalStop::NoRoom => "the hold has too little time left for another entry".to_owned(),
    }
}

/// What came of a sweep, for the count of the sweeps that ran (or would): a
/// removal that was started counts, one that was stopped before the first
/// entry too, as a program that was stopped does.
fn sweep_counts(result: &SweepResult) -> bool {
    matches!(
        result,
        SweepResult::Ran(_) | SweepResult::WouldRun | SweepResult::Removed(_)
    )
}

/// Why the directory a sweep frees space on is not a place to remove in, in
/// words: the work copy's phrasing, about this directory.
fn place_problem_text(problem: &PlaceProblem) -> String {
    match problem {
        PlaceProblem::Missing => "nothing is at the directory it frees space on".to_owned(),
        PlaceProblem::NotPlainDir => {
            "the directory it frees space on is a link, or not a directory".to_owned()
        }
        PlaceProblem::Overlaps(OverlapWith::Holding(other)) => {
            format!("the directory it frees space on overlaps the root of the holding {other}")
        }
        PlaceProblem::Overlaps(OverlapWith::Workspace(key)) => {
            format!("the directory it frees space on overlaps the workspace {key}")
        }
        PlaceProblem::Overlaps(OverlapWith::Guarded(dir)) => format!(
            "the directory it frees space on overlaps the {} directory, which is never removed",
            dir.name()
        ),
        PlaceProblem::Unknown => {
            "where the directory it frees space on stands could not be told".to_owned()
        }
    }
}

/// The hold of a cleaning, in words: the workspace, who holds it and until
/// when.
fn cleaning_text(cleaning: &Cleaning) -> String {
    let overlapping = cleaning.group().overlapping();
    let also = if overlapping.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = overlapping.iter().map(ToString::to_string).collect();
        format!(" (with {})", names.join(", "))
    };
    let pid = cleaning
        .holder()
        .evidence()
        .identities()
        .next()
        .map_or_else(String::new, |process| format!(" (pid {})", process.pid()));
    format!(
        "{}{also}  held by {}{pid} since {}, at most until {}",
        cleaning.target(),
        cleaning.holder().name(),
        utc(cleaning.began_at()),
        utc(cleaning.until()),
    )
}

/// Why a lease is about to be reclaimed, in words.
pub fn lease_expiry_text(reason: LeaseExpiry) -> &'static str {
    match reason {
        LeaseExpiry::OwnerGone => "its holder's process is gone",
        LeaseExpiry::OwnerReplaced => "its holder's process id was taken by another process",
        LeaseExpiry::HeartbeatOverdue => "its heartbeat is overdue",
    }
}

fn work_kind(kind: WorkKind) -> &'static str {
    kind.name()
}

fn status_text(report: &StatusReport) -> String {
    let mut text = String::new();
    for lane in &report.lanes {
        lane_text(&mut text, lane);
    }
    if !report.expiring.is_empty() {
        text.push_str("expiring\n");
        for expiring in &report.expiring {
            let _ = writeln!(text, "  {}", expiring_text(expiring));
        }
    }
    if report.waiting.is_empty() {
        text.push_str("waiting: none\n");
    } else {
        text.push_str("waiting\n");
        for (index, entry) in report.waiting.iter().enumerate() {
            waiting_text(&mut text, index + 1, entry);
        }
    }
    if !report.cleanings.is_empty() {
        text.push_str("cleaning\n");
        for cleaning in &report.cleanings {
            let _ = writeln!(text, "  {}", cleaning_text(cleaning));
        }
    }
    if !report.keeps.is_empty() {
        text.push_str("keeps\n");
        for keep in &report.keeps {
            let _ = writeln!(text, "  {}", keep::keep_line(keep));
        }
    }
    let _ = writeln!(text, "{}", daemon_text(&report.daemon));
    record_text(&mut text, report);
    guard_text(&mut text, &report.guard);
    health_text(&mut text, &report.health);
    if let Some(census) = &report.health.census {
        census_text(&mut text, census);
    }
    text
}

/// How many unaccounted directories `status` lists; the rest are counted.
const CENSUS_LISTED: usize = 5;

/// The block of the last census, which follows the health block: when it was
/// made, the largest directories under no root of the ledger, the holdings
/// that are warned about, and what the census could not tell. Which of them
/// there are is decided in [`CensusView`]; this only words it.
fn census_text(text: &mut String, census: &CensusView) {
    let _ = writeln!(text, "census: as of {}", utc(census.at));
    for unaccounted in census.unaccounted.iter().take(CENSUS_LISTED) {
        let _ = writeln!(
            text,
            "  under no holding: {}: {}",
            unaccounted.dir, unaccounted.residual
        );
    }
    let more = census.unaccounted.len().saturating_sub(CENSUS_LISTED);
    if more > 0 {
        let _ = writeln!(text, "  under no holding: and {more} more");
    }
    for (holding, since) in &census.warned {
        let _ = writeln!(text, "  warned: {holding} since {}", utc(*since));
    }
    for holding in &census.stale {
        let _ = writeln!(
            text,
            "  stale: a directory is placed in {holding}, which is not in the ledger"
        );
    }
    for dir in &census.incomplete {
        let _ = writeln!(text, "  could not tell: {dir}");
    }
    for withheld in &census.withheld {
        let words = withheld_words(withheld.why);
        let _ = writeln!(text, "  {words}: {}", withheld.dir);
    }
    for mismatch in &census.mismatch {
        let _ = writeln!(
            text,
            "  sizes do not add up: {} takes {}, what is in it takes {}",
            mismatch.dir, mismatch.size, mismatch.explained
        );
    }
}

/// What the census says of a directory it did not look at, or not at all of. It
/// is not "could not tell": the census chose not to look.
fn withheld_words(why: WithheldWhy) -> &'static str {
    match why {
        WithheldWhy::Protected => "not looked at (protected place)",
        WithheldWhy::ShortOfProtected => "not all counted (a protected place is in it)",
        WithheldWhy::HomeUnknown => "not looked at (the home directory is not known)",
    }
}

/// What one watched resource is called on a line: its name, and for a disk the
/// path it is watched at after it.
fn watched_label(watched: &WatchedStatus) -> String {
    let name = watched.subject.id().name();
    match &watched.subject {
        Subject::Disk { path, .. } => format!("{name} {path}"),
        Subject::Memory | Subject::Swap | Subject::Processes { .. } => name,
    }
}

/// Where one watched resource stands, in words. The first level is "short",
/// as it was before there were levels; a later one is told by the name of the
/// level.
fn watched_text(watched: &WatchedStatus) -> String {
    let short = |level: Level, since, reported| {
        let reported = if reported {
            "alerting"
        } else {
            "not yet reported"
        };
        let word = if level.is_first() {
            "short"
        } else {
            level.name()
        };
        format!("{word} since {} ({reported})", utc(since))
    };
    let gauge = match watched.gauge {
        GaugeView::NotRead => "not read yet".to_owned(),
        GaugeView::Ok => "ok".to_owned(),
        GaugeView::Short {
            level,
            since,
            reported,
        } => short(level, since, reported),
    };
    match (watched.probe, watched.gauge) {
        (ProbeView::Readable, _) => gauge,
        (ProbeView::Failing { since }, GaugeView::Short { .. }) => {
            format!("cannot be read since {} (last known: {gauge})", utc(since))
        }
        (ProbeView::Failing { since }, GaugeView::NotRead) => {
            format!("{gauge} (cannot be read since {})", utc(since))
        }
        (ProbeView::Failing { since }, GaugeView::Ok) => {
            format!("cannot be read since {}", utc(since))
        }
    }
}

/// The health check's block, which ends the text of `status`: one line saying
/// nothing is watched, or a header and one line for each watched resource (and,
/// when the daemon is not running, that they are as of its last round). Which
/// resources are listed and whether they are current is decided in
/// [`HealthStatus`]; this only words it.
fn health_text(text: &mut String, health: &HealthStatus) {
    if health.watched.is_empty() && health.schedules.is_empty() {
        text.push_str("health: nothing watched\n");
        return;
    }
    let stale = if health.is_stale() {
        " as of the daemon's last round (the daemon is not running)"
    } else {
        ""
    };
    let _ = writeln!(text, "health:{stale}");
    for watched in &health.watched {
        let _ = writeln!(
            text,
            "  {}: {}",
            watched_label(watched),
            watched_text(watched)
        );
    }
    for waiting in &health.waiting {
        let _ = writeln!(text, "  {}", waiting_reaction_text(waiting));
    }
    for schedule in &health.schedules {
        let _ = writeln!(text, "  {}", schedule_status_text(schedule));
    }
}

/// One schedule: its name and when it is next due, or, when it is due and has
/// not been started, since when and what it waits for.
fn schedule_status_text(schedule: &ScheduleStatus) -> String {
    let state = match schedule.view {
        ScheduleView::NotSeen => "not seen by a daemon yet".to_owned(),
        ScheduleView::Next(at) => format!("next due {}", utc(at)),
        ScheduleView::Overdue {
            since,
            waiting: None,
        } => format!("due since {}", utc(since)),
        ScheduleView::Overdue {
            since,
            waiting: Some(waiting),
        } => format!(
            "due since {}, waits: {} (since {})",
            utc(since),
            skip_kind_text(waiting.kind),
            utc(waiting.since)
        ),
    };
    format!("schedule {:?}: {state}", schedule.name.as_str())
}

/// One reaction of an alert that waits: which resource's, what it does, what
/// keeps it from running and since when.
fn waiting_reaction_text(waiting: &WaitingReaction) -> String {
    let what = match &waiting.what {
        ReactionWhat::Command(line) => {
            // Each word is quoted, as `config show` writes them, so an
            // argument with a space in it can be told from two.
            let mut words = vec![format!("{:?}", line.program())];
            words.extend(line.args().iter().map(|arg| format!("{arg:?}")));
            format!("{} {}", waiting.what.name(), words.join(" "))
        }
        ReactionWhat::Clean | ReactionWhat::Census | ReactionWhat::Worktrees(_) => {
            waiting.what.name().to_owned()
        }
    };
    format!(
        "{}: {what} waits: {} (since {})",
        waiting.alarm.name(),
        skip_kind_text(waiting.why),
        utc(waiting.since)
    )
}

/// What sort of reason keeps a reaction from running, in words.
fn skip_kind_text(kind: SkipKind) -> &'static str {
    match kind {
        SkipKind::TooSoon => "its minimum interval is not over",
        SkipKind::Leases => "a lease is active",
        SkipKind::Waiting => "a job is waiting",
        SkipKind::Cleaning => "a cleaning holds a workspace",
        SkipKind::BuildsRunning => "a build is running",
        SkipKind::BuildsUnknown => "it cannot be told whether a build runs",
    }
}

/// The program and arguments of a sighted process, as one command line.
fn command_text(sighting: &Sighting) -> String {
    let command = sighting.command();
    let mut words = vec![command.program.clone()];
    words.extend(command.args.iter().cloned());
    words.join(" ")
}

fn sighting_text(sighting: &Sighting) -> String {
    format!(
        "pid {} {} (recipe {}), {}outside since {}, {}",
        sighting.process().pid(),
        command_text(sighting),
        sighting.recipe(),
        origin_text(sighting.origin()),
        utc(sighting.began_at()),
        place_text(sighting.place()),
    )
}

/// What says that a build outside a lease is not one by itself: `below pid N, `
/// for a process below the stray that is process N, with the comma and space
/// that join it to what follows, and nothing for a stray of its own.
///
/// `status` (a sighting) and `log` (an event) both word it here.
pub fn origin_text(origin: Origin) -> String {
    origin
        .root()
        .map_or_else(String::new, |root| format!("below pid {}, ", root.pid()))
}

/// Where a process was found when it was first seen, in words: the workspace
/// it was in, or its directory when it was in none, or why that is not known.
/// Every place that shows one (`status`, `log`) words it here.
pub fn place_text(place: &Place) -> String {
    match place {
        Place::Recorded(Whereabouts::At {
            workspace: Some(key),
            ..
        }) => format!("in {key}"),
        Place::Recorded(Whereabouts::At {
            cwd,
            workspace: None,
        }) => format!("at {cwd}, in no workspace"),
        Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable)) => {
            "place unknown: its working directory could not be read".to_owned()
        }
        // A lost place is worded as not resolved, as it is stored.
        Place::Recorded(Whereabouts::Lost { .. } | Whereabouts::Unknown(NoPlace::NotResolved)) => {
            "place unknown: its working directory could not be resolved to a path".to_owned()
        }
        Place::Recorded(Whereabouts::Unknown(NoPlace::Gone)) => {
            "place unknown: it was gone before its directory was read".to_owned()
        }
        Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)) => {
            "place not read (it runs below a stray, whose directory is not asked for)".to_owned()
        }
        Place::NotRecorded => "place not recorded (seen before places were kept)".to_owned(),
    }
}

/// Why a sighting ended, in words.
fn sighting_end_text(end: SightingEnd) -> String {
    match end {
        SightingEnd::CoveredLater => "a lease covers it now".to_owned(),
        SightingEnd::NoLongerJudged => "it is no longer one the guard judges".to_owned(),
        SightingEnd::ExitedItself => "it ended".to_owned(),
        SightingEnd::GuardOff => "the guard was turned off".to_owned(),
        SightingEnd::Stopped { by } => {
            format!("it was asked to stop ({}) and is gone", by.name())
        }
        SightingEnd::GoneWhileStopping => {
            "it was gone while it was to be asked to stop; whether it was asked is not known"
                .to_owned()
        }
    }
}

fn cleared_text(sighting: &Sighting) -> String {
    let ended = sighting.finish().map_or_else(String::new, |finish| {
        format!(
            ", cleared {} ({})",
            utc(finish.at),
            sighting_end_text(finish.end)
        )
    });
    format!("{}{ended}", sighting_text(sighting))
}

/// How far the asking of a build outside a lease to stop has got, in words;
/// nothing for one that is not being asked. A build that was killed and was
/// seen there afterwards says so, and one that may not be asked says that it
/// could not be stopped.
fn stopping_text(sighting: &Sighting) -> String {
    match sighting.stopping() {
        None => String::new(),
        Some(Stopping::Pending(kind)) => format!(", to be asked to stop ({})", kind.name()),
        Some(Stopping::Asked { kind, at }) => {
            let stays = if sighting.not_stopping() {
                "; it is still running and does not stop"
            } else {
                ""
            };
            format!(", asked to stop ({}) at {}{stays}", kind.name(), utc(at))
        }
        Some(Stopping::Refused { kind, at }) => format!(
            ", could not be stopped: it may not be asked ({}), as of {}; it is not asked again",
            kind.name(),
            utc(at)
        ),
    }
}

fn load_text(status: &LoadStatus) -> String {
    format!(
        "lease {} {} {}: build entries seen in {} rounds, 2 or more at once in {}, at most {}",
        status.lease,
        status.owner,
        work_kind(status.kind),
        status.load.ticks_with_entries,
        status.load.ticks_shared,
        status.load.max_entries,
    )
}

/// The guard's block, which ends the text of `status`: a line saying what it
/// found outside a lease (and, when the daemon is not running, that this is as
/// of its last round), then each such build, what was cleared lately and how
/// many builds ran below each lease. Which of them are shown is decided in
/// [`GuardStatus`]; this only words it.
fn guard_text(text: &mut String, guard: &GuardStatus) {
    let mode = guard.mode.name();
    let found = match (guard.mode.active(), guard.strays.len()) {
        (None, _) => format!("guard: {mode}"),
        (Some(_), 0) => format!("guard: {mode}, nothing outside a lease"),
        (Some(_), 1) => format!("guard: {mode}, 1 build outside a lease"),
        (Some(_), count) => format!("guard: {mode}, {count} builds outside a lease"),
    };
    // Strays that a daemon that is not running left are from its last round.
    let stale = if guard.current || guard.strays.is_empty() {
        ""
    } else {
        " as of the daemon's last round (the daemon is not running)"
    };
    let _ = writeln!(text, "{found}{stale}");
    // A process below a stray is listed under that stray, indented; one whose
    // stray is not in the list (it is gone, or only suspected again) is listed
    // after the others.
    let is_below = |stray: &&Sighting| stray.origin().root().is_some();
    let (below, own): (Vec<&Sighting>, Vec<&Sighting>) = guard.strays.iter().partition(is_below);
    let under = |root: &Sighting| {
        below
            .iter()
            .filter(move |stray| stray.origin().root() == Some(root.process()))
            .copied()
            .collect::<Vec<_>>()
    };
    for stray in &own {
        let _ = writeln!(text, "  {}{}", sighting_text(stray), stopping_text(stray));
        for child in under(stray) {
            let _ = writeln!(text, "    {}{}", sighting_text(child), stopping_text(child));
        }
    }
    for orphan in below.iter().filter(|child| {
        !own.iter()
            .any(|root| child.origin().root() == Some(root.process()))
    }) {
        let _ = writeln!(text, "  {}{}", sighting_text(orphan), stopping_text(orphan));
    }
    if !guard.recently_cleared.is_empty() {
        text.push_str("recently cleared\n");
        for cleared in &guard.recently_cleared {
            let _ = writeln!(text, "  {}", cleared_text(cleared));
        }
    }
    if !guard.loads.is_empty() {
        text.push_str("lease loads\n");
        for load in &guard.loads {
            let _ = writeln!(text, "  {}", load_text(load));
        }
    }
}

/// How many of the settings that differ are listed in the text of `status`; the
/// rest are counted.
const DRIFT_LISTED: usize = 10;

/// What the daemon started with, under its line: which program it runs (and
/// whether that file has been replaced since) and which settings its guard and
/// health lines are built with. Nothing for a daemon that is not running. Which
/// settings are used and whether they differ was decided in the use case; this
/// only words it.
fn record_text(text: &mut String, report: &StatusReport) {
    let DaemonStatus::Running { record, .. } = &report.daemon else {
        return;
    };
    let mut defaults_may_differ = false;
    if let Record::Found { run, program, .. } = record {
        defaults_may_differ = program.defaults_may_differ();
        let state = match program.matched {
            ProgramMatch::Same => "unchanged since the daemon started",
            ProgramMatch::Replaced => {
                "replaced since the daemon started; it still runs the old one"
            }
            ProgramMatch::Gone => "gone since the daemon started; it still runs the old one",
            ProgramMatch::Unknown => "whether it changed since the daemon started is not known",
        };
        let another = match program.caller {
            Caller::SameFile => "",
            Caller::Another => " (this lanectl is another file)",
            Caller::Unknown => " (whether this lanectl is the same file is not known)",
        };
        let _ = writeln!(
            text,
            "  program: {}, {}, {state}{another}",
            run.version, run.program.shown
        );
    }
    match &report.from {
        SettingsFrom::ThisCall(Why::NotRunning) => {}
        SettingsFrom::ThisCall(Why::NoRecord) => {
            text.push_str(
                "  settings: this call's; the running daemon left no record of its own\n",
            );
        }
        SettingsFrom::ThisCall(Why::Withheld(reason)) => {
            let _ = writeln!(
                text,
                "  settings: this call's; the daemon did not record its settings: {}",
                withheld_text(*reason)
            );
        }
        SettingsFrom::ThisCall(Why::Unreadable(why)) => {
            let _ = writeln!(
                text,
                "  settings: this call's; the daemon's record could not be read: {}",
                causes(why.as_ref()).join(": ")
            );
        }
        SettingsFrom::Daemon { .. } => {
            let rebuilt = if defaults_may_differ {
                "; rebuilt with the defaults of this lanectl, which can differ from the daemon's"
            } else {
                ""
            };
            let changes = match record {
                Record::Found {
                    settings: RecordedSettings::Read { drift, .. },
                    ..
                } => drift.changes.as_slice(),
                _ => &[],
            };
            if changes.is_empty() {
                let _ = writeln!(
                    text,
                    "  settings: the daemon's, the same as this call reads{rebuilt}"
                );
                return;
            }
            let _ = writeln!(
                text,
                "  settings: the daemon's; {} differ from what this call reads (start the daemon again to apply){rebuilt}",
                changes.len()
            );
            for change in changes.iter().take(DRIFT_LISTED) {
                let _ = writeln!(
                    text,
                    "    {} = {}  (this call: {})",
                    change.key,
                    change.daemon.as_ref().map_or_else(not_set, value_text),
                    change.here.as_ref().map_or_else(not_set, value_text),
                );
            }
            if changes.len() > DRIFT_LISTED {
                let _ = writeln!(text, "    and {} more", changes.len() - DRIFT_LISTED);
            }
        }
    }
}

/// Why a daemon did not record its settings, in words.
fn withheld_text(reason: Withheld) -> &'static str {
    match reason {
        Withheld::NotOwner => "the state directory or the store belongs to another user",
        Withheld::CouldNotTighten => {
            "the state directory or the store could be read by others, and could not be made private"
        }
    }
}

/// What a setting that one side does not have is shown as.
fn not_set() -> String {
    "(not set)".to_owned()
}

/// The one line about the daemon that ends the text of `status`.
fn daemon_text(daemon: &DaemonStatus) -> String {
    match daemon {
        DaemonStatus::NeverRan => "daemon: never started".to_owned(),
        DaemonStatus::Running { beat, .. } => {
            let pid = beat
                .process()
                .map_or_else(String::new, |process| format!(" (pid {})", process.pid()));
            format!("daemon: running{pid}, last round {}", utc(beat.beat_at()))
        }
        DaemonStatus::NotRunning { beat } => {
            format!("daemon: not running (last round {})", utc(beat.beat_at()))
        }
        DaemonStatus::Unknown { beat } => format!(
            "daemon: unknown (its process could not be read; last round {})",
            utc(beat.beat_at())
        ),
    }
}

fn lane_text(text: &mut String, lane: &LaneStatus) {
    let capacities: Vec<String> = lane
        .capacities
        .iter()
        .map(|(class, capacity)| format!("{class} {}", capacity.get()))
        .collect();
    // A lane with no burst reads as it always did.
    let bursts = if lane.bursts.is_empty() {
        String::new()
    } else {
        let each: Vec<String> = lane
            .bursts
            .iter()
            .map(|(class, burst)| format!("{class} {}", burst.get()))
            .collect();
        format!("; burst: {}", each.join(", "))
    };
    let _ = writeln!(
        text,
        "lane {} ({}) capacity: {}{bursts}",
        lane.name,
        lane_kind(lane.kind),
        capacities.join(", ")
    );
    if lane.leases.is_empty() {
        text.push_str("  no leases\n");
    }
    for lease in &lane.leases {
        let slot = if lane.burst_leases.contains(&lease.id()) {
            Slot::Burst
        } else {
            Slot::Capacity
        };
        let _ = writeln!(text, "  {}", lease_text(lease, slot));
    }
}

/// One lease: a lease granted above the capacity has its slot after its class
/// (`build burst`); one within it reads as it always did.
fn lease_text(lease: &ActiveLease, slot: Slot) -> String {
    let mark = match slot {
        Slot::Capacity => String::new(),
        Slot::Burst => format!(" {}", slot.name()),
    };
    format!(
        "{}  {}  {}{mark}  {}  since {}, last heartbeat {}",
        lease.id(),
        lease.holder().name(),
        lease.class(),
        work_kind(lease.kind()),
        utc(lease.granted_at()),
        utc(lease.heartbeat_at()),
    )
}

fn expiring_text(expiring: &ExpiringLease) -> String {
    format!(
        "{}  on lane {}: {}; the next command reclaims it",
        lease_text(&expiring.lease, Slot::Capacity),
        expiring.lease.lane(),
        lease_expiry_text(expiring.reason),
    )
}

fn waiting_text(text: &mut String, position: usize, entry: &WaitingEntry) {
    let job = &entry.job;
    let work = match job.work() {
        Work::Command(line) => {
            let mut words = vec![line.program().to_owned()];
            words.extend(line.args().iter().cloned());
            format!("command: {}", words.join(" "))
        }
        Work::Manual { what } => format!("manual: {what}"),
    };
    let queued = match job.state() {
        JobState::Queued { queued_at, .. } => format!(", queued {}", utc(*queued_at)),
        _ => String::new(),
    };
    let _ = writeln!(
        text,
        "  {position}. {}  {}  {}  priority {}  {work}{queued}",
        job.id(),
        job.owner().name(),
        job.class(),
        job.priority().get(),
    );
    let placement = match &entry.placement {
        Placement::Open { lane } => format!("a slot is free on lane {lane}"),
        Placement::Burst { lane } => {
            format!("a slot above the capacity is free on lane {lane} (memory and swap have room)")
        }
        Placement::Waiting { ahead, reason } => {
            format!("{}; {ahead} ahead", wait_reason_text(reason))
        }
    };
    let _ = writeln!(text, "     {placement}");
}

fn config_text(lines: &[ConfigLine]) -> String {
    let mut text = String::new();
    for line in lines {
        let _ = write!(text, "{} = {}", line.key, value_text(&line.value));
        if let Some(layer) = line.layer {
            let _ = write!(text, "  ({})", layer.as_str());
        }
        text.push('\n');
    }
    text
}

/// The text of `config show --daemon`: the settings as `config show` writes
/// them, or one line that says why there are none.
fn daemon_config_text(shown: &DaemonConfig) -> String {
    match shown {
        DaemonConfig::Lines(lines) => config_text(lines),
        DaemonConfig::NoRecord => {
            "no record: the running daemon has not recorded what its settings were built from (it was started by an older lanectl, or no daemon runs here)\n".to_owned()
        }
        DaemonConfig::Withheld(reason) => format!(
            "no record: the daemon did not record its settings: {}\n",
            withheld_text(*reason)
        ),
        DaemonConfig::Unreadable(why) => format!(
            "the daemon's record could not be read: {}\n",
            causes(why).join(": ")
        ),
    }
}

fn value_text(value: &ConfigValue) -> String {
    match value {
        ConfigValue::Class(class) => class.to_string(),
        ConfigValue::Priority(priority) => priority.get().to_string(),
        ConfigValue::Span(span) => seconds_text(span.as_micros()),
        ConfigValue::Capacity(capacity) => capacity.get().to_string(),
        ConfigValue::Kind(kind) => lane_kind(*kind).to_owned(),
        ConfigValue::Patterns(patterns) => {
            let quoted: Vec<String> = patterns.iter().map(|p| format!("{p:?}")).collect();
            format!("[{}]", quoted.join(", "))
        }
        ConfigValue::Text(text) => text.clone(),
        ConfigValue::Bool(on) => on.to_string(),
        ConfigValue::GuardMode(mode) => mode.name().to_owned(),
        ConfigValue::StopScope(scope) => scope.name().to_owned(),
        ConfigValue::Processes(patterns) => {
            let shown: Vec<String> = patterns.iter().map(pattern_text).collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Size(size) => size.unit_text(),
        ConfigValue::Amount(amount) => amount.unit_text(),
        ConfigValue::Path(path) => path.display().to_string(),
        ConfigValue::Paths(paths) => {
            let quoted: Vec<String> = paths
                .iter()
                .map(|path| format!("{:?}", path.display().to_string()))
                .collect();
            format!("[{}]", quoted.join(", "))
        }
        ConfigValue::Commands(commands) => {
            let shown: Vec<String> = commands
                .iter()
                .map(|step| entry_text(&step.what.doing(), &step.terms, step.limit))
                .collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Reactions(reactions) => {
            let shown: Vec<String> = reactions
                .iter()
                .map(|step| entry_text(&step.what.doing(), &step.terms, step.limit))
                .collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Schedules(schedules) => {
            let shown: Vec<String> = schedules.iter().map(schedule_setting_text).collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Pushes(rules) => {
            let shown: Vec<String> = rules.iter().map(push_setting_text).collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::CleanMode(mode) => mode.name().to_owned(),
        ConfigValue::OutputClock(clock) => clock.name().to_owned(),
        ConfigValue::Artifacts(rules) => {
            let shown: Vec<String> = rules.iter().map(artifact_text).collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Tool(Some(tool)) => tool_setting_text(tool),
        ConfigValue::Tool(None) => "none".to_owned(),
        ConfigValue::Targets(rules) => {
            let shown: Vec<String> = rules
                .iter()
                .map(|rule| {
                    format!(
                        "{{ under = {:?}, tool = {} }}",
                        rule.under.as_str(),
                        tool_setting_text(&rule.tool)
                    )
                })
                .collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Sweeps(sweeps) => {
            let shown: Vec<String> = sweeps.iter().map(sweep_setting_text).collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Holdings(holdings) => {
            let shown: Vec<String> = holdings
                .iter()
                .map(|holding| {
                    format!(
                        "{{ name = {:?}, kind = {:?}, root = {:?} }}",
                        holding.name().as_str(),
                        holding.kind().name(),
                        holding.root().as_str()
                    )
                })
                .collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Count(count) => count.to_string(),
    }
}

/// A sweep as the settings file writes it. `blocked_by` is left out when it is
/// every recipe, as the file leaves it out.
fn sweep_setting_text(sweep: &ParsedSweep) -> String {
    let what = match sweep.action() {
        SweepAction::Program { program, args } => {
            let args: Vec<String> = args.iter().map(|arg| format!("{arg:?}")).collect();
            format!(
                "program = {:?}, args = [{}]",
                program.as_str(),
                args.join(", ")
            )
        }
        SweepAction::Remove(RemovalSpec::Entries(entries)) => {
            let shown: Vec<String> = entries
                .as_slice()
                .iter()
                .map(|entry| format!("{:?}", entry.as_str()))
                .collect();
            format!("remove = [{}]", shown.join(", "))
        }
        SweepAction::Remove(RemovalSpec::Contents) => "empty = true".to_owned(),
    };
    let mut text = format!(
        "{{ name = {:?}, {what}, frees = {:?}",
        sweep.name().as_str(),
        sweep.frees().as_str()
    );
    if !sweep.blocked_by().is_empty() {
        let recipes: Vec<String> = sweep
            .blocked_by()
            .iter()
            .map(|recipe| format!("{:?}", recipe.as_str()))
            .collect();
        let _ = write!(text, ", blocked_by = [{}]", recipes.join(", "));
    }
    text.push_str(" }");
    text
}

/// A tool as the settings file writes it.
fn tool_setting_text(tool: &CleanTool) -> String {
    let args: Vec<String> = tool.args().iter().map(|arg| format!("{arg:?}")).collect();
    format!(
        "{{ program = {:?}, args = [{}], scope = {:?} }}",
        tool.program().as_str(),
        args.join(", "),
        tool.scope().name()
    )
}

/// An output directory as the settings file writes it.
fn artifact_text(rule: &ArtifactRule) -> String {
    let beside: Vec<String> = rule
        .beside()
        .iter()
        .map(|marker| format!("{marker:?}"))
        .collect();
    format!(
        "{{ dir = {:?}, beside = [{}], cachedir_tag = {} }}",
        rule.dir().as_str(),
        beside.join(", "),
        rule.cachedir_tag()
    )
}

/// What a reaction does as the settings file writes an entry: `{ do = ..,
/// argv = [..] }` for a command and `{ do = .. }` for the cleaning, with `tail`
/// (the entry's other keys, each starting with a comma) before the brace.
fn action_text(what: &ReactionWhat, tail: &str) -> String {
    match what {
        ReactionWhat::Command(line) => {
            let mut words = vec![format!("{:?}", line.program())];
            words.extend(line.args().iter().map(|arg| format!("{arg:?}")));
            format!(
                "{{ do = {:?}, argv = [{}]{tail} }}",
                what.name(),
                words.join(", ")
            )
        }
        ReactionWhat::Clean | ReactionWhat::Census | ReactionWhat::Worktrees(None) => {
            format!("{{ do = {:?}{tail} }}", what.name())
        }
        ReactionWhat::Worktrees(Some(project)) => format!(
            "{{ do = {:?}, project = {:?}{tail} }}",
            what.name(),
            project.as_str()
        ),
    }
}

/// An `on_alert` entry as the settings file writes it: what it does, then its
/// terms and its limit.
fn entry_text(what: &ReactionWhat, terms: &ReactionTerms, limit: Limit) -> String {
    action_text(what, &format!("{}{}", terms_text(terms), limit_text(limit)))
}

/// The time limit of an `on_alert` entry as the settings file writes it after
/// the entry's terms: nothing for an entry without one.
fn limit_text(limit: Limit) -> String {
    match limit {
        Limit::None => String::new(),
        Limit::Within(span) => format!(", timeout = {}", span.as_micros() as f64 / 1_000_000.0),
    }
}

/// A schedule as the settings file writes it. `when` is left out when it is
/// `always`, as the file leaves it out.
fn schedule_setting_text(schedule: &Schedule) -> String {
    let seconds = |span: Span| span.as_micros() as f64 / 1_000_000.0;
    let run: Vec<String> = schedule
        .run()
        .iter()
        .map(|step| action_text(&step.doing(), ""))
        .collect();
    let when = if schedule.when() == When::Always {
        String::new()
    } else {
        format!(", when = {:?}", schedule.when().name())
    };
    let cadence = match schedule.cadence() {
        Cadence::Every(every) => format!("every = {}", seconds(every)),
        Cadence::Daily(time) => format!("at = \"{time}\""),
    };
    format!(
        "{{ name = {:?}, {cadence}{when}, timeout = {}, run = [{}] }}",
        schedule.name().as_str(),
        seconds(schedule.timeout()),
        run.join(", ")
    )
}

/// One push rule as the settings file writes it.
fn push_setting_text(rule: &PushRule) -> String {
    let kinds: Vec<String> = rule
        .kinds()
        .iter()
        .map(|kind| format!("{:?}", kind.log_kind().name()))
        .collect();
    let mut argv = vec![format!("{:?}", rule.argv().program())];
    argv.extend(rule.argv().args().iter().map(|arg| format!("{arg:?}")));
    format!(
        "{{ name = {:?}, kinds = [{}], argv = [{}], timeout = {} }}",
        rule.name().as_str(),
        kinds.join(", "),
        argv.join(", "),
        rule.timeout().as_micros() as f64 / 1_000_000.0
    )
}

/// The terms of an `on_alert` entry as the settings file writes them after the
/// entry's other keys: nothing for an entry without terms, so a file that never
/// wrote one reads as it always did.
fn terms_text(terms: &ReactionTerms) -> String {
    let mut text = String::new();
    if terms.when != When::Always {
        let _ = write!(text, ", when = {:?}", terms.when.name());
    }
    if let Some(interval) = terms.min_interval {
        let _ = write!(
            text,
            ", min_interval = {}",
            interval.as_micros() as f64 / 1_000_000.0
        );
    }
    text
}

/// A process pattern as the settings file writes it, leaving out the lists
/// that are empty.
fn pattern_text(pattern: &ProcessPattern) -> String {
    let list = |words: &[String]| {
        let quoted: Vec<String> = words.iter().map(|word| format!("{word:?}")).collect();
        format!("[{}]", quoted.join(", "))
    };
    let mut parts = vec![format!("program = {}", list(pattern.program()))];
    if !pattern.any_arg().is_empty() {
        parts.push(format!("any_arg = {}", list(pattern.any_arg())));
    }
    if !pattern.no_arg().is_empty() {
        parts.push(format!("no_arg = {}", list(pattern.no_arg())));
    }
    if !pattern.lead().is_empty() {
        parts.push(format!("lead = {}", list(pattern.lead())));
    }
    if !pattern.script().is_empty() {
        parts.push(format!("script = {}", list(pattern.script())));
    }
    format!("{{ {} }}", parts.join(", "))
}

/// A length of time in seconds, with a fraction only when there is one.
fn seconds_text(micros: u64) -> String {
    let (secs, rest) = (micros / 1_000_000, micros % 1_000_000);
    if rest == 0 {
        return format!("{secs}s");
    }
    let fraction = format!("{rest:06}");
    format!("{secs}.{}s", fraction.trim_end_matches('0'))
}

/// A time as `YYYY-MM-DDTHH:MM:SSZ`, in UTC.
fn utc(at: Timestamp) -> String {
    let seconds = at.as_micros().div_euclid(1_000_000);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The calendar date of a day count since 1970-01-01 (proleptic Gregorian).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::testkit;
    use lanectl::app::Layer;
    use lanectl::domain::time::Span;

    #[test]
    fn a_time_is_written_in_utc() {
        assert_eq!(utc(Timestamp::from_micros(0)), "1970-01-01T00:00:00Z");
        let known = Timestamp::from_micros(1_700_000_000_000_000);
        assert_eq!(utc(known), "2023-11-14T22:13:20Z");
        let leap_day = Timestamp::from_micros(1_709_164_800_000_000);
        assert_eq!(utc(leap_day), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn a_length_of_time_shows_a_fraction_only_when_it_has_one() {
        assert_eq!(seconds_text(10_000_000), "10s");
        assert_eq!(seconds_text(500_000), "0.5s");
        assert_eq!(seconds_text(2_250_000), "2.25s");
    }

    #[test]
    fn acquire_prints_the_lease_id_alone_on_one_line() {
        let (_, lease) = testkit::granted();
        let granted = CliOutcome::Acquire(AcquireReport::Granted { lease: lease.id() });
        assert_eq!(stdout_text(&granted), format!("{}\n", lease.id()));
        let busy = AcquireReport::Busy {
            ahead: 0,
            reason: WaitReason::BehindOthers,
        };
        assert_eq!(stdout_text(&CliOutcome::Acquire(busy)), "");
    }

    #[test]
    fn status_lists_the_leases_and_the_line() {
        let (mut queue, lease) = testkit::granted();
        let job = testkit::waiting_behind(&mut queue);
        let mut report = testkit::status_holding(lease.clone());
        report.waiting.push(WaitingEntry {
            job: job.clone(),
            placement: Placement::Waiting {
                ahead: 0,
                reason: WaitReason::NoFreeSlot {
                    holders: vec![lease.holder().name().clone()],
                },
            },
        });
        let text = stdout_text(&CliOutcome::Status(report));
        let expected = format!(
            "lane local (local) capacity: build 1\n\
             \x20 {lease}  alpha  build  manual  since 1970-01-01T00:00:01Z, last heartbeat 1970-01-01T00:00:01Z\n\
             waiting\n\
             \x20 1. {job}  beta  build  priority 3  manual: testing, queued 1970-01-01T00:00:05Z\n\
             \x20    every slot is held (by alpha); 0 ahead\n\
             daemon: never started\n\
             guard: shadow, nothing outside a lease\n\
             health: nothing watched\n",
            lease = lease.id(),
            job = job.id(),
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn a_lease_granted_above_the_capacity_is_marked_burst_and_one_within_it_is_not() {
        let (_, lease) = testkit::granted();
        let within = testkit::status_holding(lease.clone());
        let line = |report| {
            stdout_text(&CliOutcome::Status(report))
                .lines()
                .nth(1)
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            line(within),
            format!(
                "  {}  alpha  build  manual  since 1970-01-01T00:00:01Z, last heartbeat 1970-01-01T00:00:01Z",
                lease.id()
            )
        );

        let mut above = testkit::status_holding(lease.clone());
        above
            .lanes
            .first_mut()
            .unwrap()
            .burst_leases
            .insert(lease.id());
        assert_eq!(
            line(above),
            format!(
                "  {}  alpha  build burst  manual  since 1970-01-01T00:00:01Z, last heartbeat 1970-01-01T00:00:01Z",
                lease.id()
            )
        );

        // A lease the next command reclaims is not marked: its slot is not
        // read for it.
        let mut expiring = testkit::status_holding(lease.clone());
        expiring
            .lanes
            .first_mut()
            .unwrap()
            .burst_leases
            .insert(lease.id());
        expiring.expiring.push(ExpiringLease {
            lease: lease.clone(),
            reason: LeaseExpiry::OwnerGone,
        });
        let text = stdout_text(&CliOutcome::Status(expiring));
        assert_eq!(text.matches(" burst ").count(), 1, "{text}");
    }

    fn removed(dir: &str, bytes: u64) -> lanectl::domain::cleanup::Removed {
        removed_at("", dir, bytes)
    }

    fn removed_at(place: &str, dir: &str, bytes: u64) -> lanectl::domain::cleanup::Removed {
        lanectl::domain::cleanup::Removed {
            recipe: lanectl::domain::ids::RecipeName::new("cargo").unwrap(),
            place: lanectl::domain::cleanup::PlaceDir::new(place).unwrap(),
            dir: lanectl::domain::cleanup::ArtifactDir::new(dir).unwrap(),
            bytes: Bytes::new(bytes),
        }
    }

    fn workspace(
        path: &str,
        removed: Vec<lanectl::domain::cleanup::Removed>,
        kept: Vec<Kept>,
    ) -> lanectl::app::WorkspaceReport {
        lanectl::app::WorkspaceReport {
            workspace: lanectl::domain::ids::WorkspaceKey::new(path).unwrap(),
            removed,
            kept,
            keeps: lanectl::domain::cleanup::Keeps::default(),
            tools: Vec::new(),
        }
    }

    #[test]
    fn clean_says_what_it_removed_or_would_and_what_it_kept_and_the_total() {
        let kept_why = Kept::Workspace(lanectl::domain::cleanup::KeepReason::Busy);
        let report = |mode| CleanReport {
            mode,
            workspaces: vec![
                workspace("/w/a", vec![removed("target", 3 * 1024 * 1024)], Vec::new()),
                workspace("/w/b", Vec::new(), vec![kept_why.clone()]),
                workspace("/w/c", Vec::new(), Vec::new()),
            ],
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let would = stdout_text(&CliOutcome::Clean(report(CleanMode::DryRun)));
        assert_eq!(
            would,
            "/w/a\n  would remove target (cargo)  3 MiB\n\
             /w/b\n  kept: a build, or a process of a build system, runs in it or in a workspace that overlaps it\n\
             would remove 1 directories, 3 MiB\n"
        );
        let done = stdout_text(&CliOutcome::Clean(report(CleanMode::On)));
        assert!(done.contains("  removed target (cargo)  3 MiB\n"), "{done}");
        assert!(done.ends_with("removed 1 directories, 3 MiB\n"), "{done}");
    }

    fn sweep_run(name: &str, result: lanectl::domain::cleanup::SweepResult) -> SweepRun {
        SweepRun {
            name: lanectl::domain::ids::SweepName::new(name).unwrap(),
            action: lanectl::domain::cleanup::SweepAction::Program {
                program: lanectl::domain::cleanup::ToolProgram::new("/opt/tools/bin/free-caches")
                    .unwrap(),
                args: vec!["--all".to_owned()],
            },
            result,
        }
    }

    /// A sweep that removes these entries (or empties the directory when none
    /// is given), with this result.
    fn removing(
        name: &str,
        entries: &[&str],
        result: lanectl::domain::cleanup::SweepResult,
    ) -> SweepRun {
        use lanectl::domain::cleanup::{RemovalSpec, SweepAction, SweepEntry};
        let spec = if entries.is_empty() {
            RemovalSpec::Contents
        } else {
            RemovalSpec::entries(
                entries
                    .iter()
                    .map(|entry| SweepEntry::parse(entry).unwrap())
                    .collect(),
            )
            .unwrap()
        };
        SweepRun {
            name: lanectl::domain::ids::SweepName::new(name).unwrap(),
            action: SweepAction::Remove(spec),
            result,
        }
    }

    #[test]
    fn a_sweep_that_removes_says_what_it_removed_what_it_left_and_how_it_ended() {
        use lanectl::domain::cleanup::SweepResult::{Removed, Skipped, WouldRun};
        use lanectl::domain::cleanup::{
            EntryRefusal, LeftBehind, LeftTally, LeftWhy, RemovalEnd, RemovalFailure, RemovalStop,
            SweepEntry,
        };
        use lanectl::domain::holding::{GuardedDir, OverlapWith, PlaceProblem};
        let entries = ["8.12/transforms", "build-cache-1"];
        let report = |mode, sweeps| CleanReport {
            mode,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps,
            end: lanectl::app::CleanEnd::Finished,
        };
        let done = |removed, absent| {
            Removed(RemovalEnd::Done {
                removed,
                absent,
                left: LeftTally::default(),
                kept_mounts: 0,
            })
        };
        let left = LeftTally::recorded(
            1,
            vec![LeftBehind {
                name: "current".to_owned(),
                why: LeftWhy::Link,
            }],
        )
        .unwrap();
        let text = stdout_text(&CliOutcome::Clean(report(
            CleanMode::On,
            vec![
                removing("gradle", &entries, done(2, 0)),
                removing(
                    "go-build",
                    &[],
                    Removed(RemovalEnd::Done {
                        removed: 14,
                        absent: 0,
                        left,
                        kept_mounts: 0,
                    }),
                ),
                removing(
                    "mounted",
                    &["a"],
                    Removed(RemovalEnd::Done {
                        removed: 1,
                        absent: 0,
                        left: LeftTally::default(),
                        kept_mounts: 2,
                    }),
                ),
                removing(
                    "refused",
                    &entries,
                    Removed(RemovalEnd::Refused {
                        entry: SweepEntry::parse("8.12/transforms").unwrap(),
                        why: EntryRefusal::Link {
                            part: "8.12".to_owned(),
                        },
                        removed: 0,
                    }),
                ),
                removing(
                    "failed",
                    &entries,
                    Removed(RemovalEnd::Failed {
                        entry: SweepEntry::parse("build-cache-1").unwrap(),
                        kind: RemovalFailure::PermissionDenied,
                        removed: 1,
                    }),
                ),
                removing("late", &entries, Removed(RemovalStop::NoRoom.not_started())),
                removing(
                    "unplaced",
                    &entries,
                    Skipped(SweepSkip::Unplaced(PlaceProblem::Overlaps(
                        OverlapWith::Guarded(GuardedDir::Home),
                    ))),
                ),
            ],
        )));
        assert_eq!(
            text,
            "sweep gradle  remove 8.12/transforms, build-cache-1: removed 2, 0 absent\n\
             sweep go-build  empty: removed 14, left 1 (link)\n\
             sweep mounted  remove a: removed 1, 0 absent, kept 2 mounts that were not crossed\n\
             sweep refused  refused 8.12/transforms: 8.12 is a link\n\
             sweep failed  failed build-cache-1: permission denied (a read-only directory is not changed to be removed) (removed 1 before it)\n\
             sweep late  remove 8.12/transforms, build-cache-1: stopped: the hold has too little time left for another entry; removed 0\n\
             sweep unplaced  remove 8.12/transforms, build-cache-1: not run: the directory it frees space on overlaps the home directory, which is never removed\n\
             ran 6 sweeps\n"
        );
        let would = stdout_text(&CliOutcome::Clean(report(
            CleanMode::DryRun,
            vec![
                removing("gradle", &entries, WouldRun),
                removing("go-build", &[], WouldRun),
            ],
        )));
        assert_eq!(
            would,
            "sweep gradle  would remove 8.12/transforms, build-cache-1\n\
             sweep go-build  would empty\n\
             would run 2 sweeps\n"
        );
    }

    #[test]
    fn every_refusal_and_failure_of_an_entry_has_words_that_name_what_is_wrong() {
        use lanectl::domain::cleanup::{EntryRefusal, RemovalFailure};
        let refusals = [
            (EntryRefusal::Moved, "is not where it was written"),
            (EntryRefusal::NotADirectory, "is not a directory"),
            (EntryRefusal::TooShallow, "fewer than three parts"),
            (
                EntryRefusal::Link {
                    part: "x".to_owned(),
                },
                "x is a link",
            ),
            (
                EntryRefusal::OtherVolume {
                    part: "x".to_owned(),
                },
                "x is on another volume",
            ),
            (EntryRefusal::Unreadable, "could not be looked at"),
        ];
        for (refusal, words) in refusals {
            let text = entry_refusal_text(&refusal);
            assert!(text.contains(words), "{refusal:?}: {text}");
        }
        let mut seen = Vec::new();
        for failure in RemovalFailure::ALL {
            let text = removal_failure_text(failure);
            assert!(!text.is_empty());
            assert!(!seen.contains(&text), "{failure:?} repeats {text}");
            seen.push(text);
        }
    }

    #[test]
    fn every_place_problem_of_a_sweep_has_words_that_say_where() {
        use lanectl::domain::holding::{GuardedDir, OverlapWith, PlaceProblem};
        use lanectl::domain::ids::{HoldingName, WorkspaceKey};
        let words = [
            (PlaceProblem::Missing, "nothing is at the directory"),
            (PlaceProblem::NotPlainDir, "a link, or not a directory"),
            (
                PlaceProblem::Overlaps(OverlapWith::Holding(HoldingName::new("cache").unwrap())),
                "overlaps the root of the holding cache",
            ),
            (
                PlaceProblem::Overlaps(OverlapWith::Workspace(
                    WorkspaceKey::new("/work/a").unwrap(),
                )),
                "overlaps the workspace /work/a",
            ),
            (
                PlaceProblem::Overlaps(OverlapWith::Guarded(GuardedDir::Home)),
                "overlaps the home directory, which is never removed",
            ),
            (PlaceProblem::Unknown, "could not be told"),
        ];
        for (problem, expected) in words {
            let text = sweep_skip_text(&SweepSkip::Unplaced(problem.clone()));
            assert!(text.contains(expected), "{problem:?}: {text}");
        }
    }

    #[test]
    fn each_sweep_is_a_line_with_how_it_ended_or_why_it_did_not_run_and_is_counted() {
        use lanectl::domain::cleanup::SweepResult::{Ran, Skipped, WouldRun};
        use lanectl::domain::queue::InUse;
        let report = |mode, sweeps| CleanReport {
            mode,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps,
            end: lanectl::app::CleanEnd::Finished,
        };
        let ran = stdout_text(&CliOutcome::Clean(report(
            CleanMode::On,
            vec![
                sweep_run("one", Ran(ToolEnd::Exited(0))),
                sweep_run("two", Ran(ToolEnd::Exited(3))),
                sweep_run("three", Skipped(SweepSkip::BuildsRunning(2))),
            ],
        )));
        assert_eq!(
            ran,
            "sweep one  /opt/tools/bin/free-caches --all: ended with status 0\n\
             sweep two  /opt/tools/bin/free-caches --all: failed: it ended with status 3\n\
             sweep three  /opt/tools/bin/free-caches --all: not run: 2 builds run on the machine\n\
             ran 2 sweeps\n"
        );
        let would = stdout_text(&CliOutcome::Clean(report(
            CleanMode::DryRun,
            vec![sweep_run("one", WouldRun)],
        )));
        assert_eq!(
            would,
            "sweep one  /opt/tools/bin/free-caches --all: would run\nwould run 1 sweeps\n"
        );
        let none = stdout_text(&CliOutcome::Clean(report(
            CleanMode::On,
            vec![sweep_run("one", Skipped(SweepSkip::InUse(InUse::Leased)))],
        )));
        assert_eq!(
            none,
            "sweep one  /opt/tools/bin/free-caches --all: not run: not every known workspace could be held: a lease runs a job in it or in a workspace that overlaps it\n\
             nothing to remove\n"
        );
        let quiet = stdout_text(&CliOutcome::Clean(report(CleanMode::On, Vec::new())));
        assert_eq!(quiet, "nothing to remove\n");
    }

    #[test]
    fn every_reason_a_sweep_did_not_run_has_words_that_name_the_setting_by_the_key_table() {
        use lanectl::domain::guard::Unsures;
        use lanectl::domain::queue::InUse;
        let words = [
            (SweepSkip::ModeOff, "cleaning is off"),
            (
                SweepSkip::DiscoveryIncomplete,
                "a directory under cleanup.roots could not be read",
            ),
            (SweepSkip::OtherVolume, "another volume"),
            (SweepSkip::VolumeUnknown, "could not be told"),
            (SweepSkip::OwnProcessUnreadable, "could not be read"),
            (SweepSkip::InUse(InUse::Waiting), "a job waits for it"),
            (SweepSkip::BuildsRunning(1), "a build runs on the machine"),
            (
                SweepSkip::BuildsUnknown(Unsures::of(vec![Unsure::Listing]).unwrap()),
                "whether a build runs",
            ),
            (
                SweepSkip::Stopped(StopCause::Budget),
                "not started: its time budget (cleanup.sweep_budget)",
            ),
        ];
        for (skip, said) in words {
            let text = sweep_skip_text(&skip);
            assert!(text.contains(said), "{skip:?}: {text}");
        }
        let stopped = sweep_text(&sweep_run(
            "one",
            lanectl::domain::cleanup::SweepResult::Ran(ToolEnd::Stopped(StopCause::Budget)),
        ));
        assert!(
            stopped.contains("stopped: its time budget (cleanup.sweep_budget)"),
            "{stopped}"
        );
    }

    #[test]
    fn a_build_that_could_not_be_told_names_the_processes_and_what_is_left_out() {
        use lanectl::domain::guard::{TableName, Unsures};
        use lanectl::domain::owner::ProcessIdentity;
        use lanectl::domain::time::Timestamp;
        let command = |pid: u32, name: &str| Unsure::Command {
            process: ProcessIdentity::new(pid, Timestamp::from_micros(1)),
            name: TableName::of(name),
        };
        let said = |shown: Vec<Unsure>, more: usize| {
            sweep_skip_text(&SweepSkip::BuildsUnknown(
                Unsures::recorded(shown, more).unwrap(),
            ))
        };
        let head = "whether a build runs on the machine could not be told: ";
        assert_eq!(
            said(vec![command(9711, "rustc")], 0),
            format!("{head}the command of pid 9711 (rustc) could not be read")
        );
        assert_eq!(
            said(vec![command(9711, "rustc"), command(9712, "rustc")], 0),
            format!(
                "{head}the command of pid 9711 (rustc) and of pid 9712 (rustc) could not be read"
            )
        );
        assert_eq!(
            said(
                vec![command(9711, ""), command(9712, "cc"), command(9713, "ld")],
                0
            ),
            format!(
                "{head}the command of pid 9711, of pid 9712 (cc) and of pid 9713 (ld) could not be read"
            )
        );
        let nine: Vec<Unsure> = (1..=9).map(|pid| command(pid, "")).collect();
        let unsures = Unsures::of(nine).unwrap();
        assert_eq!(
            sweep_skip_text(&SweepSkip::BuildsUnknown(unsures)),
            format!(
                "{head}the command of pid 1, of pid 2, of pid 3, of pid 4, of pid 5, of pid 6, of pid 7 and of pid 8 could not be read, and 1 more"
            )
        );
        assert_eq!(
            said(vec![Unsure::Listing], 0),
            format!("{head}the processes could not be listed")
        );
        assert_eq!(
            said(vec![command(9711, "a\nb\u{1b}[2J")], 0),
            format!(r"{head}the command of pid 9711 (a\nb\u{{1b}}[2J) could not be read"),
            "a control character in a name is escaped"
        );
    }

    #[test]
    fn a_sweep_in_the_settings_is_shown_as_the_file_writes_it() {
        use lanectl::domain::cleanup::{RemovalSpec, SweepAction, SweepEntry};
        let parsed = |action, blocked: &[&str]| {
            lanectl::domain::cleanup::ParsedSweep::parse(
                lanectl::domain::ids::SweepName::new("caches").unwrap(),
                action,
                lanectl::domain::cleanup::SweepDir::new("/").unwrap(),
                blocked
                    .iter()
                    .map(|name| lanectl::domain::ids::RecipeName::new(*name).unwrap())
                    .collect(),
            )
            .unwrap()
        };
        let sweep = |blocked: &[&str]| {
            parsed(
                SweepAction::Program {
                    program: lanectl::domain::cleanup::ToolProgram::new(
                        "/opt/tools/bin/free-caches",
                    )
                    .unwrap(),
                    args: vec!["--all".to_owned()],
                },
                blocked,
            )
        };
        let text = value_text(&ConfigValue::Sweeps(vec![
            sweep(&[]),
            sweep(&["gradle", "node"]),
        ]));
        assert_eq!(
            text,
            "[{ name = \"caches\", program = \"/opt/tools/bin/free-caches\", args = [\"--all\"], frees = \"/\" }, \
             { name = \"caches\", program = \"/opt/tools/bin/free-caches\", args = [\"--all\"], frees = \"/\", blocked_by = [\"gradle\", \"node\"] }]"
        );
        assert_eq!(value_text(&ConfigValue::Sweeps(Vec::new())), "[]");
        let removes = parsed(
            SweepAction::Remove(
                RemovalSpec::entries(vec![
                    SweepEntry::parse("8.12/transforms").unwrap(),
                    SweepEntry::parse("build-cache-1").unwrap(),
                ])
                .unwrap(),
            ),
            &["gradle"],
        );
        let empties = parsed(SweepAction::Remove(RemovalSpec::Contents), &[]);
        assert_eq!(
            value_text(&ConfigValue::Sweeps(vec![removes, empties])),
            "[{ name = \"caches\", remove = [\"8.12/transforms\", \"build-cache-1\"], frees = \"/\", blocked_by = [\"gradle\"] }, \
             { name = \"caches\", empty = true, frees = \"/\" }]"
        );
    }

    #[test]
    fn a_directory_that_was_gone_is_not_said_to_be_a_program_that_was_not_found() {
        use lanectl::domain::job::SpawnFailure;
        let gone = tool_end_text(ToolEnd::DirectoryGone);
        assert!(
            gone.starts_with("could not be started: its directory is gone"),
            "{gone}"
        );
        assert!(!gone.contains("program"), "{gone}");
        assert_eq!(
            tool_end_text(ToolEnd::NotStarted(SpawnFailure::NotFound)),
            "could not be started: the program was not found"
        );
    }

    #[test]
    fn a_workspace_whose_means_could_not_be_told_says_which_setting_and_that_it_was_left_alone() {
        let report = CleanReport {
            mode: CleanMode::On,
            workspaces: vec![workspace("/w/a", Vec::new(), vec![Kept::MeansUnknown])],
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let text = stdout_text(&CliOutcome::Clean(report));
        assert!(
            text.contains("kept: whether a tool of cleanup.targets holds it could not be told"),
            "{text}"
        );
        assert!(text.contains("not cleaned by any means"), "{text}");
    }

    #[test]
    fn a_clean_that_removed_nothing_says_so_and_names_what_it_kept_by_directory() {
        let none = CleanReport {
            mode: CleanMode::On,
            workspaces: vec![workspace(
                "/w/a",
                Vec::new(),
                vec![
                    Kept::InUse(InUse::Leased),
                    Kept::Directory {
                        recipe: lanectl::domain::ids::RecipeName::new("cargo").unwrap(),
                        place: lanectl::domain::cleanup::PlaceDir::root(),
                        dir: lanectl::domain::cleanup::ArtifactDir::new("target").unwrap(),
                        why: SkipReason::Redirected,
                    },
                ],
            )],
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let text = stdout_text(&CliOutcome::Clean(none));
        assert_eq!(
            text,
            "/w/a\n  kept: a lease runs a job in it or in a workspace that overlaps it\n\
             \x20 kept target (cargo): it is a link, or not a directory\n\
             nothing to remove\n"
        );
    }

    #[test]
    fn a_directory_of_a_place_below_the_workspace_is_named_by_its_path_from_the_workspace() {
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![workspace(
                "/w/a",
                vec![removed_at("crates/x", "target", 2048)],
                vec![Kept::Directory {
                    recipe: lanectl::domain::ids::RecipeName::new("cargo").unwrap(),
                    place: lanectl::domain::cleanup::PlaceDir::new("crates/y").unwrap(),
                    dir: lanectl::domain::cleanup::ArtifactDir::new("target").unwrap(),
                    why: SkipReason::HoldsBoundary,
                }],
            )],
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let text = stdout_text(&CliOutcome::Clean(report));
        assert_eq!(
            text,
            "/w/a\n  would remove crates/x/target (cargo)  2 KiB\n\
             \x20 kept crates/y/target (cargo): a keep, or another workspace, is inside it, or whether one is could not be told\n\
             would remove 1 directories, 2 KiB\n"
        );
    }

    #[test]
    fn a_directory_under_the_roots_that_could_not_be_read_is_said_before_the_total() {
        use lanectl::domain::cleanup::{KeepReason, ScanDir};
        let report = CleanReport {
            mode: CleanMode::DryRun,
            workspaces: vec![workspace(
                "/w/a",
                Vec::new(),
                vec![
                    Kept::Workspace(KeepReason::NotTracked),
                    Kept::Workspace(KeepReason::ActivityUnknown),
                ],
            )],
            unreadable: vec![ScanDir::new("/w/secret").unwrap()],
            holdings: Vec::new(),
            work_copies: Vec::new(),
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };
        let text = stdout_text(&CliOutcome::Clean(report));
        assert_eq!(
            text,
            "/w/a\n  kept: no job of lanectl is known in it, and the time its output was written is not trusted to show a build (recipes.<recipe>.output_clock)\n\
             \x20 kept: when it was last used could not be told (a directory of it, or the time of its output, could not be read)\n\
             could not read /w/secret (cleanup.roots): it was not searched for work trees (a workspace a job was run in is still judged on its own)\n\
             nothing to remove\n"
        );
    }

    #[test]
    fn status_lists_a_workspace_held_for_a_cleaning_before_the_daemon_line() {
        let mut report = testkit::empty_status();
        report.cleanings.push(testkit::held_workspace());
        let text = stdout_text(&CliOutcome::Status(report));
        assert!(
            text.starts_with(
                "waiting: none\ncleaning\n  /work/a (with /work/a/inner)  held by lanectl-clean (pid 4242) since 1970-01-01T00:00:10Z, at most until 1970-01-01T00:30:10Z\ndaemon: never started\n"
            ),
            "{text}"
        );
        let quiet = stdout_text(&CliOutcome::Status(testkit::empty_status()));
        assert!(!quiet.contains("cleaning"), "{quiet}");
    }

    #[test]
    fn a_job_for_a_held_workspace_says_why_it_waits() {
        assert_eq!(
            wait_reason_text(&WaitReason::WorkspaceBeingCleaned),
            "its workspace is held while build output is removed"
        );
    }

    #[test]
    fn a_job_that_waits_for_memory_or_swap_says_which_it_is() {
        assert_eq!(
            wait_reason_text(&WaitReason::ResourcesShort),
            "every slot within the capacity is held, and memory or swap is short"
        );
        assert_eq!(
            wait_reason_text(&WaitReason::ResourcesUnknown),
            "every slot within the capacity is held, and memory and swap are not known to have room"
        );
        assert_eq!(
            wait_reason_text(&WaitReason::BurstSettling {
                until: Timestamp::from_micros(1_700_000_060_000_000)
            }),
            "every slot within the capacity is held, and memory and swap have room; \
             a slot above the capacity was given just now, so the next one waits until \
             2023-11-14T22:14:20Z"
        );
    }

    #[test]
    fn a_lane_shows_its_burst_only_when_one_is_written() {
        let (_, lease) = testkit::granted();
        let plain = stdout_text(&CliOutcome::Status(testkit::status_holding(lease.clone())));
        assert!(!plain.contains("burst"), "{plain}");

        let mut report = testkit::status_holding(lease);
        let lane = report.lanes.first_mut().unwrap();
        let class = lane.capacities.keys().next().unwrap().clone();
        let capacity = lane.capacities[&class].get();
        lane.bursts.insert(
            class.clone(),
            lanectl::domain::lane::Capacity::new(3).unwrap(),
        );
        let text = stdout_text(&CliOutcome::Status(report));
        assert!(
            text.contains(&format!("capacity: {class} {capacity}; burst: {class} 3\n")),
            "{text}"
        );
    }

    #[test]
    fn a_lease_the_next_command_reclaims_says_why_and_that() {
        let (_, lease) = testkit::granted();
        let mut report = testkit::status_holding(lease.clone());
        report.lanes.clear();
        report.expiring.push(ExpiringLease {
            lease,
            reason: LeaseExpiry::OwnerGone,
        });
        let text = stdout_text(&CliOutcome::Status(report));
        assert!(
            text.contains("its holder's process is gone; the next command reclaims it"),
            "{text}"
        );
    }

    #[test]
    fn config_lines_show_the_layer_only_when_it_is_known() {
        let line = |layer| ConfigLine {
            key: "timing.poll_interval".into(),
            value: ConfigValue::Span(Span::from_secs(2)),
            layer,
        };
        let without = stdout_text(&CliOutcome::ConfigShow(vec![line(None)]));
        assert_eq!(without, "timing.poll_interval = 2s\n");
        let with = stdout_text(&CliOutcome::ConfigShow(vec![line(Some(Layer::Env))]));
        assert_eq!(with, "timing.poll_interval = 2s  (env)\n");
    }

    #[test]
    fn clean_says_why_a_holding_was_kept_and_which_volumes_it_left() {
        use lanectl::domain::ids::HoldingName;
        let kept = HoldingRun {
            holding: HoldingName::new("gradle-cache").unwrap(),
            decision: ReclaimDecision::Keep(KeepWhy::UnderCap {
                size: Bytes::new(10 << 30),
                high: Bytes::new(15 << 30),
            }),
            swept: Vec::new(),
        };
        assert_eq!(
            holding_lines(&kept),
            ["holding gradle-cache: kept: it takes 10 GiB, not above 15 GiB"]
        );
        let busy = HoldingRun {
            holding: HoldingName::new("docker").unwrap(),
            decision: ReclaimDecision::Keep(KeepWhy::Busy(vec![
                ContainerVolume::new("a").unwrap(),
            ])),
            swept: Vec::new(),
        };
        assert_eq!(
            holding_lines(&busy),
            ["holding docker: kept: every volume it names is in use (a)"]
        );
    }

    #[test]
    fn clean_says_what_came_of_each_work_copy_and_counts_the_ones_removed_or_that_would_be() {
        use lanectl::app::{RemoveOutcome, RemovePlanView, WorkCopyRun};
        use lanectl::domain::holding::{HoldingRoot, StayWhy};
        use lanectl::domain::ids::HoldingName;
        let copy = |name: &str, plan, outcome| WorkCopyRun {
            holding: HoldingName::new(name).unwrap(),
            plan,
            outcome,
        };
        let candidate = |root: &str, size: u64| RemovePlanView::Candidate {
            root: HoldingRoot::new(root).unwrap(),
            size: Bytes::new(size),
        };
        let report = |mode, outcome: RemoveOutcome| CleanReport {
            mode,
            workspaces: Vec::new(),
            unreadable: Vec::new(),
            holdings: Vec::new(),
            work_copies: vec![
                copy("one", candidate("/work/copies/one", 3 << 30), Some(outcome)),
                copy("two", RemovePlanView::Keep(StayWhy::HolderActive), None),
                copy(
                    "three",
                    candidate("/work/copies/three", 1 << 30),
                    Some(RemoveOutcome::Refused(InUse::Waiting)),
                ),
            ],
            sweeps: Vec::new(),
            end: lanectl::app::CleanEnd::Finished,
        };

        let removed = stdout_text(&CliOutcome::Clean(report(
            CleanMode::On,
            RemoveOutcome::Removed { unplaced: 0 },
        )));
        assert_eq!(
            removed,
            "work copy one (/work/copies/one): removed, 3 GiB\n\
             work copy two: kept: its owner has not ended\n\
             work copy three (/work/copies/three): kept: not held: a job waits for it or for a workspace that overlaps it\n\
             removed 1 work copy, 3 GiB\n"
        );
        let would = stdout_text(&CliOutcome::Clean(report(
            CleanMode::DryRun,
            RemoveOutcome::WouldRemove,
        )));
        assert!(
            would.ends_with("would remove 1 work copy, 3 GiB\n"),
            "{would}"
        );
        assert!(!would.contains("nothing to remove"), "{would}");
        // Nothing removed and nothing that would be: the line that says so.
        let none = stdout_text(&CliOutcome::Clean(report(
            CleanMode::On,
            RemoveOutcome::Replanned(StayWhy::HolderActive),
        )));
        assert!(none.ends_with("nothing to remove\n"), "{none}");
    }

    #[test]
    fn status_lists_what_the_last_census_found() {
        use lanectl::domain::census::{DirPath, Unaccounted};
        use lanectl::domain::ids::HoldingName;
        let mut report = testkit::empty_status();
        report.health.census = Some(CensusView {
            at: testkit::at(100),
            unaccounted: vec![Unaccounted {
                dir: DirPath::new("/home/me/.cache").unwrap(),
                residual: Bytes::new(3 << 30),
            }],
            stale: Vec::new(),
            incomplete: vec![DirPath::new("/home/me/odd").unwrap()],
            withheld: Vec::new(),
            mismatch: Vec::new(),
            warned: vec![(HoldingName::new("claude").unwrap(), testkit::at(50))],
        });
        let text = stdout_text(&CliOutcome::Status(report));
        assert!(
            text.ends_with(
                "health: nothing watched\n\
                 census: as of 1970-01-01T00:01:40Z\n\
                 \x20 under no holding: /home/me/.cache: 3 GiB\n\
                 \x20 warned: claude since 1970-01-01T00:00:50Z\n\
                 \x20 could not tell: /home/me/odd\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn status_says_which_directories_the_census_did_not_look_at_and_why() {
        use lanectl::domain::census::{DirPath, Withheld};
        let withheld = |dir: &str, why| Withheld {
            dir: DirPath::new(dir).unwrap(),
            why,
        };
        let mut report = testkit::empty_status();
        report.health.census = Some(CensusView {
            at: testkit::at(100),
            unaccounted: Vec::new(),
            stale: Vec::new(),
            incomplete: vec![DirPath::new("/home/me/odd").unwrap()],
            withheld: vec![
                withheld("/home/me", WithheldWhy::ShortOfProtected),
                withheld("/home/me/Documents", WithheldWhy::Protected),
                withheld("/data", WithheldWhy::HomeUnknown),
            ],
            mismatch: Vec::new(),
            warned: Vec::new(),
        });
        let text = stdout_text(&CliOutcome::Status(report));
        assert!(
            text.ends_with(
                "census: as of 1970-01-01T00:01:40Z\n\
                 \x20 could not tell: /home/me/odd\n\
                 \x20 not all counted (a protected place is in it): /home/me\n\
                 \x20 not looked at (protected place): /home/me/Documents\n\
                 \x20 not looked at (the home directory is not known): /data\n"
            ),
            "{text}"
        );
    }
}
