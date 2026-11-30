//! The environment as a value, and the layer its `LANECTL_*` variables write.
//!
//! ```text
//!   Environment ──layer──> LANECTL_DEFAULTS_* / LANECTL_TIMING_* / LANECTL_GUARD_MODE /
//!                          LANECTL_GUARD_STOP_SCOPE / LANECTL_GUARD_CONFIRM_AFTER /
//!                          LANECTL_HEALTH_REPEAT_AFTER /
//!                          LANECTL_CLEANUP_* ──values──> PartialSettings
//!                └─ any other LANECTL_* ──> nothing set (`warn_unknown` warns of it, when the
//!                                            process's own environment is read, and only then)
//!   Environment::settings_part ──> the variables that start with LANECTL_, by name
//! ```
//!
//! # Invariants
//!
//! - The variables and their keys are the table in [`config_toml`](super)'s
//!   module doc; the name of each variable is derived from its key by
//!   `variable`, and the keys come from
//!   [`settings::key`](crate::app::settings::key).
//! - An empty value is the same as an unset one.
//!
//! # Errors
//!
//! [`ConfigReadError::Parse`] with the variable's name as the origin, when
//! its value is not UTF-8 or not of the key's shape.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use super::values::{self, Problem, ValueError};
use super::{ConfigOrigin, ConfigReadError, locations};
use crate::app::settings::PartialSettings;
use crate::app::settings::key::{CleanupKey, DefaultsKey, GuardKey, HealthKey, TimingKey};
use crate::domain::ids::ResourceClass;
use crate::domain::job::Priority;

/// The environment variables lanectl reads, captured once so the functions
/// that use them take a value instead of reading the process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Environment {
    vars: BTreeMap<OsString, OsString>,
}

impl Environment {
    /// The environment of this process.
    pub fn from_process() -> Self {
        Self::from_pairs(std::env::vars_os())
    }

    /// An environment made of these pairs, for tests and embedders.
    pub fn from_pairs<K: Into<OsString>, V: Into<OsString>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self {
            vars: pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        }
    }

    /// The value of `name`; an empty value counts as unset.
    fn get(&self, name: &str) -> Option<&OsString> {
        self.vars
            .get(&OsString::from(name))
            .filter(|v| !v.is_empty())
    }

    /// The value of `name` as a path (or as text that is kept as it is); an
    /// empty value counts as unset.
    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.get(name).map(PathBuf::from)
    }

    /// The variables that can matter for the settings: every one whose name
    /// starts with `LANECTL_`, by name, as text. Which of them a setting is, or
    /// a place, or none, is what the reading of the env layer and the locations
    /// decide; this list is not a second table of them. A variable whose name or
    /// value is not text is left out: it is a setting of no key (a name that is
    /// not text cannot be `LANECTL_` and a key), and a value that is not text
    /// makes the reading of the env layer fail for a variable that sets a key,
    /// so a daemon that was started on one is not there to record it.
    pub fn settings_part(&self) -> Vec<(String, String)> {
        self.vars
            .iter()
            .filter_map(|(name, value)| Some((name.to_str()?, value.to_str()?)))
            .filter(|(name, _)| name.starts_with(PREFIX))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    fn text(&self, name: &str) -> Result<Option<&str>, ConfigReadError> {
        self.get(name)
            .map(|value| {
                value
                    .to_str()
                    .ok_or_else(|| parse_error(name, Problem::NotUnicode.at(name)))
            })
            .transpose()
    }
}

fn parse_error(variable: &str, error: ValueError) -> ConfigReadError {
    ConfigReadError::Parse {
        origin: ConfigOrigin::Env(variable.to_owned()),
        source: Box::new(error),
    }
}

/// The variables that place files rather than write a setting; they are read
/// by [`Locations`](super::Locations), not by this layer.
const PLACES: [&str; 2] = [locations::CONFIG_VAR, locations::STATE_VAR];

/// The variable that writes `key`: `LANECTL_` and the key in capitals with its
/// dots as underscores, so `timing.poll_interval` is
/// `LANECTL_TIMING_POLL_INTERVAL`. Deriving it keeps the variable and the key
/// from being spelt twice.
fn variable(key: &str) -> String {
    format!("{PREFIX}{}", key.replace('.', "_").to_uppercase())
}

/// What every variable lanectl reads starts with.
const PREFIX: &str = "LANECTL_";

fn is_known(name: &str) -> bool {
    let keys = DefaultsKey::ALL
        .iter()
        .map(|key| key.key())
        .chain(TimingKey::ALL.iter().map(|key| key.key()))
        .chain(
            GuardKey::ALL
                .iter()
                .filter(|key| key.in_environment())
                .map(|key| key.key()),
        )
        .chain(HealthKey::ALL.iter().map(|key| key.key()))
        .chain(
            CleanupKey::ALL
                .iter()
                .filter(|key| key.in_environment())
                .map(|key| key.key()),
        );
    PLACES.contains(&name) || keys.into_iter().any(|key| variable(key) == name)
}

