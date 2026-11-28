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
//! - `work_budget` is how long the work of one workspace may take once its
//!   hold is taken. It is half of `max_hold` unless written (or, when
//!   `timing.signal_grace` is half of `max_hold` or more, half of what is left
//!   of it after the grace period), and longer than zero. A tool that is still
//!   running when the budget is over is asked to stop and killed
//!   `timing.signal_grace` later, and it must be gone before the hold ends, so
//!   `work_budget` plus `timing.signal_grace` is always shorter than
//!   `max_hold`; a value that is not is refused naming `cleanup.work_budget`,
//!   and the reason names `cleanup.max_hold` and `timing.signal_grace` too,
//!   because a `max_hold` no longer than `timing.signal_grace` is refused for
//!   whatever budget is written (there is none that fits) and either of the
//!   two is what the user may have to change. This is the one place it is
//!   checked, with every layer put together, so a budget is judged against the
//!   hold and the grace period of the layers above it as well as its own.
//! - `targets` is a list of `{ under, tool }` entries: the work trees at or
//!   below `under` are cleaned by the tool and not by the means of their
//!   recipes. `under` is an absolute path written like a keep, named once. A
//!   tool's program is an absolute path (a bare name, which `PATH` would
//!   resolve differently for the daemon and a shell, and a relative path are
//!   refused), and its arguments hold the marker of its scope (`{workspace}`
//!   for `scope = "workspace"`, `{place}` for `scope = "place"`) and not the
//!   other one; each refusal names the key of the entry. The list is replaced as
//!   a whole by the layer that writes it, the file is the only layer that can
//!   write it, and it is empty by default: a tool is never configured unless
//!   the user writes one.
//! - The directories a recipe removes are not here: they are the recipe's
//!   `artifacts` (`clean.dirs`), picked with the other keys of the recipe, and
//!   whether their time is trusted is the recipe's `output_clock`. A recipe's
//!   `clean.tool` is picked there too and checked by the same function as the
//!   tool of a target.

use std::path::PathBuf;

use super::key::{self, CleanupKey, TimingKey};
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, Layer, PartialTarget, PartialTool, SettingEntry, SettingsError, Timing};
use crate::app::keep::keep_path;
use crate::domain::cleanup::{
    CleanMode, CleanTool, KeepPath, ScanDir, TargetDir, TargetRule, ToolProgram,
};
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
    work_budget: Span,
    keep: Vec<KeepPath>,
    roots: Vec<ScanDir>,
    targets: Vec<TargetRule>,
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

    /// How long the work of one workspace may take, counted from the moment its
    /// hold was taken: half of [`max_hold`](Self::max_hold) unless written, and
    /// always shorter than it.
    pub fn work_budget(&self) -> Span {
        self.work_budget
    }

    /// The tools that clean the work trees under a directory, in the order
    /// written; each directory once. None by default.
    pub fn targets(&self) -> &[TargetRule] {
        &self.targets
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
    timing: &Timing,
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
    // The default budget leaves room for the grace period of a tool that is
    // asked to stop (see `default_budget`); a budget a layer wrote is held to
    // the same limit.
    let grace = timing.signal_grace();
    let budget = stack.pick(default_budget(hold.value, grace), |p| p.cleanup.work_budget);
    let written = budget.layer != Layer::Default;
    if written && budget.value.as_micros() == 0 {
        return Err(invalid(
            CleanupKey::WorkBudget.key().into(),
            "a length of time must be longer than zero",
        ));
    }
    if !leaves_room(budget.value, grace, hold.value) {
        return Err(invalid(
            CleanupKey::WorkBudget.key().into(),
            no_room(budget.value, grace, hold.value, written),
        ));
    }
    add(
        entries,
        CleanupKey::WorkBudget.key().into(),
        ConfigValue::Span(budget.value),
        budget.layer,
    );
    let written_targets = stack.pick(Vec::new(), |p| p.cleanup.targets.clone());
    let targets = targets(&written_targets.value)?;
    add(
        entries,
        CleanupKey::Targets.key().into(),
        ConfigValue::Targets(targets.clone()),
        written_targets.layer,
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
        work_budget: budget.value,
        keep,
        roots,
        targets,
    })
}

