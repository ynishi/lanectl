//! A note of an inbox as a row of `inbox`, read together with the event of
//! `watch_events` it is about.
//!
//! ```text
//!   inbox i JOIN watch_events w ON w.seq = i.event_seq ──LetterRow::from_row──> LetterRow ──into_letter──> Letter
//! ```
//!
//! # Invariants
//!
//! - A note is unread exactly when its `read_at` is NULL: that column is the
//!   one place the two states of [`Read`] are spelt, and [`UNREAD`] is the one
//!   condition on it.
//! - The note holds no words. The event is read with the same reader as the
//!   rows of `log`, so a note about an event shows what `log` shows of it.
//! - A name that is not an owner name and an event that is not one are
//!   [`RowError`]s, never skipped rows. A note is read joined with its event, so
//!   a note that points at no event (which the record, whose events are never
//!   removed, does not make) is neither listed nor counted as unread: the list
//!   and the count read the same notes.

use rusqlite::Row;

use super::codes::{RowError, name, timestamp};
use super::watch_row;
use crate::domain::ids::OwnerName;
use crate::domain::inbox::{Letter, LetterId, Read};
use crate::domain::watch::Seq;

/// The columns a note is read with: its own, then the event's.
pub(super) const COLUMNS: &str = "i.id, i.owner, i.event_seq, i.at, i.read_at, \
     w.at, w.kind, w.detail, w.sweep_path, w.sweep_holding";

/// The condition that a note is unread.
pub(super) const UNREAD: &str = "i.read_at IS NULL";

/// One note and its event as the columns hold them.
pub(super) struct LetterRow {
    id: i64,
    owner: String,
    event_seq: i64,
    at: i64,
    read_at: Option<i64>,
    event_at: i64,
    event_kind: String,
    event_detail: Option<String>,
    event_sweep_path: Option<String>,
    event_sweep_holding: Option<String>,
}

impl LetterRow {
    /// Reads the columns of [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            owner: row.get(1)?,
            event_seq: row.get(2)?,
            at: row.get(3)?,
            read_at: row.get(4)?,
            event_at: row.get(5)?,
            event_kind: row.get(6)?,
            event_detail: row.get(7)?,
            event_sweep_path: row.get(8)?,
            event_sweep_holding: row.get(9)?,
        })
    }

    /// The note this row holds.
    pub(super) fn into_letter(self) -> Result<Letter, RowError> {
        let event = watch_row::read::event_of_row(
            self.event_at,
            &self.event_kind,
            self.event_detail.as_deref(),
            self.event_sweep_path.as_deref(),
            self.event_sweep_holding.as_deref(),
        )?;
        Ok(Letter {
            id: LetterId::new(self.id),
            to: name(self.owner, "owner", OwnerName::restore)?,
            about: (Seq::new(self.event_seq), event),
            at: timestamp(self.at),
            read: match self.read_at {
                None => Read::Unread,
                Some(at) => Read::ReadAt(timestamp(at)),
            },
        })
    }
}
