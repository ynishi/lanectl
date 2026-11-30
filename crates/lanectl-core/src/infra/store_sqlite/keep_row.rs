//! A declared keep as a row of `keeps`, and back.
//!
//! ```text
//!   write: DeclaredKeep ──KeepRow::from_keep──> KeepRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──KeepRow::from_row──> KeepRow ──into_keep──> DeclaredKeep
//! ```
//!
//! # Invariants
//!
//! - The id is the text of a UUID, the primary key. A path and an owner have
//!   one row between them (a unique constraint of the table), so writing a
//!   declaration replaces the row of the same id and the row of the same path
//!   and owner: the domain gives a declaration made again the id of the one it
//!   replaces, so the two are the same row.
//! - The end is empty for a keep that does not end. A row whose path or owner
//!   the domain refuses, or whose path is not absolute (the use case stores no
//!   other), is [`RowError`] ([`RowError::Shape`] for the path that is not
//!   absolute), never skipped.

use std::path::Path;

use rusqlite::Row;

use super::codes::{RowError, name, time, timestamp, uuid};
use crate::domain::cleanup::{DeclaredKeep, KeepPath};
use crate::domain::ids::{KeepId, OwnerName};

/// The columns of `keeps` that [`KeepRow`] holds, in order.
pub(super) const COLUMNS: &str = "id, path, owner, declared_at, until";

/// One row of `keeps`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct KeepRow {
    pub(super) id: String,
    pub(super) path: String,
    pub(super) owner: String,
    pub(super) declared_at: i64,
    pub(super) until: Option<i64>,
}

impl KeepRow {
    /// The row a declaration is stored as.
    pub(super) fn from_keep(keep: &DeclaredKeep) -> Self {
        Self {
            id: keep.id.as_uuid().to_string(),
            path: keep.path.as_str().to_owned(),
            owner: keep.owner.as_str().to_owned(),
            declared_at: time(keep.at),
            until: keep.until.map(time),
        }
    }

    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            path: row.get(1)?,
            owner: row.get(2)?,
            declared_at: row.get(3)?,
            until: row.get(4)?,
        })
    }

    /// The declaration this row holds.
    pub(super) fn into_keep(self) -> Result<DeclaredKeep, RowError> {
        let path = name(self.path, "path", KeepPath::new)?;
        // The use case stores an absolute path and nothing else, so a relative
        // one is not a row it could have written.
        if !Path::new(path.as_str()).is_absolute() {
            return Err(RowError::Shape {
                column: "path",
                state: "a path that is not absolute".to_owned(),
            });
        }
        Ok(DeclaredKeep {
            id: KeepId::new(uuid(&self.id, "id")?),
            path,
            owner: name(self.owner, "owner", OwnerName::restore)?,
            at: timestamp(self.declared_at),
            until: self.until.map(timestamp),
        })
    }
}
