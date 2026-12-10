//! A store of version 1, read once and carried into the format of today.
//!
//! Version 1 wrote every record through a row type of its own (ids and names
//! as text, times as microseconds, the owner's evidence and the work as
//! documents of their own). Version 2 writes the domain types themselves, so
//! it cannot read those rows. A daemon of version 1 has run on real machines,
//! so its state directory is upgraded when it is opened, not refused.
//!
//! ```text
//!   upgrade(dir)
//!     state.json absent, not JSON, or of a version other than 1 ──> nothing: load reads it or refuses it
//!     state.json of version 1
//!       1. the carried parts are read and checked ── one fails ──> StoreError::Corrupt naming
//!                                                                  state.json and the part;
//!                                                                  no file touched
//!       2. state.json.v1     a copy of state.json, made only when it is not there
//!                            (written beside, synced, renamed in)
//!       3. history/<stream>.<n>.jsonl ──rename──> history/<stream>.<n>.jsonl.v1   (never read again)
//!       4. state.json of version 2, of the carried parts only (written beside, synced, renamed over)
//! ```
//!
//! # The rule: what is carried, what is dropped
//!
//! Only what the daemon cannot observe again is carried:
//!
//! - the keeps: a person declared them, nothing else holds them, and without
//!   them the worktree or the output they protect can be removed;
//! - the jobs that have not ended and the leases that are active: a run that
//!   reconnects within the grace of a restart keeps its slot;
//! - the schedules, with the time each was first seen, and when each reaction
//!   and schedule was last started (not what it waited for): without them
//!   every schedule would be due at once;
//! - the last use of each workspace: without it the idle rule could take the
//!   output of a workspace in use for idle and clean it;
//! - the last watch seq (the greater of `state.json`'s and the watch
//!   history's, which version 1 wrote first), the next note number and the
//!   push cursor: a seq or a note number is never given twice, and the push
//!   goes on where it stopped.
//!
//! A `state.json` that says version 1 and holds the part `small` was written
//! in the format of today by a build that still numbered it 1; it is not
//! upgraded, and `load` reads it.
//!
//! Everything else of version 1 (the gauges, the sightings, what a reaction
//! waits for, the census, the loads of the leases, the notes of the inbox) is
//! dropped: the daemon observes it again on its next rounds, and a note is
//! about a watch event of the history, which is not converted. The history is
//! set aside, not converted: what ended before the upgrade is no longer in
//! `history` and `log`, and the files stay beside for a person to read.
//!
//! The limit: version 1 took a job of `state.json` that its history showed
//! ended as ended (a crash between the two writes). The history is not read
//! here, so such a job is carried as live; the daemon ends it as it ends any
//! job whose holder is gone.
//!
//! # Invariants
//!
//! - Nothing is written before every carried part was read: a part that cannot
//!   be read fails the open and leaves every file as it was.
//! - The order is the copy, the history, then `state.json`. A crash before the
//!   last step leaves `state.json` of version 1, so the next open does it
//!   again: the copy that is there is kept (it is the first one), the history
//!   files moved already are not moved again (some moved and some not is the
//!   same case), and `state.json` is written. The last watch seq is read from
//!   the files moved and from those not moved, so a seq is never given twice.
//! - An open of a store of version 2 or of no store does nothing here, so a
//!   second open after an upgrade does nothing.
//!
//! # Errors
//!
//! [`StoreError::Corrupt`] when a carried part of a `state.json` of version 1
//! is not a record version 1 could have written: the message names the file,
//! the part and the field. [`StoreError::Open`] when `state.json` or the copy
//! cannot be looked at, [`StoreError::Write`] when the copy, a rename or the
//! new `state.json` cannot be written; the next open starts again.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

use super::STATE_FILE;
use super::disk::{open_failed, replace_synced, set_history_aside, state_bytes};
use super::memory::{Data, Uses, lease_id};
use crate::app::ports::StoreError;
use crate::domain::RestoreError;
use crate::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath};
use crate::domain::health::{InvalidScheduleName, ReactionKey, ReactionRecord, ScheduleName};
use crate::domain::ids::{
    InvalidName, JobId, KeepId, LaneName, LeaseId, OwnerName, ResourceClass, WorkspaceKey,
};
use crate::domain::job::{CommandLine, Job, JobSpec, JobState, Priority, Work, WorkKind};
use crate::domain::lease::Lease;
use crate::domain::owner::{Evidence, Owner, ProcessIdentity};
use crate::domain::restore::{Stands, StoredJob, StoredLease};
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::Seq;

