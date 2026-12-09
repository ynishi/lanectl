//! An event as a record of the event log.
//!
//! ```text
//!   Event ──EventRow::from_event──> EventRow ──serde──> one line of JSON, appended
//!   line ──serde──> EventRow ──into_event──> Event
//! ```
//!
//! `kind` names the variant (`job_queued`, `job_waiting`, `lease_granted`,
//! `job_finished`, `lease_expired`, `job_cancelled`, `waiter_dropped`).
//! `detail` is absent for `job_queued`, absent for a `lease_granted` within the
//! capacity and `burst` for one above it, the job-end document for
//! `job_finished`, the reason document (`{"reason", "ahead"}`) for
//! `job_waiting`, and the reason's tag for the other three.
//!
//! # Invariants
//!
//! - Records are only appended; their order in the log is the order they
//!   happened in.
//! - A grant within the capacity has no detail, so a record written before
//!   bursts existed reads as one within the capacity. `burst` is the only
//!   other text a grant has ([`BURST_DETAIL`]).

use serde::{Deserialize, Serialize};

use super::codes::{JobEndDto, JobWaitingDto, RowError, Tag, time, to_json};
use crate::domain::event::Event;
use crate::domain::lane::Slot;

/// The `detail` of a `lease_granted` record above a capacity.
pub(super) const BURST_DETAIL: &str = Slot::Burst.name();

/// The `detail` a grant of `slot` is written with.
fn slot_detail(slot: Slot) -> Option<String> {
    match slot {
        Slot::Capacity => None,
        Slot::Burst => Some(BURST_DETAIL.to_owned()),
    }
}

/// One event record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct EventRow {
    pub(super) job_id: String,
    pub(super) at: i64,
    pub(super) kind: String,
    #[serde(default, with = "super::codes::doc_opt")]
    pub(super) detail: Option<String>,
}

impl EventRow {
    /// The record an event is appended as.
    pub(super) fn from_event(event: &Event) -> Result<Self, RowError> {
        let detail = match event {
            Event::JobQueued { .. } => None,
            Event::LeaseGranted { slot, .. } => slot_detail(*slot),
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
            kind: event.kind().name().to_owned(),
            detail,
        })
    }

    /// The event this record holds.
    pub(super) fn into_event(self) -> Result<Event, RowError> {
        read::event(&self.job_id, self.at, &self.kind, self.detail.as_deref())
    }
}

/// Reading events back, for `log` and for the tests.
pub(super) mod read {
    use super::super::codes::{
        self, JobEndDto, JobWaitingDto, RowError, Tag, from_json, timestamp,
    };
    use crate::domain::event::{Event, EventKind};
    use crate::domain::ids::JobId;
    use crate::domain::lane::Slot;

    /// The event a stored record holds.
    pub(in crate::infra::store_files) fn event(
        job_id: &str,
        at: i64,
        kind: &str,
        detail: Option<&str>,
    ) -> Result<Event, RowError> {
        let job = JobId::new(codes::uuid(job_id, "job_id")?);
        let at = timestamp(at);
        let raw_detail = detail;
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
            EventKind::LeaseGranted => Event::LeaseGranted {
                job,
                at,
                slot: match raw_detail {
                    None => Slot::Capacity,
                    Some(text) if text == super::BURST_DETAIL => Slot::Burst,
                    Some(text) => {
                        return Err(RowError::Tag {
                            column: "detail",
                            value: text.to_owned(),
                        });
                    }
                },
            },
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
