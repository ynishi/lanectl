//! The environment as a value, and the layer its `LANECTL_*` variables write.
//!
//! ```text
//!   key families (`settings::key`) ──reader per key──> readers() ──┬─ layer ──values──> PartialSettings
//!                                                                  ├─ is_known (and the two places)
//!                                                                  └─ environment_settings ──> EnvSetting
//!   Environment ──layer──> the variable of each key in readers() ──> PartialSettings
//!                └─ any other LANECTL_* ──> nothing set (`warn_unknown` warns of it, when the
//!                                            process's own environment is read, and only then)
//!   Environment::settings_part ──> the variables that start with LANECTL_, by name
//! ```
//!
//! # Invariants
//!
//! - Which keys a variable can write, and how each is read, is decided in one
//!   place: the `reader` of each family of keys, strung together by
//!   `readers()` (the one function that names the families). The reading
//!   ([`layer`]), the variables that are known and
//!   [`environment_settings`] all come from it; the name of each variable is
//!   derived from its key by `variable`, and the keys come from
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
use crate::app::settings::key::{
    CleanupKey, DaemonKey, DefaultsKey, GuardKey, HealthKey, RemovedKey, TimingKey,
};
use crate::domain::ids::ResourceClass;
use crate::domain::job::Priority;
use crate::domain::protected::{HomeDir, Protection};
use crate::domain::time::Span;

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

    /// What every walk of the disk must keep out of on this platform. A
    /// platform that has places in the home directory a walk must not enter
    /// (macOS) learns where the home is from `HOME`, and, when it is not an
    /// absolute path of valid UTF-8, says that it is not known; a platform that
    /// has none says so. The one place the platform is chosen for the walks,
    /// so that a walk and the settings are given the same value.
    pub fn protection(&self) -> Protection {
        #[cfg(lanectl_platform = "macos")]
        {
            self.home()
                .map_or(Protection::HomeUnknown, Protection::InHome)
        }
        #[cfg(lanectl_platform = "linux")]
        {
            Protection::NoPlaces
        }
        #[cfg(not(lanectl_platform))]
        {
            Protection::NoPlaces
        }
    }

    /// The home directory `HOME` names, when it is an absolute path of valid
    /// UTF-8.
    #[cfg_attr(not(lanectl_platform = "macos"), allow(dead_code))]
    fn home(&self) -> Option<HomeDir> {
        let home = self.path("HOME").filter(|home| home.is_absolute())?;
        HomeDir::new(home.to_str()?).ok()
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

/// A key that an environment variable can write, and the variable that does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvSetting {
    /// The key, such as `timing.poll_interval`.
    pub key: &'static str,
    /// The variable that writes it, such as `LANECTL_TIMING_POLL_INTERVAL`.
    pub variable: String,
}

/// Every key an environment variable can write, with its variable, in the
/// order the variables are read.
pub fn environment_settings() -> Vec<EnvSetting> {
    readers()
        .map(|(key, _)| EnvSetting {
            key,
            variable: variable(key),
        })
        .collect()
}

/// Reads the text of a variable into the layer. The error names the key.
type Reader = Box<dyn Fn(&str, &mut PartialSettings) -> Result<(), ValueError>>;

/// The keys an environment variable can write, each with its reader. The one
/// place that strings the families of keys together, in the order the
/// variables are read: what the layer reads, which variables are known and
/// what [`environment_settings`] lists all come from here. A family is added
/// by one line.
fn readers() -> impl Iterator<Item = (&'static str, Reader)> {
    family(DefaultsKey::ALL, DefaultsKey::key, defaults_reader)
        .chain(family(TimingKey::ALL, TimingKey::key, timing_reader))
        .chain(family(GuardKey::ALL, GuardKey::key, guard_reader))
        .chain(family(HealthKey::ALL, HealthKey::key, health_reader))
        .chain(family(CleanupKey::ALL, CleanupKey::key, cleanup_reader))
        .chain(family(DaemonKey::ALL, DaemonKey::key, daemon_reader))
}

