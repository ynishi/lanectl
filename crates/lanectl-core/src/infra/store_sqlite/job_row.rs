//! A job as a row of `jobs`, and back.
//!
//! ```text
//!   write: Job ──job_columns──> JobRow ──params──> INSERT OR REPLACE
//!   read:  SELECT ──JobRow::from_row──> JobRow ──into_job──> JobRecord ──restore::job──> Job
//! ```
//!
//! # Invariants
//!
//! - A column a state does not own is written as NULL, and reading checks
//!   that it still is: the combination is judged by `restore::job`, so a row
//!   that no transition could have produced is [`RowError::Restore`].

use rusqlite::Row;

use super::codes::{
    self, EvidenceDto, JobEndDto, RowError, Tag, WorkDto, from_json, time, timestamp, to_json,
};
use crate::domain::ids::{JobId, LeaseId, OwnerName, ResourceClass, WorkspaceKey};
use crate::domain::job::{Job, JobSpec, JobState, Priority};
use crate::domain::owner::Owner;
use crate::domain::restore::{self, JobRecord, JobStatus};

// The stored tag of a stage is the name the domain gives it, so the store and
// the errors of `restore` cannot name a stage differently.
tags!(JobStatus {
    JobStatus::Queued => JobStatus::Queued.name(),
    JobStatus::Running => JobStatus::Running.name(),
    JobStatus::Finished => JobStatus::Finished.name(),
    JobStatus::Cancelled => JobStatus::Cancelled.name(),
    JobStatus::Dropped => JobStatus::Dropped.name(),
    JobStatus::Expired => JobStatus::Expired.name(),
});

/// The columns of `jobs`, in the order of [`JobRow`]'s fields.
pub(super) const COLUMNS: &str = "id, owner_name, owner_evidence, work, workspace, class, \
     priority, status, queued_at, seen_at, started_at, ended_at, lease_id, job_end, \
     cancel_reason, waiter_expiry, lease_expiry";

/// One row of `jobs`, as the columns hold it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct JobRow {
    pub(super) id: String,
    pub(super) owner_name: String,
    pub(super) owner_evidence: String,
    pub(super) work: String,
    pub(super) workspace: String,
    pub(super) class: String,
    pub(super) priority: i64,
    pub(super) status: String,
    pub(super) queued_at: i64,
    pub(super) seen_at: Option<i64>,
    pub(super) started_at: Option<i64>,
    pub(super) ended_at: Option<i64>,
    pub(super) lease_id: Option<String>,
    pub(super) job_end: Option<String>,
    pub(super) cancel_reason: Option<String>,
    pub(super) waiter_expiry: Option<String>,
    pub(super) lease_expiry: Option<String>,
}

impl JobRow {
    /// The row a job is stored as.
    pub(super) fn from_job(job: &Job) -> Result<Self, RowError> {
        let spec = job.spec();
        let mut row = Self {
            id: job.id().as_uuid().to_string(),
            owner_name: spec.owner().name().as_str().to_owned(),
            owner_evidence: to_json(
                &EvidenceDto::from_domain(spec.owner().evidence()),
                "owner_evidence",
            )?,
            work: to_json(&WorkDto::from_domain(spec.work()), "work")?,
            workspace: spec.workspace().as_str().to_owned(),
            class: spec.class().as_str().to_owned(),
            priority: i64::from(spec.priority().get()),
            ..Self::default()
        };
        row.set_state(job.state())?;
        Ok(row)
    }

    /// Writes the columns `state` owns; every other state column stays NULL.
    fn set_state(&mut self, state: &JobState) -> Result<(), RowError> {
        let status = self.set_times(state);
        status.tag().clone_into(&mut self.status);
        self.set_details(state)
    }

    /// The time columns of `state`, and which state it is.
    fn set_times(&mut self, state: &JobState) -> JobStatus {
        use JobState as S;
        let (queued_at, seen, started, ended, status) = match state {
            S::Queued { queued_at, seen_at } => {
                (queued_at, Some(seen_at), None, None, JobStatus::Queued)
            }
            S::Running {
                queued_at,
                started_at,
                ..
            } => (queued_at, None, Some(started_at), None, JobStatus::Running),
            S::Finished {
                queued_at,
                started_at,
                finished_at,
                ..
            } => (
                queued_at,
                None,
                Some(started_at),
                Some(finished_at),
                JobStatus::Finished,
            ),
            S::Cancelled { queued_at, at, .. } => {
                (queued_at, None, None, Some(at), JobStatus::Cancelled)
            }
            S::Dropped { queued_at, at, .. } => {
                (queued_at, None, None, Some(at), JobStatus::Dropped)
            }
            S::Expired {
                queued_at,
                started_at,
                at,
                ..
            } => (
                queued_at,
                None,
                Some(started_at),
                Some(at),
                JobStatus::Expired,
            ),
        };
        self.queued_at = time(*queued_at);
        self.seen_at = seen.map(|at| time(*at));
        self.started_at = started.map(|at| time(*at));
        self.ended_at = ended.map(|at| time(*at));
        status
    }

