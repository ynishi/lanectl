//! The one-time import of the database the daemon kept before it kept files.
//! Kept apart so that it can be deleted once no such database is left.
//!
//! ```text
//!   the daemon starts ── <state dir>/state.json is not there, lanectl.db is
//!     sqlite3 -readonly -json lanectl.db "SELECT .."     the OS program, one table at a time
//!       jobs, leases, events (by seq), watch_events (by seq), inbox (by id), keeps, push_cursor
//!     one write of the store: the jobs, the leases, the events, the watch events (each
//!     given its new seq, in the same order), the notes about them, the keeps, the cursor
//!     ──> lanectl.db (and its -wal, -shm) renamed to lanectl.db.imported (-wal, -shm)
//!   no sqlite3 ──> a warning in the log; the store starts empty, the database is left
//!   any other failure ──> a warning in the log; the store starts empty, the database is left
//! ```
//!
//! What is not imported, and why losing it is harmless: the schedules (a
//! schedule seen anew starts its wait again), the runs of the reactions (a
//! reaction may run once more), the gauges (read again in the first round),
//! the sightings and the loads of leases (seen again while the builds run),
//! the census (the next census reports again what it finds), the beat and
//! the run of the daemon (the daemon's own, in memory), and the holds for a
//! cleaning (they never outlived a daemon).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use serde_json::Value;

use super::FileStore;
use super::codes::{RowError, name, timestamp};
use super::event_row::EventRow;
use super::job_row::JobRow;
use super::keep_row::KeepRow;
use super::lease_row::LeaseRow;
use super::watch_row::WatchRow;
use crate::app::ports::{StoreError, StoreTx as _};
use crate::domain::ids::OwnerName;
use crate::domain::inbox::Read;
use crate::domain::watch::Seq;

/// The file of the old database, in the state directory.
pub const OLD_STORE_FILE: &str = "lanectl.db";

/// What the old database is renamed to once it is imported.
pub const IMPORTED_FILE: &str = "lanectl.db.imported";

/// How many records an import brought over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Jobs.
    pub jobs: usize,
    /// Leases.
    pub leases: usize,
    /// Events of jobs.
    pub events: usize,
    /// Watch events.
    pub watch_events: usize,
    /// Notes of the inbox.
    pub notes: usize,
    /// Keeps.
    pub keeps: usize,
}

/// How the import of an old database ended.
#[derive(Debug)]
pub enum ImportOutcome {
    /// There is no old database, or the store has its files already.
    NotNeeded,
    /// It was imported and renamed.
    Imported(Counts),
    /// The program to read it is not there; the store starts empty.
    NoProgram,
    /// It could not be imported; the store starts empty and the database is
    /// left as it was.
    Failed(StoreError),
}

