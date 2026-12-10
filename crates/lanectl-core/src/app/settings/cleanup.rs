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
//!   work_budget  = 900         seconds the work of one workspace may take once held
//!   sweep_budget = 900         seconds a sweep may take once the workspaces are held for it
//!
//!   [[cleanup.targets]]        the work trees under `under` are cleaned by `tool`
//!   [[cleanup.sweeps]]         what to do about what belongs to no workspace: one of
//!   name = "caches", program = "/abs/program", args = [..], frees = "/abs/dir", blocked_by = ["gradle"]
//!   name = "caches", remove = ["8.12/transforms", ..], frees = "/abs/dir"     lanectl removes these itself
//!   name = "caches", empty = true, frees = "/abs/dir"                          lanectl empties the directory itself
//! ```
//!
//! # Invariants
//!
//! - `roots` is a list of absolute directories, and none is looked in by
//!   default (the list is empty): a cleaning then looks only at the workspaces
//!   lanectl has run a job in. A path that is not absolute, or is not UTF-8
//!   text, is refused naming `cleanup.roots`. Each path is written the same way
//!   a keep path is (no trailing separator, no `.` inside) and is listed once.
//!   A root that is, or lies in, a place the operating system protects
//!   ([`entrance`], asked with the [`Protection`] the adapter gave, the same
//!   judgement `census.scan` is refused by) is refused naming `cleanup.roots`,
//!   the root and the place: no walk enters such a place, so a root there
//!   would never be looked into. With the home not known nothing is refused.
//!   The layer that writes the list replaces the whole list of the layers
//!   below it, and it is written in the user's own settings file (settings are
//!   never read from a repository).
//!   What is looked for under a root, and how, is the
//!   [`WorkspaceFinder`](crate::app::ports::WorkspaceFinder)'s; a root that does
//!   not exist is not an error here (the cleaning says it could not be read).
//!
//! - `keep` is a list of absolute paths and nothing is kept by default. A path
//!   that is not absolute, or is not UTF-8 text, is refused naming
//!   `cleanup.keep`. Each path is written the same way as the one `lanectl
//!   keep` is given (no trailing separator, no `.` inside), so two spellings of
//!   one place are one keep. The layer that writes the list replaces the whole
//!   list of the layers below it, and it is written in the settings file. What
//!   each path means for a workspace is decided from the keeps when `clean` runs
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
//!   a whole by the layer that writes it, it is written in the settings file,
//!   and it is empty by default: a tool is never configured unless the user
//!   writes one.
//! - `sweeps` is a list of programs for what belongs to no workspace (a cache
//!   that every build system shares). Each entry has a `name` (a simple name,
//!   used once), a `program` (an absolute path, checked by the same function as
//!   a tool's), `args` (plain text: a marker of a tool's scope, `{workspace}` or
//!   `{place}`, is refused, because a sweep is given no directory), `frees` (the
//!   absolute directory of the volume it frees space on, written the way a keep
//!   is; it is required, and is used only to tell which volume, and as the
//!   directory the program starts in) and `blocked_by` (the recipes whose heavy
//!   processes stop it; left out it is every recipe, and a list is not empty and
//!   names only recipes there are, because a misspelt name would otherwise leave
//!   the sweep blocked by nothing it was meant to wait for). Each refusal names
//!   the key of the field (`cleanup.sweeps[0].frees`). An entry writes exactly
//!   one of `program`, `remove` (relative paths in `frees`, each a plain path
//!   with no `..`, no marker, none twice and none inside another; lanectl removes
//!   them itself) and `empty = true` (lanectl removes everything in `frees`
//!   itself); anything else is refused naming the entry (`cleanup.sweeps[0]`),
//!   `empty = false` naming `.empty`, `args` beside `remove` or `empty` naming
//!   `.args`, a bad entry naming `.remove[1]`, and a list that is empty, has a
//!   name twice or one inside another, or a marker, naming `.remove`
//!   (`sweep_action` reads which). The list is replaced as a
//!   whole by the layer that writes it, it is written in the settings file, and
//!   it is empty by default: a sweep is never configured unless the user writes
//!   one. An argument with `{volume}` makes a sweep that runs only for the
//!   volumes of a container store ([`ParsedSweep::parse`] judges the marker),
//!   and the sweeps are not kept here: `merge_cleanup` gives them back for
//!   the ledger to assign, so the one way to them is
//!   [`Settings::ledger`](super::Settings::ledger).
//! - `sweep_budget` is how long a sweep may take once the workspaces are held
//!   for it. It is picked and checked by the same function as `work_budget`:
//!   the same default, longer than zero, and with `timing.signal_grace` shorter
//!   than `cleanup.max_hold`, the refusal naming `cleanup.sweep_budget`.
//! - The directories a recipe removes are not here: they are the recipe's
//!   `artifacts` (`clean.dirs`), picked with the other keys of the recipe, and
//!   whether their time is trusted is the recipe's `output_clock`. A recipe's
//!   `clean.tool` is picked there too and checked by the same function as the
//!   tool of a target.

