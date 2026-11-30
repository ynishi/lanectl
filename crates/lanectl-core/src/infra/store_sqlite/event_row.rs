//! An event as a row of `events`.
//!
//! ```text
//!   Event ──EventRow::from_event──> (job_id, at, kind, detail) ──> INSERT (seq is assigned)
//! ```
//!
//! `kind` names the variant (`job_queued`, `job_waiting`, `lease_granted`,
//! `job_finished`, `lease_expired`, `job_cancelled`, `waiter_dropped`).
//! `detail` is NULL for `job_queued` and `lease_granted`, the job-end document
//! for `job_finished`, the reason document (`{"reason", "ahead"}`) for
//! `job_waiting`, and the reason's tag for the other three.
//!
//! # Invariants
//!
//! - Rows are only inserted; the table's triggers refuse an update or a
//!   delete, and `seq` gives the order they were appended in.

use super::codes::{JobEndDto, JobWaitingDto, RowError, Tag, time, to_json};
use crate::domain::event::Event;

/// One row of `events` without its sequence number.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct EventRow {
    pub(super) job_id: String,
    pub(super) at: i64,
    pub(super) kind: &'static str,
    pub(super) detail: Option<String>,
}

impl EventRow {
    /// The row an event is appended as.
    pub(super) fn from_event(event: &Event) -> Result<Self, RowError> {
        let detail = match event {
            Event::JobQueued { .. } | Event::LeaseGranted { .. } => None,
            Event::JobWaiting { waiting, .. } => {
                Some(to_json(&JobWaitingDto::from_domain(waiting), "detail")?)
            }
            Event::JobFinished { end, .. } => {
                Some(to_json(&JobEndDto::from_domain(end), "detail")?)
            }
            Event::LeaseExpired { reason, .. } => Some(reason.tag().to_owned()),
            Event::JobCancelled { reason, .. } => Some(reason.tag().to_owned()),
            Event::WaiterDropped { reason, .. } => Some(reason.tag().to_owned()),
        };
        Ok(Self {
            job_id: event.job().as_uuid().to_string(),
            at: time(event.at()),
            // The kinds `log` filters by are the domain's names for them.
            kind: event.kind().name(),
            detail,
        })
    }
}

/// Reading events back, for `log` and for the tests.
pub(super) mod read {
    use super::super::codes::{
        self, JobEndDto, JobWaitingDto, RowError, Tag, from_json, timestamp,
    };
    use crate::domain::event::{Event, EventKind};
    use crate::domain::ids::JobId;

    /// The event a stored row holds.
    pub(in crate::infra::store_sqlite) fn event(
        job_id: &str,
        at: i64,
        kind: &str,
        detail: Option<&str>,
    ) -> Result<Event, RowError> {
        let job = JobId::new(codes::uuid(job_id, "job_id")?);
        let at = timestamp(at);
        let detail = || {
            detail.ok_or(RowError::Tag {
                column: "detail",
                value: String::new(),
            })
        };
        let kind = EventKind::from_name(kind).ok_or_else(|| RowError::Tag {
            column: "kind",
            value: kind.to_owned(),
        })?;
        Ok(match kind {
            EventKind::JobQueued => Event::JobQueued { job, at },
            EventKind::JobWaiting => Event::JobWaiting {
                job,
                at,
                waiting: from_json::<JobWaitingDto>(detail()?, "detail")?.into_domain("detail")?,
            },
            EventKind::LeaseGranted => Event::LeaseGranted { job, at },
            EventKind::JobFinished => Event::JobFinished {
                job,
                at,
                end: from_json::<JobEndDto>(detail()?, "detail")?.into_domain("detail")?,
            },
            EventKind::LeaseExpired => Event::LeaseExpired {
                job,
                at,
                reason: Tag::from_tag("detail", detail()?)?,
            },
            EventKind::JobCancelled => Event::JobCancelled {
                job,
                at,
                reason: Tag::from_tag("detail", detail()?)?,
            },
            EventKind::WaiterDropped => Event::WaiterDropped {
                job,
                at,
                reason: Tag::from_tag("detail", detail()?)?,
            },
        })
    }
}
