//! The health settings: which resources are watched, with which limits at
//! which levels, and what an alert runs.
//!
//! ```text
//!   [health] repeat_after                         one value, for every rule
//!   [health.disk]    path below recover_above hold on_alert      ──> Watched::Disk (slot Main)
//!   [health.disk.critical]  below recover_above hold? on_alert   ──> its second level
//!   [health.disks.<name>]   the fields of [health.disk]          ──> Watched::Disk (slot Named), one for each name
//!   [health.memory]       below recover_above hold on_alert      ──> Watched::Memory   (and [health.memory.critical])
//!   [health.swap]         above recover_below hold on_alert      ──> Watched::Swap     (and [health.swap.critical])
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
//! - The critical level is a table inside the rule's own, and exists only when
//!   some layer wrote it. A critical table with no rule around it is refused
//!   because the rule needs its own limits, naming those keys. Its `hold` is
//!   the rule's own hold unless a layer writes one. Its limits must lie past
//!   the rule's own ones (the entering limit strictly, the leaving limit not
//!   on the healthy side), which the domain says when it makes the rule
//!   ([`InvalidLadder`]); this module names the key and says it again.
//! - The rule is made by the constructor of its kind in the domain
//!   ([`Watched`]), which checks the limits; this module only names the key
//!   when the domain says no. The names of the keys are made by one function
//!   ([`key::health_rule`](super::key::health_rule)) from the thing, the level and the
//!   field, and the words of them are the domain's names ([`GaugeId::name`],
//!   [`Level::name`]).
//! - A disk is watched under a name: `disk` for `[health.disk]`, and
//!   `disk:<name>` for each `[health.disks.<name>]`. Two disks that name the
//!   same path (as text) are refused, naming the key of the later one: two
//!   rules about one place would alert twice about one shortage. Paths that
//!   reach the same volume by other spellings are not told apart (the volume
//!   is found at each reading, not now).
//! - An `on_alert` list is refused, naming the entry's key, when an entry's
//!   `min_interval` or `timeout` is zero or when two entries with terms do the
//!   same thing: the name of a reaction ([`ReactionKey`]) is made of the level
//!   and what it does, so two such entries of one level would share one
//!   record. An entry without terms keeps no record, so the same one may be
//!   written twice, as it always could; a `timeout` is not a term, so an entry
//!   with only a `timeout` is such an entry. The same reaction written for two
//!   levels is two reactions.
//! - `[[health.schedule]]` is a list that only a settings file writes and that
//!   is replaced as a whole. It is refused, naming the key of the field, when a
//!   name is used twice, or when [`Schedule::new`] says no: an `every` or a
//!   `timeout` of zero, or an empty `run`. A schedule does not need a rule:
//!   schedules are kept whether or not any resource is watched. The key
//!   `health.schedule` is listed only when some layer wrote it, as a rule's
//!   keys are.
//! - `health.env` is picked variable by variable across the layers, as a
//!   recipe's `env` is, and its names are the names a recipe's `env` accepts.
//! - A disk rule keeps the path the user wrote. Which volume holds it is
//!   found by the probe at each reading, so a volume that is mounted later is
//!   followed.

use std::collections::{BTreeMap, BTreeSet};

use super::key::{
    HEALTH_SCHEDULES, HealthKey, RuleField, ScheduleField, health_env, health_reaction,
    health_rule, health_schedule_field,
};
use super::layered::{Stack, add, invalid};
use super::partial::{PartialDisk, PartialLevel};
use super::{ConfigValue, Layer, PartialHealth, SettingEntry, SettingsError, Sourced};
use crate::domain::health::{
    Alarm, Conditioned, DiskName, DiskReaction, DiskSlot, Doing, GaugeId, InvalidLadder,
    InvalidSchedule, Level, Limit, LimitSide, ReactionKey, Schedule, StepSpec, Watched,
};
use crate::domain::ids::EnvName;
use crate::domain::job::CommandLine;
use crate::domain::time::Span;

/// How long a shortage is reported again after it was reported, when no layer
/// says.
const DEFAULT_REPEAT_AFTER_SECS: u64 = 900;

/// How long a shortage must last before it is reported, when no layer says.
const DEFAULT_HOLD_SECS: u64 = 60;

