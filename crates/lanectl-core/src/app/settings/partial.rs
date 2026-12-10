//! What one layer of settings wrote down, as typed values.
//!
//! A settings file, the environment and the command line each become one
//! [`PartialSettings`] in the layer that reads them. Turning text into these
//! values (TOML, `LANECTL_*` strings, numbers) is that layer's job; a value that
//! parses but is out of range is still a value here, and
//! [`Settings::layered`](super::Settings::layered) refuses it, so the range
//! checks live in one place.
//!
//! # Invariants
//!
//! - A field a layer did not write is `None` (or an empty map), never a default:
//!   "not written" and "written as the default" are different, because the
//!   layer that wins is reported next to each value.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::daemon::PartialDaemon;
use super::notify::PartialNotify;
use super::timing::PartialTiming;
use crate::domain::cleanup::CleanMode;
use crate::domain::guard::{GuardMode, ProcessPattern, StopScope};
use crate::domain::health::{
    Amount, Bytes, Cadence, Conditioned, DiskName, DiskReaction, GroupName, ScheduleName,
    ScheduledReaction, When,
};
use crate::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use crate::domain::job::{CommandLine, Priority};
use crate::domain::lane::LaneKind;
use crate::domain::queue::HoldLimit;
use crate::domain::space::{Kind, ResourceName};
use crate::domain::time::Span;
use crate::domain::worktree::{BranchName, ProjectName};

/// What one layer wrote about one lane.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialLane {
    /// What kind of place the lane is.
    pub kind: Option<LaneKind>,
    /// Capacity per class, as written. A zero is out of range and is refused
    /// when the layers are put together.
    pub capacities: BTreeMap<ResourceClass, u32>,
    /// Burst per class, as written: the most slots of the class the lane may
    /// hold while the memory pressure is normal. One below the class's capacity,
    /// or for a class with no capacity, is refused when the layers are put
    /// together.
    pub bursts: BTreeMap<ResourceClass, u32>,
}

/// What one layer wrote about one recipe.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialRecipe {
    /// Marker file name patterns.
    pub detect: Option<Vec<String>>,
    /// The default class of the recipe's jobs.
    pub class: Option<ResourceClass>,
    /// Environment variables the recipe adds to a child.
    pub env: BTreeMap<EnvName, String>,
    /// The commands that are the recipe's heavy work. A layer that writes the
    /// list replaces the whole list of the layers below it.
    pub heavy: Option<Vec<ProcessPattern>>,
    /// The commands that write build output but need no lease. A layer that
    /// writes the list replaces the whole list of the layers below it, like
    /// `heavy`.
    pub light: Option<Vec<ProcessPattern>>,
    /// Heavy commands this layer adds after its own `heavy`, if it has one, or
    /// after the list of the layers below it. A later layer that writes `heavy`
    /// replaces them.
    pub heavy_add: Option<Vec<ProcessPattern>>,
    /// Light commands this layer adds, in the same way as `heavy_add`.
    pub light_add: Option<Vec<ProcessPattern>>,
    /// The options of the recipe's commands that take a value, which the
    /// search for the first word of a command's arguments skips together with
    /// that value. The list of the last layer that writes it is the one used.
    pub value_flags: Option<Vec<String>>,
    /// The recipe's build daemons. Replaced as a whole like `heavy`.
    pub daemons: Option<Vec<ProcessPattern>>,
}

/// What one layer wrote about the cleanup: the keeps, and how long the hold of
/// a removal lasts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialCleanup {
    /// How long a hold for a removal lasts at most.
    pub max_hold: Option<Span>,
    /// The places a reclaim takes last, as written. Each must be absolute,
    /// which is checked when the layers are put together. Replaced as a whole
    /// like the other lists.
    pub keep: Option<Vec<PathBuf>>,
}