/// Warns of each variable that starts with `LANECTL_` and is not one lanectl
/// reads. Reading the layer ([`layer`]) does not: it is read again, from a
/// record, by a reader that has nothing to say about the variables the
/// daemon had.
pub(super) fn warn_unknown(env: &Environment) {
    for name in env.vars.keys().filter_map(|name| name.to_str()) {
        if name.starts_with(PREFIX) && !is_known(name) {
            tracing::warn!(
                variable = name,
                "ignoring an environment variable lanectl does not know"
            );
        }
    }
}

/// What the `LANECTL_*` variables of `env` write.
pub(super) fn layer(env: &Environment) -> Result<PartialSettings, ConfigReadError> {
    let mut layer = PartialSettings::default();
    let class_key = DefaultsKey::Class.key();
    let class_variable = variable(class_key);
    if let Some(raw) = env.text(&class_variable)? {
        let class = values::name(class_key, raw, ResourceClass::new);
        layer.default_class = Some(class.map_err(|error| parse_error(&class_variable, error))?);
    }
    let priority_key = DefaultsKey::Priority.key();
    let priority_variable = variable(priority_key);
    if let Some(raw) = env.text(&priority_variable)? {
        let priority = raw.parse::<i8>().map_err(|_| {
            parse_error(
                &priority_variable,
                Problem::Priority(raw.to_owned()).at(priority_key),
            )
        })?;
        layer.default_priority = Some(Priority::new(priority));
    }
    for timing_key in TimingKey::ALL {
        let name = variable(timing_key.key());
        if let Some(raw) = env.text(&name)? {
            let span = values::seconds_text(timing_key.key(), raw)
                .map_err(|error| parse_error(&name, error))?;
            *timing_key.slot(&mut layer.timing) = Some(span);
        }
    }
    let mode_key = GuardKey::Mode.key();
    let mode_variable = variable(mode_key);
    if let Some(raw) = env.text(&mode_variable)? {
        let mode = values::guard_mode(mode_key, raw);
        layer.guard.mode = Some(mode.map_err(|error| parse_error(&mode_variable, error))?);
    }
    let scope_key = GuardKey::StopScope.key();
    let scope_variable = variable(scope_key);
    if let Some(raw) = env.text(&scope_variable)? {
        let scope = values::stop_scope(scope_key, raw);
        layer.guard.stop_scope = Some(scope.map_err(|error| parse_error(&scope_variable, error))?);
    }
    let confirm_key = GuardKey::ConfirmAfter.key();
    let confirm_variable = variable(confirm_key);
    if let Some(raw) = env.text(&confirm_variable)? {
        let span = values::seconds_text(confirm_key, raw)
            .map_err(|error| parse_error(&confirm_variable, error))?;
        layer.guard.confirm_after = Some(span);
    }
    let grace_key = GuardKey::StopGrace.key();
    let grace_variable = variable(grace_key);
    if let Some(raw) = env.text(&grace_variable)? {
        let span = values::seconds_text(grace_key, raw)
            .map_err(|error| parse_error(&grace_variable, error))?;
        layer.guard.stop_grace = Some(span);
    }
    let repeat_key = HealthKey::RepeatAfter.key();
    let repeat_variable = variable(repeat_key);
    if let Some(raw) = env.text(&repeat_variable)? {
        let span = values::seconds_text(repeat_key, raw)
            .map_err(|error| parse_error(&repeat_variable, error))?;
        layer.health.repeat_after = Some(span);
    }
    cleanup_layer(env, &mut layer)?;
    Ok(layer)
}

/// What the `LANECTL_CLEANUP_*` variables write.
fn cleanup_layer(env: &Environment, layer: &mut PartialSettings) -> Result<(), ConfigReadError> {
    let mode_key = CleanupKey::Mode.key();
    let mode_variable = variable(mode_key);
    if let Some(raw) = env.text(&mode_variable)? {
        let mode = values::clean_mode(mode_key, raw);
        layer.cleanup.mode = Some(mode.map_err(|error| parse_error(&mode_variable, error))?);
    }
    for (key, slot) in [
        (CleanupKey::IdleAfter, &mut layer.cleanup.idle_after),
        (CleanupKey::MaxHold, &mut layer.cleanup.max_hold),
        (CleanupKey::WorkBudget, &mut layer.cleanup.work_budget),
        (CleanupKey::SweepBudget, &mut layer.cleanup.sweep_budget),
    ] {
        let name = variable(key.key());
        if let Some(raw) = env.text(&name)? {
            let span =
                values::seconds_text(key.key(), raw).map_err(|error| parse_error(&name, error))?;
            *slot = Some(span);
        }
    }
    Ok(())
}