/// What the health check watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSettings {
    repeat_after: Span,
    env: BTreeMap<EnvName, String>,
    schedules: Vec<Schedule>,
    /// Everything that is watched, in the order of the names.
    watched: Vec<Watched>,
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

    /// The watch of the name `gauge`, when the user wrote one.
    pub fn get(&self, gauge: &GaugeId) -> Option<&Watched> {
        self.watched.iter().find(|watched| watched.id() == *gauge)
    }

    /// The disk rule of `[health.disk]`, when the user wrote one.
    pub fn disk(&self) -> Option<&Watched> {
        self.get(&GaugeId::Disk(DiskSlot::Main))
    }

    /// The memory rule, when the user wrote one.
    pub fn memory(&self) -> Option<&Watched> {
        self.get(&GaugeId::Memory)
    }

    /// The swap rule, when the user wrote one.
    pub fn swap(&self) -> Option<&Watched> {
        self.get(&GaugeId::Swap)
    }

    /// Everything that is watched, in the order of the names: the disks, the
    /// main one first, then memory, then swap. Empty when no rule was
    /// written.
    pub fn watches(&self) -> Vec<Watched> {
        self.watched.clone()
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

/// Where one level of a rule is in a layer's [`PartialHealth`], and what its
/// values are called.
struct LevelSource<'a, R> {
    /// What is watched.
    gauge: &'a GaugeId,
    /// Which level.
    level: Level,
    /// What a layer wrote of a level, when it wrote the table of it.
    written: &'a dyn Fn(&PartialHealth, Level) -> Option<PartialLevel<R>>,
    /// The holding time when no layer writes one, and the layer it came from
    /// (the first level's hold, with its own origin, for a later level).
    default_hold: Sourced<Span>,
    /// How the reactions are listed in `config show`.
    listed: fn(Vec<Conditioned<R>>) -> ConfigValue,
}

/// The key of a field of a level.
fn key_of<R>(source: &LevelSource<'_, R>, field: RuleField) -> String {
    health_rule(source.gauge, Some(source.level), field)
}

/// One level of a rule, picked across the layers, and listed.
fn merge_level<R: Doing + Clone>(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    source: &LevelSource<'_, R>,
) -> Result<(StepSpec<R>, Sourced<Span>), SettingsError> {
    let written = |p: &super::PartialSettings| (source.written)(&p.health, source.level);
    let enter_key = key_of(source, RuleField::Enter);
    let leave_key = key_of(source, RuleField::Leave);
    let enter = required(
        stack.pick_opt(None, |p| written(p).and_then(|level| level.enter)),
        &enter_key,
    )?;
    let leave = required(
        stack.pick_opt(None, |p| written(p).and_then(|level| level.leave)),
        &leave_key,
    )?;
    let mut hold = stack.pick(source.default_hold.value, |p| {
        written(p).and_then(|l| l.hold)
    });
    if hold.layer == Layer::Default {
        hold.layer = source.default_hold.layer;
    }
    let reactions: Sourced<Vec<Conditioned<R>>> =
        stack.pick(Vec::new(), |p| written(p).and_then(|level| level.on_alert));
    let alarm = Alarm {
        gauge: source.gauge.clone(),
        level: source.level,
    };
    check_reactions(&alarm, &reactions.value)?;
    add(
        entries,
        enter_key,
        ConfigValue::Size(enter.value),
        enter.layer,
    );
    add(
        entries,
        leave_key,
        ConfigValue::Size(leave.value),
        leave.layer,
    );
    add(
        entries,
        key_of(source, RuleField::Hold),
        ConfigValue::Span(hold.value),
        hold.layer,
    );
    add(
        entries,
        key_of(source, RuleField::OnAlert),
        (source.listed)(reactions.value.clone()),
        reactions.layer,
    );
    Ok((
        StepSpec {
            enter: enter.value,
            leave: leave.value,
            hold: hold.value,
            reactions: reactions.value,
        },
        hold,
    ))
}

/// Says that the domain refused the levels of a rule, naming the key of the
/// limit that is wrong.
fn ladder_error(gauge: &GaugeId, error: &InvalidLadder) -> SettingsError {
    let (level, side) = error.at();
    let field = match side {
        LimitSide::Enter => RuleField::Enter,
        LimitSide::Leave => RuleField::Leave,
    };
    invalid(health_rule(gauge, Some(level), field), error.to_string())
}