/// The version of `state.json` this module reads.
const VERSION: u32 = 1;

/// What is put after the name of a file of version 1 that is set aside.
pub(super) const SET_ASIDE: &str = ".v1";

/// Upgrades the store in `dir` when its `state.json` is of version 1; does
/// nothing otherwise. Blocking.
///
/// # Errors
///
/// See the module doc.
pub(super) fn upgrade(dir: &Path) -> Result<(), StoreError> {
    let path = dir.join(STATE_FILE);
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(open_failed(&path, &error)),
    };
    // A `state.json` that says version 1 but holds the part `small` was
    // written by a build that wrote the format of today under the number 1:
    // `load` reads it as it is.
    if !matches!(
        serde_json::from_slice::<Version>(&bytes),
        Ok(Version {
            version: VERSION,
            small: None
        })
    ) {
        return Ok(());
    }
    let mut data = carried(&path, &bytes)?;
    // Version 1 wrote the history before `state.json`, so a watch seq given
    // just before a crash may be in the history only: it is never given twice.
    data.last_seq = data.last_seq.max(last_watch_seq(dir)?);
    let state = state_bytes(&data)?;
    let copy = beside(&path, SET_ASIDE);
    if !exists(&copy)? {
        replace_synced(&copy, &bytes)?;
    }
    set_history_aside(dir, SET_ASIDE)?;
    replace_synced(&path, &state)?;
    tracing::info!(
        path = %path.display(),
        "upgraded the store of version 1: kept the keeps, the live jobs and leases, the schedules and the uses; the old files are beside, named *{SET_ASIDE}"
    );
    Ok(())
}

/// `path` with `suffix` after its name.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Whether something is at `path`.
fn exists(path: &Path) -> Result<bool, StoreError> {
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(open_failed(path, &error)),
    }
}

/// The greatest seq of the watch history of version 1 in `dir`, or 0, in the
/// files not yet set aside and in those that are (`*.jsonl.v1`, left by an
/// upgrade that stopped before the new `state.json`). A line
/// that does not hold a seq is passed over: the history is set aside, not read.
fn last_watch_seq(dir: &Path) -> Result<i64, StoreError> {
    let history = dir.join(super::HISTORY_DIR);
    // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
    let entries = match fs::read_dir(&history) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(open_failed(&history, &error)),
    };
    let mut last = 0;
    for entry in entries {
        let entry = entry.map_err(|error| open_failed(&history, &error))?;
        let name = entry.file_name();
        // A file already set aside (an upgrade that stopped half way) counts
        // as much as one not yet moved.
        let is_watch = name.to_str().is_some_and(|name| {
            name.starts_with("watch.")
                && (name.ends_with(".jsonl") || name.ends_with(&format!(".jsonl{SET_ASIDE}")))
        });
        if !is_watch {
            continue;
        }
        let path = entry.path();
        // arch-lint: allow(no-sync-io) reason="the store runs on the blocking pool"
        let text = fs::read_to_string(&path).map_err(|error| open_failed(&path, &error))?;
        for line in text.lines() {
            if let Ok(WatchSeq { seq }) = serde_json::from_str::<WatchSeq>(line) {
                last = last.max(seq);
            }
        }
    }
    Ok(last)
}

/// The seq of a line of the watch history of version 1.
#[derive(Debug, Deserialize)]
struct WatchSeq {
    seq: i64,
}

/// The version a `state.json` says it is of, and whether it holds the part
/// `small` of the format of today.
#[derive(Debug, Deserialize)]
struct Version {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    small: Option<serde::de::IgnoredAny>,
}

/// The parts of a `state.json` of version 1 that are carried, each record
/// left as JSON until it is read, so that a failure can name its part. The
/// other parts of the file are not read.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StateV1 {
    last_seq: i64,
    next_note: i64,
    push_cursor: Option<i64>,
    jobs: Vec<serde_json::Value>,
    leases: Vec<serde_json::Value>,
    keeps: Vec<serde_json::Value>,
    schedules: Vec<serde_json::Value>,
    reaction_runs: Vec<serde_json::Value>,
    uses: Vec<serde_json::Value>,
}