/// What one layer wrote about the guard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialGuard {
    /// What the guard does with what it sees.
    pub mode: Option<GuardMode>,
    /// How long a build must be outside a lease before it is flagged.
    pub confirm_after: Option<Span>,
    /// How long a build that was asked to stop has to end before it is forced
    /// to (the mode `enforce`).
    pub stop_grace: Option<Span>,
    /// The programs whose descendants are left alone. Replaced as a whole.
    pub exempt_ancestors: Option<Vec<ProcessPattern>>,
    /// Whether a stray is stopped alone or with the processes below it.
    pub stop_scope: Option<StopScope>,
}

/// What one layer wrote about the critical level of a rule
/// (`[health.<resource>.critical]`): the same fields as the rule's own table
/// except the disk's `path`, with the limits named by what they are, not by
/// the way the resource is short (the file's own names for them are the
/// rule's: `below` and `recover_above`, or `above` and `recover_below`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialLevel<R, A = Bytes> {
    /// The limit a reading must pass to be short at this level.
    pub enter: Option<A>,
    /// The limit a reading must pass to be recovered from this level.
    pub leave: Option<A>,
    /// How long it must be short before it is reported; the rule's own hold
    /// when no layer writes one.
    pub hold: Option<Span>,
    /// What an alert at this level does, under which terms. Replaced as a
    /// whole.
    pub on_alert: Option<Vec<Conditioned<R>>>,
}

impl<R, A> Default for PartialLevel<R, A> {
    fn default() -> Self {
        Self {
            enter: None,
            leave: None,
            hold: None,
            on_alert: None,
        }
    }
}

/// What one layer wrote about the disk rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialDisk {
    /// The path whose volume is watched; it must be absolute.
    pub path: Option<PathBuf>,
    /// The free space below which the disk is short.
    pub below: Option<Bytes>,
    /// The free space above which the disk has recovered.
    pub recover_above: Option<Bytes>,
    /// How long the disk must be short before it is reported.
    pub hold: Option<Span>,
    /// What an alert does, under which terms. Replaced as a whole.
    pub on_alert: Option<Vec<Conditioned<DiskReaction>>>,
    /// The critical level (`[health.disk.critical]`).
    pub critical: Option<PartialLevel<DiskReaction>>,
}

/// What one layer wrote about the memory rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialMemory {
    /// The available memory below which memory is short: a size, or a share
    /// of the total.
    pub below: Option<Amount>,
    /// The available memory above which memory has recovered, of the same
    /// unit.
    pub recover_above: Option<Amount>,
    /// How long memory must be short before it is reported.
    pub hold: Option<Span>,
    /// The commands an alert runs, under which terms. Replaced as a whole.
    pub on_alert: Option<Vec<Conditioned<CommandLine>>>,
    /// The critical level (`[health.memory.critical]`).
    pub critical: Option<PartialLevel<CommandLine, Amount>>,
}

/// What one layer wrote about the swap rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialSwap {
    /// The swap in use above which swap is short.
    pub above: Option<Bytes>,
    /// The swap in use below which swap has recovered.
    pub recover_below: Option<Bytes>,
    /// How long swap must be short before it is reported.
    pub hold: Option<Span>,
    /// The commands an alert runs, under which terms. Replaced as a whole.
    pub on_alert: Option<Vec<Conditioned<CommandLine>>>,
    /// The critical level (`[health.swap.critical]`).
    pub critical: Option<PartialLevel<CommandLine>>,
}

/// What one layer wrote about the critical level of the memory pressure
/// (`[health.pressure.critical]`): the hold and the alerts of a level, with
/// no limits, because the stage a level is short from is the domain's
/// ([`Watched::pressure`](crate::domain::health::Watched::pressure)).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialStage {
    /// How long the pressure must be at this stage before it is reported; the
    /// rule's own hold when no layer writes one.
    pub hold: Option<Span>,
    /// What an alert at this level does, under which terms. Replaced as a
    /// whole.
    pub on_alert: Option<Vec<Conditioned<CommandLine>>>,
}

