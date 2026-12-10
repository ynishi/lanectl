//! The names of the settings, spelt once.
//!
//! A key is the dotted name a user sees in the settings file, in `config show`
//! and in an error (`timing.poll_interval`, `lanes.local.kind`). Every layer
//! that reads, checks or reports a key takes its name from here, so a rename
//! is one edit and a name cannot differ between the file reader, the
//! environment reader and the error that points at it.
//!
//! ```text
//!   TimingKey / DefaultsKey / GuardKey / HealthKey / CleanupKey ──key()──> "timing.poll_interval", "defaults.class", "guard.mode", "cleanup.mode"
//!        │                                       │
//!        │                                       └─> the LANECTL_* variable (derived by the environment reader)
//!        └─ of / slot ──> the field of PartialTiming and Timing it names
//!   lane / recipe ... ──format──> "lanes.<name>.capacity.<class>", "lanes.<name>.burst.<class>",
//!                                 "recipes.<name>.env.<VAR>"
//!   health_rule(gauge, level, field) ──> "health.disk.below", "health.disk.critical.below", "health.disks.data.path",
//!                                         "health.swap.recover_below", "health.memory.on_alert",
//!                                         "health.pressure.hold", "health.pressure.critical.on_alert"
//!   holding_key(index, HoldingKeyPath) ──> "holdings[1].sweep", "holdings[1].reclaim_when.above.high"
//!   CensusKey ──key()──> "census.scan", "census.top", "census.min_size", "census.min_growth"
//!   DaemonKey ──key()──> "daemon.listen"
//! ```
//!
//! # Invariants
//!
//! - A key has no other spelling in the crate: the places that need one call
//!   [`TimingKey::key`], [`DefaultsKey::key`], [`GuardKey::key`],
//!   [`HealthKey::key`], [`CleanupKey::key`], [`CensusKey::key`],
//!   [`DaemonKey::key`] or a builder of this module.
//! - [`TimingKey::ALL`] lists every field of [`Timing`] once, in field order.
//! - [`holding_key`] is the one function that spells a key of a holding: the
//!   names below `holdings[i]` come from the declared sets of the domain
//!   ([`HoldingKeyPath`]), so a refusal of a holding names a key that no string
//!   of this crate spells by hand.

use core::fmt::Display;

use super::timing::{PartialTiming, Timing};
use crate::domain::health::{Direction, DiskSlot, GaugeId, GaugeKind, Level};
use crate::domain::holding::HoldingKeyPath;
use crate::domain::ids::RecipeName;
use crate::domain::names::named;
use crate::domain::time::Span;

named! {
    lists(pub)
    /// A key under `timing`: one length of time.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TimingKey {
        /// See [`Timing::heartbeat_interval`].
        HeartbeatInterval => "timing.heartbeat_interval",
        /// See [`Timing::heartbeat_within`].
        HeartbeatWithin => "timing.heartbeat_within",
        /// See [`Timing::poll_interval`].
        PollInterval => "timing.poll_interval",
        /// See [`Timing::waiter_stale_after`].
        WaiterStaleAfter => "timing.waiter_stale_after",
        /// See [`Timing::wait_timeout`].
        WaitTimeout => "timing.wait_timeout",
        /// See [`Timing::signal_grace`].
        SignalGrace => "timing.signal_grace",
        /// See [`Timing::daemon_tick`].
        DaemonTick => "timing.daemon_tick",
        /// See [`Timing::guard_tick`].
        GuardTick => "timing.guard_tick",
        /// See [`Timing::probe_timeout`].
        ProbeTimeout => "timing.probe_timeout",
        /// See [`Timing::wait_notice_every`].
        WaitNoticeEvery => "timing.wait_notice_every",
        /// See [`Timing::burst_settle`].
        BurstSettle => "timing.burst_settle",
    }
}

