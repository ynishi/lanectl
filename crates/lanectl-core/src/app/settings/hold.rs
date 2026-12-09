//! How long a run may hold its slot, by class: `[max_hold]`.
//!
//! The time limit of a job, as a CI job has one: a command that hangs gives
//! its slot back at the limit instead of holding it for as long as it lives.
//! The defaults are in the code, so a settings file that says nothing has
//! them:
//!
//! ```text
//!   build    3600 s
//!   rust     3600 s
//!   server   none     a server runs for as long as it is wanted
//!   others   none     a class no layer names has no limit
//! ```
//!
//! `run --max-hold` overrides the limit for one run.
//!
//! # Invariants
//!
//! - A limit is greater than zero, or `none`; a zero is refused naming the
//!   key, as every other length is.
//! - Each class is picked on its own: a layer that names one class leaves the
//!   others as they were.

use std::collections::{BTreeMap, BTreeSet};

use super::layered::{Stack, add, invalid};
use super::{ConfigValue, SettingEntry, SettingsError};
use crate::domain::ids::{KnownClass, ResourceClass};
use crate::domain::queue::HoldLimit;
use crate::domain::time::Span;

/// The limit of the classes that have one by default (`build`, `rust`).
pub const DEFAULT_MAX_HOLD: Span = Span::from_secs(3600);

/// The limit the code gives a class it names.
fn default_of(class: KnownClass) -> HoldLimit {
    match class {
        KnownClass::Build | KnownClass::Rust => HoldLimit::Within(DEFAULT_MAX_HOLD),
        KnownClass::Server => HoldLimit::Unlimited,
    }
}

/// The limit of each class that has one written or by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldLimits(BTreeMap<ResourceClass, HoldLimit>);

impl HoldLimits {
    /// How long a run of `class` may hold its slot; a class with nothing
    /// written and no default has no limit.
    pub fn of(&self, class: &ResourceClass) -> HoldLimit {
        self.0.get(class).copied().unwrap_or(HoldLimit::Unlimited)
    }
}

/// The key of the limit of `class`.
pub fn max_hold_key(class: &ResourceClass) -> String {
    format!("max_hold.{class}")
}

/// Puts the `max_hold` keys of the layers together.
pub(super) fn merge_max_hold(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<HoldLimits, SettingsError> {
    let builtin: BTreeMap<ResourceClass, HoldLimit> = KnownClass::ALL
        .into_iter()
        .map(|class| (ResourceClass::from(class), default_of(class)))
        .collect();
    let classes: BTreeSet<ResourceClass> = builtin
        .keys()
        .cloned()
        .chain(
            stack
                .partials()
                .flat_map(|partial| partial.max_hold.keys().cloned()),
        )
        .collect();
    let mut limits = BTreeMap::new();
    for class in classes {
        let picked = stack.pick_opt(builtin.get(&class).copied(), |partial| {
            partial.max_hold.get(&class).copied()
        });
        let Some(limit) = picked.value else { continue };
        let key = max_hold_key(&class);
        if limit == HoldLimit::Within(Span::from_micros(0)) {
            return Err(invalid(
                key,
                "a limit must be greater than zero, or \"none\"",
            ));
        }
        add(entries, key, ConfigValue::HoldLimit(limit), picked.layer);
        limits.insert(class, limit);
    }
    Ok(HoldLimits(limits))
}
