//! A hold for a cleaning as a row of `cleanings`, and back.
//!
//! ```text
//!   write: Cleaning ──CleaningRow::from_cleaning──> CleaningRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──CleaningRow::from_row──> CleaningRow ──into_cleaning──> CleaningRecord ──restore::cleaning──> Cleaning
//! ```
//!
//! # Invariants
//!
//! - One row per target: a second hold of the same target replaces the first,
//!   which the queue only makes once the first has ended.
//! - `workspaces` is the whole group, the target and the workspaces that
//!   overlap it, as a JSON array of keys; the group is rebuilt from the target
//!   and that list, so the target in the list is not repeated and the order of
//!   the list does not matter.
//! - The holder's evidence is the same document as a lease holder's
//!   (`EvidenceDto`). A hold whose holder names no process is refused by
//!   `restore::cleaning`.

use rusqlite::Row;

use super::codes::{self, EvidenceDto, RowError, from_json, time, timestamp, to_json};
use crate::domain::cleanup::WorkspaceGroup;
use crate::domain::ids::{OwnerName, WorkspaceKey};
use crate::domain::owner::Owner;
use crate::domain::queue::Cleaning;
use crate::domain::restore::{self, CleaningRecord};

/// The columns of `cleanings` that [`CleaningRow`] holds, in order.
pub(super) const COLUMNS: &str =
    "target, workspaces, holder_name, holder_evidence, began_at, until";

/// One row of `cleanings`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct CleaningRow {
    pub(super) target: String,
    pub(super) workspaces: String,
    pub(super) holder_name: String,
    pub(super) holder_evidence: String,
    pub(super) began_at: i64,
    pub(super) until: i64,
}

impl CleaningRow {
    /// The row a hold is stored as.
    pub(super) fn from_cleaning(cleaning: &Cleaning) -> Result<Self, RowError> {
        let members: Vec<&str> = cleaning
            .group()
            .members()
            .map(WorkspaceKey::as_str)
            .collect();
        Ok(Self {
            target: cleaning.target().as_str().to_owned(),
            workspaces: to_json(&members, "workspaces")?,
            holder_name: cleaning.holder().name().as_str().to_owned(),
            holder_evidence: to_json(
                &EvidenceDto::from_domain(cleaning.holder().evidence()),
                "holder_evidence",
            )?,
            began_at: time(cleaning.began_at()),
            until: time(cleaning.until()),
        })
    }

    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            target: row.get(0)?,
            workspaces: row.get(1)?,
            holder_name: row.get(2)?,
            holder_evidence: row.get(3)?,
            began_at: row.get(4)?,
            until: row.get(5)?,
        })
    }

    /// The hold this row holds.
    pub(super) fn into_cleaning(self) -> Result<Cleaning, RowError> {
        let target = codes::name(self.target, "target", WorkspaceKey::new)?;
        let members = from_json::<Vec<String>>(&self.workspaces, "workspaces")?
            .into_iter()
            .map(|raw| codes::name(raw, "workspaces", WorkspaceKey::new))
            .collect::<Result<Vec<_>, _>>()?;
        let evidence = from_json::<EvidenceDto>(&self.holder_evidence, "holder_evidence")?
            .into_domain("holder_evidence")?;
        let holder = Owner::new(
            codes::name(self.holder_name, "holder_name", OwnerName::restore)?,
            evidence,
        );
        restore::cleaning(CleaningRecord {
            group: WorkspaceGroup::new(target, members),
            holder,
            began_at: timestamp(self.began_at),
            until: timestamp(self.until),
        })
        .map_err(RowError::Restore)
    }
}
