//! What is kept of a watched thing as a row of `gauge_states` and a row of
//! `gauge_levels` for each of its levels that is short, and back.
//!
//! ```text
//!   write: GaugeRecord ──GaugeRow::from_record──> (GaugeRow, [LevelRow]) ──params──> INSERT OR REPLACE + DELETE + INSERT
//!   read:  SELECT ──GaugeRow::from_row, LevelRow::from_row──> GaugeRow + its LevelRows ──into_record──> GaugeRecord
//!
//!   gauge_states   gauge            probe              probe_since    read_at                   subject
//!                  GaugeId::name()  readable           NULL           NULL until a read worked  disk: the path, group: the mark, else NULL
//!                                   failing            began
//!                                   failing_reported   began
//!
//!   gauge_levels   gauge   level        state       since   notified_at       a level with no row is normal
//!                          Level::name  pending     began   NULL
//!                                       alerting    began   last alert
//! ```
//!
//! # Invariants
//!
//! - One row per thing in `gauge_states`, replaced as its state changes, and
//!   one row per level of it that is not normal in `gauge_levels`, which is
//!   deleted and written again with it, in the same transaction. A level row
//!   is read only with its gauge row: one without is [`RowError::Shape`], and
//!   so is every row that breaks what its state owns (a column that the state
//!   does not own is NULL, and one it owns is not), never read as a guess.
//! - Every combination of the states of the two levels may be stored and read
//!   back, so no check refuses a pair ([`LadderState`] holds them all). A
//!   level that is short was read, so it has a `read_at`.
//! - The subject column is the disk's path and the mark of what a group of
//!   processes picks out, and nothing else's ([`Subject::stored`] says what is
//!   written and [`Subject::from_stored`] says so for a name and a text). The
//!   mark is text that is only compared; the column has no `CHECK` on it.
//! - The names of the things are [`GaugeId::name`] and the names of the levels
//!   are [`Level::name`]; the tags of the states and of the probe states are
//!   constants here. The `CHECK`s of the migration are SQL and cannot share
//!   them; a test writes a record of every level, state and probe state and
//!   compares what the tables hold with [`written_tags`], so the two cannot
//!   drift apart. The name of a gauge has no `CHECK`, because the set of names
//!   is open; a name no [`GaugeId`] has is refused when it is read.

use rusqlite::Row;

use super::codes::{RowError, Tag, time, timestamp};
use crate::domain::health::{
    GaugeId, GaugeRecord, GaugeState, LadderState, Level, ProbeState, Subject,
};

/// The columns of `gauge_states` that [`GaugeRow`] holds, in order.
pub(super) const GAUGE_COLUMNS: &str = "gauge, probe, probe_since, read_at, subject";

/// The columns of `gauge_levels` that [`LevelRow`] holds, in order.
pub(super) const LEVEL_COLUMNS: &str = "gauge, level, state, since, notified_at";

const PENDING: &str = "pending";
const ALERTING: &str = "alerting";
const READABLE: &str = "readable";
const FAILING: &str = "failing";
const FAILING_REPORTED: &str = "failing_reported";

tags!(Level {
    Level::Warning => Level::Warning.name(),
    Level::Critical => Level::Critical.name(),
});

/// Every tag the row writers can produce, in the three tag columns that have a
/// `CHECK`: the level, the state of a level and the probe state.
#[cfg(test)]
pub(super) fn written_tags() -> (Vec<&'static str>, Vec<&'static str>, Vec<&'static str>) {
    (
        Level::ALL.iter().map(|level| level.name()).collect(),
        vec![PENDING, ALERTING],
        vec![READABLE, FAILING, FAILING_REPORTED],
    )
}

/// One row of `gauge_states`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct GaugeRow {
    pub(super) gauge: String,
    pub(super) probe: String,
    pub(super) probe_since: Option<i64>,
    pub(super) read_at: Option<i64>,
    pub(super) subject: Option<String>,
}

/// One row of `gauge_levels`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct LevelRow {
    pub(super) gauge: String,
    pub(super) level: String,
    pub(super) state: String,
    pub(super) since: i64,
    pub(super) notified_at: Option<i64>,
}

