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
use crate::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use crate::domain::job::Priority;
use crate::domain::lane::LaneKind;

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
}