/// The memory a store of version 2 starts with: the carried parts of the
/// `state.json` of version 1 at `path`, whose text is `bytes`.
fn carried(path: &Path, bytes: &[u8]) -> Result<Data, StoreError> {
    let corrupt = |part: &str, error: &dyn std::fmt::Display| {
        StoreError::Corrupt(format!("{} ({part}): {error}", path.display()).into())
    };
    let state: StateV1 =
        serde_json::from_slice(bytes).map_err(|error| corrupt("version 1", &error))?;
    let jobs = read_part(state.jobs, JobRow::into_job).map_err(|error| corrupt("jobs", &error))?;
    let leases =
        read_part(state.leases, LeaseRow::into_lease).map_err(|error| corrupt("leases", &error))?;
    let keeps =
        read_part(state.keeps, KeepRow::into_keep).map_err(|error| corrupt("keeps", &error))?;
    let schedules = read_part(state.schedules, ScheduleRow::into_seen)
        .map_err(|error| corrupt("schedules", &error))?;
    let reaction_runs = read_part(state.reaction_runs, ReactionRow::into_run)
        .map_err(|error| corrupt("reaction_runs", &error))?;
    let uses = read_part(state.uses, UseRow::into_uses).map_err(|error| corrupt("uses", &error))?;
    let mut data = Data {
        last_seq: state.last_seq,
        ..Data::default()
    };
    for job in jobs {
        data.jobs.insert(job.id(), job);
    }
    for lease in leases {
        data.leases.insert(lease_id(&lease), lease);
    }
    let small = &mut data.small;
    for keep in keeps {
        small.keeps.insert(keep.id, keep);
    }
    small.schedules.extend(schedules);
    small.reaction_runs.extend(reaction_runs);
    small.uses.extend(uses);
    small.next_note = state.next_note;
    small.push_cursor = state.push_cursor.map(Seq::new);
    Ok(data)
}

/// Reads each record of a part as a row `R` and maps it with `into`.
fn read_part<R: DeserializeOwned, T>(
    records: Vec<serde_json::Value>,
    into: impl Fn(R) -> Result<T, RowError>,
) -> Result<Vec<T>, Numbered> {
    records
        .into_iter()
        .enumerate()
        .map(|(index, record)| {
            serde_json::from_value::<R>(record)
                .map_err(RowError::Shape)
                .and_then(&into)
                .map_err(|error| Numbered { index, error })
        })
        .collect()
}

/// A record of a part that could not be read, and which one (from 0).
#[derive(Debug, Error)]
#[error("record {index}: {error}")]
struct Numbered {
    index: usize,
    #[source]
    error: RowError,
}

