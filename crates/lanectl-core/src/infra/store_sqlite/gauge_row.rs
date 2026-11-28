//! What is kept of a watched resource as a row of `gauge_states`, and back.
//!
//! ```text
//!   write: GaugeRecord ──GaugeRow::from_record──> GaugeRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──GaugeRow::from_row──> GaugeRow ──into_record──> GaugeRecord
//!
//!   state       since        notified_at     probe              probe_since
//!   normal      NULL         NULL            readable           NULL
//!   pending     began        NULL            failing            began
//!   alerting    began        last alert      failing_reported   began
//!
//!   kind    subject          read_at
//!   disk    the path         NULL until a read worked
//!   memory  NULL             NULL until a read worked
//!   swap    NULL             NULL until a read worked
//! ```
//!
//! # Invariants
//!
//! - One row per resource, replaced as its state changes.
//! - A column that the state does not own is NULL, and one it owns is not: a
//!   row that breaks this is [`RowError::Shape`], never read as a guess. The
//!   subject is owned by the disk alone, and a state that is short was read,
//!   so it has a `read_at`.
//! - The tags are written once, as constants here (the kinds are
//!   [`GaugeKind::name`]). The `CHECK`s of the migration are SQL and cannot
//!   share the constants; a test writes a record of every kind, state and
//!   probe state and compares what the table holds with [`written_tags`], so
//!   the two cannot drift apart.

use rusqlite::Row;

use super::codes::{RowError, Tag, time, timestamp};
use crate::domain::health::{GaugeKind, GaugeRecord, GaugeState, ProbeState, Subject};
use crate::domain::time::Timestamp;

/// The columns of `gauge_states` that [`GaugeRow`] holds, in order.
pub(super) const COLUMNS: &str =
    "kind, state, since, notified_at, probe, probe_since, read_at, subject";

const NORMAL: &str = "normal";
const PENDING: &str = "pending";
const ALERTING: &str = "alerting";
const READABLE: &str = "readable";
const FAILING: &str = "failing";
const FAILING_REPORTED: &str = "failing_reported";

tags!(GaugeKind {
    GaugeKind::DiskFree => GaugeKind::DiskFree.name(),
    GaugeKind::MemoryAvailable => GaugeKind::MemoryAvailable.name(),
    GaugeKind::SwapUsed => GaugeKind::SwapUsed.name(),
});

/// Every tag the row writer can produce, in the three tag columns.
#[cfg(test)]
pub(super) fn written_tags() -> (Vec<&'static str>, Vec<&'static str>, Vec<&'static str>) {
    (
        GaugeKind::ALL.iter().map(|kind| kind.tag()).collect(),
        vec![NORMAL, PENDING, ALERTING],
        vec![READABLE, FAILING, FAILING_REPORTED],
    )
}

/// One row of `gauge_states`, as the columns hold it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct GaugeRow {
    pub(super) kind: String,
    pub(super) state: String,
    pub(super) since: Option<i64>,
    pub(super) notified_at: Option<i64>,
    pub(super) probe: String,
    pub(super) probe_since: Option<i64>,
    pub(super) read_at: Option<i64>,
    pub(super) subject: Option<String>,
}

impl GaugeRow {
    /// The row a record is stored as.
    pub(super) fn from_record(record: &GaugeRecord) -> Self {
        let (state, since, notified_at) = match record.gauge {
            GaugeState::Normal => (NORMAL, None, None),
            GaugeState::Pending { since } => (PENDING, Some(time(since)), None),
            GaugeState::Alerting { since, notified_at } => {
                (ALERTING, Some(time(since)), Some(time(notified_at)))
            }
        };
        let (probe, probe_since) = match record.probe {
            ProbeState::Readable => (READABLE, None),
            ProbeState::Failing { since } => (FAILING, Some(time(since))),
            ProbeState::FailingReported { since } => (FAILING_REPORTED, Some(time(since))),
        };
        let subject = match &record.subject {
            Subject::Disk { path } => Some(path.clone()),
            Subject::Memory | Subject::Swap => None,
        };
        Self {
            kind: record.kind().tag().to_owned(),
            state: state.to_owned(),
            since,
            notified_at,
            probe: probe.to_owned(),
            probe_since,
            read_at: record.read_at.map(time),
            subject,
        }
    }

    /// Reads the row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            kind: row.get(0)?,
            state: row.get(1)?,
            since: row.get(2)?,
            notified_at: row.get(3)?,
            probe: row.get(4)?,
            probe_since: row.get(5)?,
            read_at: row.get(6)?,
            subject: row.get(7)?,
        })
    }

    /// The record this row holds.
    pub(super) fn into_record(self) -> Result<GaugeRecord, RowError> {
        let kind = GaugeKind::from_tag("kind", &self.kind)?;
        let gauge = self.gauge_state()?;
        let probe = self.probe_state()?;
        let read_at = self.read_at.map(timestamp);
        if read_at.is_none() && gauge != GaugeState::Normal {
            return Err(RowError::Shape {
                column: "read_at",
                state: self.state,
            });
        }
        let subject = self.subject(kind)?;
        Ok(GaugeRecord {
            subject,
            gauge,
            probe,
            read_at,
        })
    }

    /// What the row was judged for: the disk's path, and nothing for the others.
    fn subject(&self, kind: GaugeKind) -> Result<Subject, RowError> {
        let shape = || RowError::Shape {
            column: "subject",
            state: self.kind.clone(),
        };
        match (kind, &self.subject) {
            (GaugeKind::DiskFree, Some(path)) => Ok(Subject::Disk { path: path.clone() }),
            (GaugeKind::MemoryAvailable, None) => Ok(Subject::Memory),
            (GaugeKind::SwapUsed, None) => Ok(Subject::Swap),
            (GaugeKind::DiskFree, None)
            | (GaugeKind::MemoryAvailable | GaugeKind::SwapUsed, Some(_)) => Err(shape()),
        }
    }

    fn gauge_state(&self) -> Result<GaugeState, RowError> {
        let shape = |column: &'static str| RowError::Shape {
            column,
            state: self.state.clone(),
        };
        let since = self.since.map(timestamp);
        let notified_at = self.notified_at.map(timestamp);
        match self.state.as_str() {
            NORMAL => match (since, notified_at) {
                (None, None) => Ok(GaugeState::Normal),
                (Some(_), _) => Err(shape("since")),
                (None, Some(_)) => Err(shape("notified_at")),
            },
            PENDING => match (since, notified_at) {
                (Some(since), None) => Ok(GaugeState::Pending { since }),
                (None, _) => Err(shape("since")),
                (Some(_), Some(_)) => Err(shape("notified_at")),
            },
            ALERTING => both(since, notified_at, shape),
            other => Err(RowError::Tag {
                column: "state",
                value: other.to_owned(),
            }),
        }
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

/// An alerting state needs both its times.
fn both(
    since: Option<Timestamp>,
    notified_at: Option<Timestamp>,
    shape: impl Fn(&'static str) -> RowError,
) -> Result<GaugeState, RowError> {
    let since = since.ok_or_else(|| shape("since"))?;
    let notified_at = notified_at.ok_or_else(|| shape("notified_at"))?;
    Ok(GaugeState::Alerting { since, notified_at })
}