/// What one layer wrote about the memory pressure rule (`[health.pressure]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialPressure {
    /// How long the pressure must be at its first stage before it is reported.
    pub hold: Option<Span>,
    /// The commands an alert runs, under which terms. Replaced as a whole.
    pub on_alert: Option<Vec<Conditioned<CommandLine>>>,
    /// The critical level (`[health.pressure.critical]`).
    pub critical: Option<PartialStage>,
}

/// What one layer wrote about the rule of one group of processes
/// (`[health.processes.<name>]`): which processes it counts, and the rule of
/// their resident memory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialProcesses {
    /// The patterns that name the processes (`match`). Replaced as a whole.
    pub patterns: Option<Vec<ProcessPattern>>,
    /// A process counts only when it has run longer than this.
    pub older_than: Option<Span>,
    /// A process counts only when it holds more resident memory than this.
    pub larger_than: Option<Bytes>,
    /// The resident memory above which the group is short.
    pub above: Option<Bytes>,
    /// The resident memory below which the group has recovered.
    pub recover_below: Option<Bytes>,
    /// How long the group must be short before it is reported.
    pub hold: Option<Span>,
    /// The commands an alert runs, under which terms. Replaced as a whole.
    pub on_alert: Option<Vec<Conditioned<CommandLine>>>,
    /// The critical level (`[health.processes.<name>.critical]`).
    pub critical: Option<PartialLevel<CommandLine>>,
}

/// One entry of `[[health.schedule]]` as one layer wrote it. An entry that
/// lacks `name`, `timeout` or `run`, or has neither `every` nor `at` or both,
/// is refused when the layer is read; whether the lengths are longer than zero
/// and the list is not empty, and whether a name is used once, are
/// [`Settings::layered`](super::Settings::layered)'s checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialSchedule {
    /// The schedule's name, unique among the entries.
    pub name: ScheduleName,
    /// How often it runs: the `every` or the `at` that was written.
    pub cadence: Cadence,
    /// When it may run; `always` unless written.
    pub when: When,
    /// How long each of its reactions may run.
    pub timeout: Span,
    /// What it does, in order.
    pub run: Vec<ScheduledReaction>,
}

/// What one layer wrote about the health check. A rule's table is `None`
/// unless the layer wrote it, and a resource is watched only when some layer
/// did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialHealth {
    /// The schedules, as written. Replaced as a whole like the other lists.
    pub schedules: Option<Vec<PartialSchedule>>,
    /// How long a shortage that goes on is reported again.
    pub repeat_after: Option<Span>,
    /// Variables the commands of an alert get besides the daemon's own
    /// environment (`[health.env]`).
    pub env: BTreeMap<EnvName, String>,
    /// The disk rule.
    pub disk: Option<PartialDisk>,
    /// The disks that were added, by name (`[health.disks.<name>]`): each has
    /// the fields of the disk rule.
    pub disks: BTreeMap<DiskName, PartialDisk>,
    /// The memory rule.
    pub memory: Option<PartialMemory>,
    /// The swap rule.
    pub swap: Option<PartialSwap>,
    /// The memory pressure rule.
    pub pressure: Option<PartialPressure>,
    /// The groups of processes, by name (`[health.processes.<name>]`).
    pub processes: BTreeMap<GroupName, PartialProcesses>,
}

/// What one layer wrote about one project (`[worktrees.projects.<name>]`). A
/// field the layer did not write is `None`; whether the repo is there and
/// absolute and whether the terms mean something are
/// [`Settings::layered`](super::Settings::layered)'s checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialProject {
    /// The repository, as written.
    pub repo: Option<PathBuf>,
    /// How far a run goes.
    pub mode: Option<CleanMode>,
    /// How long a worktree is left alone after it was made.
    pub grace: Option<Span>,
    /// Whether every commit must be on a remote.
    pub pushed: Option<bool>,
    /// Whether HEAD must be in the main branch.
    pub merged: Option<bool>,
    /// How long a worktree must have gone untouched.
    pub idle: Option<Span>,
    /// The branch `merged` compares with.
    pub main_branch: Option<BranchName>,
}

