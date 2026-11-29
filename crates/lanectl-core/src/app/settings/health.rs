//! The health settings: which resources are watched, with which limits, and
//! what an alert runs.
//!
//! ```text
//!   [health] repeat_after                         one value, for every rule
//!   [health.disk]    path below recover_above hold on_alert      ──> GaugeRule::Disk   + the path
//!   [health.memory]       below recover_above hold on_alert      ──> GaugeRule::Memory
//!   [health.swap]         above recover_below hold on_alert      ──> GaugeRule::Swap
//!   [health.env]     NAME = "value" ...                          ──> HealthSettings::env
//!   [[health.schedule]] name every when? timeout run            ──> Schedule (HealthSettings::schedules)
//!
//!   an on_alert entry: { do, argv?, when? = "always" | "quiet", min_interval? = seconds, timeout? = seconds } ──> Conditioned<..>
//!   a run entry:       { do = "command" | "clean", argv? }                                                      ──> ScheduledReaction
//!
//!   a table exists only when some layer wrote it; no table, no rule, nothing is read
//! ```
//!
//! # Invariants
//!
//! - By default nothing is watched: a resource is watched only when a layer
//!   wrote its table.
//! - Every key of a rule is picked across the layers like any other, and
//!   [`SettingsError::Invalid`] names the key that is wrong: a missing
//!   entering or leaving limit, a `path` that is not absolute, a `repeat_after`
//!   of zero, a leaving limit on the wrong side of the entering one. A `hold`
//!   of zero is allowed and alerts at the first short reading.
//! - The rule is made by the constructor of its kind in the domain, which
//!   checks the limits; this module only names the key when the domain says no.
//! - An `on_alert` list is refused, naming the entry's key, when an entry's
//!   `min_interval` or `timeout` is zero or when two entries with terms do the
//!   same thing: the name of a reaction ([`ReactionKey`]) is made of what it
//!   does, so two such entries would share one record. An entry without terms
//!   keeps no record, so the same one may be written twice, as it always could;
//!   a `timeout` is not a term, so an entry with only a `timeout` is such an
//!   entry.
//! - `[[health.schedule]]` is a list that only a settings file writes and that
//!   is replaced as a whole. It is refused, naming the key of the field, when a
//!   name is used twice, or when [`Schedule::new`] says no: an `every` or a
//!   `timeout` of zero, or an empty `run`. A schedule does not need a rule:
//!   schedules are kept whether or not any resource is watched. The key
//!   `health.schedule` is listed only when some layer wrote it, as a rule's
//!   keys are.
//! - `health.env` is picked variable by variable across the layers, as a
//!   recipe's `env` is, and its names are the names a recipe's `env` accepts.
//! - The disk rule keeps the path the user wrote. Which volume holds it is
//!   found by the probe at each reading, so a volume that is mounted later is
//!   followed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::key::{
    HEALTH_SCHEDULES, HealthKey, RuleField, ScheduleField, health_env, health_reaction,
    health_rule, health_schedule_field,
};
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, PartialHealth, SettingEntry, SettingsError, Sourced};
use crate::domain::health::{
    Bytes, Conditioned, DiskReaction, Doing, GaugeKind, GaugeRule, InvalidSchedule, Limit,
    ReactionKey, Schedule, Subject,
};
use crate::domain::ids::EnvName;
use crate::domain::job::CommandLine;
use crate::domain::time::Span;

/// How long a shortage is reported again after it was reported, when no layer
/// says.
const DEFAULT_REPEAT_AFTER_SECS: u64 = 900;

/// How long a shortage must last before it is reported, when no layer says.
const DEFAULT_HOLD_SECS: u64 = 60;

/// The disk rule and the path whose volume it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskWatch {
    path: PathBuf,
    rule: GaugeRule,
}

impl DiskWatch {
    /// The path whose volume is watched, as the user wrote it. It is absolute.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The rule.
    pub fn rule(&self) -> &GaugeRule {
        &self.rule
    }
}

/// One watched resource, with its rule, and the path when it is a disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch<'a> {
    /// The volume that holds `path`.
    Disk {
        /// A path on the volume, as the user wrote it.
        path: &'a Path,
        /// The rule for the disk.
        rule: &'a GaugeRule,
    },
    /// The memory available to programs.
    Memory {
        /// The rule for memory.
        rule: &'a GaugeRule,
    },
    /// The swap in use.
    Swap {
        /// The rule for swap.
        rule: &'a GaugeRule,
    },
}

impl<'a> Watch<'a> {
    /// The resource.
    pub fn kind(&self) -> GaugeKind {
        match self {
            Self::Disk { .. } => GaugeKind::DiskFree,
            Self::Memory { .. } => GaugeKind::MemoryAvailable,
            Self::Swap { .. } => GaugeKind::SwapUsed,
        }
    }

