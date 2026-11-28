//! The cleanup settings: whether build output is removed, how long a workspace
//! must have been idle, and how long a hold may last.
//!
//! ```text
//!   [cleanup]
//!   mode       = "dry_run"     off | dry_run | on     the upper limit of what `clean` may do
//!   idle_after = 1800          seconds a workspace must have gone unused (may be 0)
//!   max_hold   = 1800          seconds a hold on a workspace lasts at most (at least 1)
//! ```
//!
//! # Invariants
//!
//! - The default mode is `dry_run`: `lanectl clean` and the disk reaction only
//!   say what they would remove until the user sets `cleanup.mode = "on"`.
//! - `cleanup.mode` is the upper limit. What a run may actually do is
//!   [`CleanMode::effective`](crate::domain::cleanup::CleanMode::effective) of
//!   it and the command line; nothing here narrows or widens it.
//! - `idle_after` may be zero (every workspace is idle at once); `max_hold` is
//!   longer than zero, because a hold that ends as it is taken protects
//!   nothing.
//! - The directories a recipe removes are not here: they are the recipe's
//!   `artifacts`, picked with the other keys of the recipe.

use super::key::CleanupKey;
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, SettingEntry, SettingsError};
use crate::domain::cleanup::CleanMode;
use crate::domain::time::Span;

/// How long a workspace must have gone unused before it may be cleaned, when
/// no layer says.
const DEFAULT_IDLE_AFTER_SECS: u64 = 1800;

/// How long a hold on a workspace lasts at most, when no layer says.
const DEFAULT_MAX_HOLD_SECS: u64 = 1800;

/// What the cleanup does and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupSettings {
    mode: CleanMode,
    idle_after: Span,
    max_hold: Span,
}

impl CleanupSettings {
    /// The upper limit of what a cleaning may do.
    pub fn mode(&self) -> CleanMode {
        self.mode
    }

    /// How long a workspace must have gone unused to be a candidate.
    pub fn idle_after(&self) -> Span {
        self.idle_after
    }

    /// How long a hold on a workspace lasts at most, whether or not its holder
    /// is alive.
    pub fn max_hold(&self) -> Span {
        self.max_hold
    }
}

/// Puts the cleanup keys of the layers together.
pub(super) fn merge_cleanup(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<CleanupSettings, SettingsError> {
    let mode = stack.pick(CleanMode::DryRun, |p| p.cleanup.mode);
    add(
        entries,
        CleanupKey::Mode.key().into(),
        ConfigValue::CleanMode(mode.value),
        mode.layer,
    );
    let idle = stack.pick(Span::from_secs(DEFAULT_IDLE_AFTER_SECS), |p| {
        p.cleanup.idle_after
    });
    add(
        entries,
        CleanupKey::IdleAfter.key().into(),
        ConfigValue::Span(idle.value),
        idle.layer,
    );
    let hold = stack.pick(Span::from_secs(DEFAULT_MAX_HOLD_SECS), |p| {
        p.cleanup.max_hold
    });
    if hold.value.as_micros() == 0 {
        return Err(invalid(
            CleanupKey::MaxHold.key().into(),
            "a length of time must be longer than zero",
        ));
    }
    add(
        entries,
        CleanupKey::MaxHold.key().into(),
        ConfigValue::Span(hold.value),
        hold.layer,
    );
    Ok(CleanupSettings {
        mode: mode.value,
        idle_after: idle.value,
        max_hold: hold.value,
    })
}