/// The limits the first level of a rule as one layer wrote them, in the shape
/// of any level.
fn disk_level(
    h: &PartialHealth,
    slot: &DiskSlot,
    level: Level,
) -> Option<PartialLevel<DiskReaction>> {
    let table = disk_table(h, slot)?;
    match level {
        Level::Warning => Some(PartialLevel {
            enter: table.below,
            leave: table.recover_above,
            hold: table.hold,
            on_alert: table.on_alert.clone(),
        }),
        Level::Critical => table.critical.clone(),
    }
}

/// What a layer wrote of the disk of `slot`.
fn disk_table<'a>(h: &'a PartialHealth, slot: &DiskSlot) -> Option<&'a PartialDisk> {
    match slot {
        DiskSlot::Main => h.disk.as_ref(),
        DiskSlot::Named(name) => h.disks.get(name),
    }
}

fn memory_level(h: &PartialHealth, level: Level) -> Option<PartialLevel<CommandLine>> {
    let table = h.memory.as_ref()?;
    match level {
        Level::Warning => Some(PartialLevel {
            enter: table.below,
            leave: table.recover_above,
            hold: table.hold,
            on_alert: table.on_alert.clone(),
        }),
        Level::Critical => table.critical.clone(),
    }
}

fn swap_level(h: &PartialHealth, level: Level) -> Option<PartialLevel<CommandLine>> {
    let table = h.swap.as_ref()?;
    match level {
        Level::Warning => Some(PartialLevel {
            enter: table.above,
            leave: table.recover_below,
            hold: table.hold,
            on_alert: table.on_alert.clone(),
        }),
        Level::Critical => table.critical.clone(),
    }
}

/// A disk that was merged: the watch, and the key and text of its path.
struct MergedDisk {
    watched: Watched,
    path_key: String,
    path: String,
}

fn merge_disk(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    slot: &DiskSlot,
    repeat_after: Span,
) -> Result<MergedDisk, SettingsError> {
    let gauge = GaugeId::Disk(slot.clone());
    let path_key = health_rule(&gauge, None, RuleField::Path);
    let path = required(
        stack.pick_opt(None, |p| {
            disk_table(&p.health, slot).and_then(|d| d.path.clone())
        }),
        &path_key,
    )?;
    if !path.value.is_absolute() {
        return Err(invalid(path_key, "must be an absolute path"));
    }
    add(
        entries,
        path_key.clone(),
        ConfigValue::Path(path.value.clone()),
        path.layer,
    );
    let read = |h: &PartialHealth, level: Level| disk_level(h, slot, level);
    let level_of = |level: Level| LevelSource {
        gauge: &gauge,
        level,
        written: &read,
        default_hold: Sourced {
            value: Span::from_secs(DEFAULT_HOLD_SECS),
            layer: Layer::Default,
        },
        listed: ConfigValue::Reactions,
    };
    let (warning, warning_hold) = merge_level(stack, entries, &level_of(Level::Warning))?;
    let critical = if stack
        .partials()
        .any(|p| disk_table(&p.health, slot).is_some_and(|d| d.critical.is_some()))
    {
        let source = LevelSource {
            default_hold: warning_hold,
            ..level_of(Level::Critical)
        };
        Some(merge_level(stack, entries, &source)?.0)
    } else {
        None
    };
    let path_text = path.value.to_string_lossy().into_owned();
    let watched = Watched::disk(
        slot.clone(),
        path_text.clone(),
        warning,
        critical,
        repeat_after,
    )
    .map_err(|error| ladder_error(&gauge, &error))?;
    Ok(MergedDisk {
        watched,
        path_key,
        path: path_text,
    })
}

