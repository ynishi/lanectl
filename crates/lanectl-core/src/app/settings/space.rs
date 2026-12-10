//! `[space]`: where a reclaim of space looks for regenerable resources, and
//! how much it wants. The rules say where to look; what may be removed is the
//! kinds of [`Kind`](crate::domain::space::Kind) only (build output,
//! dependencies, caches), never a worktree, a clone or source.
//!
//! ```text
//!   [space]
//!   root = "~"                                   the home when not written
//!   allow = ["~/projects", "glob:~/Library/Caches/*"]
//!   deny = ["~/projects/precious"]
//!   recover_above = "40GiB"                      the leaving limit of [health.disk] when not written
//!   [[space.resources]]
//!   name = "rust-targets", kind = "cargo_target", locations = ["glob:~/projects/*/target"], copies = 2
//!   [space.ages.cargo_target]
//!   idle_after = 259200, stale_after = 1209600
//!   [space.claims]                               the resources a live lease of each class claims
//!   rust = ["rust-targets"]
//!
//!   PartialSpace ──~ made the home, Pattern::parse, Location::new, Ages::new──> SpaceSettings
//!        { Scope (with the protection the adapter learned), resources, Staleness, recover_above,
//!          claims (class ──> resource names, each one of `resources`) }
//!   SpaceSettings::claimed_by(class) ──> the resources of that class, in the order written
//! ```
//!
//! # Invariants
//!
//! - Nothing is reclaimed unless written: with no `[space]` there are no
//!   space settings. The table is read from the settings file only, and the
//!   layer that writes it replaces the whole table of the layers below it.
//! - The root is absolute; when it is not written it is the home, and with
//!   the home not known it must be written. A leading `~` of the root or of a
//!   rule is the home, and with the home not known it is refused.
//! - Every rule parses ([`Pattern::parse`]), every resource has a name used
//!   once, a kind, at least one location that parses and at least one copy,
//!   and the ages of a kind are in order ([`Ages::new`]), or the settings are
//!   refused naming the key (`space.allow[2]`, `space.resources[0].copies`).
//! - `recover_above` is the leaving limit of the first level of
//!   `[health.disk]` when it is not written and that limit is a size; with
//!   neither, there is none, and a need cannot be made.
//! - Each name of `space.claims.<class>` is the name of a resource of
//!   `space.resources`, or the settings are refused naming the key of the name
//!   (`space.claims.rust[0]`). A name written twice for one class is one
//!   claim. A class with no list claims no resource.
//! - A live lease of a class claims the fixed places of the resources
//!   [`SpaceSettings::claimed_by`] gives for its class
//!   ([`Resource::fixed_places`]), and its own workspace besides; a claim
//!   lowers the priority of a place in a reclaim, and a claimed place is taken
//!   only while its run is held.
//!
//! # Errors
//!
//! [`SettingsError::Invalid`] names the key that is wrong and what is wrong
//! with it.

use core::num::NonZeroU16;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::health::HealthSettings;
use super::key::{SpaceKey, space_ages_key, space_claim_key, space_entry_key};
use super::layered::{Stack, add, invalid};
use super::partial::{PartialResource, PartialSpace};
use super::{ConfigValue, SettingEntry, SettingsError};
use crate::domain::health::{Amount, Bounds, Bytes, Level};
use crate::domain::ids::ResourceClass;
use crate::domain::protected::Protection;
use crate::domain::space::{
    Ages, Effect, Location, Need, Pattern, Pressure, Resource, ResourceName, Rule, Scope, Staleness,
};

/// What a reclaim of space may take, and how much it wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceSettings {
    scope: Scope,
    resources: Vec<Resource>,
    staleness: Staleness,
    recover_above: Option<Bytes>,
    claims: BTreeMap<ResourceClass, Vec<ResourceName>>,
}

impl SpaceSettings {
    /// Settings of a scope, resources, ages and the free space to recover
    /// above, with no claims (for a caller that has them checked already, such
    /// as a test).
    pub const fn new(
        scope: Scope,
        resources: Vec<Resource>,
        staleness: Staleness,
        recover_above: Option<Bytes>,
    ) -> Self {
        Self {
            scope,
            resources,
            staleness,
            recover_above,
            claims: BTreeMap::new(),
        }
    }

    /// The same settings with these claims (for a caller that has them
    /// checked already, such as a test). A name that is no resource of the
    /// settings claims nothing: [`claimed_by`](Self::claimed_by) leaves it out.
    #[must_use]
    pub fn with_claims(mut self, claims: BTreeMap<ResourceClass, Vec<ResourceName>>) -> Self {
        self.claims = claims;
        self
    }

    /// The resources a live lease of `class` claims, in the order
    /// `space.claims.<class>` names them; empty when it names none. Such a
    /// lease claims the fixed places of these resources
    /// ([`Resource::fixed_places`]), plus its own workspace.
    pub fn claimed_by(&self, class: &ResourceClass) -> Vec<&Resource> {
        self.claims.get(class).map_or_else(Vec::new, |names| {
            names
                .iter()
                .filter_map(|name| {
                    self.resources
                        .iter()
                        .find(|resource| resource.name() == name)
                })
                .collect()
        })
    }

