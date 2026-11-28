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

use super::timing::PartialTiming;
use crate::domain::guard::{GuardMode, ProcessPattern};
use crate::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use crate::domain::job::Priority;
use crate::domain::lane::LaneKind;
use crate::domain::time::Span;

/// What one layer wrote about one lane.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialLane {
    /// What kind of place the lane is.
    pub kind: Option<LaneKind>,
    /// Capacity per class, as written. A zero is out of range and is refused
    /// when the layers are put together.
    pub capacities: BTreeMap<ResourceClass, u32>,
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
    /// The recipe's build daemons. Replaced as a whole like `heavy`.
    pub daemons: Option<Vec<ProcessPattern>>,
}

/// What one layer wrote about the guard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialGuard {
    /// What the guard does with what it sees.
    pub mode: Option<GuardMode>,
    /// How long a build must be outside a lease before it is flagged.
    pub confirm_after: Option<Span>,
    /// The programs whose descendants are left alone. Replaced as a whole.
    pub exempt_ancestors: Option<Vec<ProcessPattern>>,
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
}
