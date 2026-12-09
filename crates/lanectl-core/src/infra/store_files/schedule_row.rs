//! When a daemon first saw a schedule, as a record of the store, and back.
//!
//! ```text
//!   write: (ScheduleName, first_seen_at) ──ScheduleRow::from_seen──> ScheduleRow ──serde──> JSON
//!   read:  JSON ──serde──> ScheduleRow ──into_seen──> (ScheduleName, Timestamp)
//!
//!   name            the schedule's name
//!   first_seen_at   microseconds since the Unix epoch
//! ```
//!
//! # Invariants
//!
//! - One record per schedule, written once: a schedule that is seen again
//!   keeps the time it was first seen at.
//! - A name the domain refuses is [`RowError::ScheduleName`] when the record
//!   is read, never skipped.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, time, timestamp};
use crate::domain::health::ScheduleName;
use crate::domain::time::Timestamp;

/// One schedule record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ScheduleRow {
    pub(super) name: String,
    pub(super) first_seen_at: i64,
}

impl ScheduleRow {
    /// The record of a schedule first seen at `first_seen_at`.
    pub(super) fn from_seen(name: &ScheduleName, first_seen_at: Timestamp) -> Self {
        Self {
            name: name.as_str().to_owned(),
            first_seen_at: time(first_seen_at),
        }
    }

    /// The schedule this record names and when it was first seen.
    pub(super) fn into_seen(self) -> Result<(ScheduleName, Timestamp), RowError> {
        let name = ScheduleName::new(self.name).map_err(|source| RowError::ScheduleName {
            column: "name",
            source,
        })?;
        Ok((name, timestamp(self.first_seen_at)))
    }
}