/// Refuses an `on_alert` list that cannot be run as written: an entry with a
/// `min_interval` of zero, which is no interval, and two entries with terms
/// that do the same thing, which a reaction's name ([`ReactionKey`]) cannot tell
/// apart. An entry without terms keeps no record and has no name to clash, so
/// it may be written as often as the user likes. Each is named by the key of
/// the entry.
fn check_reactions<D: Doing>(alarm: &Alarm, list: &[Conditioned<D>]) -> Result<(), SettingsError> {
    let key_at = |index| health_reaction(&alarm.gauge, Some(alarm.level), index);
    let mut seen: Vec<(ReactionKey, usize)> = Vec::new();
    for (index, reaction) in list.iter().enumerate() {
        if reaction.terms.min_interval == Some(Span::from_micros(0)) {
            return Err(invalid(
                format!("{}.min_interval", key_at(index)),
                "a length of time must be longer than zero",
            ));
        }
        if reaction.limit == Limit::Within(Span::from_micros(0)) {
            return Err(invalid(
                format!("{}.timeout", key_at(index)),
                "a length of time must be longer than zero",
            ));
        }
        if reaction.terms.is_unconditional() {
            continue;
        }
        let name = ReactionKey::of(alarm, &reaction.what);
        if let Some((_, first)) = seen.iter().find(|(known, _)| *known == name) {
            return Err(invalid(
                key_at(index),
                format!(
                    "it does the same as {}; a reaction is told from another by what it does, so write it once",
                    key_at(*first)
                ),
            ));
        }
        seen.push((name, index));
    }
    Ok(())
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

/// The constructor of a watch of memory or of swap.
type MakeCommandsWatch = fn(
    StepSpec<CommandLine>,
    Option<StepSpec<CommandLine>>,
    Span,
) -> Result<Watched, InvalidLadder>;

/// The rule of memory or of swap, which are made alike and differ in the
/// fields of the table they are read from.
fn merge_commands(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    gauge: &GaugeId,
    repeat_after: Span,
    written: fn(&PartialHealth, Level) -> Option<PartialLevel<CommandLine>>,
    make: MakeCommandsWatch,
) -> Result<Watched, SettingsError> {
    let level_of = |level: Level| LevelSource {
        gauge,
        level,
        written: &written,
        default_hold: Sourced {
            value: Span::from_secs(DEFAULT_HOLD_SECS),
            layer: Layer::Default,
        },
        listed: ConfigValue::Commands,
    };
    let (warning, warning_hold) = merge_level(stack, entries, &level_of(Level::Warning))?;
    let critical = if stack
        .partials()
        .any(|p| written(&p.health, Level::Critical).is_some())
    {
        let source = LevelSource {
            default_hold: warning_hold,
            ..level_of(Level::Critical)
        };
        Some(merge_level(stack, entries, &source)?.0)
    } else {
        None
    };
    make(warning, critical, repeat_after).map_err(|error| ladder_error(gauge, &error))
}

/// The entries of `health.schedule` as schedules, in the order written. A name
/// is used once, and each entry is made by [`Schedule::new`], which refuses a
/// zero interval or limit and an empty `run`; each refusal names the key of
/// the field.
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

/// The disks that are written, in the order of their names: the main one, then
/// the added ones.
fn written_disks(stack: &Stack<'_>) -> Vec<DiskSlot> {
    let main = stack
        .partials()
        .any(|p| p.health.disk.is_some())
        .then_some(DiskSlot::Main);
    let named: BTreeSet<DiskName> = stack
        .partials()
        .flat_map(|p| p.health.disks.keys().cloned())
        .collect();
    main.into_iter()
        .chain(named.into_iter().map(DiskSlot::Named))
        .collect()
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
    let mut watched = Vec::new();
    // The path of each disk, with the key it was written at: two rules about
    // one place are refused.
    let mut paths: Vec<(String, String)> = Vec::new();
    for slot in written_disks(stack) {
        let disk = merge_disk(stack, entries, &slot, repeat.value)?;
        if let Some((first, _)) = paths.iter().find(|(_, path)| *path == disk.path) {
            return Err(invalid(
                disk.path_key,
                format!(
                    "{:?} is the path of {first} too; two disks cannot watch the same path",
                    disk.path
                ),
            ));
        }
        paths.push((disk.path_key.clone(), disk.path.clone()));
        watched.push(disk.watched);
    }
    let written = |has: fn(&PartialHealth) -> bool| stack.partials().any(|p| has(&p.health));
    if written(|h| h.memory.is_some()) {
        watched.push(merge_commands(
            stack,
            entries,
            &GaugeId::Memory,
            repeat.value,
            memory_level,
            Watched::memory,
        )?);
    }
    if written(|h| h.swap.is_some()) {
        watched.push(merge_commands(
            stack,
            entries,
            &GaugeId::Swap,
            repeat.value,
            swap_level,
            Watched::swap,
        )?);
    }
    Ok(HealthSettings {
        repeat_after: repeat.value,
        env,
        schedules,
        watched,
    })
}
