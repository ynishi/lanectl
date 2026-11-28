//! The cleanup settings: whether build output is removed, how long a workspace
//! must have been idle, and how long a hold may last.
//!
//! ```text
//!   [cleanup]
//!   mode       = "dry_run"     off | dry_run | on     the upper limit of what `clean` may do
//!   idle_after = 1800          seconds a workspace must have gone unused (may be 0)
//!   max_hold   = 1800          seconds a hold on a workspace lasts at most (at least 1)
//!   keep       = ["/abs/path"] places whose build output is never removed (absolute paths)
//!   roots      = ["/abs/dir"]  directories whose work trees a cleaning looks for (absolute paths)
//! ```
//!
//! # Invariants
//!
//! - `roots` is a list of absolute directories, and none is looked in by
//!   default (the list is empty): a cleaning then looks only at the workspaces
//!   lanectl has run a job in. A path that is not absolute, or is not UTF-8
//!   text, is refused naming `cleanup.roots`. Each path is written the same way
//!   a keep path is (no trailing separator, no `.` inside) and is listed once.
//!   The layer that writes the list replaces the whole list of the layers
//!   below it, and the file is the only layer that can write it (a list has no
//!   environment variable, and the settings are never read from a repository).
//!   What is looked for under a root, and how, is the
//!   [`WorkspaceFinder`](crate::app::ports::WorkspaceFinder)'s; a root that does
//!   not exist is not an error here (the cleaning says it could not be read).
//!
//! - `keep` is a list of absolute paths and nothing is kept by default. A path
//!   that is not absolute, or is not UTF-8 text, is refused naming
//!   `cleanup.keep`. Each path is written the same way as the one `lanectl
//!   keep` is given (no trailing separator, no `.` inside), so two spellings of
//!   one place are one keep. The layer that writes the list replaces the whole list of the layers
//!   below it, and the file is the only layer that can write it (a list has
//!   no environment variable). What each path means for a workspace is
//!   decided from the keeps when `clean` runs
//!   ([`Keeps`](crate::domain::cleanup::Keeps)); a path that does not exist is
//!   not an error here (it covers no workspace until it exists, but one
//!   written inside a workspace keeps that workspace).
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
//!   `artifacts`, picked with the other keys of the recipe, and whether their
//!   time is trusted is the recipe's `output_clock`.

use std::path::PathBuf;

use super::key::CleanupKey;
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, SettingEntry, SettingsError};
use crate::app::keep::keep_path;
use crate::domain::cleanup::{CleanMode, KeepPath, ScanDir};
use crate::domain::time::Span;

/// How long a workspace must have gone unused before it may be cleaned, when
/// no layer says.
const DEFAULT_IDLE_AFTER_SECS: u64 = 1800;

/// How long a hold on a workspace lasts at most, when no layer says.
const DEFAULT_MAX_HOLD_SECS: u64 = 1800;

/// What the cleanup does and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupSettings {
    mode: CleanMode,
    idle_after: Span,
    max_hold: Span,
    keep: Vec<KeepPath>,
    roots: Vec<ScanDir>,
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

    /// The places whose build output is never removed, each once, in the
    /// order written. They are the lines of the settings, which
    /// [`Keeps::new`](crate::domain::cleanup::Keeps::new) puts beside the keeps
    /// that were declared.
    pub fn keep(&self) -> &[KeepPath] {
        &self.keep
    }

    /// The directories a cleaning looks for work trees under, each once, in the
    /// order written. Empty by default.
    pub fn roots(&self) -> &[ScanDir] {
        &self.roots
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
    let written_roots = stack.pick(Vec::new(), |p| p.cleanup.roots.clone());
    let roots = roots(&written_roots.value)?;
    let shown = roots
        .iter()
        .map(|dir| PathBuf::from(dir.as_str()))
        .collect();
    add(
        entries,
        CleanupKey::Roots.key().into(),
        ConfigValue::Paths(shown),
        written_roots.layer,
    );
    Ok(CleanupSettings {
        mode: mode.value,
        idle_after: idle.value,
        max_hold: hold.value,
        keep,
        roots,
    })
}

/// The paths of `cleanup.roots` as directories to look in, each once.
fn roots(written: &[PathBuf]) -> Result<Vec<ScanDir>, SettingsError> {
    let mut dirs: Vec<ScanDir> = Vec::new();
    for path in written {
        let refused = |reason: String| {
            invalid(
                CleanupKey::Roots.key().into(),
                format!("{}: {reason}", path.display()),
            )
        };
        let spelled = keep_path(path).map_err(|error| refused(error.to_string()))?;
        let dir = ScanDir::new(spelled.as_str()).map_err(|error| refused(error.to_string()))?;
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    Ok(dirs)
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
