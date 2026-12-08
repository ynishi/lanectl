//! The holdings and the census: what the user wrote down about what holds disk
//! space, and the ledger it makes.
//!
//! ```text
//!   [[holdings]]                    one entry for each holder of disk space
//!   name = "gradle-cache", kind = "cache", root = "/abs/dir"
//!   sweep = "gradle-caches", reclaim_when = { above = { high = "15GiB", low = "8GiB" } }
//!
//!   [census]                        walks the disk for what no holding accounts for
//!   scan = ["/abs/dir"], top = 30, min_size = "2GiB", min_growth = "1GiB"
//!
//!   PartialHolding ──paths checked, HoldingParts──> Holding::from_parts ──┐
//!   [[cleanup.sweeps]] ──> ParsedSweep ───────────────────────────────────┴─> Ledger::new ──> Settings::ledger
//!   PartialCensus ──paths checked, CensusTerms::new──> CensusSettings ─────────> Settings::census
//! ```
//!
//! # Invariants
//!
//! - Nothing is held unless written: with no `[[holdings]]` the ledger has no
//!   holding, and with no `[census]` there is no census. Both are read from the
//!   settings file only, never from the environment or from a repository.
//! - [`ledger`] always calls [`Ledger::new`], also when no holding is written,
//!   so that a sweep with `{volume}` in its arguments that no container store
//!   names is refused. The ledger owns the sweeps: the settings give them to
//!   it and keep none of their own.
//! - `root` and a container store's `engine` are absolute, and `root` is written
//!   the way a keep is (no trailing separator, no `.` inside). A path that is
//!   not is refused naming the key of the field.
//! - Which kind takes which field, and whether a cap or a length of time is in
//!   order, is [`Holding::from_parts`]'s: its refusal says where
//!   ([`HoldingKeyPath`]) and this module only spells that place as a key with
//!   [`key::holding_key`], the one function that spells a key of a holding.
//!   Which holdings and sweeps do not fit together is [`Ledger::new`]'s; this
//!   module only finds the entry the refusal is about.
//! - `census.scan` names at least one absolute directory, written the way a keep
//!   is, each once. A root that is, or lies in, a place the operating system
//!   protects ([`entrance`], asked with the [`Protection`] the adapter gave) is
//!   refused, and the refusal says which root and which place. With the home
//!   not known nothing is refused for it: the census does not walk then, and
//!   says so in its result. `census.top` is from 1 to 1000. `census.min_size`
//!   and `census.min_growth` are more than zero. Each refusal names its key.
//! - The layer that writes `[[holdings]]` or `[census]` replaces the whole list
//!   or table of the layers below it.
//!
//! # Errors
//!
//! [`SettingsError::Invalid`] names the key of the field that is wrong
//! (`holdings[2].sweep`, `holdings[1].reclaim_when.idle_for`,
//! `census.top`) and says what is wrong with it.

use core::num::NonZeroU16;
use std::path::{Path, PathBuf};

use super::cleanup::tool_program;
use super::key::{self, CensusKey, SweepField, holding_key};
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, PartialCensus, PartialHolding, SettingEntry, SettingsError};
use crate::app::keep::keep_path;
use crate::domain::census::{
    CensusRoot, CensusTerms, Entrance, InvalidCensusTerms, Protection, entrance,
};
use crate::domain::cleanup::ParsedSweep;
use crate::domain::holding::{
    Holding, HoldingKeyPath, HoldingPart, HoldingParts, HoldingRoot, InvalidHolding, InvalidLedger,
    Ledger,
};
use crate::domain::ids::SweepName;

/// The most directories a census may list.
const MOST_TOP: u16 = 1000;

/// What the census walks and what it reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CensusSettings {
    scan: Vec<CensusRoot>,
    terms: CensusTerms,
    protection: Protection,
}

impl CensusSettings {
    /// The directories the walk starts from, each once, in the order written.
    pub fn scan(&self) -> &[CensusRoot] {
        &self.scan
    }

    /// What the walk must keep out of: the one value the scan roots were checked
    /// against, and the walk is given.
    pub fn protection(&self) -> &Protection {
        &self.protection
    }

