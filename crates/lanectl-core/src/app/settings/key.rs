//! The names of the settings, spelt once.
//!
//! A key is the dotted name a user sees in the settings file, in `config show`
//! and in an error (`timing.poll_interval`, `lanes.local.kind`). Every layer
//! that reads, checks or reports a key takes its name from here, so a rename
//! is one edit and a name cannot differ between the file reader, the
//! environment reader and the error that points at it.
//!
//! ```text
//!   TimingKey / DefaultsKey / GuardKey / HealthKey / CleanupKey ──key()──> "timing.poll_interval", "defaults.class", "guard.mode", "cleanup.max_hold"
//!        │                                       │
//!        │                                       └─> the LANECTL_* variable (derived by the environment reader)
//!        └─ of / slot ──> the field of PartialTiming and Timing it names
//!   lane / recipe ... ──format──> "lanes.<name>.capacity.<class>", "lanes.<name>.burst.<class>",
//!                                 "recipes.<name>.env.<VAR>"
//!   health_rule(gauge, level, field) ──> "health.disk.below", "health.disk.critical.below", "health.disks.data.path",
//!                                         "health.swap.recover_below", "health.memory.on_alert",
//!                                         "health.pressure.hold", "health.pressure.critical.on_alert"
//!   DaemonKey ──key()──> "daemon.listen"
//!   SpaceKey ──key()──> "space.root", "space.allow", "space.deny", "space.recover_above",
//!                       "space.resources", "space.ages", "space.claims"
//!   space_entry_key(list, index, field) ──> "space.allow[0]", "space.resources[1].copies"
//!   space_ages_key(kind, field) ──> "space.ages.cargo_target.idle_after"
//!   space_claim_key(class, index) ──> "space.claims.rust[0]"
//!   RemovedKey ──key() / instead()──> "cleanup.sweeps", and the `[space]` key that replaced it;
//!                                     "census", and that nothing did
//!   RemovedRecipeKey ──key(recipe) / instead()──> "recipes.cargo.artifacts", and the same
//!   RemovedDo ──name() / instead()──> the `do` "census", and that nothing replaced it
//! ```
//!
//! # Invariants
//!
//! - A key has no other spelling in the crate: the places that need one call
//!   [`TimingKey::key`], [`DefaultsKey::key`], [`GuardKey::key`],
//!   [`HealthKey::key`], [`CleanupKey::key`], [`DaemonKey::key`],
//!   [`SpaceKey::key`] or a builder of this module.
//! - [`TimingKey::ALL`] lists every field of [`Timing`] once, in field order.
//! - A key that was removed is spelt once too, in [`RemovedKey`] or
//!   [`RemovedRecipeKey`], with the words that name what replaced it: a
//!   settings file that writes one is refused with them, never read as
//!   nothing. A `do` that was removed is spelt in [`RemovedDo`], and an entry
//!   that writes it is refused the same way.

use core::fmt::Display;

use super::timing::{PartialTiming, Timing};
use crate::domain::health::{Direction, DiskSlot, GaugeId, GaugeKind, Level};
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
    /// A key under `cleanup`: the keeps, and how long the hold of a removal
    /// lasts.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CleanupKey {
        /// How long a hold for a removal lasts at most.
        MaxHold => "cleanup.max_hold",
        /// The places a reclaim takes last.
        Keep => "cleanup.keep",
    }
}

impl CleanupKey {
    /// The key as the user sees it, such as `cleanup.max_hold`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

named! {
    lists(pub)
    /// A key lanectl no longer reads: the cleaning of workspaces, the sweeps
    /// and the holdings, which `[space]` replaced, and the census, which
    /// nothing replaced. A settings file (or a `LANECTL_*` variable) that
    /// writes one is refused with the words of [`instead`](Self::instead),
    /// never read as nothing.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RemovedKey {
        /// The upper limit of what a cleaning did.
        CleanupMode => "cleanup.mode",
        /// How long a workspace had to go unused.
        CleanupIdleAfter => "cleanup.idle_after",
        /// The directories a cleaning looked for work trees under.
        CleanupRoots => "cleanup.roots",
        /// How long the work of one workspace could take.
        CleanupWorkBudget => "cleanup.work_budget",
        /// The tools that cleaned the work trees under a directory.
        CleanupTargets => "cleanup.targets",
        /// How long a sweep could take.
        CleanupSweepBudget => "cleanup.sweep_budget",
        /// The programs that cleaned what belonged to no workspace.
        CleanupSweeps => "cleanup.sweeps",
        /// What held disk space (`[[holdings]]`), work copies among them.
        Holdings => "holdings",
        /// The walk of the disk that listed its largest directories
        /// (`[census]`).
        Census => "census",
    }
}