/// The keys of one family that have a reader.
fn family<K: Copy, const N: usize>(
    all: [K; N],
    key: fn(K) -> &'static str,
    reader: fn(K) -> Option<Reader>,
) -> impl Iterator<Item = (&'static str, Reader)> {
    all.into_iter()
        .filter_map(move |one| Some((key(one), reader(one)?)))
}

fn reader(
    read: impl Fn(&str, &mut PartialSettings) -> Result<(), ValueError> + 'static,
) -> Option<Reader> {
    Some(Box::new(read))
}

/// A reader of a length of time in seconds, written to the field `slot` picks.
fn seconds(
    key: &'static str,
    slot: impl Fn(&mut PartialSettings) -> &mut Option<Span> + 'static,
) -> Option<Reader> {
    reader(move |raw, layer| {
        *slot(layer) = Some(values::seconds_text(key, raw)?);
        Ok(())
    })
}

fn defaults_reader(key: DefaultsKey) -> Option<Reader> {
    let name = key.key();
    match key {
        DefaultsKey::Class => reader(move |raw, layer| {
            layer.default_class = Some(values::name(name, raw, ResourceClass::new)?);
            Ok(())
        }),
        DefaultsKey::Priority => reader(move |raw, layer| {
            let priority = raw
                .parse::<i8>()
                .map_err(|_| Problem::Priority(raw.to_owned()).at(name))?;
            layer.default_priority = Some(Priority::new(priority));
            Ok(())
        }),
    }
}

fn timing_reader(key: TimingKey) -> Option<Reader> {
    match key {
        TimingKey::HeartbeatInterval
        | TimingKey::HeartbeatWithin
        | TimingKey::PollInterval
        | TimingKey::WaiterStaleAfter
        | TimingKey::WaitTimeout
        | TimingKey::SignalGrace
        | TimingKey::DaemonTick
        | TimingKey::GuardTick
        | TimingKey::ProbeTimeout
        | TimingKey::WaitNoticeEvery
        | TimingKey::BurstSettle => seconds(key.key(), move |layer| key.slot(&mut layer.timing)),
    }
}

fn guard_reader(key: GuardKey) -> Option<Reader> {
    let name = key.key();
    match key {
        GuardKey::Mode => reader(move |raw, layer| {
            layer.guard.mode = Some(values::guard_mode(name, raw)?);
            Ok(())
        }),
        GuardKey::StopScope => reader(move |raw, layer| {
            layer.guard.stop_scope = Some(values::stop_scope(name, raw)?);
            Ok(())
        }),
        GuardKey::ConfirmAfter => seconds(name, |layer| &mut layer.guard.confirm_after),
        GuardKey::StopGrace => seconds(name, |layer| &mut layer.guard.stop_grace),
        GuardKey::ExemptAncestors => None,
    }
}

fn health_reader(key: HealthKey) -> Option<Reader> {
    match key {
        HealthKey::RepeatAfter => seconds(key.key(), |layer| &mut layer.health.repeat_after),
    }
}

fn cleanup_reader(key: CleanupKey) -> Option<Reader> {
    let name = key.key();
    match key {
        CleanupKey::MaxHold => seconds(name, |layer| &mut layer.cleanup.max_hold),
    }
}

/// The variable of a key that was removed ([`RemovedKey`]) that `env` sets,
/// with the key, if any: the first in the order of [`RemovedKey::ALL`].
fn removed_variable(env: &Environment) -> Option<(String, RemovedKey)> {
    RemovedKey::ALL
        .into_iter()
        .map(|removed| (variable(removed.key()), removed))
        .find(|(name, _)| env.get(name).is_some())
}

fn daemon_reader(key: DaemonKey) -> Option<Reader> {
    let name = key.key();
    match key {
        DaemonKey::Listen => reader(move |raw, layer| {
            layer.daemon.listen = Some(values::listen_addr(name, raw)?);
            Ok(())
        }),
    }
}

