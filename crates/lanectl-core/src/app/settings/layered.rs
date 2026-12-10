//! Putting the layers together: the defaults, then the file, the environment and
//! the command line, each key taking the value of the last layer that wrote it.
//!
//! ```text
//!   Stack::pick(default, getter)
//!        default ──> file's value? ──> env's value? ──> args' value?   the last one found wins
//!                                                                     and is returned with its Layer
//!
//!   merge_defaults / merge_timing / merge_lanes / merge_recipes / merge_guard / merge_health / merge_daemon
//!        each picks every key it owns, checks the value, and adds one SettingEntry
//! ```
//!
//! # Invariants
//!
//! - Every pick starts from the built-in default, so a key no layer wrote is
//!   reported as [`Layer::Default`].
//! - A value is checked after the layers are merged, not before: a bad value
//!   that a later layer overrides is not an error.

use std::collections::BTreeSet;
use std::path::Path;

use super::cleanup::{clean_tool, merge_cleanup};
use super::daemon::merge_daemon;
use super::health::merge_health;
use super::hold::merge_max_hold;
use super::holdings::merge_holdings;
use super::key::{self, DefaultsKey, GuardKey, TimingKey, ToolAt};
use super::notify::merge_notify;
use super::worktrees::merge_worktrees;
use super::{
    ConfigValue, GuardSettings, LONGER_THAN_ZERO, Layer, PartialSettings, PartialTool,
    SettingEntry, Settings, SettingsError, Sourced, SourcedSettings, Timing,
};
use crate::domain::census::{Entrance, Protection, entrance};
use crate::domain::cleanup::{ArtifactRule, CleanMeans, OutputClock};
use crate::domain::guard::{GuardMode, ProcessPattern, StopScope, check_value_flags};
use crate::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use crate::domain::job::Priority;
use crate::domain::lane::{Capacity, InvalidBurst, Lane, LaneKind};
use crate::domain::recipe::{Recipe, Recipes};
use crate::domain::time::Span;

/// The layers above the defaults, weakest first.
pub(super) struct Stack<'a>([(Layer, &'a PartialSettings); 3]);

impl Stack<'_> {
    /// The value of the last layer that wrote it, or `default`.
    pub(super) fn pick<T>(
        &self,
        default: T,
        get: impl Fn(&PartialSettings) -> Option<T>,
    ) -> Sourced<T> {
        let start = Sourced {
            value: default,
            layer: Layer::Default,
        };
        self.0
            .iter()
            .fold(start, |picked, (layer, partial)| match get(partial) {
                Some(value) => Sourced {
                    value,
                    layer: *layer,
                },
                None => picked,
            })
    }

    /// Like [`pick`](Self::pick) for a value that may be absent in every layer.
    pub(super) fn pick_opt<T>(
        &self,
        default: Option<T>,
        get: impl Fn(&PartialSettings) -> Option<T>,
    ) -> Sourced<Option<T>> {
        self.pick(default, |partial| get(partial).map(Some))
    }

    pub(super) fn partials(&self) -> impl Iterator<Item = &PartialSettings> {
        self.0.iter().map(|(_, partial)| *partial)
    }

    /// Each layer with what it wrote, weakest first.
    pub(super) fn layers(&self) -> impl Iterator<Item = (Layer, &PartialSettings)> {
        self.0.iter().map(|(layer, partial)| (*layer, *partial))
    }
}

pub(super) fn add(entries: &mut Vec<SettingEntry>, key: String, value: ConfigValue, layer: Layer) {
    entries.push(SettingEntry { key, value, layer });
}

pub(super) fn invalid(key: String, reason: impl Into<String>) -> SettingsError {
    SettingsError::Invalid {
        key,
        reason: reason.into(),
    }
}