/// The budget when no layer wrote one: half of the hold, or, when that leaves
/// no room for `grace` before the hold ends (a `timing.signal_grace` of half
/// the hold or more), half of what is left of the hold after the grace period.
/// Nothing, when the hold is no longer than the grace period: no budget fits
/// then, and [`leaves_room`] says so.
fn default_budget(hold: Span, grace: Span) -> Span {
    let half = Span::from_micros(hold.as_micros() / 2);
    if leaves_room(half, grace, hold) {
        half
    } else {
        Span::from_micros(hold.as_micros().saturating_sub(grace.as_micros()) / 2)
    }
}

/// Whether the work budget, and the grace period a tool that is asked to stop
/// at its end is given before it is killed, are over before the hold ends: a
/// tool must not outlive the hold of its workspace.
fn leaves_room(budget: Span, grace: Span, hold: Span) -> bool {
    budget.as_micros().saturating_add(grace.as_micros()) < hold.as_micros()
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

/// Why the budget and the grace period do not fit in the hold. It names the
/// three keys that decide it, whichever of them the user has to change.
fn no_room(budget: Span, grace: Span, hold: Span, written: bool) -> String {
    let (budget_key, hold_key, grace_key) = (
        CleanupKey::WorkBudget.key(),
        CleanupKey::MaxHold.key(),
        TimingKey::SignalGrace.key(),
    );
    let how = if written {
        format!("write a shorter {budget_key}, lengthen {hold_key} or shorten {grace_key}")
    } else {
        format!(
            "{hold_key} is no longer than {grace_key}, so no {budget_key} fits (the default is the longest that does): lengthen {hold_key} or shorten {grace_key}"
        )
    };
    format!(
        "{} plus {grace_key} ({}) must be shorter than {hold_key} ({}): a tool is asked to stop when the budget is over and killed {grace_key} later, and it must be gone before its hold ends; {how}",
        seconds(budget),
        seconds(grace),
        seconds(hold),
    )
}

/// A tool as the settings write it, checked: the program is an absolute path
/// of valid UTF-8 text (a bare name would be looked up through `PATH`, which
/// the daemon and a shell resolve differently, and a relative path through the
/// directory it is started in), and the arguments hold the marker of the scope
/// and not the marker of the other one. `key` is the key of the tool, which
/// the refusal names.
pub(super) fn clean_tool(key: &str, written: &PartialTool) -> Result<CleanTool, SettingsError> {
    let program_key = format!("{key}.program");
    if !written.program.is_absolute() {
        return Err(invalid(
            program_key,
            format!(
                "{}: must be an absolute path (a name looked up through PATH, or a path relative to anything, is refused)",
                written.program.display()
            ),
        ));
    }
    let Some(text) = written.program.to_str() else {
        return Err(invalid(program_key, "must be valid UTF-8"));
    };
    let program =
        ToolProgram::new(text).map_err(|error| invalid(program_key.clone(), error.to_string()))?;
    CleanTool::new(program, written.args.clone(), written.scope)
        .map_err(|error| invalid(format!("{key}.args"), error.to_string()))
}

/// The entries of `cleanup.targets` as rules, in the order written. A
/// directory is written the way a keep is and may not be named twice.
fn targets(written: &[PartialTarget]) -> Result<Vec<TargetRule>, SettingsError> {
    let mut rules: Vec<TargetRule> = Vec::new();
    for (index, target) in written.iter().enumerate() {
        let under_key = format!("{}.under", key::cleanup_target(index));
        let refused = |reason: String| {
            invalid(
                under_key.clone(),
                format!("{}: {reason}", target.under.display()),
            )
        };
        let spelled = keep_path(&target.under).map_err(|error| refused(error.to_string()))?;
        let under = TargetDir::new(spelled.as_str()).map_err(|error| refused(error.to_string()))?;
        if rules.iter().any(|rule| rule.under == under) {
            return Err(refused("is named by an earlier entry".to_owned()));
        }
        let tool = clean_tool(&key::cleanup_target_tool(index), &target.tool)?;
        rules.push(TargetRule { under, tool });
    }
    Ok(rules)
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