    /// The root and the rules.
    pub const fn scope(&self) -> &Scope {
        &self.scope
    }

    /// The build caches with their copies.
    pub fn resources(&self) -> &[Resource] {
        &self.resources
    }

    /// The ages of each kind.
    pub const fn staleness(&self) -> &Staleness {
        &self.staleness
    }

    /// The free space a reclaim brings the disk above, when there is one.
    pub const fn recover_above(&self) -> Option<Bytes> {
        self.recover_above
    }

    /// The need when `free` is free, under `pressure`; `None` when there is no
    /// `recover_above`.
    pub fn need(&self, free: Bytes, pressure: Pressure) -> Option<Need> {
        self.recover_above
            .map(|mark| Need::of(mark, free, pressure))
    }
}

/// The home directory, when the adapter learned it.
fn home_of(protection: &Protection) -> Option<&str> {
    match protection {
        Protection::InHome(home) => Some(home.as_str()),
        Protection::NoPlaces | Protection::HomeUnknown => None,
    }
}

/// `text` with a leading `~` made the home; `None` when it has one and the
/// home is not known.
fn expanded(text: &str, home: Option<&str>) -> Option<String> {
    if text == "~" {
        return home.map(str::to_owned);
    }
    match text.strip_prefix("~/") {
        Some(rest) => home.map(|home| format!("{}/{rest}", home.trim_end_matches('/'))),
        None => Some(text.to_owned()),
    }
}

/// The reason given for a `~` with the home not known.
const NO_HOME: &str = "starts with ~, and the home directory is not known here";

/// The text of a rule with a leading `~` of its path made the home.
fn rule_text(text: &str, home: Option<&str>) -> Option<String> {
    if let Some(glob) = text.strip_prefix("glob:") {
        return expanded(glob, home).map(|glob| format!("glob:{glob}"));
    }
    if text.starts_with("name:") {
        return Some(text.to_owned());
    }
    expanded(text, home)
}

/// The patterns of one list of rules, each refused naming its key.
fn patterns(
    list: SpaceKey,
    written: &[String],
    home: Option<&str>,
) -> Result<Vec<Pattern>, SettingsError> {
    written
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let key = space_entry_key(list, index, None);
            let text = rule_text(text, home).ok_or_else(|| invalid(key.clone(), NO_HOME))?;
            Pattern::parse(&text).map_err(|error| invalid(key, error.to_string()))
        })
        .collect()
}

/// The resource of one entry of `space.resources`.
fn resource(
    index: usize,
    written: &PartialResource,
    home: Option<&str>,
) -> Result<Resource, SettingsError> {
    let key = |field: &str| space_entry_key(SpaceKey::Resources, index, Some(field));
    if written.locations.is_empty() {
        return Err(invalid(
            key("locations"),
            "a resource needs at least one location",
        ));
    }
    let locations = written
        .locations
        .iter()
        .map(|text| {
            let text = rule_text(text, home).ok_or_else(|| invalid(key("locations"), NO_HOME))?;
            Pattern::parse(&text).map_err(|error| invalid(key("locations"), error.to_string()))
        })
        .collect::<Result<Vec<Pattern>, SettingsError>>()?;
    let copies = NonZeroU16::new(written.copies)
        .ok_or_else(|| invalid(key("copies"), "must be at least 1"))?;
    Ok(Resource::new(
        written.name.clone(),
        written.kind,
        locations,
        copies,
    ))
}

/// The leaving limit of the first level of `[health.disk]`, when it is a size.
fn disk_leave(health: &HealthSettings) -> Option<Bytes> {
    let step = health.disk()?.step(Level::Warning)?;
    let Bounds::Amount(limits) = step.bounds() else {
        return None;
    };
    match limits.leave() {
        Amount::Size(bytes) => Some(bytes),
        Amount::Share(_) => None,
    }
}

