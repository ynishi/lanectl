//! A lease's load as a row of `lease_loads`, and back.
//!
//! ```text
//!   write: LeaseLoad ──LoadRow::from_load──> LoadRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──LoadRow::from_row──> LoadRow ──into_load──> LeaseLoad
//! ```
//!
//! # Invariants
//!
//! - One row per lease, replaced as the counts grow. The row is kept after the
//!   lease ends; `status` shows a count only for a lease that is still active.
//! - The counters are stored as signed integers. A count past the largest
//!   signed integer is refused when it is written ([`RowError::Range`]), and a
//!   negative one is refused when it is read, instead of wrapping.

use rusqlite::Row;

use super::codes::{RowError, uuid};
use crate::domain::guard::LeaseLoad;
use crate::domain::ids::LeaseId;

/// The columns of `lease_loads` that [`LoadRow`] holds, in order.
pub(super) const COLUMNS: &str = "lease_id, ticks_with_entries, ticks_shared, max_entries";

/// One row of `lease_loads`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct LoadRow {
    pub(super) lease_id: String,
    pub(super) ticks_with_entries: i64,
    pub(super) ticks_shared: i64,
    pub(super) max_entries: i64,
}

fn stored(count: u64, column: &'static str) -> Result<i64, RowError> {
    i64::try_from(count).map_err(|_| RowError::Range { column })
}

impl LoadRow {
    /// The row a load is stored as.
    pub(super) fn from_load(load: &LeaseLoad) -> Result<Self, RowError> {
        Ok(Self {
            lease_id: load.lease.as_uuid().to_string(),
            ticks_with_entries: stored(load.ticks_with_entries, "ticks_with_entries")?,
            ticks_shared: stored(load.ticks_shared, "ticks_shared")?,
            max_entries: i64::from(load.max_entries),
        })
    }

    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            lease_id: row.get(0)?,
            ticks_with_entries: row.get(1)?,
            ticks_shared: row.get(2)?,
            max_entries: row.get(3)?,
        })
    }

    /// The load this row holds.
    pub(super) fn into_load(self) -> Result<LeaseLoad, RowError> {
        let count = |value: i64, column: &'static str| {
            u64::try_from(value).map_err(|_| RowError::Range { column })
        };
        Ok(LeaseLoad {
            lease: LeaseId::new(uuid(&self.lease_id, "lease_id")?),
            ticks_with_entries: count(self.ticks_with_entries, "ticks_with_entries")?,
            ticks_shared: count(self.ticks_shared, "ticks_shared")?,
            max_entries: u32::try_from(self.max_entries).map_err(|_| RowError::Range {
                column: "max_entries",
            })?,
        })
    }
}