    /// How many directories are listed, and what is worth reporting.
    pub fn terms(&self) -> &CensusTerms {
        &self.terms
    }
}

/// The place in a holding that a refusal names.
fn at(error: &InvalidHolding) -> HoldingKeyPath {
    match error {
        InvalidHolding::NotAllowed { at, .. }
        | InvalidHolding::Missing { at, .. }
        | InvalidHolding::Zero { at }
        | InvalidHolding::Cap { at, .. }
        | InvalidHolding::NoVolume { at }
        | InvalidHolding::VolumeTwice { at, .. } => *at,
    }
}

/// The holding of one entry of `[[holdings]]`.
fn holding(index: usize, entry: &PartialHolding) -> Result<Holding, SettingsError> {
    let key_of = |part: HoldingPart| holding_key(index, HoldingKeyPath::Field(part));
    let spelled = keep_path(&entry.root).map_err(|error| {
        invalid(
            key_of(HoldingPart::Root),
            format!("{}: {error}", entry.root.display()),
        )
    })?;
    let root = HoldingRoot::new(spelled.as_str()).map_err(|error| {
        invalid(
            key_of(HoldingPart::Root),
            format!("{}: {error}", entry.root.display()),
        )
    })?;
    let engine = entry
        .engine
        .as_deref()
        .map(|program| tool_program(key_of(HoldingPart::Engine), program))
        .transpose()?;
    let parts = HoldingParts {
        name: entry.name.clone(),
        kind: entry.kind,
        root,
        owner: entry.owner.clone(),
        grace: entry.grace,
        warn_above: entry.warn_above,
        when: entry.when,
        sweep: entry.sweep.clone(),
        engine,
        volumes: entry.volumes.clone(),
    };
    Holding::from_parts(parts)
        .map_err(|error| invalid(holding_key(index, at(&error)), error.to_string()))
}

/// The key of the entry a refusal of the ledger is about. It only finds the
/// entry: that the ledger is refused is [`Ledger::new`]'s judgement.
fn ledger_key(
    error: &InvalidLedger,
    holdings: &[Holding],
    written: &[PartialHolding],
    sweep_names: &[SweepName],
) -> String {
    let field = |index: Option<usize>, part: HoldingPart| {
        index.map_or_else(
            || key::HOLDINGS.to_owned(),
            |index| holding_key(index, HoldingKeyPath::Field(part)),
        )
    };
    let named = |name: &crate::domain::ids::HoldingName| {
        holdings.iter().position(|holding| holding.name() == name)
    };
    let naming = |sweep: &SweepName| {
        written
            .iter()
            .rposition(|entry| entry.sweep.as_ref() == Some(sweep))
    };
    match error {
        InvalidLedger::DuplicateName(name) => field(
            holdings.iter().rposition(|holding| holding.name() == name),
            HoldingPart::Name,
        ),
        InvalidLedger::DuplicateRoot(root) => field(
            holdings.iter().rposition(|holding| holding.root() == root),
            HoldingPart::Root,
        ),
        InvalidLedger::NoSuchSweep { holding, .. }
        | InvalidLedger::NotPerVolume { holding, .. } => field(named(holding), HoldingPart::Sweep),
        InvalidLedger::SweepClaimedTwice { sweep } => field(naming(sweep), HoldingPart::Sweep),
        InvalidLedger::PerVolumeElsewhere { sweep } => {
            match sweep_names.iter().position(|name| name == sweep) {
                Some(index) => key::cleanup_sweep_field(index, SweepField::Args),
                None => key::CleanupKey::Sweeps.key().to_owned(),
            }
        }
    }
}