impl TimingKey {
    /// The key as the user sees it, such as `timing.heartbeat_interval`.
    pub const fn key(self) -> &'static str {
        self.name()
    }

    /// What a layer wrote for this key.
    pub const fn of(self, timing: &PartialTiming) -> Option<Span> {
        match self {
            Self::HeartbeatInterval => timing.heartbeat_interval,
            Self::HeartbeatWithin => timing.heartbeat_within,
            Self::PollInterval => timing.poll_interval,
            Self::WaiterStaleAfter => timing.waiter_stale_after,
            Self::WaitTimeout => timing.wait_timeout,
            Self::SignalGrace => timing.signal_grace,
            Self::DaemonTick => timing.daemon_tick,
            Self::GuardTick => timing.guard_tick,
            Self::ProbeTimeout => timing.probe_timeout,
            Self::WaitNoticeEvery => timing.wait_notice_every,
            Self::BurstSettle => timing.burst_settle,
        }
    }

    /// The field of a layer that this key writes.
    pub const fn slot(self, timing: &mut PartialTiming) -> &mut Option<Span> {
        match self {
            Self::HeartbeatInterval => &mut timing.heartbeat_interval,
            Self::HeartbeatWithin => &mut timing.heartbeat_within,
            Self::PollInterval => &mut timing.poll_interval,
            Self::WaiterStaleAfter => &mut timing.waiter_stale_after,
            Self::WaitTimeout => &mut timing.wait_timeout,
            Self::SignalGrace => &mut timing.signal_grace,
            Self::DaemonTick => &mut timing.daemon_tick,
            Self::GuardTick => &mut timing.guard_tick,
            Self::ProbeTimeout => &mut timing.probe_timeout,
            Self::WaitNoticeEvery => &mut timing.wait_notice_every,
            Self::BurstSettle => &mut timing.burst_settle,
        }
    }

    /// The value of this key in the settings.
    pub(super) const fn value(self, timing: &Timing) -> Span {
        match self {
            Self::HeartbeatInterval => timing.heartbeat_interval,
            Self::HeartbeatWithin => timing.heartbeat_within,
            Self::PollInterval => timing.poll_interval,
            Self::WaiterStaleAfter => timing.waiter_stale_after,
            Self::WaitTimeout => timing.wait_timeout,
            Self::SignalGrace => timing.signal_grace,
            Self::DaemonTick => timing.daemon_tick,
            Self::GuardTick => timing.guard_tick,
            Self::ProbeTimeout => timing.probe_timeout,
            Self::WaitNoticeEvery => timing.wait_notice_every,
            Self::BurstSettle => timing.burst_settle,
        }
    }

    /// The field of the settings that holds this key's value.
    pub(super) const fn value_mut(self, timing: &mut Timing) -> &mut Span {
        match self {
            Self::HeartbeatInterval => &mut timing.heartbeat_interval,
            Self::HeartbeatWithin => &mut timing.heartbeat_within,
            Self::PollInterval => &mut timing.poll_interval,
            Self::WaiterStaleAfter => &mut timing.waiter_stale_after,
            Self::WaitTimeout => &mut timing.wait_timeout,
            Self::SignalGrace => &mut timing.signal_grace,
            Self::DaemonTick => &mut timing.daemon_tick,
            Self::GuardTick => &mut timing.guard_tick,
            Self::ProbeTimeout => &mut timing.probe_timeout,
            Self::WaitNoticeEvery => &mut timing.wait_notice_every,
            Self::BurstSettle => &mut timing.burst_settle,
        }
    }
}

named! {
    lists(pub)
    /// A key under `guard`: how the guard behaves.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum GuardKey {
        /// The guard's mode.
        Mode => "guard.mode",
        /// How long a build must be outside a lease before it is flagged.
        ConfirmAfter => "guard.confirm_after",
        /// How long a build that was asked to stop has to end before it is
        /// forced to.
        StopGrace => "guard.stop_grace",
        /// The programs whose descendants the guard leaves alone.
        ExemptAncestors => "guard.exempt_ancestors",
        /// Whether the guard stops only a stray or the processes below it too.
        StopScope => "guard.stop_scope",
    }
}

impl GuardKey {
    /// The key as the user sees it, such as `guard.mode`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

named! {
    lists(pub)
    /// A key under `cleanup`: how build output is removed.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CleanupKey {
        /// The upper limit of what a cleaning may do.
        Mode => "cleanup.mode",
        /// How long a workspace must have gone unused to be a candidate.
        IdleAfter => "cleanup.idle_after",
        /// How long a hold on a workspace lasts at most.
        MaxHold => "cleanup.max_hold",
        /// The places whose build output is never removed.
        Keep => "cleanup.keep",
        /// The directories whose work trees a cleaning looks for.
        Roots => "cleanup.roots",
        /// How long the work of one workspace may take after its hold is taken.
        WorkBudget => "cleanup.work_budget",
        /// The tools that clean the work trees under a directory.
        Targets => "cleanup.targets",
        /// How long a sweep may take after the workspaces are held for it.
        SweepBudget => "cleanup.sweep_budget",
        /// The programs that clean what belongs to no workspace.
        Sweeps => "cleanup.sweeps",
    }
}

