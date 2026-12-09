//! What is kept of a reaction that runs under terms, as a record of the store,
//! and back.
//!
//! ```text
//!   write: (ReactionKey, ReactionRecord) ──ReactionRow::from_record──> ReactionRow ──serde──> JSON
//!   read:  JSON ──serde──> ReactionRow ──into_record──> (ReactionKey, ReactionRecord)
//!
//!   key                 the name of the reaction (the resource and what it does)
//!   last_attempt_at     absent until the reaction was started once
//!   waiting_reason      absent, or the name of a SkipKind        } both absent or both set
//!   waiting_since       absent, or when it was first said        }
//! ```
//!
//! # Invariants
//!
//! - One record per reaction, replaced as it changes.
//! - A reason without a time, or a time without a reason, is
//!   [`RowError::Shape`], never read as a guess.
//! - The reason names are the ones [`SkipKind::name`] gives, so the stored
//!   text and the shown text cannot differ. The store does not list them: a
//!   name that is no kind is [`RowError::Tag`] when the record is read.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, time, timestamp};
use crate::domain::health::{ReactionKey, ReactionRecord, SkipKind, Waiting};

/// One reaction record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ReactionRow {
    pub(super) key: String,
    #[serde(default)]
    pub(super) last_attempt_at: Option<i64>,
    #[serde(default)]
    pub(super) waiting_reason: Option<String>,
    #[serde(default)]
    pub(super) waiting_since: Option<i64>,
}

impl ReactionRow {
    /// The record a reaction is stored as.
    pub(super) fn from_record(key: &ReactionKey, record: &ReactionRecord) -> Self {
        Self {
            key: key.as_str().to_owned(),
            last_attempt_at: record.last_attempt_at.map(time),
            waiting_reason: record.waiting.map(|waiting| waiting.kind.name().to_owned()),
            waiting_since: record.waiting.map(|waiting| time(waiting.since)),
        }
    }

    /// The record this one holds, with the name it is kept under.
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