/// The checked `[space]` of the layer that wrote it last, and its entries for
/// `config show`; `None` when no layer wrote it.
pub(super) fn merge_space(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    protection: &Protection,
    health: &HealthSettings,
) -> Result<Option<SpaceSettings>, SettingsError> {
    let written = stack.pick_opt(None, |p| p.space.clone());
    let layer = written.layer;
    let Some(space) = written.value else {
        return Ok(None);
    };
    let settings = checked(&space, protection, health)?;

    add(
        entries,
        SpaceKey::Root.key().into(),
        ConfigValue::Path(settings.scope.root().as_path().to_path_buf()),
        layer,
    );
    let rules_of = |effect: Effect| {
        settings
            .scope
            .rules()
            .iter()
            .filter(|rule| rule.effect == effect)
            .map(|rule| rule.pattern.to_string())
            .collect::<Vec<String>>()
    };
    add(
        entries,
        SpaceKey::Allow.key().into(),
        ConfigValue::Patterns(rules_of(Effect::Allow)),
        layer,
    );
    add(
        entries,
        SpaceKey::Deny.key().into(),
        ConfigValue::Patterns(rules_of(Effect::Deny)),
        layer,
    );
    if let Some(mark) = settings.recover_above {
        let from = if space.recover_above.is_some() {
            layer
        } else {
            super::Layer::Default
        };
        add(
            entries,
            SpaceKey::RecoverAbove.key().into(),
            ConfigValue::Size(mark),
            from,
        );
    }
    let resources = settings
        .resources
        .iter()
        .map(|resource| {
            let locations: Vec<String> = resource
                .locations()
                .iter()
                .map(ToString::to_string)
                .collect();
            format!(
                "{} {} copies={} [{}]",
                resource.name(),
                resource.kind(),
                resource.copies(),
                locations.join(", ")
            )
        })
        .collect();
    add(
        entries,
        SpaceKey::Resources.key().into(),
        ConfigValue::Patterns(resources),
        layer,
    );
    let ages = settings
        .staleness
        .written()
        .iter()
        .map(|(kind, ages)| {
            format!(
                "{kind} idle_after={}s stale_after={}s",
                ages.idle_after().as_secs(),
                ages.stale_after().as_secs()
            )
        })
        .collect();
    add(
        entries,
        SpaceKey::Ages.key().into(),
        ConfigValue::Patterns(ages),
        layer,
    );
    let claims = settings
        .claims
        .iter()
        .map(|(class, names)| {
            let names: Vec<&str> = names.iter().map(ResourceName::as_str).collect();
            format!("{class}: {}", names.join(", "))
        })
        .collect();
    add(
        entries,
        SpaceKey::Claims.key().into(),
        ConfigValue::Patterns(claims),
        layer,
    );
    Ok(Some(settings))
}

/// `space` checked against the home of `protection` and the disk rule of
/// `health`.
fn checked(
    space: &PartialSpace,
    protection: &Protection,
    health: &HealthSettings,
) -> Result<SpaceSettings, SettingsError> {
    let home = home_of(protection);
    let root_key = SpaceKey::Root.key();
    let root_text = match (&space.root, home) {
        (Some(root), _) => {
            let text = root.to_string_lossy().into_owned();
            expanded(&text, home).ok_or_else(|| invalid(root_key.into(), NO_HOME))?
        }
        (None, Some(home)) => home.to_owned(),
        (None, None) => {
            return Err(invalid(
                root_key.into(),
                "must be written: the home directory is not known here",
            ));
        }
    };
    let root = Location::new(PathBuf::from(root_text))
        .map_err(|error| invalid(root_key.into(), error.to_string()))?;

    let mut rules: Vec<Rule> = patterns(SpaceKey::Allow, &space.allow, home)?
        .into_iter()
        .map(Rule::allow)
        .collect();
    rules.extend(
        patterns(SpaceKey::Deny, &space.deny, home)?
            .into_iter()
            .map(Rule::deny),
    );

    let mut names = BTreeSet::new();
    let mut resources = Vec::with_capacity(space.resources.len());
    for (index, written) in space.resources.iter().enumerate() {
        if !names.insert(written.name.clone()) {
            return Err(invalid(
                space_entry_key(SpaceKey::Resources, index, Some("name")),
                format!(
                    "the name {:?} is used by an earlier resource",
                    written.name.as_str()
                ),
            ));
        }
        resources.push(resource(index, written, home)?);
    }

    let mut claims = BTreeMap::new();
    for (class, names) in &space.claims {
        let mut listed: Vec<ResourceName> = Vec::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            if !resources
                .iter()
                .any(|resource: &Resource| resource.name() == name)
            {
                return Err(invalid(
                    space_claim_key(class, Some(index)),
                    format!(
                        "{name}: there is no resource of that name in `{}`",
                        SpaceKey::Resources.key()
                    ),
                ));
            }
            if !listed.contains(name) {
                listed.push(name.clone());
            }
        }
        claims.insert(class.clone(), listed);
    }

    let mut by_kind = Vec::with_capacity(space.ages.len());
    for (kind, written) in &space.ages {
        let idle = written.idle_after.unwrap_or(Ages::DEFAULT.idle_after());
        let stale = written.stale_after.unwrap_or(Ages::DEFAULT.stale_after());
        let ages = Ages::new(idle, stale).map_err(|error| {
            invalid(
                space_ages_key(kind.name(), "stale_after"),
                error.to_string(),
            )
        })?;
        by_kind.push((*kind, ages));
    }

    Ok(SpaceSettings {
        scope: Scope::new(root, rules, protection.clone()),
        resources,
        staleness: Staleness::new(by_kind),
        recover_above: space.recover_above.or_else(|| disk_leave(health)),
        claims,
    })
}
