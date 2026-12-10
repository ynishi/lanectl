//! The cleanup setting that stays beside `[space]`: how long the hold of a
//! removal lasts.
//!
//! ```text
//!   [cleanup]
//!   max_hold = 1800          seconds a hold for a removal lasts at most (at least 1)
//! ```
//!
//! What a reclaim may take, and in which order, is `[space]` (see the space
//! module). The keys of the cleaning of workspaces (`cleanup.mode`,
//! `cleanup.idle_after`, `cleanup.roots`, `cleanup.work_budget`,
//! `cleanup.targets`, `cleanup.sweep_budget`, `cleanup.sweeps`) are gone: the
//! settings file that writes one is refused, naming the `[space]` key that
//! replaced it ([`RemovedKey`](super::key::RemovedKey)). So is `cleanup.keep`:
//! a reclaim takes only what a build makes again, and the claim of a lane's
//! run is the only hold.
//!
//! # Invariants
//!
//! - `max_hold` is longer than zero, because a hold that ends as it is taken
//!   protects nothing, and longer than `timing.signal_grace`, because work
//!   under a hold that is asked to stop is killed `timing.signal_grace` later
//!   and must be gone before the hold ends; each refusal names
//!   `cleanup.max_hold`.
//! - [`CleanupSettings::work_budget`] is not a key: it is half of `max_hold`
//!   (or, when `timing.signal_grace` is half of `max_hold` or more, half of
//!   what is left of it after the grace period), so that it plus
//!   `timing.signal_grace` is always shorter than `max_hold`.

use super::key::{CleanupKey, TimingKey};
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, LONGER_THAN_ZERO, SettingEntry, SettingsError, Timing};
use crate::domain::time::Span;

/// How long a hold for a removal lasts at most, when no layer says.
const DEFAULT_MAX_HOLD_SECS: u64 = 1800;

/// How long the hold of a removal lasts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupSettings {
    max_hold: Span,
    work_budget: Span,
}

impl CleanupSettings {
    /// How long a hold for a removal lasts at most, whether or not its holder
    /// is alive (`cleanup.max_hold`).
    pub fn max_hold(&self) -> Span {
        self.max_hold
    }

    /// How long the work under one hold may take, counted from the moment the
    /// hold was taken: half of [`max_hold`](Self::max_hold), or less to leave
    /// room for `timing.signal_grace`, so that it plus the grace period is
    /// always shorter than the hold. It is not a key: no layer writes it.
    pub fn work_budget(&self) -> Span {
        self.work_budget
    }
}

/// Puts the cleanup keys of the layers together.
pub(super) fn merge_cleanup(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    timing: &Timing,
) -> Result<CleanupSettings, SettingsError> {
    let hold = stack.pick(Span::from_secs(DEFAULT_MAX_HOLD_SECS), |p| {
        p.cleanup.max_hold
    });
    let hold_key = CleanupKey::MaxHold.key();
    if hold.value.as_micros() == 0 {
        return Err(invalid(hold_key.into(), LONGER_THAN_ZERO));
    }
    let grace = timing.signal_grace();
    if hold.value <= grace {
        return Err(invalid(
            hold_key.into(),
            format!(
                "{} must be longer than {} ({}): work under a hold that is asked to stop is killed {} later, and it must be gone before its hold ends; lengthen {hold_key} or shorten {}",
                seconds(hold.value),
                TimingKey::SignalGrace.key(),
                seconds(grace),
                TimingKey::SignalGrace.key(),
                TimingKey::SignalGrace.key(),
            ),
        ));
    }
    add(
        entries,
        hold_key.into(),
        ConfigValue::Span(hold.value),
        hold.layer,
    );
    Ok(CleanupSettings {
        max_hold: hold.value,
        work_budget: budget(hold.value, grace),
    })
}

/// The time the work under one hold may take: half of the hold, or, when that
/// leaves no room for `grace` before the hold ends, half of what is left of the
/// hold after the grace period. The hold is longer than the grace period (the
/// caller refused it otherwise), so the result plus the grace period is
/// shorter than the hold.
fn budget(hold: Span, grace: Span) -> Span {
    let half = Span::from_micros(hold.as_micros() / 2);
    if half.as_micros().saturating_add(grace.as_micros()) < hold.as_micros() {
        half
    } else {
        Span::from_micros(hold.as_micros().saturating_sub(grace.as_micros()) / 2)
    }
}

/// A length of time as seconds, for a message.
fn seconds(span: Span) -> String {
    let (whole, part) = (span.as_micros() / 1_000_000, span.as_micros() % 1_000_000);
    if part == 0 {
        format!("{whole}s")
    } else {
        format!("{whole}.{part:06}s")
    }
}
