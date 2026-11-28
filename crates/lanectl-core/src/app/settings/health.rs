//! The health settings: which resources are watched, with which limits, and
//! what an alert runs.
//!
//! ```text
//!   [health] repeat_after                         one value, for every rule
//!   [health.disk]    path below recover_above hold on_alert      ──> GaugeRule::Disk   + the path
//!   [health.memory]       below recover_above hold on_alert      ──> GaugeRule::Memory
//!   [health.swap]         above recover_below hold on_alert      ──> GaugeRule::Swap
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
//! - The disk rule keeps the path the user wrote. Which volume holds it is
//!   found by the probe at each reading, so a volume that is mounted later is
//!   followed.

use std::path::{Path, PathBuf};

use super::key::{HealthKey, RuleField, health_rule};
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, PartialHealth, SettingEntry, SettingsError, Sourced};
use crate::domain::health::{Bytes, DiskReaction, GaugeKind, GaugeRule, Subject};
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
    disk: Option<DiskWatch>,
    memory: Option<GaugeRule>,
    swap: Option<GaugeRule>,
}

impl HealthSettings {
    /// How long after a report, while a shortage lasts, it is reported again.
    pub fn repeat_after(&self) -> Span {
        self.repeat_after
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
    let reactions: Sourced<Vec<DiskReaction>> = stack.pick(Vec::new(), |p| {
        p.health.disk.as_ref().and_then(|d| d.on_alert.clone())
    });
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

fn merge_commands(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    kind: GaugeKind,
    get: fn(&PartialHealth) -> Option<Vec<CommandLine>>,
) -> Vec<CommandLine> {
    let commands = stack.pick(Vec::new(), |p| get(&p.health));
    add(
        entries,
        health_rule(kind, RuleField::OnAlert),
        ConfigValue::Commands(commands.value.clone()),
        commands.layer,
    );
    commands.value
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
    });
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
    });
    GaugeRule::swap(
        picked.enter,
        picked.leave,
        picked.hold,
        repeat_after,
        commands,
    )
    .map_err(|error| invalid(picked.leave_key, error.to_string()))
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
        disk,
        memory,
        swap,
    })
}
