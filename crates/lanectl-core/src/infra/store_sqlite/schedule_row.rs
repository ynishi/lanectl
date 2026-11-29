//! When a daemon first saw a schedule, as a row of `schedules`, and back.
//!
//! ```text
//!   write: (ScheduleName, first_seen_at) ──INSERT OR IGNORE──> schedules
//!   read:  SELECT ──ScheduleRow::from_row──> ScheduleRow ──into_seen──> (ScheduleName, Timestamp)
//!
//!   name            the schedule's name
//!   first_seen_at   microseconds since the Unix epoch
//! ```
//!
//! # Invariants
//!
//! - One row per schedule, written once: a schedule that is seen again keeps
//!   the time it was first seen at.
//! - A name the domain refuses is [`RowError::ScheduleName`] when the row is
//!   read, never skipped.

use rusqlite::Row;

use super::codes::{RowError, timestamp};
use crate::domain::health::ScheduleName;
use crate::domain::time::Timestamp;

/// The columns of `schedules` that [`ScheduleRow`] holds, in order.
pub(super) const COLUMNS: &str = "name, first_seen_at";

/// One row of `schedules`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ScheduleRow {
    pub(super) name: String,
    pub(super) first_seen_at: i64,
}

impl ScheduleRow {
    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            name: row.get(0)?,
            first_seen_at: row.get(1)?,
        })
    }

    /// The schedule this row names and when it was first seen.
    pub(super) fn into_seen(self) -> Result<(ScheduleName, Timestamp), RowError> {
        let name = ScheduleName::new(self.name).map_err(|source| RowError::ScheduleName {
            column: "name",
            source,
        })?;
        Ok((name, timestamp(self.first_seen_at)))
    }
}
