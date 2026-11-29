//! What is kept of a reaction that runs under terms, as a row of
//! `reaction_runs`, and back.
//!
//! ```text
//!   write: (ReactionKey, ReactionRecord) ──ReactionRow::from_record──> ReactionRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──ReactionRow::from_row──> ReactionRow ──into_record──> (ReactionKey, ReactionRecord)
//!
//!   key                 the name of the reaction (the resource and what it does)
//!   last_attempt_at     NULL until the reaction was started once
//!   waiting_reason      NULL, or the name of a SkipKind        } both NULL or both set
//!   waiting_since       NULL, or when it was first said        }
//! ```
//!
//! # Invariants
//!
//! - One row per reaction, replaced as its record changes.
//! - A reason without a time, or a time without a reason, is
//!   [`RowError::Shape`], never read as a guess.
//! - The reason names are the ones [`SkipKind::name`] gives, so the stored
//!   text and the shown text cannot differ. The table does not list them: a
//!   name that is no kind is [`RowError::Tag`] when the row is read.

use rusqlite::Row;

use super::codes::{RowError, time, timestamp};
use crate::domain::health::{ReactionKey, ReactionRecord, SkipKind, Waiting};

/// The columns of `reaction_runs` that [`ReactionRow`] holds, in order.
pub(super) const COLUMNS: &str = "key, last_attempt_at, waiting_reason, waiting_since";

/// One row of `reaction_runs`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ReactionRow {
    pub(super) key: String,
    pub(super) last_attempt_at: Option<i64>,
    pub(super) waiting_reason: Option<String>,
    pub(super) waiting_since: Option<i64>,
}

impl ReactionRow {
    /// The row a record is stored as.
    pub(super) fn from_record(key: &ReactionKey, record: &ReactionRecord) -> Self {
        Self {
            key: key.as_str().to_owned(),
            last_attempt_at: record.last_attempt_at.map(time),
            waiting_reason: record.waiting.map(|waiting| waiting.kind.name().to_owned()),
            waiting_since: record.waiting.map(|waiting| time(waiting.since)),
        }
    }

    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            key: row.get(0)?,
            last_attempt_at: row.get(1)?,
            waiting_reason: row.get(2)?,
            waiting_since: row.get(3)?,
        })
    }

    /// The record this row holds, with the name it is kept under.
    pub(super) fn into_record(self) -> Result<(ReactionKey, ReactionRecord), RowError> {
        let waiting = match (&self.waiting_reason, self.waiting_since) {
            (None, None) => None,
            (Some(reason), Some(since)) => Some(Waiting {
                kind: SkipKind::from_name(reason).ok_or_else(|| RowError::Tag {
                    column: "waiting_reason",
                    value: reason.clone(),
                })?,
                since: timestamp(since),
            }),
            (Some(_), None) => {
                return Err(RowError::Shape {
                    column: "waiting_since",
                    state: self.key,
                });
            }
            (None, Some(_)) => {
                return Err(RowError::Shape {
                    column: "waiting_reason",
                    state: self.key,
                });
            }
        };
        Ok((
            ReactionKey::from_stored(self.key),
            ReactionRecord {
                last_attempt_at: self.last_attempt_at.map(timestamp),
                waiting,
            },
        ))
    }
}
