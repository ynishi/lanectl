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
use crate::domain::cleanup::{ArtifactRule, CleanMode, OutputClock, ToolScope};
use crate::domain::guard::{GuardMode, ProcessPattern, StopScope};
use crate::domain::health::{
    Amount, Bytes, Cadence, Conditioned, DiskName, DiskReaction, GroupName, ScheduleName,
    ScheduledReaction, When,
};
use crate::domain::holding::{CapParts, ContainerVolume, HoldingKind, WhenParts, WorkOwner};
use crate::domain::ids::{EnvName, HoldingName, LaneName, RecipeName, ResourceClass, SweepName};
use crate::domain::job::{CommandLine, Priority};
use crate::domain::lane::LaneKind;
use crate::domain::queue::HoldLimit;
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

/// A tool as one layer wrote it, before it is checked: the program is a path as
/// written, which [`Settings::layered`](super::Settings::layered) refuses
/// unless it is absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialTool {
    /// The program, as written.
    pub program: PathBuf,
    /// The arguments, with the marker of the scope in them.
    pub args: Vec<String>,
    /// What one run covers.
    pub scope: ToolScope,
}

/// One entry of `cleanup.targets` as one layer wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialTarget {
    /// The directory the tool is for, as written; it must be absolute.
    pub under: PathBuf,
    /// The tool that cleans the work trees at or below it.
    pub tool: PartialTool,
}

/// One entry of `cleanup.sweeps` as one layer wrote it, before it is checked:
/// the paths are as written, which [`Settings::layered`](super::Settings::layered)
/// refuses unless they are absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialSweep {
    /// The sweep's name, unique among the entries.
    pub name: SweepName,
    /// The program, as written. A sweep names exactly one of `program`,
    /// `remove` and `empty`; which one is checked where the sweeps are read.
    pub program: Option<PathBuf>,
    /// Its arguments, which hold no marker of a tool's scope. Only a program
    /// has any.
    pub args: Vec<String>,
    /// The directory it frees space on, as written.
    pub frees: PathBuf,
    /// The recipes whose heavy processes stop it. `None` is every recipe.
    pub blocked_by: Option<Vec<RecipeName>>,
    /// The entries lanectl removes itself in `frees`, as written, each a
    /// relative path.
    pub remove: Option<Vec<String>>,
    /// `true` when lanectl empties `frees` itself; `false` is refused.
    pub empty: Option<bool>,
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
    /// The directories the recipe's build writes output to (`clean.dirs`, which
    /// `artifacts` is another name for). A layer that writes this or `tool`
    /// replaces the whole means of the layers below it, like `heavy`.
    pub artifacts: Option<Vec<ArtifactRule>>,
    /// The tool that removes the recipe's output instead of directory rules
    /// (`clean.tool`). Writing it together with `artifacts` in one layer is
    /// refused when the layers are put together, if that layer is the one that
    /// wins.
    pub tool: Option<PartialTool>,
    /// Whether the time those directories were last written is trusted to show
    /// a build. It belongs to `artifacts`: a layer that writes `artifacts`
    /// without it says [`OutputClock::Untrusted`] for them. A recipe that a
    /// tool cleans has no clock, and one that is written for it is refused.
    pub output_clock: Option<OutputClock>,
}

/// What one layer wrote about the cleanup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialCleanup {
    /// The upper limit of what a cleaning may do.
    pub mode: Option<CleanMode>,
    /// How long a workspace must have gone unused to be a candidate.
    pub idle_after: Option<Span>,
    /// How long a hold on a workspace lasts at most.
    pub max_hold: Option<Span>,
    /// The places whose build output is never removed, as written. Each must
    /// be absolute, which is checked when the layers are put together.
    /// Replaced as a whole like the other lists.
    pub keep: Option<Vec<PathBuf>>,
    /// The directories a cleaning looks for work trees under, as written. Each
    /// must be absolute, which is checked when the layers are put together.
    /// Replaced as a whole like the other lists.
    pub roots: Option<Vec<PathBuf>>,
    /// How long the work of one workspace may take after its hold is taken.
    pub work_budget: Option<Span>,
    /// The tools that clean the work trees under a directory, as written.
    /// Replaced as a whole like the other lists.
    pub targets: Option<Vec<PartialTarget>>,
    /// How long a sweep may take after the workspaces are held for it.
    pub sweep_budget: Option<Span>,
    /// The programs that clean what belongs to no workspace, as written.
    /// Replaced as a whole like the other lists.
    pub sweeps: Option<Vec<PartialSweep>>,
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

/// One entry of `[[holdings]]` as one layer wrote it, before it is checked: the
/// root and the engine are paths as written, which
/// [`Settings::layered`](super::Settings::layered) refuses unless they are
/// absolute. Which kind takes which field is not decided here: it is
/// [`Holding::from_parts`](crate::domain::holding::Holding::from_parts)'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialHolding {
    /// The holding's name, unique among the entries.
    pub name: HoldingName,
    /// What holds the space.
    pub kind: HoldingKind,
    /// The root it accounts for, as written.
    pub root: PathBuf,
    /// Who a work copy belongs to.
    pub owner: Option<WorkOwner>,
    /// How long a work copy is left alone after its owner has ended.
    pub grace: Option<Span>,
    /// The marks a transcript or a log is warned at.
    pub warn_above: Option<CapParts>,
    /// When a cache or a container store is reclaimed.
    pub when: Option<WhenParts>,
    /// The sweep that reclaims a cache or a container store.
    pub sweep: Option<SweepName>,
    /// The container engine, as written.
    pub engine: Option<PathBuf>,
    /// The volumes of a container store.
    pub volumes: Option<Vec<ContainerVolume>>,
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
    /// The holdings, as written. `None` is not written; a layer that writes the
    /// list replaces the whole list of the layers below it. Only the settings
    /// file writes it.
    pub holdings: Option<Vec<PartialHolding>>,
    /// The census, as written. `None` is not written; a layer that writes the
    /// table replaces the whole table of the layers below it. Only the settings
    /// file writes it.
    pub census: Option<PartialCensus>,
    /// How long a run of each class may hold its slot, by class; a class this
    /// layer does not name keeps what the layers below it say. Only the
    /// settings file writes it.
    pub max_hold: BTreeMap<ResourceClass, HoldLimit>,
}
