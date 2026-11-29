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
//!   that wrote that key, or [`Layer::Default`] when none did.
//! - A key is a dotted path: `defaults.class`, `timing.poll_interval`,
//!   `lanes.<lane>.kind`, `lanes.<lane>.capacity.<class>`,
//!   `recipes.<recipe>.detect`, `recipes.<recipe>.class`,
//!   `recipes.<recipe>.heavy`, `recipes.<recipe>.daemons`,
//!   `recipes.<recipe>.artifacts`, `recipes.<recipe>.clean.tool`,
//!   `recipes.<recipe>.output_clock`,
//!   `recipes.<recipe>.env.<VARIABLE>`, `guard.mode`, `guard.confirm_after`,
//!   `guard.stop_grace`, `guard.exempt_ancestors`, `cleanup.mode`, `cleanup.idle_after`,
//!   `cleanup.max_hold`, `cleanup.keep`, `cleanup.roots`, `cleanup.work_budget`,
//!   `cleanup.targets`, `cleanup.sweep_budget`, `cleanup.sweeps`,
//!   `health.repeat_after`, `health.env.<VARIABLE>` and, for each resource with
//!   a rule, `health.<disk|memory|swap>.<field>` (see [`key`](super::key)).

use std::path::PathBuf;

use super::Layer;
use crate::domain::cleanup::{ArtifactRule, CleanMode, CleanTool, OutputClock, Sweep, TargetRule};
use crate::domain::guard::{GuardMode, ProcessPattern};
use crate::domain::health::{Bytes, Conditioned, DiskReaction};
use crate::domain::ids::ResourceClass;
use crate::domain::job::{CommandLine, Priority};
use crate::domain::lane::{Capacity, LaneKind};
use crate::domain::time::Span;

/// The value of one setting, in its own type.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Marker file name patterns.
    Patterns(Vec<String>),
    /// Text, such as the value of an environment variable.
    Text(String),
    /// What the guard does with what it sees.
    GuardMode(GuardMode),
    /// Commands a rule looks for in the process table.
    Processes(Vec<ProcessPattern>),
    /// An amount of data, such as a limit of a health rule.
    Size(Bytes),
    /// An absolute path.
    Path(PathBuf),
    /// Absolute paths, in the order written.
    Paths(Vec<PathBuf>),
    /// Commands an alert of memory or swap runs, in order.
    Commands(Vec<Conditioned<CommandLine>>),
    /// What an alert of the disk does, in order.
    Reactions(Vec<Conditioned<DiskReaction>>),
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
    /// written.
    Sweeps(Vec<Sweep>),
    /// Whether the time of a recipe's output directories shows a build.
    OutputClock(OutputClock),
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