impl CleanupKey {
    /// The key as the user sees it, such as `cleanup.mode`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

/// A field of one entry of `cleanup.sweeps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepField {
    /// The sweep's name.
    Name,
    /// The program.
    Program,
    /// Its arguments.
    Args,
    /// The directory it frees space on.
    Frees,
    /// The recipes whose heavy processes stop it.
    BlockedBy,
    /// The entries lanectl removes itself.
    Remove,
    /// That lanectl empties the directory itself.
    Empty,
}

impl SweepField {
    /// The field's name in the settings file.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Program => "program",
            Self::Args => "args",
            Self::Frees => "frees",
            Self::BlockedBy => "blocked_by",
            Self::Remove => "remove",
            Self::Empty => "empty",
        }
    }
}

/// The key of one entry of `cleanup.sweeps`, by its position.
pub fn cleanup_sweep(index: usize) -> String {
    format!("{}[{index}]", CleanupKey::Sweeps.key())
}

/// The key of one field of one entry of `cleanup.sweeps`.
pub fn cleanup_sweep_field(index: usize, field: SweepField) -> String {
    format!("{}.{}", cleanup_sweep(index), field.name())
}

/// The key of one entry of the `remove` list of one entry of `cleanup.sweeps`,
/// by their positions (`cleanup.sweeps[0].remove[1]`).
pub fn cleanup_sweep_remove_entry(index: usize, entry: usize) -> String {
    format!(
        "{}[{entry}]",
        cleanup_sweep_field(index, SweepField::Remove)
    )
}

/// The key of one entry of `cleanup.targets`, by its position.
pub fn cleanup_target(index: usize) -> String {
    format!("{}[{index}]", CleanupKey::Targets.key())
}

/// A field of one entry of `cleanup.targets`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetField {
    /// The directory whose work trees the tool cleans.
    Under,
    /// The tool.
    Tool,
}

impl TargetField {
    /// The field's name in the settings file.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Under => "under",
            Self::Tool => "tool",
        }
    }
}

/// The key of one field of one entry of `cleanup.targets`.
pub(crate) fn cleanup_target_field(index: usize, field: TargetField) -> String {
    format!("{}.{}", cleanup_target(index), field.name())
}

/// A field of a tool of the cleanup, whether of a target or of a recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolField {
    /// The program.
    Program,
    /// Its arguments.
    Args,
    /// Where it works.
    Scope,
}

impl ToolField {
    /// The field's name in the settings file.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Program => "program",
            Self::Args => "args",
            Self::Scope => "scope",
        }
    }
}

/// Where a tool of the cleanup is written: in an entry of `cleanup.targets`
/// or in the `clean` table of a recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolAt<'a> {
    /// The tool of the entry of `cleanup.targets` at this position.
    Target(usize),
    /// The tool of this recipe's `clean` table.
    Recipe(&'a RecipeName),
}

impl ToolAt<'_> {
    /// The key of the tool.
    pub(crate) fn key(self) -> String {
        match self {
            Self::Target(index) => cleanup_target_field(index, TargetField::Tool),
            Self::Recipe(name) => format!("{}.tool", recipe_clean(name)),
        }
    }

    /// The key of one field of the tool.
    pub(crate) fn field(self, field: ToolField) -> String {
        format!("{}.{}", self.key(), field.name())
    }
}

named! {
    lists(pub)
    /// A key directly under `health` that holds one scalar.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HealthKey {
        /// How long a shortage that goes on is reported again.
        RepeatAfter => "health.repeat_after",
    }
}

impl HealthKey {
    /// The key as the user sees it, such as `health.repeat_after`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

/// The key of the list of schedules.
pub const HEALTH_SCHEDULES: &str = "health.schedule";

/// A field of one entry of `health.schedule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleField {
    /// The schedule's name.
    Name,
    /// How often it runs, as an interval.
    Every,
    /// The time of day it runs at, with its offset from UTC.
    At,
    /// When it may run.
    When,
    /// How long each of its reactions may run.
    Timeout,
    /// What it does.
    Run,
}

impl ScheduleField {
    /// The field's name in the settings file.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Every => "every",
            Self::At => "at",
            Self::When => "when",
            Self::Timeout => "timeout",
            Self::Run => "run",
        }
    }
}

/// The key of one entry of `health.schedule`, by its position.
pub fn health_schedule(index: usize) -> String {
    format!("{HEALTH_SCHEDULES}[{index}]")
}