/// Why `path` may not be a root a walk of the disk starts from: it is, or lies
/// in, a place `protection` keeps every walk out of. `walk` says who does not
/// enter ("a cleaning") and `root` what may not be there ("a root"). `None`
/// when the walk may start there (also when the home is not known).
pub(super) fn protected_root_reason(
    protection: &Protection,
    path: &Path,
    walk: &str,
    root: &str,
) -> Option<String> {
    match entrance(&protection.standing_of(path)) {
        Entrance::Protected(place) => Some(format!(
            "is or lies in {place} of the home directory, a place the operating system \
             protects: {walk} does not enter it, so {root} may not be or lie in it"
        )),
        Entrance::Open | Entrance::HomeUnknown => None,
    }
}

/// The lane every settings stack has, with no layer's help.
const BUILTIN_LANE: &str = "local";

/// The slots the built-in lane has of the built-in class.
const BUILTIN_CAPACITY: u32 = 1;

impl Settings {
    /// Puts the layers together into the settings the use cases run with.
    ///
    /// `file`, `env` and `args` are what each layer wrote, weakest first; the
    /// built-in defaults are below all three. The result says, for every key,
    /// which layer its value came from.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Invalid`] for a value that is out of range (a zero
    /// length of time, a capacity of zero, a burst below the capacity of its
    /// class or for a class with no capacity, a `timing.waiter_stale_after` or
    /// `timing.heartbeat_within` not longer than the interval it is checked
    /// at) or missing (a lane without a kind, a
    /// new recipe without a class); [`SettingsError::UnsupportedLaneKind`] for a
    /// lane that is not a local lane.
    pub fn layered(
        file: PartialSettings,
        env: PartialSettings,
        args: PartialSettings,
    ) -> Result<SourcedSettings, SettingsError> {
        Self::layered_with(Protection::NoPlaces, file, env, args)
    }

    /// [`layered`](Self::layered) for a machine that has places a walk of the
    /// disk must not enter: `protection` is what the adapter learned of them
    /// (the home directory, or that it could not be found), a scan root that is
    /// or lies in one is refused, and the settings keep it for every walk
    /// ([`Settings::protection`]). It is not a setting: no layer writes it, and
    /// `config show` does not list it.
    ///
    /// # Errors
    ///
    /// As [`layered`](Self::layered), and [`SettingsError::Invalid`] naming
    /// `census.scan` for a scan root, or `cleanup.roots` for a root, in a
    /// protected place.
    pub fn layered_with(
        protection: Protection,
        file: PartialSettings,
        env: PartialSettings,
        args: PartialSettings,
    ) -> Result<SourcedSettings, SettingsError> {
        let stack = Stack([
            (Layer::File, &file),
            (Layer::Env, &env),
            (Layer::Args, &args),
        ]);
        let mut entries = Vec::new();
        let (default_class, default_priority) = merge_defaults(&stack, &mut entries)?;
        let timing = merge_timing(&stack, &mut entries)?;
        let lanes = merge_lanes(&stack, &mut entries)?;
        let recipes = merge_recipes(&stack, &mut entries)?;
        let guard = merge_guard(&stack, &mut entries, &timing)?;
        let worktrees = merge_worktrees(&stack, &mut entries)?;
        let has_burst = lanes.iter().any(|lane| !lane.bursts().is_empty());
        let health = merge_health(&stack, &mut entries, &worktrees.names(), has_burst)?;
        let (cleanup, sweeps) =
            merge_cleanup(&stack, &mut entries, &timing, &recipes, &protection)?;
        let (ledger, census) = merge_holdings(&stack, &mut entries, sweeps, &protection)?;
        let notify = merge_notify(&stack, &mut entries)?;
        let daemon = merge_daemon(&stack, &mut entries);
        let max_hold = merge_max_hold(&stack, &mut entries)?;
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(SourcedSettings {
            settings: Settings {
                lanes,
                default_class,
                default_priority,
                timing,
                recipes,
                guard,
                health,
                cleanup,
                trees: worktrees,
                notify,
                daemon,
                ledger,
                census,
                max_hold,
                protection,
            },
            entries,
        })
    }
}

/// How long a build must be outside a lease before it is flagged, when no
/// layer says.
pub const DEFAULT_CONFIRM_AFTER: Span = Span::from_secs(15);

