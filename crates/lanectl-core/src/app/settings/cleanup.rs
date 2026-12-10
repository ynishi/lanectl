//! The cleanup settings that stay beside `[space]`: the keeps, and how long the
//! hold of a removal lasts.
//!
//! ```text
//!   [cleanup]
//!   max_hold = 1800          seconds a hold for a removal lasts at most (at least 1)
//!   keep     = ["/abs/path"] places a reclaim takes last (absolute paths)
//! ```
//!
//! What a reclaim may take, and in which order, is `[space]` (see the space
//! module). The keys of the cleaning of workspaces (`cleanup.mode`,
//! `cleanup.idle_after`, `cleanup.roots`, `cleanup.work_budget`,
//! `cleanup.targets`, `cleanup.sweep_budget`, `cleanup.sweeps`) are gone: the
//! settings file that writes one is refused, naming the `[space]` key that
//! replaced it ([`RemovedKey`](super::key::RemovedKey)).
//!
//! # Invariants
//!
//! - `keep` is a list of absolute paths and nothing is kept by default. A path
//!   that is not absolute, or is not UTF-8 text, is refused naming
//!   `cleanup.keep`. Each path is written the same way as the one `lanectl
//!   keep` is given (no trailing separator, no `.` inside), so two spellings of
//!   one place are one keep. The layer that writes the list replaces the whole
//!   list of the layers below it, and it is written in the settings file. A
//!   keep lowers the priority of what it covers in a reclaim (it is taken
//!   last); it never makes it impossible to take. A path that does not exist
//!   is not an error here.
//! - `max_hold` is longer than zero, because a hold that ends as it is taken
//!   protects nothing, and longer than `timing.signal_grace`, because work
//!   under a hold that is asked to stop is killed `timing.signal_grace` later
//!   and must be gone before the hold ends; each refusal names
//!   `cleanup.max_hold`.
//! - [`CleanupSettings::work_budget`] is not a key: it is half of `max_hold`
//!   (or, when `timing.signal_grace` is half of `max_hold` or more, half of
//!   what is left of it after the grace period), so that it plus
//!   `timing.signal_grace` is always shorter than `max_hold`.

use std::path::PathBuf;

use super::key::{CleanupKey, TimingKey};
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, LONGER_THAN_ZERO, SettingEntry, SettingsError, Timing};
use crate::app::keep::keep_path;
use crate::domain::cleanup::KeepPath;
use crate::domain::time::Span;

/// How long a hold for a removal lasts at most, when no layer says.
const DEFAULT_MAX_HOLD_SECS: u64 = 1800;

/// The keeps, and how long the hold of a removal lasts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupSettings {
    max_hold: Span,
    work_budget: Span,
    keep: Vec<KeepPath>,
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

    /// The places a reclaim takes last, each once, in the order written. They
    /// are the lines of the settings, which
    /// [`Keeps::new`](crate::domain::cleanup::Keeps::new) puts beside the keeps
    /// that were declared.
    pub fn keep(&self) -> &[KeepPath] {
        &self.keep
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
    let written = stack.pick(Vec::new(), |p| p.cleanup.keep.clone());
    let keep = keeps(&written.value)?;
    let shown = keep
        .iter()
        .map(|path| PathBuf::from(path.as_str()))
        .collect();
    add(
        entries,
        CleanupKey::Keep.key().into(),
        ConfigValue::Paths(shown),
        written.layer,
    );
    Ok(CleanupSettings {
        max_hold: hold.value,
        work_budget: budget(hold.value, grace),
        keep,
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

/// The paths of `cleanup.keep` as keep paths, each once.
fn keeps(written: &[PathBuf]) -> Result<Vec<KeepPath>, SettingsError> {
    let mut paths: Vec<KeepPath> = Vec::new();
    for path in written {
        let one = keep_path(path).map_err(|error| {
            invalid(
                CleanupKey::Keep.key().into(),
                format!("{}: {error}", path.display()),
            )
        })?;
        if !paths.contains(&one) {
            paths.push(one);
        }
    }
    Ok(paths)
}