/// The key of one field of one entry of `health.schedule`.
pub fn health_schedule_field(index: usize, field: ScheduleField) -> String {
    format!("{}.{}", health_schedule(index), field.name())
}

/// A field of one entry of the `run` list of a schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepField {
    /// What the step does.
    Do,
    /// The command it runs.
    Argv,
    /// The project whose worktrees it removes.
    Project,
}

impl StepField {
    /// The field's name in the settings file.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Do => "do",
            Self::Argv => "argv",
            Self::Project => "project",
        }
    }
}

/// One entry of the `run` list of one entry of `health.schedule`, by its
/// position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StepEntry {
    /// The position of the schedule.
    pub(crate) schedule: usize,
    /// The position of the step in its `run` list.
    pub(crate) step: usize,
}

impl StepEntry {
    /// The key of the step, such as `health.schedule[0].run[1]`.
    pub(crate) fn key(self) -> String {
        format!(
            "{}[{}]",
            health_schedule_field(self.schedule, ScheduleField::Run),
            self.step
        )
    }

    /// The key of one field of the step.
    pub(crate) fn field(self, field: StepField) -> String {
        format!("{}.{}", self.key(), field.name())
    }
}

/// The key of how far back an owner's use of a place makes it an addressee.
pub const NOTIFY_LOOKBACK: &str = "notify.lookback";

/// The key of how long the push loop sleeps between two rounds.
pub const NOTIFY_EVERY: &str = "notify.every";

/// The key of the list of push rules.
pub const NOTIFY_PUSH: &str = "notify.push";

/// A field of one entry of `notify.push`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushField {
    /// The rule's name.
    Name,
    /// The kinds of event it runs for.
    Kinds,
    /// The command it runs.
    Argv,
    /// How long the command may run.
    Timeout,
}

impl PushField {
    /// The field's name in the settings file.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Kinds => "kinds",
            Self::Argv => "argv",
            Self::Timeout => "timeout",
        }
    }
}

/// The key of one entry of `notify.push`, by its position.
pub fn notify_push(index: usize) -> String {
    format!("{NOTIFY_PUSH}[{index}]")
}

/// The key of one field of one entry of `notify.push`.
pub fn notify_push_field(index: usize, field: PushField) -> String {
    format!("{}.{}", notify_push(index), field.name())
}

/// The key of the list of holdings (`[[holdings]]`).
pub const HOLDINGS: &str = "holdings";

/// The key of one value of the entry at `index` of `holdings`: `holdings[<index>].`
/// followed by the names of `path`, joined with `.`. This is the one function
/// that spells a key of a holding; the names come from the declared sets of
/// the domain ([`HoldingKeyPath`]), so no field name is written here.
pub fn holding_key(index: usize, path: HoldingKeyPath) -> String {
    let names: Vec<&str> = path.names().collect();
    format!("{HOLDINGS}[{index}].{}", names.join("."))
}

named! {
    lists(pub)
    /// A key under `census`: how the census walks the disk.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CensusKey {
        /// The directories the census walks from.
        Scan => "census.scan",
        /// How many of the largest directories are listed.
        Top => "census.top",
        /// What remains of a directory below this size is not reported.
        MinSize => "census.min_size",
        /// A reported directory is reported again when it grew this much.
        MinGrowth => "census.min_growth",
    }
}

impl CensusKey {
    /// The key as the user sees it, such as `census.scan`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

named! {
    lists(pub)
    /// A key under `daemon`: how the daemon is reached.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DaemonKey {
        /// The address the daemon's local server listens on.
        Listen => "daemon.listen",
    }
}

impl DaemonKey {
    /// The key as the user sees it, such as `daemon.listen`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

/// A field of the rule of one resource, under `health.<disk|memory|swap>` or
/// `health.processes.<name>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleField {
    /// The path whose volume is watched (the disk only).
    Path,
    /// The patterns that name the processes of a group (a group only).
    Match,
    /// A process counts only when it has run longer than this (a group only).
    OlderThan,
    /// A process counts only when it holds more than this (a group only).
    LargerThan,
    /// The limit a reading must pass to be short.
    Enter,
    /// The limit a reading must pass to be recovered.
    Leave,
    /// How long a shortage must last before it is reported.
    Hold,
    /// What an alert does.
    OnAlert,
}

