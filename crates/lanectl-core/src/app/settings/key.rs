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
//!   lane / recipe ... ──format──> "lanes.<name>.capacity.<class>", "recipes.<name>.env.<VAR>"
//!   health_rule(gauge, level, field) ──> "health.disk.below", "health.disk.critical.below", "health.disks.data.path",
//!                                         "health.swap.recover_below", "health.memory.on_alert"
//! ```
//!
//! # Invariants
//!
//! - A key has no other spelling in the crate: the places that need one call
//!   [`TimingKey::key`], [`DefaultsKey::key`], [`GuardKey::key`],
//!   [`HealthKey::key`], [`CleanupKey::key`] or a builder of this module. The
//!   rules of the health check have structure and are set in the settings file
//!   only; the one scalar under `health` can also be set by the environment, and
//!   so can every scalar key under `cleanup` (`cleanup.keep`, `cleanup.roots`,
//!   `cleanup.targets` and `cleanup.sweeps` are lists, so they are set in the
//!   settings file only).
//! - [`TimingKey::ALL`] lists every field of [`Timing`] once, in field order.

use core::fmt::Display;

use super::timing::{PartialTiming, Timing};
use crate::domain::health::{Direction, DiskSlot, GaugeId, GaugeKind, Level};
use crate::domain::time::Span;

/// A key under `timing`: one length of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingKey {
    /// See [`Timing::heartbeat_interval`].
    HeartbeatInterval,
    /// See [`Timing::heartbeat_within`].
    HeartbeatWithin,
    /// See [`Timing::poll_interval`].
    PollInterval,
    /// See [`Timing::waiter_stale_after`].
    WaiterStaleAfter,
    /// See [`Timing::wait_timeout`].
    WaitTimeout,
    /// See [`Timing::signal_grace`].
    SignalGrace,
    /// See [`Timing::store_busy_timeout`].
    StoreBusyTimeout,
    /// See [`Timing::daemon_tick`].
    DaemonTick,
    /// See [`Timing::guard_tick`].
    GuardTick,
    /// See [`Timing::probe_timeout`].
    ProbeTimeout,
    /// See [`Timing::wait_notice_every`].
    WaitNoticeEvery,
}

impl TimingKey {
    /// Every timing key, in the order of the fields of [`Timing`].
    pub const ALL: [Self; 11] = [
        Self::HeartbeatInterval,
        Self::HeartbeatWithin,
        Self::PollInterval,
        Self::WaiterStaleAfter,
        Self::WaitTimeout,
        Self::SignalGrace,
        Self::StoreBusyTimeout,
        Self::DaemonTick,
        Self::GuardTick,
        Self::ProbeTimeout,
        Self::WaitNoticeEvery,
    ];

    /// The key as the user sees it, such as `timing.heartbeat_interval`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::HeartbeatInterval => "timing.heartbeat_interval",
            Self::HeartbeatWithin => "timing.heartbeat_within",
            Self::PollInterval => "timing.poll_interval",
            Self::WaiterStaleAfter => "timing.waiter_stale_after",
            Self::WaitTimeout => "timing.wait_timeout",
            Self::SignalGrace => "timing.signal_grace",
            Self::StoreBusyTimeout => "timing.store_busy_timeout",
            Self::DaemonTick => "timing.daemon_tick",
            Self::GuardTick => "timing.guard_tick",
            Self::ProbeTimeout => "timing.probe_timeout",
            Self::WaitNoticeEvery => "timing.wait_notice_every",
        }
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
            Self::StoreBusyTimeout => timing.store_busy_timeout,
            Self::DaemonTick => timing.daemon_tick,
            Self::GuardTick => timing.guard_tick,
            Self::ProbeTimeout => timing.probe_timeout,
            Self::WaitNoticeEvery => timing.wait_notice_every,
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
            Self::StoreBusyTimeout => &mut timing.store_busy_timeout,
            Self::DaemonTick => &mut timing.daemon_tick,
            Self::GuardTick => &mut timing.guard_tick,
            Self::ProbeTimeout => &mut timing.probe_timeout,
            Self::WaitNoticeEvery => &mut timing.wait_notice_every,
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
            Self::StoreBusyTimeout => timing.store_busy_timeout,
            Self::DaemonTick => timing.daemon_tick,
            Self::GuardTick => timing.guard_tick,
            Self::ProbeTimeout => timing.probe_timeout,
            Self::WaitNoticeEvery => timing.wait_notice_every,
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
            Self::StoreBusyTimeout => &mut timing.store_busy_timeout,
            Self::DaemonTick => &mut timing.daemon_tick,
            Self::GuardTick => &mut timing.guard_tick,
            Self::ProbeTimeout => &mut timing.probe_timeout,
            Self::WaitNoticeEvery => &mut timing.wait_notice_every,
        }
    }
}

/// A key under `guard`: how the guard behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardKey {
    /// The guard's mode.
    Mode,
    /// How long a build must be outside a lease before it is flagged.
    ConfirmAfter,
    /// How long a build that was asked to stop has to end before it is forced
    /// to.
    StopGrace,
    /// The programs whose descendants the guard leaves alone.
    ExemptAncestors,
    /// Whether the guard stops only a stray or the processes below it too.
    StopScope,
}

impl GuardKey {
    /// Every key under `guard`.
    pub const ALL: [Self; 5] = [
        Self::Mode,
        Self::ConfirmAfter,
        Self::StopGrace,
        Self::ExemptAncestors,
        Self::StopScope,
    ];