/// What the census was removed for, and what shows where the space went
/// instead: the words a file that still writes `[census]` or
/// `do = "census"` is refused with.
pub const CENSUS_REMOVED: &str = "the census of the largest directories is gone and nothing \
    replaced it; what may be reclaimed is written in `[space]`, and `lanectl disk` shows when \
    the free space of a watched disk fell";

impl RemovedKey {
    /// The key as the user wrote it, such as `cleanup.sweeps`.
    pub const fn key(self) -> &'static str {
        self.name()
    }

    /// What to write instead: the `[space]` key that replaced it, or why
    /// nothing did.
    pub fn instead(self) -> String {
        let (allow, resources, ages) = (
            SpaceKey::Allow.key(),
            SpaceKey::Resources.key(),
            SpaceKey::Ages.key(),
        );
        match self {
            Self::CleanupMode => {
                "write what may be reclaimed in `[space]` (no `[space]` means nothing is reclaimed)"
                    .to_owned()
            }
            Self::CleanupIdleAfter => {
                format!("how long a place goes untouched before it is idle is `{ages}`")
            }
            Self::CleanupRoots => format!(
                "write the places a reclaim may take in `{allow}` (below `{}`)",
                SpaceKey::Root.key()
            ),
            Self::CleanupWorkBudget | Self::CleanupSweepBudget => {
                "the time a reclaim may take is the time limit of the reaction that runs it"
                    .to_owned()
            }
            Self::CleanupTargets | Self::CleanupSweeps => {
                format!("write what may be reclaimed in `[space]` (`{allow}`, `{resources}`)")
            }
            Self::Holdings => format!(
                "write what holds space in `{resources}`, and what may be reclaimed in `{allow}`"
            ),
            Self::Census => CENSUS_REMOVED.to_owned(),
        }
    }
}

named! {
    /// A `do` of a reaction that lanectl no longer has. An entry of an
    /// `on_alert` list or of a schedule's `run` that writes one is refused
    /// with the words of [`instead`](Self::instead), not as a `do` it never
    /// knew.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RemovedDo {
        /// The census of the disk.
        Census => "census",
    }
}

impl RemovedDo {
    /// What to do instead, or why nothing replaced it.
    pub const fn instead(self) -> &'static str {
        match self {
            Self::Census => CENSUS_REMOVED,
        }
    }
}

named! {
    lists(pub)
    /// A key of a recipe lanectl no longer reads (`recipes.<name>.<key>`): a
    /// recipe no longer says what a cleaning removes. A settings file that
    /// writes one is refused with the words of [`instead`](Self::instead).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RemovedRecipeKey {
        /// The directories the recipe's build wrote output to.
        Artifacts => "artifacts",
        /// The `clean` table: the directory rules (`dirs`) or the tool.
        Clean => "clean",
        /// Whether the time of the output showed a build.
        OutputClock => "output_clock",
    }
}

impl RemovedRecipeKey {
    /// The key of this field of the recipe `name`, such as
    /// `recipes.cargo.artifacts`.
    pub fn key(self, name: impl Display) -> String {
        format!("{}.{}", recipe(name), self.name())
    }

    /// What to write instead: the `[space]` keys that replaced it.
    pub fn instead(self) -> String {
        match self {
            Self::Artifacts | Self::Clean => format!(
                "a recipe no longer says what is removed: write the build output in `[space]` (`{}`, `{}`)",
                SpaceKey::Resources.key(),
                SpaceKey::Allow.key()
            ),
            Self::OutputClock => format!(
                "the time a place was last touched is read from the disk: write how long a kind goes untouched in `{}`",
                SpaceKey::Ages.key()
            ),
        }
    }
}