    /// The rule for it.
    pub fn rule(&self) -> &'a GaugeRule {
        match self {
            Self::Disk { rule, .. } | Self::Memory { rule } | Self::Swap { rule } => rule,
        }
    }

    /// What the rule is about: the state kept for this watch belongs to it
    /// only while the subject is the same ([`GaugeRecord::kept_for`]). The
    /// disk's path is the text of the settings file, which is always UTF-8.
    ///
    /// [`GaugeRecord::kept_for`]: crate::domain::health::GaugeRecord::kept_for
    pub fn subject(&self) -> Subject {
        match self {
            Self::Disk { path, .. } => Subject::Disk {
                path: path.to_string_lossy().into_owned(),
            },
            Self::Memory { .. } => Subject::Memory,
            Self::Swap { .. } => Subject::Swap,
        }
    }
}

/// What the health check watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSettings {
    repeat_after: Span,
    env: BTreeMap<EnvName, String>,
    schedules: Vec<Schedule>,
    disk: Option<DiskWatch>,
    memory: Option<GaugeRule>,
    swap: Option<GaugeRule>,
}

impl HealthSettings {
    /// The variables the commands of an alert get besides the environment of
    /// the daemon, which they are laid over. A cleaning's tools do not get
    /// them.
    pub fn env(&self) -> &BTreeMap<EnvName, String> {
        &self.env
    }

    /// How long after a report, while a shortage lasts, it is reported again.
    pub fn repeat_after(&self) -> Span {
        self.repeat_after
    }

    /// The schedules, in the order written. Empty when none was written.
    pub fn schedules(&self) -> &[Schedule] {
        &self.schedules
    }

    /// The disk rule, when the user wrote one.
    pub fn disk(&self) -> Option<&DiskWatch> {
        self.disk.as_ref()
    }

    /// The memory rule, when the user wrote one.
    pub fn memory(&self) -> Option<&GaugeRule> {
        self.memory.as_ref()
    }

    /// The swap rule, when the user wrote one.
    pub fn swap(&self) -> Option<&GaugeRule> {
        self.swap.as_ref()
    }

    /// Every watched resource, in the order of [`GaugeKind::ALL`]. Empty when
    /// no rule was written.
    pub fn watches(&self) -> Vec<Watch<'_>> {
        let disk = self.disk.as_ref().map(|watch| Watch::Disk {
            path: watch.path.as_path(),
            rule: &watch.rule,
        });
        let memory = self.memory.as_ref().map(|rule| Watch::Memory { rule });
        let swap = self.swap.as_ref().map(|rule| Watch::Swap { rule });
        [disk, memory, swap].into_iter().flatten().collect()
    }
}

/// A key a rule needs and a layer did not write.
fn required<T>(picked: Sourced<Option<T>>, key: &str) -> Result<Sourced<T>, SettingsError> {
    match picked.value {
        Some(value) => Ok(Sourced {
            value,
            layer: picked.layer,
        }),
        None => Err(invalid(key.to_owned(), "a rule for this resource needs it")),
    }
}

/// The limits and the holding time of one resource, picked across the layers.
struct Picked {
    enter: Bytes,
    leave: Bytes,
    hold: Span,
    leave_key: String,
}

/// Where each field of one resource's rule is in a layer's [`PartialHealth`].
struct Fields {
    enter: fn(&PartialHealth) -> Option<Bytes>,
    leave: fn(&PartialHealth) -> Option<Bytes>,
    hold: fn(&PartialHealth) -> Option<Span>,
}

fn merge_limits(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    kind: GaugeKind,
    fields: &Fields,
) -> Result<Picked, SettingsError> {
    let enter_key = health_rule(kind, RuleField::Enter);
    let leave_key = health_rule(kind, RuleField::Leave);
    let hold_key = health_rule(kind, RuleField::Hold);
    let enter = required(
        stack.pick_opt(None, |p| (fields.enter)(&p.health)),
        &enter_key,
    )?;
    let leave = required(
        stack.pick_opt(None, |p| (fields.leave)(&p.health)),
        &leave_key,
    )?;
    let hold = stack.pick(Span::from_secs(DEFAULT_HOLD_SECS), |p| {
        (fields.hold)(&p.health)
    });
    add(
        entries,
        enter_key,
        ConfigValue::Size(enter.value),
        enter.layer,
    );
    add(
        entries,
        leave_key.clone(),
        ConfigValue::Size(leave.value),
        leave.layer,
    );
    add(entries, hold_key, ConfigValue::Span(hold.value), hold.layer);
    Ok(Picked {
        enter: enter.value,
        leave: leave.value,
        hold: hold.value,
        leave_key,
    })
}