/// What one layer wrote about the removal of worktrees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialWorktrees {
    /// The git program, as written.
    pub git: Option<PathBuf>,
    /// The projects, by name.
    pub projects: BTreeMap<ProjectName, PartialProject>,
}

/// The `[census]` table as one layer wrote it, before it is checked: `scan`
/// holds paths as written, and `top` is the number as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialCensus {
    /// The directories the census walks from, as written.
    pub scan: Vec<PathBuf>,
    /// How many of the largest directories are listed.
    pub top: u16,
    /// What remains of a directory below this size is not reported.
    pub min_size: Bytes,
    /// A reported directory is reported again when it grew this much.
    pub min_growth: Bytes,
}

/// One entry of `space.resources` as the settings file wrote it: the
/// locations are rule texts, checked when the layers are put together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialResource {
    /// The name of the resource.
    pub name: ResourceName,
    /// The kind of its copies.
    pub kind: Kind,
    /// Where its copies may be, as rule texts (`glob:/abs/*/target`).
    pub locations: Vec<String>,
    /// How many copies are worth keeping, as written.
    pub copies: u16,
}

/// The ages of one kind under `space.ages`, as written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PartialAges {
    /// How long untouched before idle.
    pub idle_after: Option<Span>,
    /// How long untouched before stale.
    pub stale_after: Option<Span>,
}

/// The `[space]` table as one layer wrote it, before it is checked: the root
/// and the rules as written (a leading `~` is the home), the resources and
/// the ages by kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialSpace {
    /// The directory whose children a reclaim looks at; the home when not
    /// written.
    pub root: Option<PathBuf>,
    /// The Allow rules, as written.
    pub allow: Vec<String>,
    /// The Deny rules, as written.
    pub deny: Vec<String>,
    /// The free space a reclaim brings the disk above; the leaving limit of
    /// the first level of `[health.disk]` when not written.
    pub recover_above: Option<Bytes>,
    /// The build caches with their copies.
    pub resources: Vec<PartialResource>,
    /// The ages of the kinds the layer names.
    pub ages: BTreeMap<Kind, PartialAges>,
    /// The resources a live lease of each class claims (`[space.claims]`), by
    /// class, each list in the order written; whether each name is a resource
    /// of `resources` is checked when the layers are put together.
    pub claims: BTreeMap<ResourceClass, Vec<ResourceName>>,
}

/// What one layer wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialSettings {
    /// Lanes by name.
    pub lanes: BTreeMap<LaneName, PartialLane>,
    /// The class a job gets when nothing else names one.
    pub default_class: Option<ResourceClass>,
    /// The priority a job gets when none is given.
    pub default_priority: Option<Priority>,
    /// Lengths of time.
    pub timing: PartialTiming,
    /// Recipes by name.
    pub recipes: BTreeMap<RecipeName, PartialRecipe>,
    /// The guard.
    pub guard: PartialGuard,
    /// The health check.
    pub health: PartialHealth,
    /// The cleanup.
    pub cleanup: PartialCleanup,
    /// The removal of worktrees.
    pub trees: PartialWorktrees,
    /// Telling owners and pushing events.
    pub notify: PartialNotify,
    /// How the daemon is reached.
    pub daemon: PartialDaemon,
    /// The census, as written. `None` is not written; a layer that writes the
    /// table replaces the whole table of the layers below it. Only the settings
    /// file writes it.
    pub census: Option<PartialCensus>,
    /// The reclaim of space, as written. `None` is not written; a layer that
    /// writes the table replaces the whole table of the layers below it. Only
    /// the settings file writes it.
    pub space: Option<PartialSpace>,
    /// How long a run of each class may hold its slot, by class; a class this
    /// layer does not name keeps what the layers below it say. Only the
    /// settings file writes it.
    pub max_hold: BTreeMap<ResourceClass, HoldLimit>,
}
