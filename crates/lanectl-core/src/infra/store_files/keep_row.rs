//! A declared keep as a record of the store, and back.
//!
//! ```text
//!   write: DeclaredKeep ──KeepRow::from_keep──> KeepRow ──serde──> JSON
//!   read:  JSON ──serde──> KeepRow ──into_keep──> DeclaredKeep
//!   KeepEnd <──end_columns / end_of──> (until, idle)   also used by the `workspace_kept` event
//! ```
//!
//! # Invariants
//!
//! - The id is the text of a UUID. A path and an owner have one record between
//!   them, so writing a declaration replaces the record of the same id and the
//!   record of the same path and owner: the domain gives a declaration made
//!   again the id of the one it replaces, so the two are the same record.
//! - How a keep ends is two fields: `until` for a fixed end, `idle` (in
//!   microseconds) for a keep that lapses once its place goes unused, and
//!   both empty for a keep that does not end. [`end_of`] refuses a record with
//!   both, as [`RowError::Shape`]. A record whose path or owner the domain
//!   refuses, or whose path is not absolute (the use case stores no other), is
//!   [`RowError`] ([`RowError::Shape`] for the path that is not absolute),
//!   never skipped.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::codes::{RowError, name, span, span_column, time, timestamp, uuid};
use crate::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath};
use crate::domain::ids::{KeepId, OwnerName};

/// One keep record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct KeepRow {
    pub(super) id: String,
    pub(super) path: String,
    pub(super) owner: String,
    pub(super) declared_at: i64,
    #[serde(default)]
    pub(super) until: Option<i64>,
    #[serde(default)]
    pub(super) idle: Option<i64>,
}

/// How a keep ends, as the two values `until` and `idle` hold it; `column`
/// names the idle span in an error.
///
/// # Errors
///
/// [`RowError::Range`] when the idle span is too long for its field.
pub(super) fn end_columns(
    end: KeepEnd,
    column: &'static str,
) -> Result<(Option<i64>, Option<i64>), RowError> {
    Ok(match end {
        KeepEnd::Never => (None, None),
        KeepEnd::At(until) => (Some(time(until)), None),
        KeepEnd::Idle(idle) => (None, Some(span_column(idle, column)?)),
    })
}

/// How a keep ends, from the two values `until` and `idle`; `column` names
/// them in an error.
///
/// # Errors
///
/// [`RowError::Shape`] when both are set, and [`RowError::Range`] when the
/// idle span is negative.
pub(super) fn end_of(
    until: Option<i64>,
    idle: Option<i64>,
    column: &'static str,
) -> Result<KeepEnd, RowError> {
    match (until, idle) {
        (None, None) => Ok(KeepEnd::Never),
        (Some(until), None) => Ok(KeepEnd::At(timestamp(until))),
        (None, Some(idle)) => Ok(KeepEnd::Idle(span(idle, column)?)),
        (Some(_), Some(_)) => Err(RowError::Shape {
            column,
            state: "both an end and an idle span".to_owned(),
        }),
    }
}

impl KeepRow {
    /// The record a declaration is stored as.
    ///
    /// # Errors
    ///
    /// [`RowError::Range`] when the idle span is too long for its field.
    pub(super) fn from_keep(keep: &DeclaredKeep) -> Result<Self, RowError> {
        let (until, idle) = end_columns(keep.end, "idle")?;
        Ok(Self {
            id: keep.id.as_uuid().to_string(),
            path: keep.path.as_str().to_owned(),
            owner: keep.owner.as_str().to_owned(),
            declared_at: time(keep.at),
            until,
            idle,
        })
    }

    /// The declaration this record holds.
    pub(super) fn into_keep(self) -> Result<DeclaredKeep, RowError> {
        let path = name(self.path, "path", KeepPath::new)?;
        // The use case stores an absolute path and nothing else, so a relative
        // one is not a record it could have written.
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
            end: end_of(self.until, self.idle, "idle")?,
        })
    }
}