fn merge_disk(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    repeat_after: Span,
) -> Result<DiskWatch, SettingsError> {
    let kind = GaugeKind::DiskFree;
    let path_key = health_rule(kind, RuleField::Path);
    let path = required(
        stack.pick_opt(None, |p| {
            p.health.disk.as_ref().and_then(|d| d.path.clone())
        }),
        &path_key,
    )?;
    if !path.value.is_absolute() {
        return Err(invalid(path_key, "must be an absolute path"));
    }
    add(
        entries,
        path_key,
        ConfigValue::Path(path.value.clone()),
        path.layer,
    );
    let picked = merge_limits(
        stack,
        entries,
        kind,
        &Fields {
            enter: |h| h.disk.as_ref().and_then(|d| d.below),
            leave: |h| h.disk.as_ref().and_then(|d| d.recover_above),
            hold: |h| h.disk.as_ref().and_then(|d| d.hold),
        },
    )?;
    let reactions: Sourced<Vec<Conditioned<DiskReaction>>> = stack.pick(Vec::new(), |p| {
        p.health.disk.as_ref().and_then(|d| d.on_alert.clone())
    });
    check_reactions(kind, &reactions.value)?;
    add(
        entries,
        health_rule(kind, RuleField::OnAlert),
        ConfigValue::Reactions(reactions.value.clone()),
        reactions.layer,
    );
    let rule = GaugeRule::disk(
        picked.enter,
        picked.leave,
        picked.hold,
        repeat_after,
        reactions.value,
    )
    .map_err(|error| invalid(picked.leave_key, error.to_string()))?;
    Ok(DiskWatch {
        path: path.value,
        rule,
    })
}

/// Refuses an `on_alert` list that cannot be run as written: an entry with a
/// `min_interval` of zero, which is no interval, and two entries with terms
/// that do the same thing, which a reaction's name ([`ReactionKey`]) cannot tell
/// apart. An entry without terms keeps no record and has no name to clash, so
/// it may be written as often as the user likes. Each is named by the key of
/// the entry.
fn check_reactions<D: Doing>(
    kind: GaugeKind,
    list: &[Conditioned<D>],
) -> Result<(), SettingsError> {
    let mut seen: Vec<(ReactionKey, usize)> = Vec::new();
    for (index, reaction) in list.iter().enumerate() {
        if reaction.terms.min_interval == Some(Span::from_micros(0)) {
            return Err(invalid(
                format!("{}.min_interval", health_reaction(kind, index)),
                "a length of time must be longer than zero",
            ));
        }
        if reaction.limit == Limit::Within(Span::from_micros(0)) {
            return Err(invalid(
                format!("{}.timeout", health_reaction(kind, index)),
                "a length of time must be longer than zero",
            ));
        }
        if reaction.terms.is_unconditional() {
            continue;
        }
        let name = ReactionKey::of(kind, &reaction.what);
        if let Some((_, first)) = seen.iter().find(|(known, _)| *known == name) {
            return Err(invalid(
                health_reaction(kind, index),
                format!(
                    "it does the same as {}; a reaction is told from another by what it does, so write it once",
                    health_reaction(kind, *first)
                ),
            ));
        }
        seen.push((name, index));
    }
    Ok(())
}

fn merge_commands(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    kind: GaugeKind,
    get: fn(&PartialHealth) -> Option<Vec<Conditioned<CommandLine>>>,
) -> Result<Vec<Conditioned<CommandLine>>, SettingsError> {
    let commands = stack.pick(Vec::new(), |p| get(&p.health));
    check_reactions(kind, &commands.value)?;
    add(
        entries,
        health_rule(kind, RuleField::OnAlert),
        ConfigValue::Commands(commands.value.clone()),
        commands.layer,
    );
    Ok(commands.value)
}

/// The variables of `[health.env]`, picked one by one across the layers like
/// a recipe's `env`.
fn merge_env(stack: &Stack<'_>, entries: &mut Vec<SettingEntry>) -> BTreeMap<EnvName, String> {
    let variables: BTreeSet<EnvName> = stack
        .partials()
        .flat_map(|partial| partial.health.env.keys().cloned())
        .collect();
    let mut env = BTreeMap::new();
    for variable in variables {
        let picked = stack.pick_opt(None, |p| p.health.env.get(&variable).cloned());
        if let Some(value) = picked.value {
            add(
                entries,
                health_env(&variable),
                ConfigValue::Text(value.clone()),
                picked.layer,
            );
            env.insert(variable, value);
        }
    }
    env
}

