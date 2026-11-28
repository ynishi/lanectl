//! The settings file: TOML into DTOs of this module, then into a layer.
//!
//! ```text
//!   text ──toml::from_str──> FileDto ──layer──> PartialSettings (names checked, kinds and seconds read)
//! ```
//!
//! # Invariants
//!
//! - The DTOs refuse a key they do not have, so a misspelt key is an error.
//! - The format is the one in [`config_toml`](super)'s module doc; only the
//!   shape is read here.
//!
//! # Errors
//!
//! [`ConfigReadError::Parse`] with the file as the origin: the TOML error
//! (with its line), or the key whose value has the wrong shape.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::values::{self, ValueError};
use super::{ConfigOrigin, ConfigReadError};
use crate::app::settings::key::{self, DefaultsKey, GuardKey, TimingKey};
use crate::app::settings::{
    PartialGuard, PartialLane, PartialRecipe, PartialSettings, PartialTiming,
};
use crate::domain::guard::ProcessPattern;
use crate::domain::ids::{EnvName, LaneName, RecipeName, ResourceClass};
use crate::domain::job::Priority;
use crate::domain::time::Span;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDto {
    #[serde(default)]
    defaults: DefaultsDto,
    #[serde(default)]
    timing: TimingDto,
    #[serde(default)]
    lanes: BTreeMap<String, LaneDto>,
    #[serde(default)]
    recipes: BTreeMap<String, RecipeDto>,
    #[serde(default)]
    guard: GuardDto,
}

