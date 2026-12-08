//! What a closure can do inside one transaction: the SQL behind
//! [`StoreTx`].
//!
//! ```text
//!   live_jobs / active_leases / job / lease ──SELECT──> row ──mapper──> domain value
//!   jobs_since / last_job_of_owner / last_ended_job_of_owner ──SELECT ... ORDER BY ... LIMIT──> jobs (the ones that ended since a time; the last queued of an owner; the one of an owner that ended last)
//!   job_events_since / watch_events_since ──SELECT ... ORDER BY at DESC, seq DESC LIMIT──> events, watch_events ──mapper──> event
//!   last_burst_grant ──SELECT MAX(at) ... the grants above a capacity (index events_burst_grants)──> events
//!   burst_grants ──SELECT job_id ... WHERE job_id IN (..), the grants above a capacity (index events_by_job)──> events
//!   put_job / put_lease ──mapper──> row ──INSERT OR REPLACE──>
//!   append_event ──mapper──> row ──INSERT──> events
//!   watch_event / watch_events_after / newest_watch_seq ──SELECT ... WHERE seq ...──> watch_events (with their `seq`)
//!   append_watch_event ──mapper──> row ──INSERT──> watch_events ──last_insert_rowid──> the Seq
//!   owners_who_used ──SELECT owner_name, MAX(LAST_USE) ... GROUP BY owner_name──> jobs (LAST_USE is the one the workspace_uses reads)
//!   put_letters / letters / mark_read / unread / addressees_of ──inbox_row──> inbox (a note has no words; its event is joined)
//!   put_push_cursor / push_cursor ──> the one row of push_cursor (id 1)
//!   put_daemon_beat / daemon_beat ──mapper──> the one row of daemon_beat (id 1)
//!   put_daemon_run / daemon_run ──mapper──> the one row of daemon_run (id 1)
//!   known_workspaces ──SELECT DISTINCT workspace──> jobs
//!   workspace_uses ──SELECT workspace, the newest time of any job──> jobs
//!   lease_uses ──SELECT the workspace of the job, the newest grant, beat or end of any lease──> leases JOIN jobs
//!   put_cleaning / cleanings / delete_cleaning ──mapper──> cleanings (one row per target)
//!   put_sighting / live_sightings / recent_sightings / latest_sighting_of / delete_sighting ──mapper──> sightings
//!   put_lease_load / lease_load / lease_loads ──mapper──> lease_loads
//!   forget_cleared_sightings_beyond / forget_loads_of_inactive_leases ──DELETE──> sightings, lease_loads
//!   put_gauge_state / gauge_states / delete_gauge_state ──mapper──> gauge_states (one row per thing watched) and gauge_levels (one per level that is short), together
//!   put_keep / keeps / delete_keep ──mapper──> keeps (one row per declaration; one per path and owner)
//!   put_reaction_run / reaction_run / reaction_runs ──mapper──> reaction_runs (one row per reaction)
//!   put_schedule / schedules ──mapper──> schedules (one row per schedule; the first sighting stays)
//!   put_census / census_state ──census_row──> census_runs, census_dirs, census_held, census_unreadable, census_withheld, census_reported and holding_warnings (all seven replaced together)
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
//! - No state tag of a sighting is typed here: every condition on it comes from
//!   `sighting_row` (see its invariants).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OptionalExtension, Params};

use super::beat_row::{self, BeatRow};
use super::census_row::{self, CensusRows, DirRow, HeldRow};
use super::cleaning_row::{self, CleaningRow};
use super::codes::{self, RowError};
use super::event_row::{self, EventRow};
use super::gauge_row::{self, GaugeRow, LevelRow};
use super::inbox_row::{self, LetterRow};
use super::job_row::{self, JobRow};
use super::keep_row::{self, KeepRow};
use super::lease_row::{self, LeaseRow};
use super::load_row::{self, LoadRow};
use super::reaction_row::{self, ReactionRow};
use super::run_row::{self, RunRow, StoredRunRow};
use super::schedule_row::{self, ScheduleRow};
use super::sighting_row::{self, SightingRow};
use super::watch_row::{self, WatchRow};
use crate::app::RunRecord;
use crate::app::ports::{CensusState, SourceError, StoreError, StoreTx, Which};
use crate::domain::census::{Reported, Snapshot};
use crate::domain::cleanup::{DeclaredKeep, WorkspaceUse};
use crate::domain::event::Event;
use crate::domain::guard::{LeaseLoad, Sighting, Standing};
use crate::domain::health::{GaugeId, GaugeRecord, ReactionKey, ReactionRecord, ScheduleName};
use crate::domain::history::{JobFilter, LogFilter, RecordLimit};
use crate::domain::holding::Warnings;
use crate::domain::ids::{JobId, KeepId, LeaseId, OwnerName, OwnerQuery, WorkspaceKey};
use crate::domain::inbox::{Letter, LetterId, Used};
use crate::domain::job::Job;
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::Cleaning;
use crate::domain::time::Timestamp;
use crate::domain::watch::{DaemonBeat, Seq, WatchEvent};