impl LevelRow {
    /// The row of one level of `gauge`: none for a level that is normal.
    fn of(gauge: &str, level: Level, state: GaugeState) -> Option<Self> {
        let (state, since, notified_at) = match state {
            GaugeState::Normal => return None,
            GaugeState::Pending { since } => (PENDING, time(since), None),
            GaugeState::Alerting { since, notified_at } => {
                (ALERTING, time(since), Some(time(notified_at)))
            }
        };
        Some(Self {
            gauge: gauge.to_owned(),
            level: level.tag().to_owned(),
            state: state.to_owned(),
            since,
            notified_at,
        })
    }

    /// Reads the row selected with [`LEVEL_COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            gauge: row.get(0)?,
            level: row.get(1)?,
            state: row.get(2)?,
            since: row.get(3)?,
            notified_at: row.get(4)?,
        })
    }

    /// The level and its state this row holds.
    fn into_state(self) -> Result<(Level, GaugeState), RowError> {
        let level = Level::from_tag("level", &self.level)?;
        let since = timestamp(self.since);
        let notified_at = self.notified_at.map(timestamp);
        let state = match (self.state.as_str(), notified_at) {
            (PENDING, None) => GaugeState::Pending { since },
            (PENDING, Some(_)) => {
                return Err(RowError::Shape {
                    column: "notified_at",
                    state: self.state.clone(),
                });
            }
            (ALERTING, Some(notified_at)) => GaugeState::Alerting { since, notified_at },
            (ALERTING, None) => {
                return Err(RowError::Shape {
                    column: "notified_at",
                    state: self.state.clone(),
                });
            }
            (other, _) => {
                return Err(RowError::Tag {
                    column: "state",
                    value: other.to_owned(),
                });
            }
        };
        Ok((level, state))
    }
}

impl GaugeRow {
    /// The rows a record is stored as: the row of the thing, and a row for
    /// each of its levels that is not normal.
    pub(super) fn from_record(record: &GaugeRecord) -> (Self, Vec<LevelRow>) {
        let (probe, probe_since) = match record.probe {
            ProbeState::Readable => (READABLE, None),
            ProbeState::Failing { since } => (FAILING, Some(time(since))),
            ProbeState::FailingReported { since } => (FAILING_REPORTED, Some(time(since))),
        };
        let subject = record.subject.stored().map(str::to_owned);
        let gauge = record.id().name();
        let levels = record
            .ladder
            .steps()
            .into_iter()
            .filter_map(|(level, state)| LevelRow::of(&gauge, level, state))
            .collect();
        let row = Self {
            gauge,
            probe: probe.to_owned(),
            probe_since,
            read_at: record.read_at.map(time),
            subject,
        };
        (row, levels)
    }

    /// Reads the row selected with [`GAUGE_COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            gauge: row.get(0)?,
            probe: row.get(1)?,
            probe_since: row.get(2)?,
            read_at: row.get(3)?,
            subject: row.get(4)?,
        })
    }

    /// The record this row holds, with the rows of its levels.
    pub(super) fn into_record(self, levels: Vec<LevelRow>) -> Result<GaugeRecord, RowError> {
        let id = GaugeId::from_name(&self.gauge).map_err(|_| RowError::Tag {
            column: "gauge",
            value: self.gauge.clone(),
        })?;
        let probe = self.probe_state()?;
        let read_at = self.read_at.map(timestamp);
        let mut ladder = LadderState::normal();
        for row in levels {
            let (level, state) = row.into_state()?;
            ladder = ladder.with(level, state);
        }
        if read_at.is_none() && ladder != LadderState::normal() {
            return Err(RowError::Shape {
                column: "read_at",
                state: self.gauge,
            });
        }
        let subject = Subject::from_stored(id, self.subject).map_err(|_| RowError::Shape {
            column: "subject",
            state: self.gauge.clone(),
        })?;
        Ok(GaugeRecord {
            subject,
            ladder,
            probe,
            read_at,
        })
    }

    fn probe_state(&self) -> Result<ProbeState, RowError> {
        let shape = |column: &'static str| RowError::Shape {
            column,
            state: self.probe.clone(),
        };
        let since = self.probe_since.map(timestamp);
        match (self.probe.as_str(), since) {
            (READABLE, None) => Ok(ProbeState::Readable),
            (READABLE, Some(_)) => Err(shape("probe_since")),
            (FAILING, Some(since)) => Ok(ProbeState::Failing { since }),
            (FAILING_REPORTED, Some(since)) => Ok(ProbeState::FailingReported { since }),
            (FAILING | FAILING_REPORTED, None) => Err(shape("probe_since")),
            (other, _) => Err(RowError::Tag {
                column: "probe",
                value: other.to_owned(),
            }),
        }
    }
}
