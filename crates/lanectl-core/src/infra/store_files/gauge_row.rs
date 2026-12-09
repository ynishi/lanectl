//! What is kept of a watched thing as a record of the thing and a record for
//! each of its levels that is short, and back.
//!
//! ```text
//!   write: GaugeRecord ──GaugeEntry::from_record──> GaugeEntry { GaugeRow, [LevelRow] } ──serde──> JSON
//!   read:  JSON ──serde──> GaugeEntry ──into_record──> GaugeRecord
//!
//!   GaugeRow    gauge            probe              probe_since    read_at                    subject
//!               GaugeId::name()  readable           absent         absent until a read worked disk: the path, group: the mark, else absent
//!                                failing            began
//!                                failing_reported   began
//!
//!   LevelRow    gauge   level        state       since   notified_at       a level with no record is normal
//!                       Level::name  pending     began   absent
//!                                    alerting    began   last alert
//! ```
//!
//! # Invariants
//!
//! - One [`GaugeRow`] per thing, replaced as its state changes, and one
//!   [`LevelRow`] per level of it that is not normal, written again with it as
//!   one [`GaugeEntry`]. A level record is read only with its gauge record: one
//!   of another gauge is [`RowError::Shape`], and so is every record that
//!   breaks what its state owns (a field that the state does not own is
//!   absent, and one it owns is not), never read as a guess.
//! - Every combination of the states of the two levels may be stored and read
//!   back, so no check refuses a pair ([`LadderState`] holds them all). A
//!   level that is short was read, so it has a `read_at`.
//! - The subject is the disk's path and the mark of what a group of processes
//!   picks out, and nothing else's ([`Subject::stored`] says what is written
//!   and [`Subject::from_stored`] says so for a name and a text). The mark is
//!   text that is only compared.
//! - The names of the things are [`GaugeId::name`] and the names of the levels
//!   are [`Level::name`]; the tags of the states and of the probe states are
//!   constants here. The name of a gauge is not checked against a list, because
//!   the set of names is open; a name no [`GaugeId`] has is refused when it is
//!   read.

use serde::{Deserialize, Serialize};

use super::codes::{RowError, Tag, time, timestamp};
use crate::domain::health::{
    GaugeId, GaugeRecord, GaugeState, LadderState, Level, ProbeState, Subject,
};

const PENDING: &str = "pending";
const ALERTING: &str = "alerting";
const READABLE: &str = "readable";
const FAILING: &str = "failing";
const FAILING_REPORTED: &str = "failing_reported";

/// The record of a watched thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct GaugeRow {
    pub(super) gauge: String,
    pub(super) probe: String,
    #[serde(default)]
    pub(super) probe_since: Option<i64>,
    #[serde(default)]
    pub(super) read_at: Option<i64>,
    #[serde(default)]
    pub(super) subject: Option<String>,
}

/// The record of one level of a watched thing that is not normal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LevelRow {
    pub(super) gauge: String,
    pub(super) level: String,
    pub(super) state: String,
    pub(super) since: i64,
    #[serde(default)]
    pub(super) notified_at: Option<i64>,
}

/// A watched thing with the records of its levels that are not normal: what
/// the store keeps for one [`GaugeRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct GaugeEntry {
    pub(super) gauge: GaugeRow,
    #[serde(default)]
    pub(super) levels: Vec<LevelRow>,
}

impl GaugeEntry {
    /// The entry a record is stored as.
    pub(super) fn from_record(record: &GaugeRecord) -> Self {
        let (gauge, levels) = GaugeRow::from_record(record);
        Self { gauge, levels }
    }

    /// The record this entry holds.
    ///
    /// # Errors
    ///
    /// [`RowError::Shape`] for a level record of another gauge, and every
    /// error of [`GaugeRow::into_record`].
    pub(super) fn into_record(self) -> Result<GaugeRecord, RowError> {
        // A level record is read with its gauge record; one of another has none.
        if let Some(stray) = self.levels.iter().find(|row| row.gauge != self.gauge.gauge) {
            return Err(RowError::Shape {
                column: "gauge",
                state: stray.gauge.clone(),
            });
        }
        self.gauge.into_record(self.levels)
    }
}

impl LevelRow {
    /// The record of one level of `gauge`: none for a level that is normal.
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

    /// The level and its state this record holds.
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
    /// The records a record is stored as: the record of the thing, and one for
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

    /// The record this one holds, with the records of its levels.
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