named! {
    lists(pub)
    /// A key directly under `health` that holds one scalar.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HealthKey {
        /// How long a shortage that goes on is reported again. It holds back
        /// no reaction.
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
    /// When it could run (`always` or `quiet`): removed, and named only to
    /// refuse a file that still writes it.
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

named! {
    lists(pub)
    /// A key under `space`: what a reclaim of space may take, and how much it
    /// wants.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SpaceKey {
        /// The directory whose children a reclaim looks at.
        Root => "space.root",
        /// The rules that allow places to be taken.
        Allow => "space.allow",
        /// The rules that close places.
        Deny => "space.deny",
        /// The free space a reclaim brings the disk above.
        RecoverAbove => "space.recover_above",
        /// The build caches with their copies.
        Resources => "space.resources",
        /// How long each kind goes untouched before it is idle, and stale.
        Ages => "space.ages",
        /// The resources a live lease of each class claims.
        Claims => "space.claims",
    }
}

impl SpaceKey {
    /// The key as the user sees it, such as `space.root`.
    pub const fn key(self) -> &'static str {
        self.name()
    }
}

/// The key of one entry of a list under `space` (`space.allow[0]`), or of one
/// field of it (`space.resources[1].copies`) when `field` is given.
pub fn space_entry_key(list: SpaceKey, index: usize, field: Option<&str>) -> String {
    match field {
        Some(field) => format!("{}[{index}].{field}", list.key()),
        None => format!("{}[{index}]", list.key()),
    }
}

/// The key of a field of the ages of one kind: `space.ages.cargo_target.idle_after`.
pub fn space_ages_key(kind: &str, field: &str) -> String {
    format!("{}.{kind}.{field}", SpaceKey::Ages.key())
}

/// The key of the list of resources one class claims (`space.claims.rust`), or
/// of one name in it (`space.claims.rust[0]`) when `index` is given.
pub fn space_claim_key(class: impl Display, index: Option<usize>) -> String {
    match index {
        Some(index) => format!("{}.{class}[{index}]", SpaceKey::Claims.key()),
        None => format!("{}.{class}", SpaceKey::Claims.key()),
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
    /// When it could run (`always` or `quiet`): removed, and named only to
    /// refuse a file that still writes it.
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

/// The key of one environment variable of a recipe.
pub fn recipe_env(name: impl Display, variable: impl Display) -> String {
    format!("{}.env.{variable}", recipe(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::{DiskName, GroupName};

    #[test]
    fn every_removed_key_names_a_key_of_space_or_says_why_none_replaced_it() {
        for removed in RemovedKey::ALL {
            let instead = removed.instead();
            assert!(
                instead.contains("space") || instead.contains("time limit of the reaction"),
                "{}: {instead}",
                removed.key()
            );
        }
        for removed in RemovedRecipeKey::ALL {
            assert!(removed.instead().contains("space."), "{}", removed.name());
        }
        assert_eq!(
            RemovedRecipeKey::OutputClock.key("cargo"),
            "recipes.cargo.output_clock"
        );
        assert_eq!(RemovedKey::Holdings.key(), "holdings");
        assert_eq!(CleanupKey::ALL, [CleanupKey::MaxHold, CleanupKey::Keep]);
        for removed in RemovedKey::ALL {
            assert_eq!(CleanupKey::from_name(removed.key()), None);
        }
    }

    #[test]
    fn the_key_of_a_claim_is_the_class_under_space_claims() {
        assert_eq!(space_claim_key("rust", None), "space.claims.rust");
        assert_eq!(space_claim_key("rust", Some(1)), "space.claims.rust[1]");
    }

    #[test]
    fn the_census_is_refused_as_a_table_and_as_a_do_with_the_same_words() {
        assert_eq!(RemovedKey::Census.key(), "census");
        assert_eq!(RemovedKey::Census.instead(), CENSUS_REMOVED);
        assert_eq!(RemovedDo::from_name("census"), Some(RemovedDo::Census));
        assert_eq!(RemovedDo::Census.instead(), CENSUS_REMOVED);
        assert!(CENSUS_REMOVED.contains("lanectl disk"));
        for removed in RemovedDo::ALL {
            assert_eq!(
                crate::domain::health::DoKind::from_name(removed.name()),
                None,
                "a removed do is no kind a reaction does"
            );
        }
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