/// The ledger of the entries of `[[holdings]]` and the sweeps of
/// `[[cleanup.sweeps]]`, in the order written. It is made even when no holding
/// is written, so that a sweep that only a container store may name is refused
/// when none does.
pub(super) fn ledger(
    written: &[PartialHolding],
    sweeps: Vec<ParsedSweep>,
) -> Result<Ledger, SettingsError> {
    let holdings = written
        .iter()
        .enumerate()
        .map(|(index, entry)| holding(index, entry))
        .collect::<Result<Vec<_>, _>>()?;
    let sweep_names: Vec<SweepName> = sweeps.iter().map(|sweep| sweep.name().clone()).collect();
    Ledger::new(holdings.clone(), sweeps).map_err(|error| {
        invalid(
            ledger_key(&error, &holdings, written, &sweep_names),
            error.to_string(),
        )
    })
}

/// The census of the table `[census]`, if one is written. A scan root that is,
/// or lies in, a place `protection` keeps the census out of is refused naming
/// `census.scan`, the root and the place.
pub(super) fn census(
    written: Option<&PartialCensus>,
    protection: &Protection,
) -> Result<Option<CensusSettings>, SettingsError> {
    let Some(written) = written else {
        return Ok(None);
    };
    if written.scan.is_empty() {
        return Err(invalid(
            CensusKey::Scan.key().into(),
            "must name at least one directory",
        ));
    }
    let mut scan: Vec<CensusRoot> = Vec::new();
    for path in &written.scan {
        let refused = |reason: String| {
            invalid(
                CensusKey::Scan.key().into(),
                format!("{}: {reason}", path.display()),
            )
        };
        let spelled = keep_path(path).map_err(|error| refused(error.to_string()))?;
        let standing = protection.standing_of(Path::new(spelled.as_str()));
        if let Entrance::Protected(place) = entrance(&standing) {
            return Err(refused(format!(
                "is or lies in {place} of the home directory, a place the operating system \
                 protects: the census does not enter it, so a scan root may not be or lie in it"
            )));
        }
        let root = CensusRoot::new(spelled.as_str()).map_err(|error| refused(error.to_string()))?;
        if !scan.contains(&root) {
            scan.push(root);
        }
    }
    let top = NonZeroU16::new(written.top)
        .filter(|top| top.get() <= MOST_TOP)
        .ok_or_else(|| {
            invalid(
                CensusKey::Top.key().into(),
                format!("{}: must be from 1 to {MOST_TOP}", written.top),
            )
        })?;
    let terms = CensusTerms::new(top, written.min_size, written.min_growth).map_err(|error| {
        let key = match error {
            InvalidCensusTerms::MinSizeZero => CensusKey::MinSize,
            InvalidCensusTerms::MinGrowthZero => CensusKey::MinGrowth,
        };
        invalid(key.key().into(), error.to_string())
    })?;
    Ok(Some(CensusSettings {
        scan,
        terms,
        protection: protection.clone(),
    }))
}

/// Puts the holdings and the census of the layers together, and gives the
/// ledger and the census back. `sweeps` are the sweeps of the cleanup, which the
/// ledger assigns; `protection` is what the scan roots are checked against.
pub(super) fn merge_holdings(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    sweeps: Vec<ParsedSweep>,
    protection: &Protection,
) -> Result<(Ledger, Option<CensusSettings>), SettingsError> {
    let written = stack.pick(Vec::new(), |p| p.holdings.clone());
    let ledger = ledger(&written.value, sweeps)?;
    add(
        entries,
        key::HOLDINGS.into(),
        ConfigValue::Holdings(ledger.holdings().to_vec()),
        written.layer,
    );
    let written = stack.pick_opt(None, |p| p.census.clone());
    let census = census(written.value.as_ref(), protection)?;
    if let Some(census) = &census {
        let shown: Vec<PathBuf> = census
            .scan()
            .iter()
            .map(|root| PathBuf::from(root.as_str()))
            .collect();
        let terms = census.terms();
        for (key, value) in [
            (CensusKey::Scan, ConfigValue::Paths(shown)),
            (CensusKey::Top, ConfigValue::Count(terms.top().get())),
            (CensusKey::MinSize, ConfigValue::Size(terms.min_size())),
            (CensusKey::MinGrowth, ConfigValue::Size(terms.min_growth())),
        ] {
            add(entries, key.key().into(), value, written.layer);
        }
    }
    Ok((ledger, census))
}