/// The program whose descendants the guard leaves alone, when no layer says.
const DEFAULT_EXEMPT_ANCESTOR: &str = "rust-analyzer";

fn default_exempt_ancestors() -> Result<Vec<ProcessPattern>, SettingsError> {
    let pattern = ProcessPattern::new(
        vec![DEFAULT_EXEMPT_ANCESTOR.to_owned()],
        Vec::new(),
        Vec::new(),
    )?;
    Ok(vec![pattern])
}

fn merge_guard(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    timing: &Timing,
) -> Result<GuardSettings, SettingsError> {
    let mode = stack.pick(GuardMode::Shadow, |p| p.guard.mode);
    let mode_value = ConfigValue::GuardMode(mode.value);
    add(entries, GuardKey::Mode.key().into(), mode_value, mode.layer);

    let tick = TimingKey::GuardTick.value(timing);
    let two_ticks = Span::from_micros(tick.as_micros().saturating_mul(2));
    // When no layer wrote it, the confirming time follows the tick instead of
    // failing a check the user never asked for.
    let default_confirm = DEFAULT_CONFIRM_AFTER.max(two_ticks);
    let confirm = stack.pick(default_confirm, |p| p.guard.confirm_after);
    let confirm_key = GuardKey::ConfirmAfter.key();
    if confirm.value.as_micros() == 0 {
        return Err(invalid(confirm_key.into(), LONGER_THAN_ZERO));
    }
    // A build is flagged only when it was read as a stray at two rounds or
    // more. With less, one round that found a workspace in use for the first
    // time (a lease granted between the read of the known workspaces and the
    // write) could flag it.
    if confirm.value < two_ticks {
        return Err(invalid(
            confirm_key.into(),
            format!("must be at least twice {}", TimingKey::GuardTick.key()),
        ));
    }
    add(
        entries,
        confirm_key.into(),
        ConfigValue::Span(confirm.value),
        confirm.layer,
    );

    // How long a build that was asked to stop has to end before it is forced
    // to, when no layer says: the grace a child that `run` started has after
    // a signal, so the default of `timing.signal_grace`, written once there.
    let grace = stack.pick(Timing::default().signal_grace(), |p| p.guard.stop_grace);
    let grace_key = GuardKey::StopGrace.key();
    if grace.value.as_micros() == 0 {
        return Err(invalid(grace_key.into(), LONGER_THAN_ZERO));
    }
    add(
        entries,
        grace_key.into(),
        ConfigValue::Span(grace.value),
        grace.layer,
    );

    let exempt = stack.pick(default_exempt_ancestors()?, |p| {
        p.guard.exempt_ancestors.clone()
    });
    add(
        entries,
        GuardKey::ExemptAncestors.key().into(),
        ConfigValue::Processes(exempt.value.clone()),
        exempt.layer,
    );
    let scope = stack.pick(StopScope::Process, |p| p.guard.stop_scope);
    add(
        entries,
        GuardKey::StopScope.key().into(),
        ConfigValue::StopScope(scope.value),
        scope.layer,
    );
    Ok(GuardSettings {
        mode: mode.value,
        confirm_after: confirm.value,
        stop_grace: grace.value,
        exempt_ancestors: exempt.value,
        stop_scope: scope.value,
    })
}