/// Why one table could not be read.
#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error("sqlite3 is not there")]
    NoProgram,
    #[error("sqlite3 could not be run")]
    Run(#[source] io::Error),
    #[error("sqlite3 failed: {0}")]
    Failed(String),
    #[error("sqlite3 gave what is not JSON")]
    Json(#[source] serde_json::Error),
    #[error("a record of the old database is not a valid record")]
    Record(#[source] RowError),
}

impl From<ReadError> for StoreError {
    fn from(error: ReadError) -> Self {
        Self::Open(Box::new(error))
    }
}

/// The rows of `sql` in the database `db`, as `program -json` gives them.
fn rows(program: &Path, db: &Path, sql: &str) -> Result<Vec<Value>, ReadError> {
    // arch-lint: allow(no-sync-io) reason="the import runs on the blocking pool"
    let output = Command::new(program)
        .arg("-readonly")
        .arg("-json")
        .arg(db)
        .arg(sql)
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => ReadError::NoProgram,
            _ => ReadError::Run(error),
        })?;
    if !output.status.success() {
        return Err(ReadError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    if output.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&output.stdout).map_err(ReadError::Json)
}

/// The rows of `sql`, each as a `T`.
fn records<T: for<'de> Deserialize<'de>>(
    program: &Path,
    db: &Path,
    sql: &str,
) -> Result<Vec<T>, ReadError> {
    rows(program, db, sql)?
        .into_iter()
        .map(|row| serde_json::from_value(row).map_err(ReadError::Json))
        .collect()
}

/// A note of the old inbox.
#[derive(Debug, Deserialize)]
struct OldNote {
    owner: String,
    event_seq: i64,
    at: i64,
    #[serde(default)]
    read_at: Option<i64>,
}

/// The cursor of the old push loop.
#[derive(Debug, Deserialize)]
struct OldCursor {
    seq: i64,
}

/// Everything the import brings over, read from the old database.
struct Old {
    jobs: Vec<JobRow>,
    leases: Vec<LeaseRow>,
    events: Vec<EventRow>,
    watch: Vec<(i64, WatchRow)>,
    notes: Vec<OldNote>,
    keeps: Vec<KeepRow>,
    cursor: Option<i64>,
}

fn read_old(program: &Path, db: &Path) -> Result<Old, ReadError> {
    let watch = rows(
        program,
        db,
        "SELECT seq, at, kind, detail, sweep_path, sweep_holding FROM watch_events ORDER BY seq",
    )?
    .into_iter()
    .map(|row| {
        let seq = row.get("seq").and_then(Value::as_i64).unwrap_or_default();
        serde_json::from_value::<WatchRow>(row)
            .map(|event| (seq, event))
            .map_err(ReadError::Json)
    })
    .collect::<Result<_, _>>()?;
    Ok(Old {
        jobs: records(
            program,
            db,
            "SELECT id, owner_name, owner_evidence, work, workspace, class, priority, status, \
             queued_at, seen_at, started_at, ended_at, lease_id, job_end, cancel_reason, \
             waiter_expiry, lease_expiry FROM jobs",
        )?,
        leases: records(
            program,
            db,
            "SELECT id, job_id, lane, class, holder_name, holder_evidence, work_kind, granted_at, \
             status, heartbeat_at, heartbeat_within, ended_at, expiry FROM leases",
        )?,
        events: records(
            program,
            db,
            "SELECT job_id, at, kind, detail FROM events ORDER BY seq",
        )?,
        watch,
        notes: records(
            program,
            db,
            "SELECT owner, event_seq, at, read_at FROM inbox ORDER BY id",
        )?,
        keeps: records(
            program,
            db,
            "SELECT id, path, owner, declared_at, until, idle FROM keeps",
        )?,
        cursor: records::<OldCursor>(program, db, "SELECT seq FROM push_cursor")?
            .first()
            .map(|cursor| cursor.seq),
    })
}

/// Writes `old` into `store` in one write.
fn write_old(store: &FileStore, old: Old) -> Result<Counts, StoreError> {
    let record = |error: RowError| StoreError::from(ReadError::Record(error));
    store.write_now(|tx| {
        let mut counts = Counts::default();
        let mut jobs = old
            .jobs
            .into_iter()
            .map(JobRow::into_job)
            .collect::<Result<Vec<_>, _>>()
            .map_err(record)?;
        jobs.sort_by_key(|job| (job.queued_at(), job.id()));
        for job in &jobs {
            tx.put_job(job)?;
        }
        counts.jobs = jobs.len();
        for row in old.leases {
            tx.put_lease(&row.into_lease().map_err(record)?)?;
            counts.leases = counts.leases.saturating_add(1);
        }
        for row in old.events {
            tx.append_event(&row.into_event().map_err(record)?)?;
            counts.events = counts.events.saturating_add(1);
        }
        // The old seq of each watch event, and the one it has now, in order.
        let mut seqs: Vec<(i64, Seq)> = Vec::new();
        for (old_seq, row) in old.watch {
            let seq = tx.append_watch_event(&row.into_event().map_err(record)?)?;
            seqs.push((old_seq, seq));
        }
        counts.watch_events = seqs.len();
        let new_seq = |old_seq: i64| {
            seqs.binary_search_by_key(&old_seq, |(old, _)| *old)
                .ok()
                .and_then(|index| seqs.get(index))
                .map(|(_, seq)| *seq)
        };
        for note in old.notes {
            let Some(seq) = new_seq(note.event_seq) else {
                continue;
            };
            let to = name(note.owner, "owner", OwnerName::restore).map_err(record)?;
            let read = note
                .read_at
                .map_or(Read::Unread, |at| Read::ReadAt(timestamp(at)));
            tx.import_note(to, seq, timestamp(note.at), read);
            counts.notes = counts.notes.saturating_add(1);
        }
        for row in old.keeps {
            tx.put_keep(&row.into_keep().map_err(record)?)?;
            counts.keeps = counts.keeps.saturating_add(1);
        }
        if let Some(cursor) = old.cursor {
            // The newest event the loop had passed, by its new seq.
            let passed = seqs.iter().rev().find(|(old_seq, _)| *old_seq <= cursor);
            if let Some((_, seq)) = passed {
                tx.put_push_cursor(*seq)?;
            }
        }
        Ok(counts)
    })
}

/// `path` with `suffix` added to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Renames the old database and its -wal and -shm aside.
fn set_aside(dir: &Path) -> io::Result<()> {
    let db = dir.join(OLD_STORE_FILE);
    let aside = dir.join(IMPORTED_FILE);
    for suffix in ["-wal", "-shm"] {
        let from = with_suffix(&db, suffix);
        if super::disk::exists(&from) {
            // arch-lint: allow(no-sync-io) reason="the import runs on the blocking pool"
            fs::rename(&from, with_suffix(&aside, suffix))?;
        }
    }
    // arch-lint: allow(no-sync-io) reason="the import runs on the blocking pool"
    fs::rename(&db, &aside)
}

/// Imports the old database of `dir` into `store` with `program` (the OS
/// `sqlite3`), when `had_files` says the store had no files of its own and
/// the old database is there. Blocking. Says in the log what it did.
pub fn import_old_store(
    dir: &Path,
    store: &FileStore,
    had_files: bool,
    program: &Path,
) -> ImportOutcome {
    let db = dir.join(OLD_STORE_FILE);
    if had_files || !super::disk::exists(&db) {
        return ImportOutcome::NotNeeded;
    }
    let old = match read_old(program, &db) {
        Ok(old) => old,
        Err(ReadError::NoProgram) => {
            tracing::warn!(
                db = %db.display(),
                "found the database of an earlier lanectl, but no sqlite3 to read it: the \
                 history starts empty, and the database is left as it is"
            );
            return ImportOutcome::NoProgram;
        }
        Err(error) => {
            let error = StoreError::from(error);
            tracing::warn!(db = %db.display(), error = %error_chain(&error), "could not import the database of an earlier lanectl: the history starts empty");
            return ImportOutcome::Failed(error);
        }
    };
    let counts = match write_old(store, old) {
        Ok(counts) => counts,
        Err(error) => {
            tracing::warn!(db = %db.display(), error = %error_chain(&error), "could not import the database of an earlier lanectl: the history starts empty");
            return ImportOutcome::Failed(error);
        }
    };
    match set_aside(dir) {
        Ok(()) => tracing::info!(
            jobs = counts.jobs,
            leases = counts.leases,
            events = counts.events,
            watch_events = counts.watch_events,
            notes = counts.notes,
            keeps = counts.keeps,
            to = IMPORTED_FILE,
            "imported the database of an earlier lanectl and set it aside"
        ),
        Err(error) => tracing::warn!(
            db = %db.display(),
            %error,
            "imported the database of an earlier lanectl, but could not rename it: it is not \
             imported again while the new files are there"
        ),
    }
    ImportOutcome::Imported(counts)
}

/// An error and its causes, from the outermost, as one line.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
