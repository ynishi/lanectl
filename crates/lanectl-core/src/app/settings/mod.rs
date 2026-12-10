//! The settings the use cases run with, and the one place layers are put
//! together.
//!
//! Settings come in layers, each overriding the one before:
//!
//! ```text
//!   built-in defaults  <  settings file  <  LANECTL_* environment  <  command line
//!         │                     │                   │                    │
//!         │              PartialSettings     PartialSettings      PartialSettings
//!         │              (infra reads it)    (infra reads it)     (the command maps it)
//!         ▼                     ▼                   ▼                    ▼
//!         └──────────────── Settings::layered(file, env, args) ─────────────┘
//!                                          │
//!                       SourcedSettings { Settings, one entry per key with its Layer }
//!                                          │
//!                       the use cases take `Settings`; `config_show` takes the whole
//! ```
//!
//! A use case receives a [`Settings`] and knows nothing about files or the
//! environment. Reading text into [`PartialSettings`] belongs to the adapters
//! and the command; checking the values and choosing between layers belongs to
//! [`Settings::layered`] alone.
//!
//! # Invariants
//!
//! - The built-in defaults are written where the layers are put together, and
//!   nowhere else: one `local` lane with one `build` slot, the `build` class
//!   (named by [`ResourceClass::BUILTIN`]), priority 0 and the built-in
//!   recipes, with the lengths of time in [`Timing`]'s default, and a guard in
//!   `shadow` mode that confirms a build outside a lease after 15 s, or twice the guard
//!   tick when that is longer, and leaves the descendants of `rust-analyzer`
//!   alone. The guard stops nothing unless a layer writes `guard.mode` as
//!   `enforce`; when it does, a build asked to stop has `guard.stop_grace`
//!   (10 s unless written, longer than zero) to end before it is forced to.
//!   What it stops is the build alone (`guard.stop_scope = "process"`) unless a
//!   layer writes `"tree"`, which stops the processes below it too.
//! - The name of a key is spelt in [`key`] and nowhere else.
//! - A key written by more than one layer takes the value of the last layer,
//!   and [`SourcedSettings`] says which layer that was. Lanes, capacities,
//!   recipes and recipe variables are merged key by key, so a layer that sets
//!   one capacity leaves the other capacities as they were.
//! - Every lane is a local lane. A lane of another kind is refused, because
//!   nothing here can run work off the machine.
//! - Every length of time is greater than zero and every capacity is at least 1.
//! - A burst (`lanes.<name>.burst.<class>`) is written only for a class that
//!   has a capacity on that lane, and is at least that capacity; it is checked
//!   after the layers are merged, like every other value. No burst is written
//!   by default, so a lane gives no slot above its capacity unless a layer
//!   asks for it. A slot above a capacity is given only while the memory
//!   pressure is normal, so a lane that has a burst has the memory pressure
//!   watched, with the defaults when no layer wrote `[health.pressure]`.
//! - `guard.confirm_after` is at least twice `timing.guard_tick`, so a build
//!   is read as a stray at two rounds, at least, before it is flagged, and a
//!   workspace first used between two rounds cannot be flagged by one. A
//!   layer that wrote it is held to this; when no layer wrote it, its value is
//!   the longer of 15 s and twice the tick, so a longer tick alone is never an
//!   error.
//! - The recipes' `heavy` and `daemons` lists and `guard.exempt_ancestors`
//!   are replaced as a whole by the layer that writes them, never merged
//!   pattern by pattern.
//! - Nothing is watched by default. The health check reads a resource only
//!   when a layer wrote its table (`health.disk`, `health.memory`,
//!   `health.swap`, `health.pressure`; the memory pressure also when a lane
//!   has a burst), and `health.repeat_after` is 15 minutes unless written.
//!   A rule needs its two limits (and the disk its absolute `path`; the memory
//!   pressure has no limits, its stages are the domain's); its
//!   holding time is 60 s unless written and may be zero; its leaving limit
//!   is on the healthy side of its entering limit, or at it; its `on_alert`
//!   replaces as a whole and is empty unless written (the alert is then only
//!   recorded). `health.repeat_after` is longer than zero, and says only how
//!   often a lasting alert is said again. Each entry of an `on_alert` may
//!   carry `min_interval` (longer than zero), its cooldown; an entry without
//!   one runs at every round its level alerts. A `when` is refused: it was
//!   removed. Two entries with a `min_interval` in one list that do the same
//!   thing are refused, because such a reaction keeps a record under what it
//!   does; entries without one keep none and may repeat. `health.env`
//!   adds variables to the environment of the commands of every alert, picked
//!   by name across the layers like a recipe's `env`.
//! - `cleanup.max_hold` (30 minutes) is longer than zero and longer than
//!   `timing.signal_grace`, and `cleanup.keep` is a list of absolute paths,
//!   empty unless written (see the cleanup module). A recipe says nothing of
//!   what is removed: what may be reclaimed is `[space]`.
//! - No census runs unless the settings file writes `[census]`, read from the
//!   settings file only, never from the environment or from a repository.
//!   `census.scan` names at least one absolute directory that is not, and does
//!   not lie in, a place the operating system protects (what the adapter
//!   learned is given to [`Settings::layered_with`], and is no layer: `layered`
//!   knows no such place; the settings keep it as [`Settings::protection`] for
//!   every walk of the disk), `census.top` is from 1 to 1000, and
//!   `census.min_size` and `census.min_growth` are more than zero. The table
//!   is replaced as a whole by the layer that writes it.
//! - Nothing is pushed unless a rule is written. `notify.lookback` (7 days) and
//!   `notify.every` (5 seconds) are longer than zero; each `[[notify.push]]`
//!   entry has a name used once, kinds of events of the daemon that may be
//!   pushed, an absolute program and a time limit longer than zero (30 s unless
//!   written), or the settings are refused naming the key.
//! - Nothing is removed in a git worktree unless a project is written under
//!   `[worktrees.projects.<name>]` with `mode = "on"`, and nothing runs by
//!   itself unless a schedule is written (see the worktrees module). Those
//!   keys are merged by project name and by field.
//! - Nothing is reclaimed for space unless `[space]` is written (from the
//!   settings file only, replaced as a whole). Its root is the home unless
//!   written, its rules parse, its resources have names used once and at least
//!   one copy, the ages of a kind are in order, each name of `space.claims`
//!   is one of its resources, and its `recover_above` is the leaving limit of
//!   `[health.disk]` unless written (see the space module).
//! - A key that was removed (the cleaning of workspaces, the sweeps, the
//!   holdings, and a recipe's `artifacts`, `clean` and `output_clock`) is
//!   spelt in [`key::RemovedKey`] and [`key::RemovedRecipeKey`]: a reader that
//!   finds one refuses the layer, naming the `[space]` key that replaced it.
//! - `daemon.listen` is `127.0.0.1:0` unless written, and its host is
//!   127.0.0.1 or ::1 and nothing else (see the daemon module).
//!
//! # Errors
//!
//! [`SettingsError`] names the key that is wrong and what is wrong with it, or
//! the lane that has an unsupported kind.