/// Why a record of version 1 does not map to a domain value.
#[derive(Debug, Error)]
enum RowError {
    /// The record does not have the fields of its row.
    #[error("{0}")]
    Shape(#[source] serde_json::Error),
    /// A field holds an id that is not a UUID.
    #[error("field {field} does not hold a UUID")]
    Uuid {
        field: &'static str,
        #[source]
        source: uuid::Error,
    },
    /// A field holds a name the domain refuses.
    #[error("field {field} holds an invalid name")]
    Name {
        field: &'static str,
        #[source]
        source: InvalidName,
    },
    /// A field holds a schedule name the domain refuses.
    #[error("field {field} holds an invalid schedule name")]
    ScheduleName {
        field: &'static str,
        #[source]
        source: InvalidScheduleName,
    },
    /// A field holds a value a record of `state.json` of version 1 never has.
    #[error("field {field} holds {value:?}, which a record of state.json of version 1 never has")]
    Value { field: &'static str, value: String },
    /// A field the record's state has is empty.
    #[error("field {field} is empty, and the record's state has it")]
    Missing { field: &'static str },
    /// A field holds a number out of the range of its value.
    #[error("field {field} holds a number out of range")]
    Range { field: &'static str },
    /// A process list that should have at least one process is empty.
    #[error("field {field} holds an empty process list")]
    NoProcesses { field: &'static str },
    /// The fields do not form a record the domain could have produced.
    #[error("the fields are not a valid record")]
    Restore(#[source] RestoreError),
}

/// A stored time back as a value: microseconds since the Unix epoch.
fn timestamp(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

/// A stored length of time back as a value.
fn span(micros: i64, field: &'static str) -> Result<Span, RowError> {
    u64::try_from(micros)
        .map(Span::from_micros)
        .map_err(|_| RowError::Range { field })
}

/// A UUID field back as a UUID.
fn uuid(text: &str, field: &'static str) -> Result<uuid::Uuid, RowError> {
    uuid::Uuid::parse_str(text).map_err(|source| RowError::Uuid { field, source })
}

/// A name field back as a checked name.
fn name<T>(
    text: String,
    field: &'static str,
    make: impl FnOnce(String) -> Result<T, InvalidName>,
) -> Result<T, RowError> {
    make(text).map_err(|source| RowError::Name { field, source })
}

/// A field the record's state must have.
fn need<T>(value: Option<T>, field: &'static str) -> Result<T, RowError> {
    value.ok_or(RowError::Missing { field })
}

/// A process inside an evidence document.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessDto {
    pid: u32,
    started_at: i64,
}

/// How an owner shows it is alive, as version 1 wrote it.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum EvidenceDto {
    HeartbeatOnly,
    Processes { processes: Vec<ProcessDto> },
}

impl EvidenceDto {
    fn into_domain(self, field: &'static str) -> Result<Evidence, RowError> {
        match self {
            Self::HeartbeatOnly => Ok(Evidence::HeartbeatOnly),
            Self::Processes { processes } => Evidence::processes(
                processes
                    .into_iter()
                    .map(|p| ProcessIdentity::new(p.pid, timestamp(p.started_at)))
                    .collect(),
            )
            .ok_or(RowError::NoProcesses { field }),
        }
    }
}

/// A job's work, as version 1 wrote it.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum WorkDto {
    Command { program: String, args: Vec<String> },
    Manual { what: String },
}

impl WorkDto {
    fn into_domain(self) -> Work {
        match self {
            Self::Command { program, args } => Work::Command(CommandLine::new(program, args)),
            Self::Manual { what } => Work::Manual { what },
        }
    }
}

/// A job of `state.json` of version 1: one that has not ended, queued or
/// running. The fields of an ended job are not read; its status is refused.
#[derive(Debug, Deserialize)]
struct JobRow {
    id: String,
    owner_name: String,
    owner_evidence: EvidenceDto,
    work: WorkDto,
    workspace: String,
    class: String,
    priority: i64,
    status: String,
    queued_at: i64,
    #[serde(default)]
    seen_at: Option<i64>,
    #[serde(default)]
    started_at: Option<i64>,
    #[serde(default)]
    lease_id: Option<String>,
}

impl JobRow {
    fn into_job(self) -> Result<Job, RowError> {
        let owner = Owner::new(
            name(self.owner_name, "owner_name", OwnerName::restore)?,
            self.owner_evidence.into_domain("owner_evidence")?,
        );
        let priority = i8::try_from(self.priority)
            .map(Priority::new)
            .map_err(|_| RowError::Range { field: "priority" })?;
        let spec = JobSpec::new(
            owner,
            self.work.into_domain(),
            name(self.workspace, "workspace", WorkspaceKey::new)?,
            name(self.class, "class", ResourceClass::new)?,
            priority,
        );
        let queued_at = timestamp(self.queued_at);
        let state = match self.status.as_str() {
            "queued" => JobState::Queued {
                queued_at,
                seen_at: timestamp(need(self.seen_at, "seen_at")?),
            },
            "running" => JobState::Running {
                queued_at,
                started_at: timestamp(need(self.started_at, "started_at")?),
                lease: LeaseId::new(uuid(&need(self.lease_id, "lease_id")?, "lease_id")?),
            },
            _ => {
                return Err(RowError::Value {
                    field: "status",
                    value: self.status,
                });
            }
        };
        let stored = StoredJob {
            id: JobId::new(uuid(&self.id, "id")?),
            spec,
            state,
        };
        Job::try_from(stored).map_err(RowError::Restore)
    }
}

/// A lease of `state.json` of version 1: an active one.
#[derive(Debug, Deserialize)]
struct LeaseRow {
    id: String,
    job_id: String,
    lane: String,
    class: String,
    holder_name: String,
    holder_evidence: EvidenceDto,
    work_kind: String,
    granted_at: i64,
    status: String,
    #[serde(default)]
    heartbeat_at: Option<i64>,
    #[serde(default)]
    heartbeat_within: Option<i64>,
}

impl LeaseRow {
    fn into_lease(self) -> Result<Lease, RowError> {
        if self.status != "active" {
            return Err(RowError::Value {
                field: "status",
                value: self.status,
            });
        }
        let holder = Owner::new(
            name(self.holder_name, "holder_name", OwnerName::restore)?,
            self.holder_evidence.into_domain("holder_evidence")?,
        );
        let kind = WorkKind::from_name(&self.work_kind).ok_or(RowError::Value {
            field: "work_kind",
            value: self.work_kind,
        })?;
        let stored = StoredLease {
            id: LeaseId::new(uuid(&self.id, "id")?),
            job: JobId::new(uuid(&self.job_id, "job_id")?),
            lane: name(self.lane, "lane", LaneName::new)?,
            class: name(self.class, "class", ResourceClass::new)?,
            holder,
            kind,
            granted_at: timestamp(self.granted_at),
            stands: Stands::Active {
                heartbeat_at: timestamp(need(self.heartbeat_at, "heartbeat_at")?),
                heartbeat_within: span(
                    need(self.heartbeat_within, "heartbeat_within")?,
                    "heartbeat_within",
                )?,
            },
        };
        Lease::try_from(stored).map_err(RowError::Restore)
    }
}

/// A keep, as version 1 wrote it: how it ends is `until` for a fixed end,
/// `idle` (microseconds) for one that lapses unused, neither for one that
/// does not end.
#[derive(Debug, Deserialize)]
struct KeepRow {
    id: String,
    path: String,
    owner: String,
    declared_at: i64,
    #[serde(default)]
    until: Option<i64>,
    #[serde(default)]
    idle: Option<i64>,
}

impl KeepRow {
    fn into_keep(self) -> Result<DeclaredKeep, RowError> {
        let path = name(self.path, "path", KeepPath::new)?;
        // The use case stores an absolute path and nothing else.
        if !Path::new(path.as_str()).is_absolute() {
            return Err(RowError::Value {
                field: "path",
                value: path.as_str().to_owned(),
            });
        }
        let end = match (self.until, self.idle) {
            (None, None) => KeepEnd::Never,
            (Some(until), None) => KeepEnd::At(timestamp(until)),
            (None, Some(idle)) => KeepEnd::Idle(span(idle, "idle")?),
            (Some(_), Some(_)) => {
                return Err(RowError::Value {
                    field: "idle",
                    value: "both an end and an idle span".to_owned(),
                });
            }
        };
        Ok(DeclaredKeep {
            id: KeepId::new(uuid(&self.id, "id")?),
            path,
            owner: name(self.owner, "owner", OwnerName::restore)?,
            at: timestamp(self.declared_at),
            end,
        })
    }
}

/// When the daemon first saw a schedule, as version 1 wrote it.
#[derive(Debug, Deserialize)]
struct ScheduleRow {
    name: String,
    first_seen_at: i64,
}

impl ScheduleRow {
    fn into_seen(self) -> Result<(ScheduleName, Timestamp), RowError> {
        let name = ScheduleName::new(self.name).map_err(|source| RowError::ScheduleName {
            field: "name",
            source,
        })?;
        Ok((name, timestamp(self.first_seen_at)))
    }
}

/// When a reaction (or a schedule) was last started, as version 1 wrote it.
/// What it waited for is not carried: the daemon says it again.
#[derive(Debug, Deserialize)]
struct ReactionRow {
    key: String,
    #[serde(default)]
    last_attempt_at: Option<i64>,
}

impl ReactionRow {
    // `Result` for the shape `read_part` takes.
    #[allow(clippy::unnecessary_wraps)]
    fn into_run(self) -> Result<(ReactionKey, ReactionRecord), RowError> {
        Ok((
            ReactionKey::from_stored(self.key),
            ReactionRecord {
                last_attempt_at: self.last_attempt_at.map(timestamp),
                waiting: None,
            },
        ))
    }
}

/// When one workspace was last used, as version 1 wrote it.
#[derive(Debug, Deserialize)]
struct UseRow {
    workspace: String,
    #[serde(default)]
    job: Option<i64>,
    #[serde(default)]
    lease: Option<i64>,
}

impl UseRow {
    fn into_uses(self) -> Result<(WorkspaceKey, Uses), RowError> {
        Ok((
            name(self.workspace, "workspace", WorkspaceKey::new)?,
            Uses {
                job: self.job.map(timestamp),
                lease: self.lease.map(timestamp),
            },
        ))
    }
}
