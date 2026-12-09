//! What the census keeps: the last snapshot, the directories reported and the
//! holdings warned about.
//!
//! ```text
//!   put_census(Snapshot, Reported, Warnings) ──CensusRows::from_domain──> CensusRows ──serde──> JSON
//!       at                                        the time of the last census
//!       dirs   (DirRow)                           the listed directories, in the order given
//!       held   (HeldRow)                          the root of each holding; size absent when it could not be read
//!       unreadable                                the directories the adapter could not read all of
//!       withheld (dir, why)                       the directories the census did not look at, or not at all of
//!       reported (dir, residual)                  Reported
//!       warnings (holding, since)                 Warnings
//!   JSON ──serde──> CensusRows ──into_state──> CensusState { last, reported, warnings }
//! ```
//!
//! # Invariants
//!
//! - Every census replaces the whole record: the snapshot of the run before it
//!   is not kept beside the new one.
//! - A directory the census did not look at has a `why` that is `protected`,
//!   `short_of_protected` or `home_unknown`; any other tag is a [`RowError`],
//!   never a skipped entry. It is not one of `unreadable`: that a read failed
//!   and that the census chose not to look stay apart.
//! - A directory has a `placement` that is `held`, `outside` or `unknown`, and a
//!   `holding` exactly when it is `held`. A record that says otherwise is a
//!   [`RowError`], never a skipped entry.
//! - A size that could not be read is an absent `size` of a [`HeldRow`], never
//!   zero. What was asked of the reported directories (`Snapshot::reported`) is
//!   an answer of one run and is not kept: it is read back empty.
//! - The domain types carry no serde: the fields are plain text and integers.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, name, time, timestamp};
use crate::app::ports::CensusState;
use crate::domain::census::{
    DirPath, HeldSize, Placement, Reported, Snapshot, TopDir, Withheld, WithheldWhy,
};
use crate::domain::health::Bytes;
use crate::domain::holding::Warnings;
use crate::domain::ids::HoldingName;
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// The tag of a directory that a root of the ledger holds.
const HELD: &str = "held";
/// The tag of a directory under no root.
const OUTSIDE: &str = "outside";
/// The tag of a directory the adapter could not place.
const UNKNOWN: &str = "unknown";

/// The tag of a directory the census did not enter.
const PROTECTED: &str = "protected";
/// The tag of a listed directory that has a protected place in it.
const SHORT_OF_PROTECTED: &str = "short_of_protected";
/// The tag of a scan root that was not walked, as the home is not known.
const HOME_UNKNOWN: &str = "home_unknown";

/// A bytes count as stored; one past what an integer field holds is refused
/// rather than wrapped.
fn bytes_column(bytes: Bytes, column: &'static str) -> Result<i64, RowError> {
    i64::try_from(bytes.get()).map_err(|_| RowError::Range { column })
}

/// A stored count of bytes back as a value.
fn bytes(stored: i64, column: &'static str) -> Result<Bytes, RowError> {
    u64::try_from(stored)
        .map(Bytes::new)
        .map_err(|_| RowError::Range { column })
}

fn dir_path(text: String, column: &'static str) -> Result<DirPath, RowError> {
    name(text, column, DirPath::new)
}

/// One listed directory of the census.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DirRow {
    pub(super) dir: String,
    pub(super) size: i64,
    pub(super) placement: String,
    #[serde(default)]
    pub(super) holding: Option<String>,
    #[serde(default)]
    pub(super) parent: Option<String>,
}

impl DirRow {
    fn from_domain(top: &TopDir) -> Result<Self, RowError> {
        let (placement, holding) = match &top.placement {
            Placement::Held(holding) => (HELD, Some(holding.as_str().to_owned())),
            Placement::Outside => (OUTSIDE, None),
            Placement::Unknown => (UNKNOWN, None),
        };
        Ok(Self {
            dir: top.dir.as_str().to_owned(),
            size: bytes_column(top.size, "size")?,
            placement: placement.to_owned(),
            holding,
            parent: top.parent.as_ref().map(|parent| parent.as_str().to_owned()),
        })
    }

    /// The directory this record holds.
    pub(super) fn into_top(self) -> Result<TopDir, RowError> {
        let placement = match (self.placement.as_str(), self.holding) {
            (HELD, Some(holding)) => Placement::Held(name(holding, "holding", HoldingName::new)?),
            (OUTSIDE, None) => Placement::Outside,
            (UNKNOWN, None) => Placement::Unknown,
            (HELD | OUTSIDE | UNKNOWN, _) => {
                return Err(RowError::Shape {
                    column: "holding",
                    state: self.placement.clone(),
                });
            }
            _ => {
                return Err(RowError::Tag {
                    column: "placement",
                    value: self.placement.clone(),
                });
            }
        };
        Ok(TopDir {
            dir: dir_path(self.dir, "dir")?,
            size: bytes(self.size, "size")?,
            placement,
            parent: self
                .parent
                .map(|parent| dir_path(parent, "parent"))
                .transpose()?,
        })
    }
}

/// One holding of the census.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct HeldRow {
    pub(super) holding: String,
    #[serde(default)]
    pub(super) size: Option<i64>,
    #[serde(default)]
    pub(super) within: Option<String>,
}