mod census;
mod cleanup;
mod daemon;
mod entries;
mod error;
mod health;
mod hold;
pub mod key;
mod layered;
mod notify;
mod partial;
mod space;
mod timing;
mod worktrees;

pub use census::CensusSettings;
pub use cleanup::CleanupSettings;
pub use daemon::{DEFAULT_LISTEN, DaemonSettings, PartialDaemon};
pub use entries::{ConfigValue, SettingEntry};
pub use error::SettingsError;
pub use health::HealthSettings;
pub use hold::{DEFAULT_MAX_HOLD, HoldLimits, max_hold_key};
pub use layered::DEFAULT_CONFIRM_AFTER;
pub use notify::{
    DEFAULT_LOOKBACK, DEFAULT_PUSH_TIMEOUT, NotifySettings, PartialNotify, PartialPush,
};
pub use partial::{
    PartialAges, PartialCensus, PartialCleanup, PartialDisk, PartialGuard, PartialHealth,
    PartialLane, PartialLevel, PartialMemory, PartialPressure, PartialProcesses, PartialProject,
    PartialRecipe, PartialResource, PartialSchedule, PartialSettings, PartialSpace, PartialStage,
    PartialSwap, PartialWorktrees,
};
pub use space::SpaceSettings;
pub use timing::{PartialTiming, Timing};
pub use worktrees::{DEFAULT_GIT, DEFAULT_GRACE, WorktreesSettings};

use crate::domain::guard::{GuardMode, GuardPolicy, ProcessPattern, StopScope};
use crate::domain::ids::ResourceClass;
use crate::domain::job::Priority;
use crate::domain::lane::Lane;
use crate::domain::protected::Protection;
use crate::domain::recipe::Recipes;
use crate::domain::time::Span;

/// The reason given when a length of time that must be longer than zero is
/// zero.
const LONGER_THAN_ZERO: &str = "a length of time must be longer than zero";

/// A layer of settings, from the weakest to the strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Layer {
    /// The built-in defaults.
    Default,
    /// The user's settings file.
    File,
    /// A `LANECTL_*` environment variable.
    Env,
    /// An argument of the command line.
    Args,
}

impl Layer {
    /// The layer's name as shown by `config show`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::File => "file",
            Self::Env => "env",
            Self::Args => "args",
        }
    }
}

/// A value together with the layer it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sourced<T> {
    /// The value.
    pub value: T,
    /// The layer that set it.
    pub layer: Layer,
}

/// How the guard behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardSettings {
    mode: GuardMode,
    confirm_after: Span,
    stop_grace: Span,
    exempt_ancestors: Vec<ProcessPattern>,
    stop_scope: StopScope,
}