fn merge_memory(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    repeat_after: Span,
) -> Result<GaugeRule, SettingsError> {
    let kind = GaugeKind::MemoryAvailable;
    let picked = merge_limits(
        stack,
        entries,
        kind,
        &Fields {
            enter: |h| h.memory.as_ref().and_then(|m| m.below),
            leave: |h| h.memory.as_ref().and_then(|m| m.recover_above),
            hold: |h| h.memory.as_ref().and_then(|m| m.hold),
        },
    )?;
    let commands = merge_commands(stack, entries, kind, |h| {
        h.memory.as_ref().and_then(|m| m.on_alert.clone())
    })?;
    GaugeRule::memory(
        picked.enter,
        picked.leave,
        picked.hold,
        repeat_after,
        commands,
    )
    .map_err(|error| invalid(picked.leave_key, error.to_string()))
}

fn merge_swap(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    repeat_after: Span,
) -> Result<GaugeRule, SettingsError> {
    let kind = GaugeKind::SwapUsed;
    let picked = merge_limits(
        stack,
        entries,
        kind,
        &Fields {
            enter: |h| h.swap.as_ref().and_then(|s| s.above),
            leave: |h| h.swap.as_ref().and_then(|s| s.recover_below),
            hold: |h| h.swap.as_ref().and_then(|s| s.hold),
        },
    )?;
    let commands = merge_commands(stack, entries, kind, |h| {
        h.swap.as_ref().and_then(|s| s.on_alert.clone())
    })?;
    GaugeRule::swap(
        picked.enter,
        picked.leave,
        picked.hold,
        repeat_after,
        commands,
    )
    .map_err(|error| invalid(picked.leave_key, error.to_string()))
}

/// The entries of `health.schedule` as schedules, in the order written. A name
/// is used once, and each entry is made by [`Schedule::new`], which refuses a
/// zero interval or limit and an empty `run`; each refusal names the key of the
/// field.
fn merge_schedules(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<Vec<Schedule>, SettingsError> {
    let written = stack.pick(Vec::new(), |p| p.health.schedules.clone());
    let mut schedules: Vec<Schedule> = Vec::new();
    for (index, entry) in written.value.iter().enumerate() {
        let at = |field| health_schedule_field(index, field);
        if schedules.iter().any(|known| *known.name() == entry.name) {
            return Err(invalid(
                at(ScheduleField::Name),
                format!("{}: is named by an earlier entry", entry.name),
            ));
        }
        let schedule = Schedule::new(
            entry.name.clone(),
            entry.every,
            entry.when,
            entry.timeout,
            entry.run.clone(),
        )
        .map_err(|error| {
            let field = match error {
                InvalidSchedule::NoInterval => ScheduleField::Every,
                InvalidSchedule::NoTimeout => ScheduleField::Timeout,
                InvalidSchedule::NothingToRun => ScheduleField::Run,
            };
            invalid(at(field), error.to_string())
        })?;
        schedules.push(schedule);
    }
    // Like a rule's table, the key is there only when a layer wrote it: with
    // no schedule written, `config show` reads as it did before schedules.
    if stack.partials().any(|p| p.health.schedules.is_some()) {
        add(
            entries,
            HEALTH_SCHEDULES.into(),
            ConfigValue::Schedules(schedules.clone()),
            written.layer,
        );
    }
    Ok(schedules)
}

/// Puts the health keys of the layers together.
pub(super) fn merge_health(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<HealthSettings, SettingsError> {
    let repeat = stack.pick(Span::from_secs(DEFAULT_REPEAT_AFTER_SECS), |p| {
        p.health.repeat_after
    });
    let repeat_key = HealthKey::RepeatAfter.key();
    if repeat.value.as_micros() == 0 {
        return Err(invalid(
            repeat_key.into(),
            "a length of time must be longer than zero",
        ));
    }
    add(
        entries,
        repeat_key.into(),
        ConfigValue::Span(repeat.value),
        repeat.layer,
    );
    let env = merge_env(stack, entries);
    let schedules = merge_schedules(stack, entries)?;
    let written = |has: fn(&PartialHealth) -> bool| stack.partials().any(|p| has(&p.health));
    let disk = if written(|h| h.disk.is_some()) {
        Some(merge_disk(stack, entries, repeat.value)?)
    } else {
        None
    };
    let memory = if written(|h| h.memory.is_some()) {
        Some(merge_memory(stack, entries, repeat.value)?)
    } else {
        None
    };
    let swap = if written(|h| h.swap.is_some()) {
        Some(merge_swap(stack, entries, repeat.value)?)
    } else {
        None
    };
    Ok(HealthSettings {
        repeat_after: repeat.value,
        env,
        schedules,
        disk,
        memory,
        swap,
    })
}
