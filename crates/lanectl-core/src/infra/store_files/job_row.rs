//! A job as a record of the store, and back.
//!
//! ```text
//!   write: Job ──JobRow::from_job──> JobRow ──serde──> JSON
//!   read:  JSON ──serde──> JobRow ──into_job──> JobRecord ──restore::job──> Job
//! ```
//!
//! # Invariants
//!
//! - A field a state does not own is absent, and reading checks that it still
//!   is: the combination is judged by `restore::job`, so a record that no
//!   transition could have produced is [`RowError::Restore`].

use serde::{Deserialize, Serialize};

use super::codes::{
    self, EvidenceDto, JobEndDto, RowError, Tag, WorkDto, from_json, time, timestamp, to_json,
};
use crate::domain::ids::{JobId, LeaseId, OwnerName, ResourceClass, WorkspaceKey};
use crate::domain::job::{Job, JobSpec, JobState, Priority};
use crate::domain::owner::Owner;
use crate::domain::restore::{self, JobRecord, JobStatus};

/// One job record, as the fields hold it.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct JobRow {
    pub(super) id: String,
    pub(super) owner_name: String,
    #[serde(with = "super::codes::doc")]
    pub(super) owner_evidence: String,
    #[serde(with = "super::codes::doc")]
    pub(super) work: String,
    pub(super) workspace: String,
    pub(super) class: String,
    pub(super) priority: i64,
    pub(super) status: String,
    pub(super) queued_at: i64,
    #[serde(default)]
    pub(super) seen_at: Option<i64>,
    #[serde(default)]
    pub(super) started_at: Option<i64>,
    #[serde(default)]
    pub(super) ended_at: Option<i64>,
    #[serde(default)]
    pub(super) lease_id: Option<String>,
    #[serde(default, with = "super::codes::doc_opt")]
    pub(super) job_end: Option<String>,
    #[serde(default)]
    pub(super) cancel_reason: Option<String>,
    #[serde(default)]
    pub(super) waiter_expiry: Option<String>,
    #[serde(default)]
    pub(super) lease_expiry: Option<String>,
}

impl JobRow {
    /// The record a job is stored as.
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

    /// Writes the fields `state` owns; every other state field stays empty.
    fn set_state(&mut self, state: &JobState) -> Result<(), RowError> {
        let status = self.set_times(state);
        status.tag().clone_into(&mut self.status);
        self.set_details(state)
    }

    /// The time fields of `state`, and which state it is.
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

    /// The fields besides times that `state` owns: its lease, its end or its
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

    /// The job this record holds.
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

/// Decodes a field that may be absent.
pub(super) fn optional<T>(
    text: Option<&str>,
    decode: impl FnOnce(&str) -> Result<T, RowError>,
) -> Result<Option<T>, RowError> {
    text.map(decode).transpose()
}