use std::path::{Path, PathBuf};

use super::key::{
    self, CleanupKey, SweepField, TargetField, TimingKey, ToolAt, ToolField, cleanup_target_field,
};
use super::layered::{Stack, add, invalid, protected_root_reason};
use super::{
    ConfigValue, LONGER_THAN_ZERO, Layer, PartialSettings, PartialSweep, PartialTarget,
    PartialTool, SettingEntry, SettingsError, Timing,
};
use crate::app::keep::keep_path;
use crate::domain::cleanup::{
    CleanMode, CleanTool, KeepPath, ParsedSweep, RemovalSpec, ScanDir, SweepAction, SweepDir,
    SweepEntry, TargetDir, TargetRule, ToolProgram,
};
use crate::domain::ids::RecipeName;
use crate::domain::protected::Protection;
use crate::domain::recipe::Recipes;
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
    sweep_budget: Span,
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

    /// How long a sweep may take, counted from the moment the workspaces were
    /// held for it: half of [`max_hold`](Self::max_hold) unless written (the
    /// same default and the same limit as [`work_budget`](Self::work_budget)),
    /// and always shorter than it.
    pub fn sweep_budget(&self) -> Span {
        self.sweep_budget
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

/// Puts the cleanup keys of the layers together. The sweeps are given back
/// beside the settings: they are the ledger's to assign (see
/// [`ledger`](super::holdings::ledger)), so the cleanup keeps none.
pub(super) fn merge_cleanup(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    timing: &Timing,
    recipes: &Recipes,
    protection: &Protection,
) -> Result<(CleanupSettings, Vec<ParsedSweep>), SettingsError> {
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
        return Err(invalid(CleanupKey::MaxHold.key().into(), LONGER_THAN_ZERO));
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
    let work_budget = merge_budget(
        stack,
        entries,
        CleanupKey::WorkBudget,
        |p| p.cleanup.work_budget,
        (hold.value, grace),
    )?;
    let sweep_budget = merge_budget(
        stack,
        entries,
        CleanupKey::SweepBudget,
        |p| p.cleanup.sweep_budget,
        (hold.value, grace),
    )?;
    let written_targets = stack.pick(Vec::new(), |p| p.cleanup.targets.clone());
    let targets = targets(&written_targets.value)?;
    add(
        entries,
        CleanupKey::Targets.key().into(),
        ConfigValue::Targets(targets.clone()),
        written_targets.layer,
    );
    let written_roots = stack.pick(Vec::new(), |p| p.cleanup.roots.clone());
    let roots = roots(&written_roots.value, protection)?;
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
    let written_sweeps = stack.pick(Vec::new(), |p| p.cleanup.sweeps.clone());
    let sweeps = sweeps(&written_sweeps.value, recipes)?;
    add(
        entries,
        CleanupKey::Sweeps.key().into(),
        ConfigValue::Sweeps(sweeps.clone()),
        written_sweeps.layer,
    );
    let settings = CleanupSettings {
        mode: mode.value,
        idle_after: idle.value,
        max_hold: hold.value,
        work_budget,
        sweep_budget,
        keep,
        roots,
        targets,
    };
    Ok((settings, sweeps))
}

/// A budget (`cleanup.work_budget`, `cleanup.sweep_budget`) of the layers put
/// together, and the entry that says which layer it came from. `hold` is
/// `cleanup.max_hold` and `grace` is `timing.signal_grace`. This is the one
/// function that picks and checks a budget, so both are held to the same
/// limit: longer than zero when written, and with the grace period shorter than
/// the hold.
fn merge_budget(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    key: CleanupKey,
    get: impl Fn(&PartialSettings) -> Option<Span>,
    (hold, grace): (Span, Span),
) -> Result<Span, SettingsError> {
    let budget = stack.pick(default_budget(hold, grace), get);
    let written = budget.layer != Layer::Default;
    if written && budget.value.as_micros() == 0 {
        return Err(invalid(key.key().into(), LONGER_THAN_ZERO));
    }
    if !leaves_room(budget.value, grace, hold) {
        return Err(invalid(
            key.key().into(),
            no_room(key, budget.value, grace, hold, written),
        ));
    }
    add(
        entries,
        key.key().into(),
        ConfigValue::Span(budget.value),
        budget.layer,
    );
    Ok(budget.value)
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
fn no_room(key: CleanupKey, budget: Span, grace: Span, hold: Span, written: bool) -> String {
    let (budget_key, hold_key, grace_key) = (
        key.key(),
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
pub(super) fn clean_tool(
    at: ToolAt<'_>,
    written: &PartialTool,
) -> Result<CleanTool, SettingsError> {
    let program = tool_program(at.field(ToolField::Program), &written.program)?;
    CleanTool::new(program, written.args.clone(), written.scope)
        .map_err(|error| invalid(at.field(ToolField::Args), error.to_string()))
}

/// The program of a tool or of a sweep, checked: an absolute path of valid
/// UTF-8 text (a bare name would be looked up through `PATH`, which the daemon
/// and a shell resolve differently, and a relative path through the directory
/// it is started in). `key` is the key of the program, which the refusal
/// names. This is the one check of a program, for a tool, for a sweep and for
/// the engine of a container store.
pub(super) fn tool_program(key: String, written: &Path) -> Result<ToolProgram, SettingsError> {
    if !written.is_absolute() {
        return Err(invalid(
            key,
            format!(
                "{}: must be an absolute path (a name looked up through PATH, or a path relative to anything, is refused)",
                written.display()
            ),
        ));
    }
    let Some(text) = written.to_str() else {
        return Err(invalid(key, "must be valid UTF-8"));
    };
    ToolProgram::new(text).map_err(|error| invalid(key, error.to_string()))
}

/// The entries of `cleanup.sweeps` as sweeps, in the order written. A name is
/// used once; the program is checked as a tool's is; `frees` is an absolute
/// directory written the way a keep is; `blocked_by`, when written, names at
/// least one recipe and only recipes there are (a name that is not one is
/// refused, because a typo would otherwise leave the sweep blocked by nothing
/// it was meant to wait for). Each refusal names the key of the field.
fn sweeps(written: &[PartialSweep], recipes: &Recipes) -> Result<Vec<ParsedSweep>, SettingsError> {
    let mut sweeps: Vec<ParsedSweep> = Vec::new();
    for (index, entry) in written.iter().enumerate() {
        let at = |field| key::cleanup_sweep_field(index, field);
        if sweeps.iter().any(|sweep| *sweep.name() == entry.name) {
            return Err(invalid(
                at(SweepField::Name),
                format!("{}: is named by an earlier entry", entry.name),
            ));
        }
        let action = sweep_action(index, entry)?;
        let refused_frees = |reason: String| {
            invalid(
                at(SweepField::Frees),
                format!("{}: {reason}", entry.frees.display()),
            )
        };
        let spelled = keep_path(&entry.frees).map_err(|error| refused_frees(error.to_string()))?;
        let frees =
            SweepDir::new(spelled.as_str()).map_err(|error| refused_frees(error.to_string()))?;
        let blocked_by = blocked_by(index, entry.blocked_by.as_deref(), recipes)?;
        // A marker is refused in what the sweep is made of: the arguments of a
        // program, the entries of a removal.
        let marker_at = match &action {
            SweepAction::Program { .. } => SweepField::Args,
            SweepAction::Remove(_) => SweepField::Remove,
        };
        let sweep = ParsedSweep::parse(entry.name.clone(), action, frees, blocked_by)
            .map_err(|error| invalid(at(marker_at), error.to_string()))?;
        sweeps.push(sweep);
    }
    Ok(sweeps)
}

/// What the entry at `index` of `cleanup.sweeps` does, from the one of
/// `program`, `remove` and `empty` it writes: a program with its arguments
/// (the program checked as a tool's is), the entries lanectl removes itself,
/// or the directory it empties itself. Not exactly one of the three is
/// refused naming the entry (`cleanup.sweeps[0]`); `empty = false` is refused
/// naming `.empty` (leave it out), arguments with `remove` or `empty` naming
/// `.args`, an entry that is not a relative path of plain names naming its
/// place (`.remove[1]`), and an empty list, a name written twice or one inside
/// another naming `.remove`. Whether an entry holds a marker is
/// [`ParsedSweep::parse`]'s, which the caller asks next.
fn sweep_action(index: usize, entry: &PartialSweep) -> Result<SweepAction, SettingsError> {
    let at = |field| key::cleanup_sweep_field(index, field);
    // `empty = false` is refused naming `.empty` whatever else is written: it
    // is never a way to say the sweep does not empty.
    if entry.empty == Some(false) {
        return Err(invalid(
            at(SweepField::Empty),
            "must be `true` (leave `empty` out to not empty the directory)",
        ));
    }
    let written = usize::from(entry.program.is_some())
        + usize::from(entry.remove.is_some())
        + usize::from(entry.empty.is_some());
    if written != 1 {
        return Err(invalid(
            key::cleanup_sweep(index),
            "must write exactly one of `program`, `remove` and `empty`",
        ));
    }
    if let Some(program) = &entry.program {
        let program = tool_program(at(SweepField::Program), program)?;
        return Ok(SweepAction::Program {
            program,
            args: entry.args.clone(),
        });
    }
    if !entry.args.is_empty() {
        return Err(invalid(
            at(SweepField::Args),
            "a sweep that removes is given no arguments (only a `program` has them)",
        ));
    }
    if let Some(listed) = &entry.remove {
        let mut entries = Vec::with_capacity(listed.len());
        for (position, raw) in listed.iter().enumerate() {
            let parsed = SweepEntry::parse(raw).map_err(|error| {
                invalid(
                    key::cleanup_sweep_remove_entry(index, position),
                    format!("{raw}: {error}"),
                )
            })?;
            entries.push(parsed);
        }
        let spec = RemovalSpec::entries(entries)
            .map_err(|error| invalid(at(SweepField::Remove), error.to_string()))?;
        return Ok(SweepAction::Remove(spec));
    }
    // Exactly one is written, it is neither `program` nor `remove`, and
    // `empty = false` was refused above: it is `empty = true`.
    Ok(SweepAction::Remove(RemovalSpec::Contents))
}

/// The recipes that stop the sweep at `index`: none named is every recipe.
fn blocked_by(
    index: usize,
    written: Option<&[RecipeName]>,
    recipes: &Recipes,
) -> Result<Vec<RecipeName>, SettingsError> {
    let key = key::cleanup_sweep_field(index, SweepField::BlockedBy);
    let Some(names) = written else {
        return Ok(Vec::new());
    };
    if names.is_empty() {
        return Err(invalid(
            key,
            "must name at least one recipe (leave `blocked_by` out for every recipe)",
        ));
    }
    let mut listed: Vec<RecipeName> = Vec::new();
    for name in names {
        if recipes.get(name).is_none() {
            return Err(invalid(key, format!("{name}: there is no such recipe")));
        }
        if !listed.contains(name) {
            listed.push(name.clone());
        }
    }
    Ok(listed)
}

/// The entries of `cleanup.targets` as rules, in the order written. A
/// directory is written the way a keep is and may not be named twice.
fn targets(written: &[PartialTarget]) -> Result<Vec<TargetRule>, SettingsError> {
    let mut rules: Vec<TargetRule> = Vec::new();
    for (index, target) in written.iter().enumerate() {
        let under_key = cleanup_target_field(index, TargetField::Under);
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
        let tool = clean_tool(ToolAt::Target(index), &target.tool)?;
        rules.push(TargetRule { under, tool });
    }
    Ok(rules)
}

/// The paths of `cleanup.roots` as directories to look in, each once. A root
/// that is, or lies in, a place `protection` keeps every walk out of is
/// refused naming `cleanup.roots`, the root and the place.
fn roots(written: &[PathBuf], protection: &Protection) -> Result<Vec<ScanDir>, SettingsError> {
    let mut dirs: Vec<ScanDir> = Vec::new();
    for path in written {
        let refused = |reason: String| {
            invalid(
                CleanupKey::Roots.key().into(),
                format!("{}: {reason}", path.display()),
            )
        };
        let spelled = keep_path(path).map_err(|error| refused(error.to_string()))?;
        if let Some(reason) = protected_root_reason(
            protection,
            Path::new(spelled.as_str()),
            "a cleaning",
            "a root",
        ) {
            return Err(refused(reason));
        }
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