impl RuleField {
    /// The field's name for `kind`. The limits are named for the way their
    /// resource is short: `below` and `recover_above` for what runs out (disk,
    /// memory), `above` and `recover_below` for what fills (swap, a group of
    /// processes).
    pub const fn name(self, kind: GaugeKind) -> &'static str {
        match (self, kind.direction()) {
            (Self::Path, _) => "path",
            (Self::Match, _) => "match",
            (Self::OlderThan, _) => "older_than",
            (Self::LargerThan, _) => "larger_than",
            (Self::Hold, _) => "hold",
            (Self::OnAlert, _) => "on_alert",
            (Self::Enter, Direction::Below) => "below",
            (Self::Enter, Direction::Above) => "above",
            (Self::Leave, Direction::Below) => "recover_above",
            (Self::Leave, Direction::Above) => "recover_below",
        }
    }
}

/// The key of the table of one level of the rule of a watched thing: the
/// table of `gauge` itself for the first level (`health.disk`,
/// `health.disks.data`, `health.memory`, `health.swap`, `health.pressure`,
/// `health.processes.java`), and a table inside it named by the level
/// (`health.disk.critical`) for a level after the first. `None` is the first
/// level.
pub fn health_table(gauge: &GaugeId, level: Option<Level>) -> String {
    let table = match gauge {
        GaugeId::Disk(DiskSlot::Named(name)) => health_disk_written(name),
        GaugeId::Processes(name) => health_group_written(name),
        GaugeId::Disk(DiskSlot::Main) | GaugeId::Memory | GaugeId::Swap | GaugeId::Pressure => {
            format!("health.{}", gauge.kind().name())
        }
    };
    match level {
        Some(level) if !level.is_first() => format!("{table}.{}", level.name()),
        Some(_) | None => table,
    }
}

/// The key of the table that holds the disks that were added, `health.disks`.
pub const HEALTH_DISKS: &str = "health.disks";

/// The key of the table of an added disk by the name as it was written, such
/// as `health.disks.data`; also for a name that no disk can have.
pub fn health_disk_written(raw: impl Display) -> String {
    format!("{HEALTH_DISKS}.{raw}")
}

/// The key of the table of a group of processes by the name as it was written,
/// such as `health.processes.java`; also for a name that no group can have.
pub fn health_group_written(raw: impl Display) -> String {
    format!("health.{}.{raw}", GaugeKind::ProcessMemory.name())
}

/// The key of one environment variable of the commands of an alert.
pub fn health_env(variable: impl Display) -> String {
    format!("health.env.{variable}")
}

/// A field of one entry of an `on_alert` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReactionField {
    /// What the entry does.
    Do,
    /// The command it runs.
    Argv,
    /// When it may run.
    When,
    /// How long must pass before it runs again.
    MinInterval,
    /// How long it may run.
    Timeout,
}

impl ReactionField {
    /// The field's name in the settings file.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Do => "do",
            Self::Argv => "argv",
            Self::When => "when",
            Self::MinInterval => "min_interval",
            Self::Timeout => "timeout",
        }
    }
}

/// The `on_alert` list of one level of a watched thing. The level is always
/// given: the first level is `Level::Warning`, not an absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReactionList<'a> {
    /// The watched thing.
    pub(crate) gauge: &'a GaugeId,
    /// The level whose alert the list is.
    pub(crate) level: Level,
}

impl<'a> ReactionList<'a> {
    /// The key of the list, such as `health.disk.critical.on_alert`.
    pub(crate) fn key(self) -> String {
        health_rule(self.gauge, Some(self.level), RuleField::OnAlert)
    }

    /// The entry of the list at `index`.
    pub(crate) const fn entry(self, index: usize) -> ReactionEntry<'a> {
        ReactionEntry { list: self, index }
    }
}

/// One entry of an `on_alert` list, by its position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReactionEntry<'a> {
    /// The list the entry is in.
    pub(crate) list: ReactionList<'a>,
    /// The position of the entry.
    pub(crate) index: usize,
}

impl ReactionEntry<'_> {
    /// The key of the entry, such as `health.disk.on_alert[1]`.
    pub(crate) fn key(self) -> String {
        format!("{}[{}]", self.list.key(), self.index)
    }

    /// The key of one field of the entry.
    pub(crate) fn field(self, field: ReactionField) -> String {
        format!("{}.{}", self.key(), field.name())
    }
}

/// The key of one field of one level of the rule of a watched thing, such as
/// `health.swap.above` or `health.disks.data.critical.below`. The one function
/// that makes a key of a rule; `level` is as in [`health_table`].
pub fn health_rule(gauge: &GaugeId, level: Option<Level>, field: RuleField) -> String {
    format!(
        "{}.{}",
        health_table(gauge, level),
        field.name(gauge.kind())
    )
}

