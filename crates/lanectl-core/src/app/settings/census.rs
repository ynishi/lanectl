//! The census: the directories it walks and what it reports.
//!
//! ```text
//!   [census]                        walks the disk and reports the largest directories
//!   scan = ["/abs/dir"], top = 30, min_size = "2GiB", min_growth = "1GiB"
//!
//!   PartialCensus ──paths checked, CensusTerms::new──> CensusSettings ──> Settings::census
//! ```
//!
//! # Invariants
//!
//! - No census runs unless written: with no `[census]` there is none. The table
//!   is read from the settings file only, never from the environment or from a
//!   repository, and the layer that writes it replaces the whole table of the
//!   layers below it.
//! - `census.scan` names at least one absolute directory, each once, written
//!   one way (no trailing separator, no `.` inside). A root that is, or lies in, a place the operating system
//!   protects (asked with the [`Protection`] the adapter gave) is refused, and
//!   the refusal says which root and which place. With the home not known
//!   nothing is refused for it: the census does not walk then, and says so in
//!   its result. `census.top` is from 1 to 1000. `census.min_size` and
//!   `census.min_growth` are more than zero. Each refusal names its key.
//!
//! # Errors
//!
//! [`SettingsError::Invalid`] names the key of the field that is wrong
//! (`census.top`) and says what is wrong with it.

use core::num::NonZeroU16;
use std::path::{Path, PathBuf};

use super::key::CensusKey;
use super::layered::{Stack, add, invalid, protected_root_reason};
use super::{ConfigValue, PartialCensus, SettingEntry, SettingsError};
use crate::domain::census::{CensusRoot, CensusTerms, InvalidCensusTerms, Protection};

/// The most directories a census may list.
const MOST_TOP: u16 = 1000;

/// `path` in the one spelling a scan root is compared in: absolute, without a
/// trailing separator or a `.` inside. Nothing is read from the file system,
/// so `..` stays as it is.
fn spelled(path: &Path) -> Result<String, &'static str> {
    if !path.is_absolute() {
        return Err("must be an absolute path");
    }
    let written: PathBuf = path.components().collect();
    written
        .to_str()
        .map(str::to_owned)
        .ok_or("must be valid UTF-8")
}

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

/// The census of the table `[census]`, if one is written. A scan root that is,
/// or lies in, a place `protection` keeps the census out of is refused naming
/// `census.scan`, the root and the place.
fn census(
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
        let text = spelled(path).map_err(|error| refused(error.to_owned()))?;
        if let Some(reason) =
            protected_root_reason(protection, Path::new(&text), "the census", "a scan root")
        {
            return Err(refused(reason));
        }
        let root = CensusRoot::new(text).map_err(|error| refused(error.to_string()))?;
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

/// Puts the census of the layers together; `protection` is what the scan
/// roots are checked against.
pub(super) fn merge_census(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    protection: &Protection,
) -> Result<Option<CensusSettings>, SettingsError> {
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
    Ok(census)
}