/// Whether lanectl reads `name`: a place, a key a variable writes, or a key
/// that was removed (read only to be refused, so it is not warned of as one
/// lanectl does not know).
fn is_known(name: &str) -> bool {
    PLACES.contains(&name)
        || readers().any(|(key, _)| variable(key) == name)
        || RemovedKey::ALL
            .into_iter()
            .any(|removed| variable(removed.key()) == name)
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
    if let Some((name, removed)) = removed_variable(env) {
        return Err(parse_error(
            &name,
            values::removed(removed.key(), removed.instead()),
        ));
    }
    let mut layer = PartialSettings::default();
    for (key, read) in readers() {
        let name = variable(key);
        if let Some(raw) = env.text(&name)? {
            read(raw, &mut layer).map_err(|error| parse_error(&name, error))?;
        }
    }
    Ok(layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Settings;
    use crate::app::settings::Layer;

    /// A value the key accepts, that fits the others written with it.
    fn valid(key: &str) -> &'static str {
        match key {
            "defaults.class" => "server",
            "defaults.priority" => "7",
            "guard.mode" => "shadow",
            "guard.stop_scope" => "tree",
            "daemon.listen" => "127.0.0.1:0",
            "timing.heartbeat_within" | "timing.waiter_stale_after" | "guard.confirm_after" => {
                "100"
            }
            "cleanup.max_hold" => "1000",
            _ => "5",
        }
    }

    #[test]
    fn every_listed_variable_writes_its_own_key_in_the_env_layer() {
        let listed = environment_settings();
        let env = Environment::from_pairs(
            listed
                .iter()
                .map(|setting| (setting.variable.clone(), valid(setting.key))),
        );
        let written = layer(&env).unwrap();
        let sourced = Settings::layered(
            PartialSettings::default(),
            written,
            PartialSettings::default(),
        )
        .unwrap();
        for setting in &listed {
            assert_eq!(
                sourced.layer_of(setting.key),
                Some(Layer::Env),
                "{}",
                setting.key
            );
        }
    }

    #[test]
    fn the_variables_that_are_known_are_the_listed_ones_and_the_two_places() {
        for setting in environment_settings() {
            assert!(is_known(&setting.variable), "{}", setting.variable);
        }
        assert!(is_known(locations::CONFIG_VAR));
        assert!(is_known(locations::STATE_VAR));
        assert!(!is_known(&variable(GuardKey::ExemptAncestors.key())));
        assert!(!is_known("LANECTL_NOTHING"));
        for removed in RemovedKey::ALL {
            assert!(is_known(&variable(removed.key())), "{}", removed.key());
        }
    }

    #[test]
    fn a_variable_of_a_removed_key_is_refused_naming_it_and_what_replaced_it() {
        for (name, value) in [
            ("LANECTL_CLEANUP_MODE", "on"),
            ("LANECTL_CLEANUP_IDLE_AFTER", "90"),
            ("LANECTL_CLEANUP_WORK_BUDGET", "100"),
            ("LANECTL_CLEANUP_SWEEP_BUDGET", "100"),
            ("LANECTL_CLEANUP_KEEP", "/w"),
            ("LANECTL_WORKTREES", "x"),
            ("LANECTL_NOTIFY_LOOKBACK", "60"),
        ] {
            let error = layer(&Environment::from_pairs([(name, value)])).unwrap_err();
            let ConfigReadError::Parse { origin, source } = error else {
                panic!("{name}: not a parse error");
            };
            assert_eq!(origin, ConfigOrigin::Env(name.to_owned()));
            let said = source.to_string();
            assert!(said.contains("was removed"), "{name}: {said}");
        }
        let said = layer(&Environment::from_pairs([(
            "LANECTL_CLEANUP_IDLE_AFTER",
            "90",
        )]))
        .unwrap_err()
        .to_string();
        assert!(said.contains("LANECTL_CLEANUP_IDLE_AFTER"), "{said}");
        assert!(layer(&Environment::from_pairs([("LANECTL_CLEANUP_MODE", "")])).is_ok());
    }

    #[test]
    fn the_listed_keys_and_variables_are_each_listed_once() {
        let listed = environment_settings();
        for (at, one) in listed.iter().enumerate() {
            for other in listed.iter().skip(at + 1) {
                assert_ne!(one.key, other.key);
                assert_ne!(one.variable, other.variable);
            }
        }
        assert_eq!(listed.len(), 20);
        assert_eq!(
            listed.first().map(|setting| setting.key),
            Some(DefaultsKey::Class.key())
        );
    }
}