/// A process pattern as the file writes it. A missing list is empty, so a
/// pattern without `program` is refused by the domain with its own message.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PatternDto {
    #[serde(default)]
    program: Vec<String>,
    #[serde(default)]
    any_arg: Vec<String>,
    #[serde(default)]
    no_arg: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuardDto {
    mode: Option<String>,
    confirm_after: Option<Seconds>,
    exempt_ancestors: Option<Vec<PatternDto>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultsDto {
    class: Option<String>,
    priority: Option<i8>,
}

/// A length of time in seconds, whole or with a fraction.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(untagged)]
enum Seconds {
    Whole(u64),
    Fraction(f64),
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimingDto {
    heartbeat_interval: Option<Seconds>,
    heartbeat_within: Option<Seconds>,
    poll_interval: Option<Seconds>,
    waiter_stale_after: Option<Seconds>,
    wait_timeout: Option<Seconds>,
    signal_grace: Option<Seconds>,
    store_busy_timeout: Option<Seconds>,
    daemon_tick: Option<Seconds>,
    guard_tick: Option<Seconds>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LaneDto {
    kind: Option<String>,
    #[serde(default)]
    capacity: BTreeMap<String, u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeDto {
    detect: Option<Vec<String>>,
    class: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    heavy: Option<Vec<PatternDto>>,
    daemons: Option<Vec<PatternDto>>,
}

/// The layer the file at `path` writes, from its text.
pub(super) fn parse(text: &str, path: &Path) -> Result<PartialSettings, ConfigReadError> {
    let origin = || ConfigOrigin::File(path.to_path_buf());
    let dto: FileDto = toml::from_str(text).map_err(|error| ConfigReadError::Parse {
        origin: origin(),
        source: Box::new(error),
    })?;
    layer(dto).map_err(|error| ConfigReadError::Parse {
        origin: origin(),
        source: Box::new(error),
    })
}

fn layer(dto: FileDto) -> Result<PartialSettings, ValueError> {
    let class = dto
        .defaults
        .class
        .map(|raw| values::name(DefaultsKey::Class.key(), &raw, ResourceClass::new))
        .transpose()?;
    Ok(PartialSettings {
        lanes: lanes(dto.lanes)?,
        default_class: class,
        default_priority: dto.defaults.priority.map(Priority::new),
        timing: timing(dto.timing)?,
        recipes: recipes(dto.recipes)?,
        guard: guard(dto.guard)?,
    })
}

/// The patterns of the list at `key`; each is named by its position when it is
/// refused.
fn patterns(
    key: &str,
    dtos: Option<Vec<PatternDto>>,
) -> Result<Option<Vec<ProcessPattern>>, ValueError> {
    dtos.map(|dtos| {
        dtos.into_iter()
            .enumerate()
            .map(|(at, dto)| {
                values::pattern(format!("{key}[{at}]"), dto.program, dto.any_arg, dto.no_arg)
            })
            .collect()
    })
    .transpose()
}

fn guard(dto: GuardDto) -> Result<PartialGuard, ValueError> {
    let mode = dto
        .mode
        .map(|raw| values::guard_mode(GuardKey::Mode.key(), &raw))
        .transpose()?;
    Ok(PartialGuard {
        mode,
        confirm_after: span(GuardKey::ConfirmAfter.key(), dto.confirm_after)?,
        exempt_ancestors: patterns(GuardKey::ExemptAncestors.key(), dto.exempt_ancestors)?,
    })
}

fn span(key: &str, seconds: Option<Seconds>) -> Result<Option<Span>, ValueError> {
    seconds
        .map(|seconds| match seconds {
            Seconds::Whole(secs) => values::whole_seconds(key, secs),
            Seconds::Fraction(secs) => values::fractional_seconds(key, secs),
        })
        .transpose()
}

fn timing(dto: TimingDto) -> Result<PartialTiming, ValueError> {
    let mut timing = PartialTiming::default();
    // The DTO's field names are the file's shape; the keys in errors come from
    // the settings' table.
    let written = [
        (TimingKey::HeartbeatInterval, dto.heartbeat_interval),
        (TimingKey::HeartbeatWithin, dto.heartbeat_within),
        (TimingKey::PollInterval, dto.poll_interval),
        (TimingKey::WaiterStaleAfter, dto.waiter_stale_after),
        (TimingKey::WaitTimeout, dto.wait_timeout),
        (TimingKey::SignalGrace, dto.signal_grace),
        (TimingKey::StoreBusyTimeout, dto.store_busy_timeout),
        (TimingKey::DaemonTick, dto.daemon_tick),
        (TimingKey::GuardTick, dto.guard_tick),
    ];
    for (key, seconds) in written {
        *key.slot(&mut timing) = span(key.key(), seconds)?;
    }
    Ok(timing)
}

fn lanes(dtos: BTreeMap<String, LaneDto>) -> Result<BTreeMap<LaneName, PartialLane>, ValueError> {
    dtos.into_iter()
        .map(|(raw, dto)| {
            let key = key::lane(&raw);
            let name = values::name(key.clone(), &raw, LaneName::new)?;
            let kind = dto
                .kind
                .map(|kind| values::kind(key::lane_kind(&raw), &kind))
                .transpose()?;
            let capacities = dto
                .capacity
                .into_iter()
                .map(|(class, slots)| {
                    let class_key = key::lane_capacity(&raw, &class);
                    Ok((values::name(class_key, &class, ResourceClass::new)?, slots))
                })
                .collect::<Result<_, ValueError>>()?;
            Ok((name, PartialLane { kind, capacities }))
        })
        .collect()
}

fn recipes(
    dtos: BTreeMap<String, RecipeDto>,
) -> Result<BTreeMap<RecipeName, PartialRecipe>, ValueError> {
    dtos.into_iter()
        .map(|(raw, dto)| {
            let key = key::recipe(&raw);
            let name = values::name(key.clone(), &raw, RecipeName::new)?;
            let class = dto
                .class
                .map(|class| values::name(key::recipe_class(&raw), &class, ResourceClass::new))
                .transpose()?;
            let env = dto
                .env
                .into_iter()
                .map(|(variable, value)| {
                    let env_key = key::recipe_env(&raw, &variable);
                    Ok((values::name(env_key, &variable, EnvName::new)?, value))
                })
                .collect::<Result<_, ValueError>>()?;
            let recipe = PartialRecipe {
                detect: dto.detect,
                class,
                env,
                heavy: patterns(&key::recipe_heavy(&raw), dto.heavy)?,
                daemons: patterns(&key::recipe_daemons(&raw), dto.daemons)?,
            };
            Ok((name, recipe))
        })
        .collect()
}