/// `error` as the variant `kind`, unless SQLite reported the database busy.
pub(super) fn classify(error: rusqlite::Error, kind: fn(SourceError) -> StoreError) -> StoreError {
    if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) {
        StoreError::Busy(Box::new(error))
    } else {
        kind(Box::new(error))
    }
}

/// The newest time any column of one job records, as `Job::last_activity`
/// reads it from the job's state: a time column a state does not own is NULL,
/// so it counts as the time the job was queued, which every state has. The one
/// spelling of the last use of a workspace: `workspace_uses` takes the largest
/// of it over a workspace's jobs, `owners_who_used` over an owner's.
const LAST_USE: &str = "MAX(queued_at, COALESCE(seen_at, queued_at), \
     COALESCE(started_at, queued_at), COALESCE(ended_at, queued_at))";

/// The order of the sightings that ended, last first.
const NEWEST_CLEARED_FIRST: &str = "ORDER BY at DESC, began_at DESC, pid DESC, started_at DESC";

fn query(error: rusqlite::Error) -> StoreError {
    classify(error, StoreError::Query)
}

/// A limit as SQLite reads it.
fn row_limit(limit: RecordLimit) -> i64 {
    i64::try_from(limit.get()).unwrap_or(i64::MAX)
}

/// The condition that holds an event to the kinds `filter` names, as `AND
/// kind IN (?n, ..)` with the placeholders numbered from `first`, and the
/// values to bind to them. Nothing when the filter names no kind.
fn kind_condition(filter: &LogFilter, first: usize) -> (String, Vec<Value>) {
    if filter.kinds.is_empty() {
        return (String::new(), Vec::new());
    }
    let marks: Vec<String> = (first..first + filter.kinds.len())
        .map(|n| format!("?{n}"))
        .collect();
    let values = filter
        .kinds
        .iter()
        .map(|kind| Value::Text(kind.name().to_owned()))
        .collect();
    (format!("AND kind IN ({})", marks.join(", ")), values)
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

    fn sightings(&self, filter: &str, params: impl Params) -> Result<Vec<Sighting>, StoreError> {
        let sql = format!("SELECT {} FROM sightings {filter}", sighting_row::COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map(params, SightingRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_sighting().map_err(corrupt))
            .collect()
    }

    /// Events of the daemon, read with their place: `sql` selects `seq`, `at`,
    /// `kind`, `detail`, `sweep_path` and `sweep_holding` of `watch_events`, in
    /// that order.
    fn watch_rows(
        &self,
        sql: &str,
        params: Vec<Value>,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        let mut statement = self.conn.prepare(sql).map_err(query)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|(seq, at, kind, detail, sweep_path, sweep_holding)| {
                watch_row::read::event_of_row(
                    at,
                    &kind,
                    detail.as_deref(),
                    sweep_path.as_deref(),
                    sweep_holding.as_deref(),
                )
                .map(|event| (Seq::new(seq), event))
                .map_err(corrupt)
            })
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

    fn jobs_since(
        &self,
        since: Timestamp,
        filter: &JobFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Job>, StoreError> {
        let owner = filter.owner.as_ref().map(|owner| owner.as_str().to_owned());
        let workspace = filter
            .workspace
            .as_ref()
            .map(|workspace| workspace.as_str().to_owned());
        self.jobs(
            "WHERE status NOT IN ('queued', 'running') AND ended_at >= ?1 \
             AND (?2 IS NULL OR owner_name = ?2) AND (?3 IS NULL OR workspace = ?3) \
             ORDER BY ended_at DESC, id DESC LIMIT ?4",
            rusqlite::params![codes::time(since), owner, workspace, row_limit(limit)],
        )
    }

    fn last_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError> {
        let mut jobs = self.jobs(
            "WHERE owner_name = ?1 ORDER BY queued_at DESC, id DESC LIMIT 1",
            [name.as_str()],
        )?;
        Ok(jobs.pop())
    }

    fn last_ended_job_of_owner(&self, name: &OwnerQuery) -> Result<Option<Job>, StoreError> {
        let mut jobs = self.jobs(
            "WHERE owner_name = ?1 AND status NOT IN ('queued', 'running') \
             AND ended_at IS NOT NULL ORDER BY ended_at DESC, id DESC LIMIT 1",
            [name.as_str()],
        )?;
        Ok(jobs.pop())
    }

    fn job_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<Event>, StoreError> {
        let job = filter.job.map(|job| job.as_uuid().to_string());
        let (kinds, values) = kind_condition(filter, 4);
        let sql = format!(
            "SELECT job_id, at, kind, detail FROM events WHERE at >= ?1 \
             AND (?2 IS NULL OR job_id = ?2) {kinds} ORDER BY at DESC, seq DESC LIMIT ?3"
        );
        let mut params: Vec<Value> = vec![
            Value::Integer(codes::time(since)),
            job.map_or(Value::Null, Value::Text),
            Value::Integer(row_limit(limit)),
        ];
        params.extend(values);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|(job_id, at, kind, detail)| {
                event_row::read::event(&job_id, at, &kind, detail.as_deref()).map_err(corrupt)
            })
            .collect()
    }

    fn last_burst_grant(&self) -> Result<Option<Timestamp>, StoreError> {
        // Literals, not parameters: SQLite uses the partial index
        // `events_burst_grants` only when the query names its condition.
        let last: Option<i64> = self
            .conn
            .query_row(event_row::LAST_BURST_GRANT, [], |row| row.get(0))
            .map_err(query)?;
        Ok(last.map(codes::timestamp))
    }

    fn burst_grants(&self, jobs: &BTreeSet<JobId>) -> Result<BTreeSet<JobId>, StoreError> {
        if jobs.is_empty() {
            return Ok(BTreeSet::new());
        }
        let marks: Vec<String> = (1..=jobs.len()).map(|n| format!("?{n}")).collect();
        let sql = event_row::burst_grants_of(&marks.join(", "));
        let params: Vec<Value> = jobs
            .iter()
            .map(|job| Value::Text(job.as_uuid().to_string()))
            .collect();
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(0)
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|job_id| {
                codes::uuid(&job_id, "job_id")
                    .map(JobId::new)
                    .map_err(corrupt)
            })
            .collect()
    }

    fn watch_events_since(
        &self,
        since: Timestamp,
        filter: &LogFilter,
        limit: RecordLimit,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        if !filter.includes_watch() {
            return Ok(Vec::new());
        }
        let (kinds, values) = kind_condition(filter, 3);
        let sql = format!(
            "SELECT seq, at, kind, detail, sweep_path, sweep_holding \
             FROM watch_events WHERE at >= ?1 {kinds} \
             ORDER BY at DESC, seq DESC LIMIT ?2"
        );
        let mut params = vec![
            Value::Integer(codes::time(since)),
            Value::Integer(row_limit(limit)),
        ];
        params.extend(values);
        self.watch_rows(&sql, params)
    }

    fn watch_event(&self, seq: Seq) -> Result<Option<(Seq, WatchEvent)>, StoreError> {
        let found = self.watch_rows(
            "SELECT seq, at, kind, detail, sweep_path, sweep_holding \
             FROM watch_events WHERE seq = ?1",
            vec![Value::Integer(seq.get())],
        )?;
        Ok(found.into_iter().next())
    }

    fn watch_events_after(
        &self,
        seq: Seq,
        limit: usize,
    ) -> Result<Vec<(Seq, WatchEvent)>, StoreError> {
        self.watch_rows(
            "SELECT seq, at, kind, detail, sweep_path, sweep_holding \
             FROM watch_events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            vec![
                Value::Integer(seq.get()),
                Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)),
            ],
        )
    }

    fn newest_watch_seq(&self) -> Result<Seq, StoreError> {
        let newest: Option<i64> = self
            .conn
            .query_row("SELECT MAX(seq) FROM watch_events", [], |row| row.get(0))
            .map_err(query)?;
        Ok(newest.map_or(Seq::ZERO, Seq::new))
    }

    fn addressees_of(
        &self,
        seqs: &[Seq],
    ) -> Result<BTreeMap<Seq, BTreeSet<OwnerName>>, StoreError> {
        let mut statement = self
            .conn
            .prepare("SELECT owner FROM inbox WHERE event_seq = ?1")
            .map_err(query)?;
        let mut found: BTreeMap<Seq, BTreeSet<OwnerName>> = BTreeMap::new();
        for seq in seqs {
            let owners = statement
                .query_map([seq.get()], |row| row.get::<_, String>(0))
                .map_err(query)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(query)?;
            let owners = owners
                .into_iter()
                .map(|owner| codes::name(owner, "owner", OwnerName::restore).map_err(corrupt))
                .collect::<Result<BTreeSet<_>, _>>()?;
            if !owners.is_empty() {
                found.insert(*seq, owners);
            }
        }
        Ok(found)
    }

    fn owners_who_used(&self, keys: &[WorkspaceKey]) -> Result<Vec<Used>, StoreError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let marks: Vec<String> = (1..=keys.len()).map(|n| format!("?{n}")).collect();
        let sql = format!(
            "SELECT owner_name, MAX({LAST_USE}) FROM jobs WHERE workspace IN ({}) \
             GROUP BY owner_name ORDER BY owner_name",
            marks.join(", ")
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map(
                rusqlite::params_from_iter(keys.iter().map(WorkspaceKey::as_str)),
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|(owner, last)| {
                Ok(Used {
                    owner: codes::name(owner, "owner_name", OwnerName::restore).map_err(corrupt)?,
                    last: codes::timestamp(last),
                })
            })
            .collect()
    }

    fn put_letters(
        &mut self,
        seq: Seq,
        owners: &BTreeSet<OwnerName>,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let mut statement = self
            .conn
            .prepare("INSERT INTO inbox (owner, event_seq, at) VALUES (?1, ?2, ?3)")
            .map_err(query)?;
        for owner in owners {
            statement
                .execute(rusqlite::params![
                    owner.as_str(),
                    seq.get(),
                    codes::time(at)
                ])
                .map_err(query)?;
        }
        Ok(())
    }

    fn letters(&self, owner: &OwnerQuery, which: Which) -> Result<Vec<Letter>, StoreError> {
        let from = format!(
            "SELECT {} FROM inbox i JOIN watch_events w ON w.seq = i.event_seq \
             WHERE i.owner = ?1",
            inbox_row::COLUMNS
        );
        let sql = match which {
            Which::Unread => format!("{from} AND {} ORDER BY i.id", inbox_row::UNREAD),
            Which::Newest(_) => format!("{from} ORDER BY i.id DESC LIMIT ?2"),
        };
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = match which {
            Which::Unread => statement.query_map([owner.as_str()], LetterRow::from_row),
            Which::Newest(count) => statement.query_map(
                rusqlite::params![owner.as_str(), i64::try_from(count).unwrap_or(i64::MAX)],
                LetterRow::from_row,
            ),
        }
        .map_err(query)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(query)?;
        let mut letters = rows
            .into_iter()
            .map(|row| row.into_letter().map_err(corrupt))
            .collect::<Result<Vec<_>, _>>()?;
        // The newest were read newest first, to cut at the limit; the answer is
        // oldest first either way.
        letters.sort_by_key(|letter| letter.id);
        Ok(letters)
    }

    fn mark_read(&mut self, ids: &[LetterId], at: Timestamp) -> Result<(), StoreError> {
        let mut statement = self
            .conn
            .prepare("UPDATE inbox SET read_at = ?2 WHERE id = ?1 AND read_at IS NULL")
            .map_err(query)?;
        for id in ids {
            statement
                .execute(rusqlite::params![id.get(), codes::time(at)])
                .map_err(query)?;
        }
        Ok(())
    }

    fn unread(&self, owner: &OwnerQuery) -> Result<u64, StoreError> {
        let sql = format!(
            "SELECT COUNT(*) FROM inbox i JOIN watch_events w ON w.seq = i.event_seq \
             WHERE i.owner = ?1 AND {}",
            inbox_row::UNREAD
        );
        let count: i64 = self
            .conn
            .query_row(&sql, [owner.as_str()], |row| row.get(0))
            .map_err(query)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    fn push_cursor(&self) -> Result<Option<Seq>, StoreError> {
        let cursor: Option<i64> = self
            .conn
            .query_row("SELECT seq FROM push_cursor WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(query)?;
        Ok(cursor.map(Seq::new))
    }

    fn delete_push_cursor(&mut self) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM push_cursor WHERE id = 1", [])
            .map_err(query)?;
        Ok(())
    }

    fn put_push_cursor(&mut self, seq: Seq) -> Result<(), StoreError> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO push_cursor (id, seq) VALUES (1, ?1)",
                [seq.get()],
            )
            .map_err(query)?;
        Ok(())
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

    fn append_watch_event(&mut self, event: &WatchEvent) -> Result<Seq, StoreError> {
        let r = WatchRow::from_event(event).map_err(unstorable)?;
        let mut statement = self
            .conn
            .prepare(
                "INSERT INTO watch_events (at, kind, detail, sweep_path, sweep_holding) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.at,
                r.kind,
                r.detail,
                r.sweep_path,
                r.sweep_holding
            ])
            .map_err(query)?;
        Ok(Seq::new(self.conn.last_insert_rowid()))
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

    fn put_daemon_run(&mut self, run: &RunRecord) -> Result<(), StoreError> {
        let r = RunRow::from_run(run).map_err(unstorable)?;
        let sql = format!(
            "INSERT OR REPLACE INTO daemon_run (id, {}) \
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            run_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.holder_name,
                r.holder_evidence,
                r.started_at,
                r.version,
                r.program_shown,
                r.program_mark,
                r.program_mark_text,
                r.input,
                r.withheld,
                r.file_shown,
                r.file_text,
                r.env,
            ])
            .map_err(query)?;
        Ok(())
    }

    fn daemon_run(&self) -> Result<Option<RunRecord>, StoreError> {
        let sql = format!("SELECT {} FROM daemon_run WHERE id = 1", run_row::COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let row = statement
            .query_row([], StoredRunRow::from_row)
            .optional()
            .map_err(query)?;
        row.map(|row| row.into_run().map_err(corrupt)).transpose()
    }

    fn known_workspaces(&self) -> Result<Vec<WorkspaceKey>, StoreError> {
        let mut statement = self
            .conn
            .prepare("SELECT DISTINCT workspace FROM jobs ORDER BY workspace")
            .map_err(query)?;
        let keys = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        keys.into_iter()
            .map(|key| codes::name(key, "workspace", WorkspaceKey::new).map_err(corrupt))
            .collect()
    }

    fn workspace_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        let sql = format!(
            "SELECT workspace, MAX({LAST_USE}) FROM jobs GROUP BY workspace ORDER BY workspace"
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|(workspace, last_used)| {
                Ok(WorkspaceUse {
                    workspace: codes::name(workspace, "workspace", WorkspaceKey::new)
                        .map_err(corrupt)?,
                    last_used: codes::timestamp(last_used),
                })
            })
            .collect()
    }

    fn lease_uses(&self) -> Result<Vec<WorkspaceUse>, StoreError> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT jobs.workspace, \
                 MAX(MAX(leases.granted_at, COALESCE(leases.heartbeat_at, leases.granted_at), \
                 COALESCE(leases.ended_at, leases.granted_at))) \
                 FROM leases JOIN jobs ON jobs.id = leases.job_id \
                 GROUP BY jobs.workspace ORDER BY jobs.workspace",
            )
            .map_err(query)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|(workspace, last_used)| {
                Ok(WorkspaceUse {
                    workspace: codes::name(workspace, "workspace", WorkspaceKey::new)
                        .map_err(corrupt)?,
                    last_used: codes::timestamp(last_used),
                })
            })
            .collect()
    }

    fn cleanings(&self) -> Result<Vec<Cleaning>, StoreError> {
        let sql = format!(
            "SELECT {} FROM cleanings ORDER BY target",
            cleaning_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map([], CleaningRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_cleaning().map_err(corrupt))
            .collect()
    }

    fn put_cleaning(&mut self, cleaning: &Cleaning) -> Result<(), StoreError> {
        let r = CleaningRow::from_cleaning(cleaning).map_err(unstorable)?;
        let sql = format!(
            "INSERT OR REPLACE INTO cleanings ({}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            cleaning_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.target,
                r.workspaces,
                r.holder_name,
                r.holder_evidence,
                r.began_at,
                r.until,
            ])
            .map_err(query)?;
        Ok(())
    }

    fn delete_cleaning(&mut self, target: &WorkspaceKey) -> Result<(), StoreError> {
        let mut statement = self
            .conn
            .prepare("DELETE FROM cleanings WHERE target = ?1")
            .map_err(query)?;
        statement.execute([target.as_str()]).map_err(query)?;
        Ok(())
    }

    fn keeps(&self) -> Result<Vec<DeclaredKeep>, StoreError> {
        let sql = format!(
            "SELECT {} FROM keeps ORDER BY path, owner",
            keep_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map([], KeepRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_keep().map_err(corrupt))
            .collect()
    }

    fn put_keep(&mut self, keep: &DeclaredKeep) -> Result<(), StoreError> {
        let r = KeepRow::from_keep(keep).map_err(unstorable)?;
        let sql = format!(
            "INSERT OR REPLACE INTO keeps ({}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            keep_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.id,
                r.path,
                r.owner,
                r.declared_at,
                r.until,
                r.idle
            ])
            .map_err(query)?;
        Ok(())
    }

    fn delete_keep(&mut self, id: KeepId) -> Result<(), StoreError> {
        let mut statement = self
            .conn
            .prepare("DELETE FROM keeps WHERE id = ?1")
            .map_err(query)?;
        statement
            .execute([id.as_uuid().to_string()])
            .map_err(query)?;
        Ok(())
    }

    fn census_state(&self) -> Result<CensusState, StoreError> {
        let at: Option<i64> = self
            .conn
            .query_row("SELECT at FROM census_runs WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(query)?;
        let dirs_sql = format!(
            "SELECT {} FROM census_dirs ORDER BY rowid",
            census_row::DIR_COLUMNS
        );
        let dirs = self
            .conn
            .prepare(&dirs_sql)
            .map_err(query)?
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?
            .into_iter()
            .map(|(dir, size, placement, holding, parent)| {
                DirRow::from_columns(dir, size, placement, holding, parent).map_err(corrupt)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let held_sql = format!(
            "SELECT {} FROM census_held ORDER BY rowid",
            census_row::HELD_COLUMNS
        );
        let held = self
            .conn
            .prepare(&held_sql)
            .map_err(query)?
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?
            .into_iter()
            .map(|(holding, size, within)| {
                HeldRow::from_columns(holding, size, within).map_err(corrupt)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let unreadable = self
            .conn
            .prepare("SELECT dir FROM census_unreadable ORDER BY rowid")
            .map_err(query)?
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        let withheld = self
            .conn
            .prepare("SELECT dir, why FROM census_withheld ORDER BY rowid")
            .map_err(query)?
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        let reported = self
            .conn
            .prepare("SELECT dir, residual FROM census_reported ORDER BY dir")
            .map_err(query)?
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        let warnings = self
            .conn
            .prepare("SELECT holding, since FROM holding_warnings ORDER BY holding")
            .map_err(query)?
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        census_row::state_of(at, dirs, held, unreadable, withheld, reported, warnings)
            .map_err(corrupt)
    }

    fn put_census(
        &mut self,
        snapshot: &Snapshot,
        reported: &Reported,
        warnings: &Warnings,
    ) -> Result<(), StoreError> {
        let rows = CensusRows::from_domain(snapshot, reported, warnings).map_err(unstorable)?;
        for table in [
            "census_runs",
            "census_dirs",
            "census_held",
            "census_unreadable",
            "census_withheld",
            "census_reported",
            "holding_warnings",
        ] {
            self.conn
                .execute(&format!("DELETE FROM {table}"), [])
                .map_err(query)?;
        }
        self.conn
            .execute("INSERT INTO census_runs (id, at) VALUES (1, ?1)", [rows.at])
            .map_err(query)?;
        let mut dir = self
            .conn
            .prepare(&format!(
                "INSERT INTO census_dirs ({}) VALUES (?1, ?2, ?3, ?4, ?5)",
                census_row::DIR_COLUMNS
            ))
            .map_err(query)?;
        for row in &rows.dirs {
            dir.execute(rusqlite::params![
                row.dir,
                row.size,
                row.placement,
                row.holding,
                row.parent
            ])
            .map_err(query)?;
        }
        let mut held = self
            .conn
            .prepare(&format!(
                "INSERT INTO census_held ({}) VALUES (?1, ?2, ?3)",
                census_row::HELD_COLUMNS
            ))
            .map_err(query)?;
        for row in &rows.held {
            held.execute(rusqlite::params![row.holding, row.size, row.within])
                .map_err(query)?;
        }
        let mut unreadable = self
            .conn
            .prepare("INSERT INTO census_unreadable (dir) VALUES (?1)")
            .map_err(query)?;
        for dir in &rows.unreadable {
            unreadable.execute([dir]).map_err(query)?;
        }
        let mut withheld = self
            .conn
            .prepare("INSERT INTO census_withheld (dir, why) VALUES (?1, ?2)")
            .map_err(query)?;
        for (dir, why) in &rows.withheld {
            withheld
                .execute(rusqlite::params![dir, why])
                .map_err(query)?;
        }
        let mut kept = self
            .conn
            .prepare("INSERT INTO census_reported (dir, residual) VALUES (?1, ?2)")
            .map_err(query)?;
        for (dir, residual) in &rows.reported {
            kept.execute(rusqlite::params![dir, residual])
                .map_err(query)?;
        }
        let mut warned = self
            .conn
            .prepare("INSERT INTO holding_warnings (holding, since) VALUES (?1, ?2)")
            .map_err(query)?;
        for (holding, since) in &rows.warnings {
            warned
                .execute(rusqlite::params![holding, since])
                .map_err(query)?;
        }
        Ok(())
    }

    fn live_sightings(&self) -> Result<Vec<Sighting>, StoreError> {
        let live = sighting_row::live_condition();
        self.sightings(
            &format!("WHERE {live} ORDER BY began_at, pid, started_at"),
            [],
        )
    }

    fn latest_sighting_of(
        &self,
        process: &ProcessIdentity,
    ) -> Result<Option<Sighting>, StoreError> {
        let latest = self.sightings(
            "WHERE pid = ?1 AND started_at = ?2 ORDER BY began_at DESC LIMIT 1",
            rusqlite::params![i64::from(process.pid()), codes::time(process.started_at())],
        )?;
        Ok(latest.into_iter().next())
    }

    fn recent_sightings(&self, limit: usize) -> Result<Vec<Sighting>, StoreError> {
        let finding = sighting_row::finding_condition();
        let cleared = sighting_row::standing_condition(Standing::Cleared);
        let mut shown = self.sightings(
            &format!("WHERE {finding} ORDER BY began_at, pid, started_at"),
            [],
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        shown.extend(self.sightings(
            &format!("WHERE {cleared} {NEWEST_CLEARED_FIRST} LIMIT ?1"),
            [limit],
        )?);
        Ok(shown)
    }

    fn put_sighting(&mut self, sighting: &Sighting) -> Result<(), StoreError> {
        let r = SightingRow::from_sighting(sighting).map_err(unstorable)?;
        if sighting.is_live() {
            // A process has one sighting that is followed. One that began
            // again (a finding that went back to suspected) replaces the live
            // row of the earlier run of readings, which has another key.
            let live = sighting_row::live_condition();
            let sql = format!(
                "DELETE FROM sightings WHERE pid = ?1 AND started_at = ?2 AND began_at <> ?3 \
                 AND {live}"
            );
            let mut statement = self.conn.prepare(&sql).map_err(query)?;
            statement
                .execute(rusqlite::params![r.pid, r.started_at, r.began_at])
                .map_err(query)?;
        }
        let sql = format!(
            "INSERT OR REPLACE INTO sightings ({}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            sighting_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.pid,
                r.started_at,
                r.began_at,
                r.state,
                r.at,
                r.end_reason,
                r.flagged_under,
                r.stop_kind,
                r.seen_since_kill,
                r.recipe,
                r.program,
                r.args,
                r.cwd,
                r.workspace,
                r.place,
                r.origin,
                r.root_pid,
                r.root_started_at,
                r.root_since,
            ])
            .map_err(query)?;
        Ok(())
    }

    fn delete_sighting(&mut self, process: &ProcessIdentity) -> Result<(), StoreError> {
        let suspected = sighting_row::standing_condition(Standing::Suspected);
        let sql =
            format!("DELETE FROM sightings WHERE pid = ?1 AND started_at = ?2 AND {suspected}");
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                i64::from(process.pid()),
                codes::time(process.started_at())
            ])
            .map_err(query)?;
        Ok(())
    }

    fn forget_cleared_sightings_beyond(&mut self, keep: usize) -> Result<(), StoreError> {
        let cleared = sighting_row::standing_condition(Standing::Cleared);
        let sql = format!(
            "DELETE FROM sightings WHERE {cleared} AND rowid NOT IN \
             (SELECT rowid FROM sightings WHERE {cleared} {NEWEST_CLEARED_FIRST} LIMIT ?1)"
        );
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement.execute([keep]).map_err(query)?;
        Ok(())
    }

    fn lease_load(&self, lease: LeaseId) -> Result<Option<LeaseLoad>, StoreError> {
        let sql = format!(
            "SELECT {} FROM lease_loads WHERE lease_id = ?1",
            load_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let row = statement
            .query_row([lease.as_uuid().to_string()], LoadRow::from_row)
            .optional()
            .map_err(query)?;
        row.map(|row| row.into_load().map_err(corrupt)).transpose()
    }

    fn put_lease_load(&mut self, load: &LeaseLoad) -> Result<(), StoreError> {
        let r = LoadRow::from_load(load).map_err(unstorable)?;
        let sql = format!(
            "INSERT OR REPLACE INTO lease_loads ({}) VALUES (?1, ?2, ?3, ?4)",
            load_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.lease_id,
                r.ticks_with_entries,
                r.ticks_shared,
                r.max_entries,
            ])
            .map_err(query)?;
        Ok(())
    }

    fn forget_loads_of_inactive_leases(&mut self) -> Result<(), StoreError> {
        let mut statement = self
            .conn
            .prepare(
                "DELETE FROM lease_loads WHERE lease_id NOT IN \
                 (SELECT id FROM leases WHERE status = 'active')",
            )
            .map_err(query)?;
        statement.execute([]).map_err(query)?;
        Ok(())
    }

    fn lease_loads(&self) -> Result<Vec<LeaseLoad>, StoreError> {
        let sql = format!(
            "SELECT {} FROM lease_loads ORDER BY lease_id",
            load_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map([], LoadRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_load().map_err(corrupt))
            .collect()
    }

    fn gauge_states(&self) -> Result<Vec<GaugeRecord>, StoreError> {
        let sql = format!("SELECT {} FROM gauge_states", gauge_row::GAUGE_COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let gauges = statement
            .query_map([], GaugeRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        let sql = format!("SELECT {} FROM gauge_levels", gauge_row::LEVEL_COLUMNS);
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let levels = statement
            .query_map([], LevelRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        let mut levels_of: BTreeMap<String, Vec<LevelRow>> = BTreeMap::new();
        for row in levels {
            levels_of.entry(row.gauge.clone()).or_default().push(row);
        }
        let mut records = Vec::with_capacity(gauges.len());
        for row in gauges {
            // A gauge with no level row has every level normal.
            let own = levels_of.remove(&row.gauge).unwrap_or_default();
            records.push(row.into_record(own).map_err(corrupt)?);
        }
        // A level row is read with its gauge row; one left over has none.
        if let Some(gauge) = levels_of.into_keys().next() {
            return Err(corrupt(RowError::Shape {
                column: "gauge",
                state: gauge,
            }));
        }
        // The order is the domain's, not the table's: the kinds in their
        // order, and by name inside a kind.
        records.sort_by_key(GaugeRecord::id);
        Ok(records)
    }

    fn put_gauge_state(&mut self, record: &GaugeRecord) -> Result<(), StoreError> {
        let (gauge, levels) = GaugeRow::from_record(record);
        let sql = format!(
            "INSERT OR REPLACE INTO gauge_states ({}) VALUES (?1, ?2, ?3, ?4, ?5)",
            gauge_row::GAUGE_COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                gauge.gauge,
                gauge.probe,
                gauge.probe_since,
                gauge.read_at,
                gauge.subject,
            ])
            .map_err(query)?;
        // The levels are replaced with the row: those that are normal now have
        // no row.
        let mut statement = self
            .conn
            .prepare("DELETE FROM gauge_levels WHERE gauge = ?1")
            .map_err(query)?;
        statement.execute([&gauge.gauge]).map_err(query)?;
        let sql = format!(
            "INSERT INTO gauge_levels ({}) VALUES (?1, ?2, ?3, ?4, ?5)",
            gauge_row::LEVEL_COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        for level in levels {
            statement
                .execute(rusqlite::params![
                    level.gauge,
                    level.level,
                    level.state,
                    level.since,
                    level.notified_at,
                ])
                .map_err(query)?;
        }
        Ok(())
    }

    fn delete_gauge_state(&mut self, gauge: &GaugeId) -> Result<(), StoreError> {
        let name = gauge.name();
        for table in ["gauge_levels", "gauge_states"] {
            let mut statement = self
                .conn
                .prepare(&format!("DELETE FROM {table} WHERE gauge = ?1"))
                .map_err(query)?;
            statement.execute([&name]).map_err(query)?;
        }
        Ok(())
    }

    fn reaction_run(&self, key: &ReactionKey) -> Result<Option<ReactionRecord>, StoreError> {
        let sql = format!(
            "SELECT {} FROM reaction_runs WHERE key = ?1",
            reaction_row::COLUMNS
        );
        let row = self
            .conn
            .query_row(&sql, [key.as_str()], ReactionRow::from_row)
            .optional()
            .map_err(query)?;
        row.map(|row| row.into_record().map(|(_, record)| record).map_err(corrupt))
            .transpose()
    }

    fn reaction_runs(&self) -> Result<Vec<(ReactionKey, ReactionRecord)>, StoreError> {
        let sql = format!(
            "SELECT {} FROM reaction_runs ORDER BY key",
            reaction_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map([], ReactionRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_record().map_err(corrupt))
            .collect()
    }

    fn schedules(&self) -> Result<Vec<(ScheduleName, Timestamp)>, StoreError> {
        let sql = format!(
            "SELECT {} FROM schedules ORDER BY name",
            schedule_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        let rows = statement
            .query_map([], ScheduleRow::from_row)
            .map_err(query)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(query)?;
        rows.into_iter()
            .map(|row| row.into_seen().map_err(corrupt))
            .collect()
    }

    fn put_schedule(
        &mut self,
        name: &ScheduleName,
        first_seen_at: Timestamp,
    ) -> Result<(), StoreError> {
        let sql = format!(
            "INSERT OR IGNORE INTO schedules ({}) VALUES (?1, ?2)",
            schedule_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![name.as_str(), codes::time(first_seen_at)])
            .map_err(query)?;
        Ok(())
    }

    fn put_reaction_run(
        &mut self,
        key: &ReactionKey,
        record: &ReactionRecord,
    ) -> Result<(), StoreError> {
        let r = ReactionRow::from_record(key, record);
        let sql = format!(
            "INSERT OR REPLACE INTO reaction_runs ({}) VALUES (?1, ?2, ?3, ?4)",
            reaction_row::COLUMNS
        );
        let mut statement = self.conn.prepare(&sql).map_err(query)?;
        statement
            .execute(rusqlite::params![
                r.key,
                r.last_attempt_at,
                r.waiting_reason,
                r.waiting_since,
            ])
            .map_err(query)?;
        Ok(())
    }
}
