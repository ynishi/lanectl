//! A lease's load as a record of the store, and back.
//!
//! ```text
//!   write: LeaseLoad ──LoadRow::from_load──> LoadRow ──serde──> JSON
//!   read:  JSON ──serde──> LoadRow ──into_load──> LeaseLoad
//! ```
//!
//! # Invariants
//!
//! - One record per lease, replaced as the counts grow. The record is kept
//!   after the lease ends; `status` shows a count only for a lease that is
//!   still active.
//! - The counters are stored as signed integers. A count past the largest
//!   signed integer is refused when it is written ([`RowError::Range`]), and a
//!   negative one is refused when it is read, instead of wrapping.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, uuid};
use crate::domain::guard::LeaseLoad;
use crate::domain::ids::LeaseId;

/// One load record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The record a load is stored as.
    pub(super) fn from_load(load: &LeaseLoad) -> Result<Self, RowError> {
        Ok(Self {
            lease_id: load.lease.as_uuid().to_string(),
            ticks_with_entries: stored(load.ticks_with_entries, "ticks_with_entries")?,
            ticks_shared: stored(load.ticks_shared, "ticks_shared")?,
            max_entries: i64::from(load.max_entries),
        })
    }

    /// The load this record holds.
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