    /// The key as the user sees it, such as `guard.mode`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Mode => "guard.mode",
            Self::ConfirmAfter => "guard.confirm_after",
            Self::StopGrace => "guard.stop_grace",
            Self::ExemptAncestors => "guard.exempt_ancestors",
            Self::StopScope => "guard.stop_scope",
        }
    }

    /// Whether the environment can set the key: only the keys that hold one
    /// scalar can.
    pub const fn in_environment(self) -> bool {
        match self {
            Self::Mode | Self::ConfirmAfter | Self::StopGrace | Self::StopScope => true,
            Self::ExemptAncestors => false,
        }
    }
}

/// A key under `cleanup`: how build output is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupKey {
    /// The upper limit of what a cleaning may do.
    Mode,
    /// How long a workspace must have gone unused to be a candidate.
    IdleAfter,
    /// How long a hold on a workspace lasts at most.
    MaxHold,
    /// The places whose build output is never removed.
    Keep,
    /// The directories whose work trees a cleaning looks for.
    Roots,
    /// How long the work of one workspace may take after its hold is taken.
    WorkBudget,
    /// The tools that clean the work trees under a directory.
    Targets,
    /// How long a sweep may take after the workspaces are held for it.
    SweepBudget,
    /// The programs that clean what belongs to no workspace.
    Sweeps,
}

impl CleanupKey {
    /// Every key under `cleanup`.
    pub const ALL: [Self; 9] = [
        Self::Mode,
        Self::IdleAfter,
        Self::MaxHold,
        Self::Keep,
        Self::Roots,
        Self::WorkBudget,
        Self::Targets,
        Self::SweepBudget,
        Self::Sweeps,
    ];

    /// The key as the user sees it, such as `cleanup.mode`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Mode => "cleanup.mode",
            Self::IdleAfter => "cleanup.idle_after",
            Self::MaxHold => "cleanup.max_hold",
            Self::Keep => "cleanup.keep",
            Self::Roots => "cleanup.roots",
            Self::WorkBudget => "cleanup.work_budget",
            Self::Targets => "cleanup.targets",
            Self::SweepBudget => "cleanup.sweep_budget",
            Self::Sweeps => "cleanup.sweeps",
        }
    }

    /// Whether the environment can set the key: only the keys that hold one
    /// scalar can, and `cleanup.keep`, `cleanup.roots`, `cleanup.targets` and
    /// `cleanup.sweeps` are lists.
    pub const fn in_environment(self) -> bool {
        match self {
            Self::Mode | Self::IdleAfter | Self::MaxHold | Self::WorkBudget | Self::SweepBudget => {
                true
            }
            Self::Keep | Self::Roots | Self::Targets | Self::Sweeps => false,
        }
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

/// The key of one entry of `cleanup.targets`, by its position.
pub fn cleanup_target(index: usize) -> String {
    format!("{}[{index}]", CleanupKey::Targets.key())
}

/// The key of the tool of one entry of `cleanup.targets`.
pub fn cleanup_target_tool(index: usize) -> String {
    format!("{}.tool", cleanup_target(index))
}

/// A key directly under `health` that holds one scalar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthKey {
    /// How long a shortage that goes on is reported again.
    RepeatAfter,
}

impl HealthKey {
    /// Every key directly under `health`.
    pub const ALL: [Self; 1] = [Self::RepeatAfter];

    /// The key as the user sees it, such as `health.repeat_after`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::RepeatAfter => "health.repeat_after",
        }
    }
}

/// The key of the list of schedules.
pub const HEALTH_SCHEDULES: &str = "health.schedule";

/// A field of one entry of `health.schedule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleField {
    /// The schedule's name.
    Name,
    /// How often it runs.
    Every,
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

/// The key of one entry of the `run` list of one entry of `health.schedule`.
pub fn health_schedule_step(index: usize, step: usize) -> String {
    format!(
        "{}[{step}]",
        health_schedule_field(index, ScheduleField::Run)
    )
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
/// `health.disks.data`, `health.memory`, `health.swap`,
/// `health.processes.java`), and a table inside it named by the level
/// (`health.disk.critical`) for a level after the first. `None` is the first
/// level.
pub fn health_table(gauge: &GaugeId, level: Option<Level>) -> String {
    let table = match gauge {
        GaugeId::Disk(DiskSlot::Named(name)) => health_disk_written(name),
        GaugeId::Processes(name) => health_group_written(name),
        GaugeId::Disk(DiskSlot::Main) | GaugeId::Memory | GaugeId::Swap => {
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

/// The key of one entry of the `on_alert` list of one level of a watched
/// thing, by its position, such as `health.disk.on_alert[1]`.
pub fn health_reaction(gauge: &GaugeId, level: Option<Level>, index: usize) -> String {
    format!("{}[{index}]", health_rule(gauge, level, RuleField::OnAlert))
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

/// A key under `defaults`: what a job gets when nothing else says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultsKey {
    /// The class of a job that no recipe or argument names.
    Class,
    /// The priority of a job that is given none.
    Priority,
}

impl DefaultsKey {
    /// Every key under `defaults`.
    pub const ALL: [Self; 2] = [Self::Class, Self::Priority];

    /// The key as the user sees it, such as `defaults.class`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Class => "defaults.class",
            Self::Priority => "defaults.priority",
        }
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

/// The key of the tool of a recipe's `clean` table.
pub fn recipe_clean_tool(name: impl Display) -> String {
    format!("{}.tool", recipe_clean(name))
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
        ];
        for (gauge, level, field, key) in cases {
            assert_eq!(health_rule(gauge, level, field), key);
        }
    }

    #[test]
    fn the_key_of_a_reaction_is_the_key_of_the_list_and_its_position() {
        assert_eq!(
            health_reaction(&GaugeId::Disk(DiskSlot::Main), Some(Level::Critical), 2),
            "health.disk.critical.on_alert[2]"
        );
        assert_eq!(
            health_reaction(&data(), None, 0),
            "health.disks.data.on_alert[0]"
        );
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