    /// The columns besides times that `state` owns: its lease, its end or its
    /// reason.
    fn set_details(&mut self, state: &JobState) -> Result<(), RowError> {
        match state {
            JobState::Queued { .. } => {}
            JobState::Running { lease, .. } => self.lease_id = Some(lease.as_uuid().to_string()),
            JobState::Finished { end, .. } => {
                self.job_end = Some(to_json(&JobEndDto::from_domain(end), "job_end")?);
            }
            JobState::Cancelled { reason, .. } => {
                self.cancel_reason = Some(reason.tag().to_owned());
            }
            JobState::Dropped { reason, .. } => self.waiter_expiry = Some(reason.tag().to_owned()),
            JobState::Expired { reason, .. } => self.lease_expiry = Some(reason.tag().to_owned()),
        }
        Ok(())
    }

    /// Reads one row selected with [`COLUMNS`].
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            owner_name: row.get(1)?,
            owner_evidence: row.get(2)?,
            work: row.get(3)?,
            workspace: row.get(4)?,
            class: row.get(5)?,
            priority: row.get(6)?,
            status: row.get(7)?,
            queued_at: row.get(8)?,
            seen_at: row.get(9)?,
            started_at: row.get(10)?,
            ended_at: row.get(11)?,
            lease_id: row.get(12)?,
            job_end: row.get(13)?,
            cancel_reason: row.get(14)?,
            waiter_expiry: row.get(15)?,
            lease_expiry: row.get(16)?,
        })
    }

    /// The job this row holds.
    pub(super) fn into_job(self) -> Result<Job, RowError> {
        let evidence = from_json::<EvidenceDto>(&self.owner_evidence, "owner_evidence")?
            .into_domain("owner_evidence")?;
        let owner = Owner::new(
            codes::name(self.owner_name, "owner_name", OwnerName::restore)?,
            evidence,
        );
        let work = from_json::<WorkDto>(&self.work, "work")?.into_domain();
        let workspace = codes::name(self.workspace, "workspace", WorkspaceKey::new)?;
        let class = codes::name(self.class, "class", ResourceClass::new)?;
        let priority = i8::try_from(self.priority)
            .map(Priority::new)
            .map_err(|_| RowError::Range { column: "priority" })?;
        let record = JobRecord {
            id: JobId::new(codes::uuid(&self.id, "id")?),
            spec: JobSpec::new(owner, work, workspace, class, priority),
            status: JobStatus::from_tag("status", &self.status)?,
            queued_at: timestamp(self.queued_at),
            seen_at: self.seen_at.map(timestamp),
            started_at: self.started_at.map(timestamp),
            ended_at: self.ended_at.map(timestamp),
            lease: optional(self.lease_id.as_deref(), |text| {
                codes::uuid(text, "lease_id").map(LeaseId::new)
            })?,
            end: optional(self.job_end.as_deref(), |text| {
                from_json::<JobEndDto>(text, "job_end")?.into_domain("job_end")
            })?,
            cancel_reason: optional(self.cancel_reason.as_deref(), |text| {
                Tag::from_tag("cancel_reason", text)
            })?,
            waiter_expiry: optional(self.waiter_expiry.as_deref(), |text| {
                Tag::from_tag("waiter_expiry", text)
            })?,
            lease_expiry: optional(self.lease_expiry.as_deref(), |text| {
                Tag::from_tag("lease_expiry", text)
            })?,
        };
        restore::job(record).map_err(RowError::Restore)
    }
}

/// Decodes a column that may be NULL.
pub(super) fn optional<T>(
    text: Option<&str>,
    decode: impl FnOnce(&str) -> Result<T, RowError>,
) -> Result<Option<T>, RowError> {
    text.map(decode).transpose()
}