/// The key of the program of `worktrees.git`.
pub const WORKTREES_GIT: &str = "worktrees.git";

/// The key of the table that holds the projects, `worktrees.projects`.
pub const WORKTREES_PROJECTS: &str = "worktrees.projects";

/// The key of the table of a project by the name as it was written, such as
/// `worktrees.projects.webapp`; also for a name that no project can have.
pub fn worktrees_project(raw: impl Display) -> String {
    format!("{WORKTREES_PROJECTS}.{raw}")
}

/// A field of `[worktrees.projects.<name>]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectField {
    /// The repository.
    Repo,
    /// How far a run goes.
    Mode,
    /// How long a worktree is left alone after it was made.
    Grace,
    /// Whether every commit must be on a remote.
    Pushed,
    /// Whether HEAD must be in the main branch.
    Merged,
    /// How long a worktree must have gone untouched.
    Idle,
    /// The branch `merged` compares with.
    MainBranch,
}

impl ProjectField {
    /// The field's name in the file.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Repo => "repo",
            Self::Mode => "mode",
            Self::Grace => "grace",
            Self::Pushed => "pushed",
            Self::Merged => "merged",
            Self::Idle => "idle",
            Self::MainBranch => "main_branch",
        }
    }
}

/// The key of one field of a project, such as `worktrees.projects.webapp.repo`.
pub fn worktrees_project_field(raw: impl Display, field: ProjectField) -> String {
    format!("{}.{}", worktrees_project(raw), field.name())
}

named! {
    lists(pub)
    /// A key under `defaults`: what a job gets when nothing else says.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DefaultsKey {
        /// The class of a job that no recipe or argument names.
        Class => "defaults.class",
        /// The priority of a job that is given none.
        Priority => "defaults.priority",
    }
}

