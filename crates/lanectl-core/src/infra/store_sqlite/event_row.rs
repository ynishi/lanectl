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
        let (kind, detail) = match event {
            Event::JobQueued { .. } => ("job_queued", None),
            Event::JobWaiting { waiting, .. } => (
                "job_waiting",
                Some(to_json(&JobWaitingDto::from_domain(waiting), "detail")?),
            ),
            Event::LeaseGranted { .. } => ("lease_granted", None),
            Event::JobFinished { end, .. } => (
                "job_finished",
                Some(to_json(&JobEndDto::from_domain(end), "detail")?),
            ),
            Event::LeaseExpired { reason, .. } => ("lease_expired", Some(reason.tag().to_owned())),
            Event::JobCancelled { reason, .. } => ("job_cancelled", Some(reason.tag().to_owned())),
            Event::WaiterDropped { reason, .. } => {
                ("waiter_dropped", Some(reason.tag().to_owned()))
            }
        };
        // The kinds `log` filters by are the domain's names for them.
        debug_assert_eq!(kind, event.kind());
        Ok(Self {
            job_id: event.job().as_uuid().to_string(),
            at: time(event.at()),
            kind,
            detail,
        })
    }
}

/// Reading events back, for `log` and for the tests.
pub(super) mod read {
    use super::super::codes::{
        self, JobEndDto, JobWaitingDto, RowError, Tag, from_json, timestamp,
    };
    use crate::domain::event::Event;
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
        Ok(match kind {
            "job_queued" => Event::JobQueued { job, at },
            "job_waiting" => Event::JobWaiting {
                job,
                at,
                waiting: from_json::<JobWaitingDto>(detail()?, "detail")?.into_domain("detail")?,
            },
            "lease_granted" => Event::LeaseGranted { job, at },
            "job_finished" => Event::JobFinished {
                job,
                at,
                end: from_json::<JobEndDto>(detail()?, "detail")?.into_domain("detail")?,
            },
            "lease_expired" => Event::LeaseExpired {
                job,
                at,
                reason: Tag::from_tag("detail", detail()?)?,
            },
            "job_cancelled" => Event::JobCancelled {
                job,
                at,
                reason: Tag::from_tag("detail", detail()?)?,
            },
            "waiter_dropped" => Event::WaiterDropped {
                job,
                at,
                reason: Tag::from_tag("detail", detail()?)?,
            },
            other => {
                return Err(RowError::Tag {
                    column: "kind",
                    value: other.to_owned(),
                });
            }
        })
    }
}