impl GuardSettings {
    /// What the guard does with what it sees.
    pub fn mode(&self) -> GuardMode {
        self.mode
    }

    /// How long a build must be judged outside a lease at every round before
    /// it is flagged. It is at least two `timing.guard_tick`.
    pub fn confirm_after(&self) -> Span {
        self.confirm_after
    }

    /// How long a build that was asked to stop has to end before it is forced
    /// to (the mode `enforce`).
    pub fn stop_grace(&self) -> Span {
        self.stop_grace
    }

    /// The programs whose descendants the guard leaves alone.
    pub fn exempt_ancestors(&self) -> &[ProcessPattern] {
        &self.exempt_ancestors
    }

    /// Whether a stray is stopped alone or with the processes below it.
    pub fn stop_scope(&self) -> StopScope {
        self.stop_scope
    }

    /// The mode, the confirming time and the grace as the domain takes them.
    pub fn policy(&self) -> GuardPolicy {
        GuardPolicy {
            mode: self.mode,
            confirm_after: self.confirm_after,
            stop_grace: self.stop_grace,
        }
    }
}

/// The settings a use case runs with.
#[derive(Debug, Clone)]
pub struct Settings {
    lanes: Vec<Lane>,
    default_class: ResourceClass,
    default_priority: Priority,
    timing: Timing,
    recipes: Recipes,
    guard: GuardSettings,
    health: HealthSettings,
    cleanup: CleanupSettings,
    trees: WorktreesSettings,
    notify: NotifySettings,
    daemon: DaemonSettings,
    census: Option<CensusSettings>,
    space: Option<SpaceSettings>,
    max_hold: HoldLimits,
    protection: Protection,
}

impl Settings {
    /// What every walk of the disk must keep out of on this machine, as the
    /// adapter learned it and gave it to [`Settings::layered_with`]. It is no
    /// setting: no layer writes it. A use case hands it to the port that walks.
    pub fn protection(&self) -> &Protection {
        &self.protection
    }

    /// How long a run of `class` may hold its slot (`max_hold.<class>`).
    pub fn max_hold(&self, class: &ResourceClass) -> crate::domain::queue::HoldLimit {
        self.max_hold.of(class)
    }

    /// The lanes, in name order.
    pub fn lanes(&self) -> &[Lane] {
        &self.lanes
    }

    /// The class of a job that neither a recipe nor an argument names.
    pub fn default_class(&self) -> &ResourceClass {
        &self.default_class
    }

    /// The priority of a job that is given none.
    pub fn default_priority(&self) -> Priority {
        self.default_priority
    }

    /// The lengths of time.
    pub fn timing(&self) -> &Timing {
        &self.timing
    }

    /// The recipes: the built-in ones and those the layers add.
    pub fn recipes(&self) -> &Recipes {
        &self.recipes
    }

    /// How the guard behaves.
    pub fn guard(&self) -> &GuardSettings {
        &self.guard
    }

    /// The resources the health check watches, and what it does about them.
    pub fn health(&self) -> &HealthSettings {
        &self.health
    }

    /// The keeps, and how long the hold of a removal lasts.
    pub fn cleanup(&self) -> &CleanupSettings {
        &self.cleanup
    }

    /// The projects whose worktrees may be removed, and the git to run.
    pub fn trees(&self) -> &WorktreesSettings {
        &self.trees
    }

    /// How far back a use of a place counts for telling its owners, and the
    /// commands events are pushed to.
    pub fn notify(&self) -> &NotifySettings {
        &self.notify
    }

    /// How the daemon is reached: the address its local server listens on.
    pub fn daemon(&self) -> &DaemonSettings {
        &self.daemon
    }

    /// The census of the largest directories; `None` unless the settings file
    /// writes `[census]`.
    pub fn census(&self) -> Option<&CensusSettings> {
        self.census.as_ref()
    }

    /// What a reclaim of space may take, and how much it wants; `None` unless
    /// the settings file writes `[space]`.
    pub fn space(&self) -> Option<&SpaceSettings> {
        self.space.as_ref()
    }
}

/// [`Settings`] with the layer each value came from.
#[derive(Debug, Clone)]
pub struct SourcedSettings {
    settings: Settings,
    entries: Vec<SettingEntry>,
}

/// The settings' own methods are those of the sourced settings, so a holder
/// of one value reads both the settings and where each came from.
impl std::ops::Deref for SourcedSettings {
    type Target = Settings;

    fn deref(&self) -> &Settings {
        &self.settings
    }
}

impl SourcedSettings {
    /// The settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The settings, giving up the layers.
    pub fn into_settings(self) -> Settings {
        self.settings
    }

    /// One entry per effective setting, in key order.
    pub fn entries(&self) -> &[SettingEntry] {
        &self.entries
    }

    /// The layer that set `key`; `None` when there is no such setting.
    pub fn layer_of(&self, key: &str) -> Option<Layer> {
        self.entries
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.layer)
    }
}
