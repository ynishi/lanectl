//! What a closure can do inside one transaction: the SQL behind
//! [`StoreTx`].
//!
//! ```text
//!   live_jobs / active_leases / job / lease ──SELECT──> row ──mapper──> domain value
//!   put_job / put_lease ──mapper──> row ──INSERT OR REPLACE──>
//!   append_event ──mapper──> row ──INSERT──> events
//!   append_watch_event ──mapper──> row ──INSERT──> watch_events
//!   put_daemon_beat / daemon_beat ──mapper──> the one row of daemon_beat (id 1)
//! ```
//!
//! # Invariants
//!
//! - Every statement runs on the connection of the transaction the store
//!   thread opened; this type never begins or ends one.
//! - A rusqlite failure is [`StoreError::Busy`] when SQLite reported the
//!   database busy, and [`StoreError::Query`] otherwise. A row that does not
//!   map is [`StoreError::Corrupt`]; a value too large for its column on the
//!   way in is [`StoreError::Query`], because nothing was stored.

use rusqlite::{Connection, ErrorCode, OptionalExtension, Params};

use super::beat_row::{self, BeatRow};
use super::codes::RowError;
use super::event_row::EventRow;
use super::job_row::{self, JobRow};
use super::lease_row::{self, LeaseRow};
use super::watch_row::WatchRow;
use crate::app::ports::{SourceError, StoreError, StoreTx};
use crate::domain::event::Event;
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::job::Job;
use crate::domain::lease::Lease;
use crate::domain::watch::{DaemonBeat, WatchEvent};

/// `error` as the variant `kind`, unless SQLite reported the database busy.
pub(super) fn classify(error: rusqlite::Error, kind: fn(SourceError) -> StoreError) -> StoreError {
    if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) {
        StoreError::Busy(Box::new(error))
    } else {
        kind(Box::new(error))
    }
}

fn query(error: rusqlite::Error) -> StoreError {
    classify(error, StoreError::Query)
}

fn corrupt(error: RowError) -> StoreError {
    StoreError::Corrupt(Box::new(error))
}

fn unstorable(error: RowError) -> StoreError {
    StoreError::Query(Box::new(error))
}

/// [`StoreTx`] over the connection of an open transaction.
pub(super) struct SqliteTx<'c> {
    conn: &'c Connection,
}

impl<'c> SqliteTx<'c> {
    pub(super) fn new(conn: &'c Connection) -> Self {
        Self { conn }
    }

    fn jobs(&self, filter: &str, params: impl Params) -> Result<Vec<Job>, StoreError> {
        let sql = format!("SELECT {} FROM jobs {filter}", job_row::COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map(params, JobRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_job().map_err(corrupt))
            .collect()
    }

    fn leases(&self, filter: &str, params: impl Params) -> Result<Vec<Lease>, StoreError> {
        let sql = format!("SELECT {} FROM leases {filter}", lease_row::COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map(params, LeaseRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_lease().map_err(corrupt))
            .collect()
    }
}

impl StoreTx for SqliteTx<'_> {
    fn live_jobs(&self) -> Result<Vec<Job>, StoreError> {
        self.jobs(
            "WHERE status IN ('queued', 'running') ORDER BY queued_at, id",
            [],
        )
    }

    fn active_leases(&self) -> Result<Vec<Lease>, StoreError> {
        self.leases("WHERE status = 'active' ORDER BY granted_at, id", [])
    }

    fn job(&self, id: JobId) -> Result<Option<Job>, StoreError> {
        let key = id.as_uuid().to_string();
        let sql = format!("SELECT {} FROM jobs WHERE id = ?1", job_row::COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let row = statement
            .query_row([key], JobRow::from_row)
            .optional()
            .map_err(query)?;
        row.map(|row| row.into_job().map_err(corrupt)).transpose()
    }

    fn lease(&self, id: LeaseId) -> Result<Option<Lease>, StoreError> {
        let key = id.as_uuid().to_string();
        let sql = format!("SELECT {} FROM leases WHERE id = ?1", lease_row::COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let row = statement
            .query_row([key], LeaseRow::from_row)
            .optional()
            .map_err(query)?;
        row.map(|row| row.into_lease().map_err(corrupt)).transpose()
    }

    fn put_job(&mut self, job: &Job) -> Result<(), StoreError> {
        let r = JobRow::from_job(job).map_err(unstorable)?;
        let sql = format!(
            "INSERT OR REPLACE INTO jobs ({}) VALUES \
             (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            job_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.id,
                r.owner_name,
                r.owner_evidence,
                r.work,
                r.workspace,
                r.class,
                r.priority,
                r.status,
                r.queued_at,
                r.seen_at,
                r.started_at,
                r.ended_at,
                r.lease_id,
                r.job_end,
                r.cancel_reason,
                r.waiter_expiry,
                r.lease_expiry,
            ])
            .map_err(query)?;
        Ok(())
    }

    fn put_lease(&mut self, lease: &Lease) -> Result<(), StoreError> {
        let r = LeaseRow::from_lease(lease).map_err(unstorable)?;
        let sql = format!(
            "INSERT OR REPLACE INTO leases ({}) VALUES \
             (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            lease_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.id,
                r.job_id,
                r.lane,
                r.class,
                r.holder_name,
                r.holder_evidence,
                r.work_kind,
                r.granted_at,
                r.status,
                r.heartbeat_at,
                r.heartbeat_within,
                r.ended_at,
                r.expiry,
            ])
            .map_err(query)?;
        Ok(())
    }

    fn append_event(&mut self, event: &Event) -> Result<(), StoreError> {
        let r = EventRow::from_event(event).map_err(unstorable)?;
        let mut statement = self
            .conn
            .prepare("INSERT INTO events (job_id, at, kind, detail) VALUES (?1, ?2, ?3, ?4)")
            .map_err(query)?;
        statement
            .execute(rusqlite::params![r.job_id, r.at, r.kind, r.detail])
            .map_err(query)?;
        Ok(())
    }

    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<(), StoreError> {
        let r = WatchRow::from_event(event);
        let mut statement = self
            .conn
            .prepare("INSERT INTO watch_events (at, kind, detail) VALUES (?1, ?2, ?3)")
            .map_err(query)?;
        statement
            .execute(rusqlite::params![r.at, r.kind, r.detail])
            .map_err(query)?;
        Ok(())
    }

    fn put_daemon_beat(&mut self, beat: &DaemonBeat) -> Result<(), StoreError> {
        let r = BeatRow::from_beat(beat).map_err(unstorable)?;
        let sql = format!(
            "INSERT OR REPLACE INTO daemon_beat (id, {}) VALUES (1, ?1, ?2, ?3, ?4)",
            beat_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.holder_name,
                r.holder_evidence,
                r.started_at,
                r.beat_at,
            ])
            .map_err(query)?;
        Ok(())
    }

    fn daemon_beat(&self) -> Result<Option<DaemonBeat>, StoreError> {
        let sql = format!("SELECT {} FROM daemon_beat WHERE id = 1", beat_row::COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let row = statement
            .query_row([], BeatRow::from_row)
            .optional()
            .map_err(query)?;
        row.map(|row| row.into_beat().map_err(corrupt)).transpose()
    }
}