impl DefaultsKey {
    /// The key as the user sees it, such as `defaults.class`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

/// The key of a lane's table.
pub fn lane(name: impl Display) -> String {
    format!("lanes.{name}")
}

/// The key of a lane's kind.
pub fn lane_kind(name: impl Display) -> String {
    format!("{}.kind", lane(name))
}

/// The key of a lane's capacity for one class.
pub fn lane_capacity(name: impl Display, class: impl Display) -> String {
    format!("{}.capacity.{class}", lane(name))
}

/// The key of a lane's burst for one class: how many slots it may hold at
/// most while the memory pressure is normal, a sibling of its capacity.
pub fn lane_burst(name: impl Display, class: impl Display) -> String {
    format!("{}.burst.{class}", lane(name))
}

/// The key of a recipe's table.
pub fn recipe(name: impl Display) -> String {
    format!("recipes.{name}")
}

/// The key of a recipe's marker file patterns.
pub fn recipe_detect(name: impl Display) -> String {
    format!("{}.detect", recipe(name))
}

/// The key of a recipe's class.
pub fn recipe_class(name: impl Display) -> String {
    format!("{}.class", recipe(name))
}

/// The key of a recipe's heavy process patterns.
pub fn recipe_heavy(name: impl Display) -> String {
    format!("{}.heavy", recipe(name))
}

/// The key of a recipe's light process patterns.
pub fn recipe_light(name: impl Display) -> String {
    format!("{}.light", recipe(name))
}

/// The key of the options of a recipe's commands that take a value.
pub fn recipe_value_flags(name: impl Display) -> String {
    format!("{}.value_flags", recipe(name))
}

/// The key of a recipe's daemon process patterns.
pub fn recipe_daemons(name: impl Display) -> String {
    format!("{}.daemons", recipe(name))
}

/// The key of a recipe's output directories.
pub fn recipe_artifacts(name: impl Display) -> String {
    format!("{}.artifacts", recipe(name))
}

/// The key of a recipe's `clean` table, which holds its directory rules
/// (`dirs`, also written `artifacts`) or its tool.
pub fn recipe_clean(name: impl Display) -> String {
    format!("{}.clean", recipe(name))
}

/// The key of the directory rules of a recipe's `clean` table, which is the
/// same setting as [`recipe_artifacts`].
pub fn recipe_clean_dirs(name: impl Display) -> String {
    format!("{}.dirs", recipe_clean(name))
}

/// The key of whether the time a recipe's output directories were last
/// written is trusted to show a build.
pub fn recipe_output_clock(name: impl Display) -> String {
    format!("{}.output_clock", recipe(name))
}

/// The key of one environment variable of a recipe.
pub fn recipe_env(name: impl Display, variable: impl Display) -> String {
    format!("{}.env.{variable}", recipe(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::{DiskName, GroupName};
    use crate::domain::holding::{HoldingPart, ReclaimWhenPart, SizeCapPart};

    #[test]
    fn every_key_path_of_a_holding_is_spelled_by_its_names_under_the_entry() {
        let cases = [
            (
                HoldingKeyPath::Field(HoldingPart::Sweep),
                "holdings[2].sweep",
            ),
            (
                HoldingKeyPath::Field(HoldingPart::When),
                "holdings[2].reclaim_when",
            ),
            (
                HoldingKeyPath::WarnAbove(SizeCapPart::High),
                "holdings[2].warn_above.high",
            ),
            (
                HoldingKeyPath::WarnAbove(SizeCapPart::Low),
                "holdings[2].warn_above.low",
            ),
            (
                HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::IdleFor),
                "holdings[2].reclaim_when.idle_for",
            ),
            (
                HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::Above),
                "holdings[2].reclaim_when.above",
            ),
            (
                HoldingKeyPath::ReclaimAbove(SizeCapPart::High),
                "holdings[2].reclaim_when.above.high",
            ),
            (
                HoldingKeyPath::ReclaimAbove(SizeCapPart::Low),
                "holdings[2].reclaim_when.above.low",
            ),
        ];
        for (path, expected) in cases {
            assert_eq!(holding_key(2, path), expected, "{path:?}");
        }
    }

    #[test]
    fn the_keys_of_the_census_are_spelled_once() {
        let keys: Vec<&str> = CensusKey::ALL.iter().map(|key| key.key()).collect();
        assert_eq!(
            keys,
            [
                "census.scan",
                "census.top",
                "census.min_size",
                "census.min_growth"
            ]
        );
    }

    fn data() -> GaugeId {
        GaugeId::Disk(DiskSlot::Named(DiskName::new("data").unwrap()))
    }

    fn java() -> GaugeId {
        GaugeId::Processes(GroupName::new("java").unwrap())
    }

    #[test]
    fn a_key_of_a_rule_is_made_of_the_thing_the_level_and_the_field() {
        let main = GaugeId::Disk(DiskSlot::Main);
        let cases = [
            (&main, None, RuleField::Enter, "health.disk.below"),
            (&main, None, RuleField::Path, "health.disk.path"),
            (
                &main,
                Some(Level::Warning),
                RuleField::Leave,
                "health.disk.recover_above",
            ),
            (
                &main,
                Some(Level::Critical),
                RuleField::Enter,
                "health.disk.critical.below",
            ),
            (&data(), None, RuleField::Path, "health.disks.data.path"),
            (
                &data(),
                Some(Level::Critical),
                RuleField::OnAlert,
                "health.disks.data.critical.on_alert",
            ),
            (
                &GaugeId::Memory,
                Some(Level::Critical),
                RuleField::Hold,
                "health.memory.critical.hold",
            ),
            (&GaugeId::Swap, None, RuleField::Enter, "health.swap.above"),
            (
                &java(),
                None,
                RuleField::Match,
                "health.processes.java.match",
            ),
            (
                &java(),
                None,
                RuleField::OlderThan,
                "health.processes.java.older_than",
            ),
            (
                &java(),
                None,
                RuleField::LargerThan,
                "health.processes.java.larger_than",
            ),
            (
                &java(),
                None,
                RuleField::Enter,
                "health.processes.java.above",
            ),
            (
                &java(),
                None,
                RuleField::Leave,
                "health.processes.java.recover_below",
            ),
            (
                &java(),
                Some(Level::Critical),
                RuleField::Enter,
                "health.processes.java.critical.above",
            ),
            (
                &java(),
                Some(Level::Critical),
                RuleField::OnAlert,
                "health.processes.java.critical.on_alert",
            ),
            (
                &GaugeId::Swap,
                Some(Level::Critical),
                RuleField::Leave,
                "health.swap.critical.recover_below",
            ),
            (
                &GaugeId::Pressure,
                None,
                RuleField::Hold,
                "health.pressure.hold",
            ),
            (
                &GaugeId::Pressure,
                Some(Level::Warning),
                RuleField::OnAlert,
                "health.pressure.on_alert",
            ),
            (
                &GaugeId::Pressure,
                Some(Level::Critical),
                RuleField::OnAlert,
                "health.pressure.critical.on_alert",
            ),
        ];
        for (gauge, level, field, key) in cases {
            assert_eq!(health_rule(gauge, level, field), key);
        }
    }

    #[test]
    fn the_key_of_a_reaction_is_the_key_of_the_list_and_its_position() {
        let main = GaugeId::Disk(DiskSlot::Main);
        let critical = ReactionList {
            gauge: &main,
            level: Level::Critical,
        };
        assert_eq!(critical.key(), "health.disk.critical.on_alert");
        assert_eq!(critical.entry(2).key(), "health.disk.critical.on_alert[2]");
        let data = data();
        let first = ReactionList {
            gauge: &data,
            level: Level::Warning,
        };
        assert_eq!(first.entry(0).key(), "health.disks.data.on_alert[0]");
    }

    #[test]
    fn a_field_of_an_entry_is_named_by_the_field_of_its_own_kind_of_entry() {
        let main = GaugeId::Disk(DiskSlot::Main);
        let entry = ReactionList {
            gauge: &main,
            level: Level::Warning,
        }
        .entry(1);
        let reaction = [
            (ReactionField::Do, "health.disk.on_alert[1].do"),
            (ReactionField::Argv, "health.disk.on_alert[1].argv"),
            (ReactionField::When, "health.disk.on_alert[1].when"),
            (
                ReactionField::MinInterval,
                "health.disk.on_alert[1].min_interval",
            ),
            (ReactionField::Timeout, "health.disk.on_alert[1].timeout"),
        ];
        for (field, key) in reaction {
            assert_eq!(entry.field(field), key);
        }
        let step = StepEntry {
            schedule: 2,
            step: 0,
        };
        assert_eq!(step.key(), "health.schedule[2].run[0]");
        let steps = [
            (StepField::Do, "health.schedule[2].run[0].do"),
            (StepField::Argv, "health.schedule[2].run[0].argv"),
            (StepField::Project, "health.schedule[2].run[0].project"),
        ];
        for (field, key) in steps {
            assert_eq!(step.field(field), key);
        }
    }

    #[test]
    fn a_tool_is_named_by_where_it_is_written() {
        let target = ToolAt::Target(1);
        assert_eq!(target.key(), "cleanup.targets[1].tool");
        assert_eq!(
            target.field(ToolField::Program),
            "cleanup.targets[1].tool.program"
        );
        assert_eq!(
            cleanup_target_field(1, TargetField::Under),
            "cleanup.targets[1].under"
        );
        let name = RecipeName::new("gradle").unwrap();
        let recipe = ToolAt::Recipe(&name);
        assert_eq!(recipe.key(), "recipes.gradle.clean.tool");
        assert_eq!(
            recipe.field(ToolField::Scope),
            "recipes.gradle.clean.tool.scope"
        );
        assert_eq!(
            recipe.field(ToolField::Args),
            "recipes.gradle.clean.tool.args"
        );
    }

    #[test]
    fn the_names_of_a_family_are_its_keys() {
        assert_eq!(TimingKey::ALL.len(), 11);
        assert_eq!(TimingKey::PollInterval.key(), "timing.poll_interval");
        assert_eq!(TimingKey::BurstSettle.key(), "timing.burst_settle");
        assert_eq!(lane_burst("local", "build"), "lanes.local.burst.build");
        assert_eq!(
            lane_capacity("local", "build"),
            "lanes.local.capacity.build"
        );
        assert_eq!(GuardKey::StopScope.name(), "guard.stop_scope");
        assert_eq!(
            CleanupKey::from_name("cleanup.keep"),
            Some(CleanupKey::Keep)
        );
        assert_eq!(HealthKey::from_name("repeat_after"), None);
        assert_eq!(DaemonKey::ALL, [DaemonKey::Listen]);
        assert_eq!(DaemonKey::Listen.key(), "daemon.listen");
        for key in DefaultsKey::ALL {
            assert_eq!(key.key(), key.name());
        }
    }

    #[test]
    fn the_key_of_a_table_and_the_words_of_the_names_agree_with_the_domain() {
        assert_eq!(health_table(&data(), None), "health.disks.data");
        assert_eq!(
            health_table(&data(), Some(Level::Warning)),
            "health.disks.data"
        );
        assert_eq!(
            health_table(&GaugeId::Memory, Some(Level::Critical)),
            format!("health.memory.{}", Level::Critical.name())
        );
        assert_eq!(health_table(&java(), None), "health.processes.java");
        assert_eq!(
            health_table(&java(), Some(Level::Critical)),
            "health.processes.java.critical"
        );
        assert_eq!(health_disk_written("a:b"), "health.disks.a:b");
        assert!(health_table(&data(), None).starts_with(HEALTH_DISKS));
    }
}
