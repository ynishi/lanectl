//! The settings as a list of keys, values and the layers they came from.
//!
//! This is what `config show` has to say: each effective setting by its key,
//! its value and the layer that set it. The list is built while the layers are
//! put together, from the same picks that make the [`Settings`](super::Settings),
//! so the value shown is the value used and the layer shown is the layer that
//! won.
//!
//! # Invariants
//!
//! - There is one entry per effective setting, and its layer is the last layer
//!   that wrote that key, or [`Layer::Default`] when none did. The lists of
//!   process patterns are the one list the layers made (`heavy`, or `light`,
//!   written in a layer replaces the list so far, and `heavy_add`, or
//!   `light_add`, then adds), and their layer is the last that wrote either of
//!   the two.
//! - A key is a dotted path: `defaults.class`, `timing.poll_interval`,
//!   `lanes.<lane>.kind`, `lanes.<lane>.capacity.<class>`,
//!   `recipes.<recipe>.detect`, `recipes.<recipe>.class`,
//!   `recipes.<recipe>.heavy`, `recipes.<recipe>.light`,
//!   `recipes.<recipe>.value_flags`, `recipes.<recipe>.daemons`,
//!   `recipes.<recipe>.artifacts`, `recipes.<recipe>.clean.tool`,
//!   `recipes.<recipe>.output_clock`,
//!   `recipes.<recipe>.env.<VARIABLE>`, `guard.mode`, `guard.confirm_after`,
//!   `guard.stop_grace`, `guard.exempt_ancestors`, `cleanup.mode`, `cleanup.idle_after`,
//!   `cleanup.max_hold`, `cleanup.keep`, `cleanup.roots`, `cleanup.work_budget`,
//!   `cleanup.targets`, `cleanup.sweep_budget`, `cleanup.sweeps`,
//!   `holdings` (a [`ConfigValue::Holdings`], always listed, empty unless the
//!   settings file wrote `[[holdings]]`), and, only when the settings file wrote
//!   `[census]`, `census.scan` (a [`ConfigValue::Paths`]), `census.top` (a
//!   [`ConfigValue::Count`]), `census.min_size` and `census.min_growth` (each a
//!   [`ConfigValue::Size`]), `notify.lookback`, `notify.every`, `notify.push`,
//!   `daemon.listen` (a [`ConfigValue::Text`], `127.0.0.1:PORT` or `[::1]:PORT`),
//!   `max_hold.<class>` (a [`ConfigValue::HoldLimit`], for `build`, `rust` and
//!   `server` always and for each class a layer names),
//!   `health.repeat_after`, `health.schedule`, `health.env.<VARIABLE>` and, for each resource with
//!   a rule, `health.<disk|memory|swap>.<field>`, and for each group of
//!   processes `health.processes.<name>.<field>` (see [`key`](super::key)).
//! - The limits of memory are an [`ConfigValue::Amount`]: `15%` or `12GiB`.
//!   The limits of the other rules are a [`ConfigValue::Size`]. The `match` of
//!   a group is a [`ConfigValue::Processes`]; `older_than` and `larger_than`
//!   are listed only when a layer wrote them.

use std::path::PathBuf;

use super::Layer;
use crate::domain::cleanup::{
    ArtifactRule, CleanMode, CleanTool, OutputClock, ParsedSweep, TargetRule,
};
use crate::domain::guard::{GuardMode, ProcessPattern, StopScope};
use crate::domain::health::{Amount, Bytes, Conditioned, DiskReaction, Schedule};
use crate::domain::holding::Holding;
use crate::domain::ids::ResourceClass;
use crate::domain::inbox::PushRule;
use crate::domain::job::{CommandLine, Priority};
use crate::domain::lane::{Capacity, LaneKind};
use crate::domain::queue::HoldLimit;
use crate::domain::time::Span;

/// The value of one setting, in its own type.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ConfigValue {
    /// A resource class.
    Class(ResourceClass),
    /// A job priority.
    Priority(Priority),
    /// A length of time.
    Span(Span),
    /// A lane's capacity for a class.
    Capacity(Capacity),
    /// A lane's kind.
    Kind(LaneKind),
    /// A list of words: marker file name patterns, or the options of a recipe's
    /// commands that take a value.
    Patterns(Vec<String>),
    /// Text, such as the value of an environment variable.
    Text(String),
    /// What the guard does with what it sees.
    GuardMode(GuardMode),
    /// How much of what runs below a stray the guard stops with it.
    StopScope(StopScope),
    /// Commands a rule looks for in the process table.
    Processes(Vec<ProcessPattern>),
    /// An amount of data, such as a limit of a health rule.
    Size(Bytes),
    /// A limit that is a size or a share of the total, such as the limits of
    /// the memory rule.
    Amount(Amount),
    /// An absolute path.
    Path(PathBuf),
    /// Absolute paths, in the order written.
    Paths(Vec<PathBuf>),
    /// Commands an alert of memory or swap runs, in order.
    Commands(Vec<Conditioned<CommandLine>>),
    /// What an alert of the disk does, in order.
    Reactions(Vec<Conditioned<DiskReaction>>),
    /// The schedules of the health check, in the order written.
    Schedules(Vec<Schedule>),
    /// The push rules, in the order written.
    Pushes(Vec<PushRule>),
    /// How far a cleaning may go.
    CleanMode(CleanMode),
    /// The directories a recipe's build writes output to.
    Artifacts(Vec<ArtifactRule>),
    /// The tool that cleans a recipe's output, if one does.
    Tool(Option<CleanTool>),
    /// The tools that clean the work trees under a directory, in the order
    /// written.
    Targets(Vec<TargetRule>),
    /// The programs that clean what belongs to no workspace, in the order
    /// written: the sweeps that run as written, and the ones that run for each
    /// volume of a container store.
    Sweeps(Vec<ParsedSweep>),
    /// The holders of disk space the settings file wrote down, in the order
    /// written.
    Holdings(Vec<Holding>),
    /// A whole number, such as how many directories the census lists.
    Count(u16),
    /// Whether the time of a recipe's output directories shows a build.
    OutputClock(OutputClock),
    /// A switch, such as the `pushed` of a project of worktrees.
    Bool(bool),
    /// How long a run of a class may hold its slot.
    HoldLimit(HoldLimit),
}

/// One effective setting with the layer it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingEntry {
    /// The setting's dotted key.
    pub key: String,
    /// Its value.
    pub value: ConfigValue,
    /// The layer that set it.
    pub layer: Layer,
}