fn merge_defaults(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<(ResourceClass, Priority), SettingsError> {
    let class = stack.pick(ResourceClass::builtin()?, |p| p.default_class.clone());
    let priority = stack.pick(Priority::default(), |p| p.default_priority);
    let class_value = ConfigValue::Class(class.value.clone());
    add(
        entries,
        DefaultsKey::Class.key().into(),
        class_value,
        class.layer,
    );
    let priority_value = ConfigValue::Priority(priority.value);
    add(
        entries,
        DefaultsKey::Priority.key().into(),
        priority_value,
        priority.layer,
    );
    Ok((class.value, priority.value))
}

fn merge_timing(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<Timing, SettingsError> {
    let mut timing = Timing::default();
    for key in TimingKey::ALL {
        let picked = stack.pick(key.value(&timing), |p| key.of(&p.timing));
        if picked.value.as_micros() == 0 {
            return Err(invalid(key.key().into(), LONGER_THAN_ZERO));
        }
        add(
            entries,
            key.key().into(),
            ConfigValue::Span(picked.value),
            picked.layer,
        );
        *key.value_mut(&mut timing) = picked.value;
    }
    // A waiting job is seen once per poll, and a running `run` renews its lease
    // once per heartbeat interval. A limit no longer than its interval would
    // drop every wait, or expire every lease held on heartbeats alone, before
    // its owner calls in again.
    check_longer(
        &timing,
        TimingKey::WaiterStaleAfter,
        TimingKey::PollInterval,
    )?;
    check_longer(
        &timing,
        TimingKey::HeartbeatWithin,
        TimingKey::HeartbeatInterval,
    )?;
    Ok(timing)
}

/// Refuses `limit` unless it is longer than `interval`.
fn check_longer(
    timing: &Timing,
    limit: TimingKey,
    interval: TimingKey,
) -> Result<(), SettingsError> {
    if interval.value(timing) >= limit.value(timing) {
        return Err(invalid(
            limit.key().into(),
            format!("must be longer than {}", interval.key()),
        ));
    }
    Ok(())
}

/// The names the built-in lane and class carry.
struct Builtin {
    lane: LaneName,
    class: ResourceClass,
}

fn merge_lanes(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<Vec<Lane>, SettingsError> {
    let builtin = Builtin {
        lane: LaneName::new(BUILTIN_LANE)?,
        class: ResourceClass::builtin()?,
    };
    let mut names: BTreeSet<LaneName> = stack
        .partials()
        .flat_map(|partial| partial.lanes.keys().cloned())
        .collect();
    names.insert(builtin.lane.clone());
    names
        .iter()
        .map(|name| merge_lane(stack, entries, name, &builtin))
        .collect()
}

fn merge_lane(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    name: &LaneName,
    builtin: &Builtin,
) -> Result<Lane, SettingsError> {
    let is_builtin = *name == builtin.lane;
    let default_kind = is_builtin.then_some(LaneKind::Local);
    let kind = stack.pick_opt(default_kind, |p| {
        p.lanes.get(name).and_then(|lane| lane.kind)
    });
    let key = key::lane_kind(name);
    let Some(kind_value) = kind.value else {
        return Err(invalid(key, "a lane needs a kind"));
    };
    if !matches!(kind_value, LaneKind::Local) {
        return Err(SettingsError::UnsupportedLaneKind {
            lane: name.clone(),
            kind: kind_value,
        });
    }
    add(entries, key, ConfigValue::Kind(kind_value), kind.layer);
    let capacities = merge_capacities(stack, entries, name, builtin)?;
    let bursts = merge_bursts(stack, entries, name, &capacities)?;
    Lane::new(name.clone(), kind_value, capacities, true)
        .with_bursts(bursts)
        .map_err(|error| burst_refused(name, &error))
}

/// The error of a burst the lane refused, at the key of that burst. The
/// checks are made in [`merge_bursts`] first with the same words, so this is
/// reached only if the two ever disagree.
fn burst_refused(name: &LaneName, error: &InvalidBurst) -> SettingsError {
    let class = match error {
        InvalidBurst::NoCapacity { class } | InvalidBurst::BelowCapacity { class, .. } => class,
    };
    invalid(key::lane_burst(name, class), error.to_string())
}

/// The bursts of lane `name`, each checked against the capacity of its class
/// in `capacities`: a burst is written only for a class with a capacity, and
/// it is at least that capacity. A burst equal to the capacity is allowed and
/// gives no slot above it.
fn merge_bursts(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    name: &LaneName,
    capacities: &[(ResourceClass, Capacity)],
) -> Result<Vec<(ResourceClass, Capacity)>, SettingsError> {
    let classes: BTreeSet<ResourceClass> = stack
        .partials()
        .filter_map(|partial| partial.lanes.get(name))
        .flat_map(|lane| lane.bursts.keys().cloned())
        .collect();
    let mut bursts = Vec::new();
    for class in classes {
        let picked = stack.pick_opt(None, |p| {
            p.lanes
                .get(name)
                .and_then(|lane| lane.bursts.get(&class))
                .copied()
        });
        let Some(slots) = picked.value else { continue };
        let key = key::lane_burst(name, &class);
        let capacity_key = key::lane_capacity(name, &class);
        let Some(capacity) = capacities
            .iter()
            .find(|(written, _)| *written == class)
            .map(|(_, capacity)| *capacity)
        else {
            return Err(invalid(
                key,
                format!("a burst needs a capacity of the same class ({capacity_key})"),
            ));
        };
        if slots < capacity.get() {
            return Err(invalid(
                key,
                format!(
                    "a burst must be at least the capacity ({capacity_key} = {})",
                    capacity.get()
                ),
            ));
        }
        let burst =
            Capacity::new(slots).map_err(|_| invalid(key.clone(), "a burst must be at least 1"))?;
        add(entries, key, ConfigValue::Capacity(burst), picked.layer);
        bursts.push((class, burst));
    }
    Ok(bursts)
}

fn merge_capacities(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    name: &LaneName,
    builtin: &Builtin,
) -> Result<Vec<(ResourceClass, Capacity)>, SettingsError> {
    let mut classes: BTreeSet<ResourceClass> = stack
        .partials()
        .filter_map(|partial| partial.lanes.get(name))
        .flat_map(|lane| lane.capacities.keys().cloned())
        .collect();
    if *name == builtin.lane {
        classes.insert(builtin.class.clone());
    }
    let mut capacities = Vec::new();
    for class in classes {
        let default = (*name == builtin.lane && class == builtin.class).then_some(BUILTIN_CAPACITY);
        let picked = stack.pick_opt(default, |p| {
            p.lanes
                .get(name)
                .and_then(|lane| lane.capacities.get(&class))
                .copied()
        });
        let Some(slots) = picked.value else { continue };
        let key = key::lane_capacity(name, &class);
        let capacity = Capacity::new(slots)
            .map_err(|_| invalid(key.clone(), "a capacity must be at least 1"))?;
        add(entries, key, ConfigValue::Capacity(capacity), picked.layer);
        capacities.push((class, capacity));
    }
    Ok(capacities)
}

fn merge_recipes(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<Recipes, SettingsError> {
    let builtin = Recipes::builtin();
    let names: BTreeSet<RecipeName> = builtin
        .iter()
        .map(|recipe| recipe.name().clone())
        .chain(
            stack
                .partials()
                .flat_map(|partial| partial.recipes.keys().cloned()),
        )
        .collect();
    let recipes = names
        .iter()
        .map(|name| merge_recipe(stack, entries, builtin.get(name), name))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Recipes::new(recipes))
}

fn merge_recipe(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    base: Option<&Recipe>,
    name: &RecipeName,
) -> Result<Recipe, SettingsError> {
    let detect = stack.pick_opt(base.map(|recipe| recipe.detect().to_vec()), |p| {
        p.recipes.get(name).and_then(|recipe| recipe.detect.clone())
    });
    let detect_value = detect.value.unwrap_or_default();
    let patterns = ConfigValue::Patterns(detect_value.clone());
    add(entries, key::recipe_detect(name), patterns, detect.layer);

    let class = stack.pick_opt(base.map(|recipe| recipe.class().clone()), |p| {
        p.recipes.get(name).and_then(|recipe| recipe.class.clone())
    });
    let key = key::recipe_class(name);
    let Some(class_value) = class.value else {
        return Err(invalid(key, "a recipe needs a class"));
    };
    add(
        entries,
        key,
        ConfigValue::Class(class_value.clone()),
        class.layer,
    );
    let env = merge_env(stack, entries, base, name);
    let heavy = merge_patterns(
        stack,
        entries,
        key::recipe_heavy(name),
        base.map(|recipe| recipe.heavy().to_vec()),
        (
            |recipe| recipe.heavy.clone(),
            |recipe| recipe.heavy_add.clone(),
        ),
        name,
    );
    let light = merge_patterns(
        stack,
        entries,
        key::recipe_light(name),
        base.map(|recipe| recipe.light().to_vec()),
        (
            |recipe| recipe.light.clone(),
            |recipe| recipe.light_add.clone(),
        ),
        name,
    );
    let daemons = merge_patterns(
        stack,
        entries,
        key::recipe_daemons(name),
        base.map(|recipe| recipe.daemons().to_vec()),
        (|recipe| recipe.daemons.clone(), |_| None),
        name,
    );
    let value_flags = stack.pick_opt(base.map(|recipe| recipe.value_flags().to_vec()), |p| {
        p.recipes
            .get(name)
            .and_then(|recipe| recipe.value_flags.clone())
    });
    let value_flags_value = value_flags.value.unwrap_or_default();
    check_value_flags(&value_flags_value)
        .map_err(|error| invalid(key::recipe_value_flags(name), error.to_string()))?;
    add(
        entries,
        key::recipe_value_flags(name),
        ConfigValue::Patterns(value_flags_value.clone()),
        value_flags.layer,
    );
    let clean = merge_clean(stack, base, name)?;
    add(
        entries,
        key::recipe_artifacts(name),
        ConfigValue::Artifacts(clean.means.dir_rules().to_vec()),
        clean.means_layer,
    );
    add(
        entries,
        ToolAt::Recipe(name).key(),
        ConfigValue::Tool(clean.means.tool().cloned()),
        clean.means_layer,
    );
    add(
        entries,
        key::recipe_output_clock(name),
        ConfigValue::OutputClock(clean.means.clock().unwrap_or_default()),
        clean.clock_layer,
    );
    let recipe = Recipe::new(name.clone(), detect_value, class_value, env);
    Ok(recipe
        .with_value_flags(value_flags_value)
        .with_patterns(heavy, daemons)
        .with_light(light)
        .with_clean(clean.means))
}

/// How a recipe's output is taken away once the layers are put together, and
/// which layer each part of it came from.
struct MergedClean {
    means: CleanMeans,
    /// The last layer that wrote the directory rules or the tool.
    means_layer: Layer,
    /// The last layer that wrote the clock or rewrote the means.
    clock_layer: Layer,
}

/// What the layers said of a recipe's means, so far.
enum Means<'a> {
    /// No layer wrote it: the built-in recipe's, or none.
    Base,
    /// The directory rules of the last layer that wrote them.
    Dirs(&'a [ArtifactRule]),
    /// The tool of the last layer that wrote it.
    Tool(&'a PartialTool),
    /// The last layer that wrote either wrote both.
    Both,
}

/// A recipe's means is replaced as a whole by the layer that writes its
/// directory rules (`artifacts`, also written `clean.dirs`) or its tool
/// (`clean.tool`), and the layers are checked after they are put together, so
/// a layer that wrote both is refused only if no layer above it rewrote the
/// means. The clock belongs to the directory rules: a layer that rewrites the
/// means sets it, to what it says or, when it says nothing, to
/// [`OutputClock::Untrusted`] (a tool has none, so the clock of the layers
/// below is dropped), and a layer that writes only the clock sets only that.
/// Without a layer that writes either, the clock is the built-in recipe's, or
/// `Untrusted` for a recipe of the user's own. A clock written for a recipe
/// that a tool cleans is refused naming `output_clock`.
fn merge_clean(
    stack: &Stack<'_>,
    base: Option<&Recipe>,
    name: &RecipeName,
) -> Result<MergedClean, SettingsError> {
    let mut means = Means::Base;
    let mut means_layer = Layer::Default;
    let mut clock: Option<OutputClock> = None;
    let mut clock_layer = Layer::Default;
    for (layer, partial) in stack.layers() {
        let Some(written) = partial.recipes.get(name) else {
            continue;
        };
        match (&written.artifacts, &written.tool) {
            (Some(_), Some(_)) => means = Means::Both,
            (Some(rules), None) => means = Means::Dirs(rules),
            (None, Some(tool)) => means = Means::Tool(tool),
            (None, None) => {
                if let Some(written_clock) = written.output_clock {
                    clock = Some(written_clock);
                    clock_layer = layer;
                }
                continue;
            }
        }
        means_layer = layer;
        clock = written.output_clock;
        clock_layer = layer;
    }
    let base_rules = base.map_or(&[][..], |recipe| recipe.clean().dir_rules());
    let base_clock = base
        .and_then(|recipe| recipe.clean().clock())
        .unwrap_or_default();
    let merged = match means {
        Means::Both => {
            return Err(invalid(
                key::recipe_clean(name),
                "writes directory rules (`artifacts` or `clean.dirs`) and a tool (`clean.tool`) together; a recipe's output is taken away by one of them",
            ));
        }
        Means::Tool(tool) => {
            if clock.is_some() {
                return Err(invalid(
                    key::recipe_output_clock(name),
                    "a recipe cleaned by a tool has no output clock: lanectl cannot read the time of what a tool removes",
                ));
            }
            CleanMeans::Tool(clean_tool(ToolAt::Recipe(name), tool)?)
        }
        Means::Dirs(rules) => {
            CleanMeans::dirs(rules.to_vec(), clock.unwrap_or(OutputClock::Untrusted))
        }
        Means::Base => CleanMeans::dirs(base_rules.to_vec(), clock.unwrap_or(base_clock)),
    };
    Ok(MergedClean {
        means: merged,
        means_layer,
        clock_layer,
    })
}

/// What a layer wrote of one list of patterns of a recipe.
type Written = fn(&super::PartialRecipe) -> Option<Vec<ProcessPattern>>;

/// One list of process patterns of a recipe, the one place the layers are put
/// together for them. The layers are folded weakest first, starting from the
/// built-in list: a layer that writes the list (`get`) replaces what the layers
/// below it made, and then adds what it wrote to add (`add`). So a later
/// layer's replacement drops an earlier layer's additions, and a layer that
/// writes both gets its own list with its own additions after it. The layer
/// shown for the key is the last one that wrote either.
fn merge_patterns(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    key: String,
    base: Option<Vec<ProcessPattern>>,
    (get, add_to): (Written, Written),
    name: &RecipeName,
) -> Vec<ProcessPattern> {
    let mut patterns = base.unwrap_or_default();
    let mut layer = Layer::Default;
    for (written_in, partial) in stack.layers() {
        let Some(recipe) = partial.recipes.get(name) else {
            continue;
        };
        if let Some(replacing) = get(recipe) {
            patterns = replacing;
            layer = written_in;
        }
        if let Some(adding) = add_to(recipe) {
            patterns.extend(adding);
            layer = written_in;
        }
    }
    add(
        entries,
        key,
        ConfigValue::Processes(patterns.clone()),
        layer,
    );
    patterns
}

fn merge_env(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    base: Option<&Recipe>,
    name: &RecipeName,
) -> std::collections::BTreeMap<EnvName, String> {
    let mut variables: BTreeSet<EnvName> = stack
        .partials()
        .filter_map(|partial| partial.recipes.get(name))
        .flat_map(|recipe| recipe.env.keys().cloned())
        .collect();
    variables.extend(
        base.into_iter()
            .flat_map(|recipe| recipe.env().keys().cloned()),
    );
    let mut env = std::collections::BTreeMap::new();
    for variable in variables {
        let default = base.and_then(|recipe| recipe.env().get(&variable).cloned());
        let picked = stack.pick_opt(default, |p| {
            p.recipes
                .get(name)
                .and_then(|recipe| recipe.env.get(&variable).cloned())
        });
        if let Some(value) = picked.value {
            let key = key::recipe_env(name, &variable);
            add(entries, key, ConfigValue::Text(value.clone()), picked.layer);
            env.insert(variable, value);
        }
    }
    env
}