impl HeldRow {
    fn from_domain(held: &HeldSize) -> Result<Self, RowError> {
        Ok(Self {
            holding: held.holding.as_str().to_owned(),
            size: match held.size {
                Read::Got(size) => Some(bytes_column(size, "size")?),
                Read::Failed => None,
            },
            within: held
                .within
                .as_ref()
                .map(|within| within.as_str().to_owned()),
        })
    }

    /// The holding this record holds.
    pub(super) fn into_held(self) -> Result<HeldSize, RowError> {
        Ok(HeldSize {
            holding: name(self.holding, "holding", HoldingName::new)?,
            size: match self.size {
                Some(size) => Read::Got(bytes(size, "size")?),
                None => Read::Failed,
            },
            within: self
                .within
                .map(|within| dir_path(within, "within"))
                .transpose()?,
        })
    }
}

/// The tag of a reason the census did not look.
const fn why_tag(why: WithheldWhy) -> &'static str {
    match why {
        WithheldWhy::Protected => PROTECTED,
        WithheldWhy::ShortOfProtected => SHORT_OF_PROTECTED,
        WithheldWhy::HomeUnknown => HOME_UNKNOWN,
    }
}

/// A directory the census did not look at, as its fields were read.
fn withheld_of(dir: String, why: &str) -> Result<Withheld, RowError> {
    let why = match why {
        PROTECTED => WithheldWhy::Protected,
        SHORT_OF_PROTECTED => WithheldWhy::ShortOfProtected,
        HOME_UNKNOWN => WithheldWhy::HomeUnknown,
        _ => {
            return Err(RowError::Tag {
                column: "why",
                value: why.to_owned(),
            });
        }
    };
    Ok(Withheld {
        dir: dir_path(dir, "dir")?,
        why,
    })
}

/// Everything a census writes, as one record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CensusRows {
    pub(super) at: i64,
    #[serde(default)]
    pub(super) dirs: Vec<DirRow>,
    #[serde(default)]
    pub(super) held: Vec<HeldRow>,
    #[serde(default)]
    pub(super) unreadable: Vec<String>,
    #[serde(default)]
    pub(super) withheld: Vec<(String, String)>,
    #[serde(default)]
    pub(super) reported: Vec<(String, i64)>,
    #[serde(default)]
    pub(super) warnings: Vec<(String, i64)>,
}

impl CensusRows {
    /// The record of a snapshot, the directories reported and the holdings
    /// warned about. A count too large for a field is [`RowError::Range`].
    pub(super) fn from_domain(
        snapshot: &Snapshot,
        reported: &Reported,
        warnings: &Warnings,
    ) -> Result<Self, RowError> {
        Ok(Self {
            at: time(snapshot.at),
            dirs: snapshot
                .top
                .iter()
                .map(DirRow::from_domain)
                .collect::<Result<_, _>>()?,
            held: snapshot
                .held
                .iter()
                .map(HeldRow::from_domain)
                .collect::<Result<_, _>>()?,
            unreadable: snapshot
                .unreadable
                .iter()
                .map(|dir| dir.as_str().to_owned())
                .collect(),
            withheld: snapshot
                .withheld
                .iter()
                .map(|kept| (kept.dir.as_str().to_owned(), why_tag(kept.why).to_owned()))
                .collect(),
            reported: reported
                .entries()
                .map(|(dir, residual)| {
                    Ok((dir.as_str().to_owned(), bytes_column(residual, "residual")?))
                })
                .collect::<Result<_, RowError>>()?,
            warnings: warnings
                .entries()
                .map(|(holding, since)| (holding.as_str().to_owned(), time(since)))
                .collect(),
        })
    }

    /// What the census kept, from this record.
    pub(super) fn into_state(self) -> Result<CensusState, RowError> {
        let last = Snapshot {
            at: timestamp(self.at),
            held: self
                .held
                .into_iter()
                .map(HeldRow::into_held)
                .collect::<Result<_, _>>()?,
            top: self
                .dirs
                .into_iter()
                .map(DirRow::into_top)
                .collect::<Result<_, _>>()?,
            unreadable: self
                .unreadable
                .into_iter()
                .map(|dir| dir_path(dir, "dir"))
                .collect::<Result<_, _>>()?,
            withheld: self
                .withheld
                .into_iter()
                .map(|(dir, why)| withheld_of(dir, &why))
                .collect::<Result<_, _>>()?,
            reported: Vec::new(),
        };
        let reported = self
            .reported
            .into_iter()
            .map(|(dir, residual)| Ok((dir_path(dir, "dir")?, bytes(residual, "residual")?)))
            .collect::<Result<Vec<_>, RowError>>()?;
        let warnings = self
            .warnings
            .into_iter()
            .map(|(holding, since)| {
                Ok((
                    name(holding, "holding", HoldingName::new)?,
                    timestamp(since),
                ))
            })
            .collect::<Result<Vec<(HoldingName, Timestamp)>, RowError>>()?;
        Ok(CensusState {
            last: Some(last),
            reported: Reported::from_entries(reported),
            warnings: Warnings::from_entries(warnings),
        })
    }
}
