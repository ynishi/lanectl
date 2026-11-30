//! The daemon's beat as the one row of `daemon_beat`, and back.
//!
//! ```text
//!   write: DaemonBeat ──BeatRow::from_beat──> BeatRow ──params──> INSERT OR REPLACE (id = 1)
//!   read:  SELECT ──BeatRow::from_row──> BeatRow ──into_beat──> BeatRecord ──restore::beat──> DaemonBeat
//! ```
//!
//! # Invariants
//!
//! - The table holds at most one row, whose `id` is 1, so a write replaces the
//!   beat of the daemon before it.
//! - The holder's evidence is the same document as a lease holder's
//!   (`EvidenceDto`). A beat whose holder names no process is refused by
//!   `restore::beat`.

use rusqlite::Row;

use super::codes::{self, EvidenceDto, RowError, from_json, time, timestamp, to_json};
use crate::domain::ids::OwnerName;
use crate::domain::owner::Owner;
use crate::domain::restore::{self, BeatRecord};
use crate::domain::watch::DaemonBeat;

/// The columns of `daemon_beat` that [`BeatRow`] holds, in order (not `id`).
pub(super) const COLUMNS: &str = "holder_name, holder_evidence, started_at, beat_at";

/// The row of `daemon_beat`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BeatRow {
    pub(super) holder_name: String,
    pub(super) holder_evidence: String,
    pub(super) started_at: i64,
    pub(super) beat_at: i64,
}

impl BeatRow {
    /// The row a beat is stored as.
    pub(super) fn from_beat(beat: &DaemonBeat) -> Result<Self, RowError> {
        Ok(Self {
            holder_name: beat.holder().name().as_str().to_owned(),
            holder_evidence: to_json(
                &EvidenceDto::from_domain(beat.holder().evidence()),
                "holder_evidence",
            )?,
            started_at: time(beat.started_at()),
            beat_at: time(beat.beat_at()),
        })
    }

    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            holder_name: row.get(0)?,
            holder_evidence: row.get(1)?,
            started_at: row.get(2)?,
            beat_at: row.get(3)?,
        })
    }

    /// The beat this row holds.
    pub(super) fn into_beat(self) -> Result<DaemonBeat, RowError> {
        let evidence = from_json::<EvidenceDto>(&self.holder_evidence, "holder_evidence")?
            .into_domain("holder_evidence")?;
        let holder = Owner::new(
            codes::name(self.holder_name, "holder_name", OwnerName::restore)?,
            evidence,
        );
        restore::beat(BeatRecord {
            holder,
            started_at: timestamp(self.started_at),
            beat_at: timestamp(self.beat_at),
        })
        .map_err(RowError::Restore)
    }
}
