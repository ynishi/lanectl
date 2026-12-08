//! What the census keeps as rows: the last snapshot, the directories reported
//! and the holdings warned about.
//!
//! ```text
//!   put_census(Snapshot, Reported, Warnings) ──CensusRows::from_domain──> rows ──> every table emptied, then INSERT
//!       census_runs(id = 1, at)                       the time of the last census
//!       census_dirs(dir, size, placement, holding, parent)      the listed directories, in the order given
//!       census_held(holding, size, within)            the root of each holding; size NULL when it could not be read
//!       census_unreadable(dir)                        the directories the adapter could not read all of
//!       census_withheld(dir, why)                     the directories the census did not look at, or not at all of
//!       census_reported(dir, residual)                Reported
//!       holding_warnings(holding, since)              Warnings
//!   census_state ──SELECT──> rows ──state_of──> CensusState { last, reported, warnings }
//! ```
//!
//! # Invariants
//!
//! - Every census replaces all seven tables as one: the snapshot of the run
//!   before it is not kept beside the new one.
//! - A directory the census did not look at has a `why` that is `protected`,
//!   `short_of_protected` or `home_unknown`; any other tag is a [`RowError`],
//!   never a skipped row. It is not a row of `census_unreadable`: that a read
//!   failed and that the census chose not to look stay apart.
//! - A directory has a `placement` that is `held`, `outside` or `unknown`, and a
//!   `holding` exactly when it is `held`. A row that says otherwise is a
//!   [`RowError`], never a skipped row.
//! - A size that could not be read is a NULL `size` of `census_held`, never
//!   zero. What was asked of the reported directories (`Snapshot::reported`) is
//!   an answer of one run and is not kept: it is read back empty.
//! - A table holds the snapshot's directories only when `census_runs` has its
//!   row; directories with no run are a [`RowError`].
//! - The domain types carry no serde: the columns are plain text and integers.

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

/// The columns of `census_dirs`, in the order [`DirRow::from_columns`] reads.
pub(super) const DIR_COLUMNS: &str = "dir, size, placement, holding, parent";

/// The columns of `census_held`, in the order [`HeldRow::from_columns`] reads.
pub(super) const HELD_COLUMNS: &str = "holding, size, within";

/// A bytes count as stored; one past what an integer column holds is refused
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

/// One row of `census_dirs`.
pub(super) struct DirRow {
    pub(super) dir: String,
    pub(super) size: i64,
    pub(super) placement: &'static str,
    pub(super) holding: Option<String>,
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
            placement,
            holding,
            parent: top.parent.as_ref().map(|parent| parent.as_str().to_owned()),
        })
    }

    /// The row as its columns were read, in the order of [`DIR_COLUMNS`].
    pub(super) fn from_columns(
        dir: String,
        size: i64,
        placement: String,
        holding: Option<String>,
        parent: Option<String>,
    ) -> Result<TopDir, RowError> {
        let placement = match (placement.as_str(), holding) {
            (HELD, Some(holding)) => Placement::Held(name(holding, "holding", HoldingName::new)?),
            (OUTSIDE, None) => Placement::Outside,
            (UNKNOWN, None) => Placement::Unknown,
            (HELD | OUTSIDE | UNKNOWN, _) => {
                return Err(RowError::Shape {
                    column: "holding",
                    state: placement.clone(),
                });
            }
            _ => {
                return Err(RowError::Tag {
                    column: "placement",
                    value: placement.clone(),
                });
            }
        };
        Ok(TopDir {
            dir: dir_path(dir, "dir")?,
            size: bytes(size, "size")?,
            placement,
            parent: parent
                .map(|parent| dir_path(parent, "parent"))
                .transpose()?,
        })
    }
}

/// One row of `census_held`.
pub(super) struct HeldRow {
    pub(super) holding: String,
    pub(super) size: Option<i64>,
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

    /// The row as its columns were read, in the order of [`HELD_COLUMNS`].
    pub(super) fn from_columns(
        holding: String,
        size: Option<i64>,
        within: Option<String>,
    ) -> Result<HeldSize, RowError> {
        Ok(HeldSize {
            holding: name(holding, "holding", HoldingName::new)?,
            size: match size {
                Some(size) => Read::Got(bytes(size, "size")?),
                None => Read::Failed,
            },
            within: within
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

/// A directory the census did not look at, as its columns were read.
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

/// Everything a census writes, as columns.
pub(super) struct CensusRows {
    pub(super) at: i64,
    pub(super) dirs: Vec<DirRow>,
    pub(super) held: Vec<HeldRow>,
    pub(super) unreadable: Vec<String>,
    pub(super) withheld: Vec<(String, &'static str)>,
    pub(super) reported: Vec<(String, i64)>,
    pub(super) warnings: Vec<(String, i64)>,
}

impl CensusRows {
    /// The rows of a snapshot, the directories reported and the holdings warned
    /// about. A count too large for a column is [`RowError::Range`].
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
                .map(|kept| (kept.dir.as_str().to_owned(), why_tag(kept.why)))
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
}

/// What the census kept, from the rows of the seven tables.
pub(super) fn state_of(
    at: Option<i64>,
    dirs: Vec<TopDir>,
    held: Vec<HeldSize>,
    unreadable: Vec<String>,
    withheld: Vec<(String, String)>,
    reported: Vec<(String, i64)>,
    warnings: Vec<(String, i64)>,
) -> Result<CensusState, RowError> {
    let no_directories =
        dirs.is_empty() && held.is_empty() && unreadable.is_empty() && withheld.is_empty();
    let last = match at {
        Some(at) => Some(Snapshot {
            at: timestamp(at),
            held,
            top: dirs,
            unreadable: unreadable
                .into_iter()
                .map(|dir| dir_path(dir, "dir"))
                .collect::<Result<_, _>>()?,
            withheld: withheld
                .into_iter()
                .map(|(dir, why)| withheld_of(dir, &why))
                .collect::<Result<_, _>>()?,
            reported: Vec::new(),
        }),
        None if no_directories => None,
        None => {
            return Err(RowError::Shape {
                column: "at",
                state: "directories of a census that has no run".to_owned(),
            });
        }
    };
    let reported = reported
        .into_iter()
        .map(|(dir, residual)| Ok((dir_path(dir, "dir")?, bytes(residual, "residual")?)))
        .collect::<Result<Vec<_>, RowError>>()?;
    let warnings = warnings
        .into_iter()
        .map(|(holding, since)| {
            Ok((
                name(holding, "holding", HoldingName::new)?,
                timestamp(since),
            ))
        })
        .collect::<Result<Vec<(HoldingName, Timestamp)>, RowError>>()?;
    Ok(CensusState {
        last,
        reported: Reported::from_entries(reported),
        warnings: Warnings::from_entries(warnings),
    })
}
