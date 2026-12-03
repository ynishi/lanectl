//! An event as a row of `events`.
//!
//! ```text
//!   Event ──EventRow::from_event──> (job_id, at, kind, detail) ──> INSERT (seq is assigned)
//! ```
//!
//! `kind` names the variant (`job_queued`, `job_waiting`, `lease_granted`,
//! `job_finished`, `lease_expired`, `job_cancelled`, `waiter_dropped`).
//! `detail` is NULL for `job_queued`, NULL for a `lease_granted` within the
//! capacity and `burst` for one above it, the job-end document for
//! `job_finished`, the reason document (`{"reason", "ahead"}`) for
//! `job_waiting`, and the reason's tag for the other three.
//!
//! # Invariants
//!
//! - Rows are only inserted; the table's triggers refuse an update or a
//!   delete, and `seq` gives the order they were appended in.
//! - A grant within the capacity keeps the shape every grant had before
//!   bursts existed (NULL), so an old row reads as one within the capacity.
//!   `burst` is the only other text, and it is the text the index
//!   `events_burst_grants` and [`BURST_DETAIL`] name.

use super::codes::{JobEndDto, JobWaitingDto, RowError, Tag, time, to_json};
use crate::domain::event::Event;
use crate::domain::lane::Slot;

/// The `detail` of a `lease_granted` row above a capacity. The query of the
/// last such grant and the partial index on it spell it as this literal.
pub(super) const BURST_DETAIL: &str = Slot::Burst.name();

/// The time of the last grant above a capacity. The condition is the one of
/// the partial index `events_burst_grants` word for word, so SQLite reads the
/// index and not the whole table; a test checks that its texts are
/// `lease_granted` and [`BURST_DETAIL`].
pub(super) const LAST_BURST_GRANT: &str =
    "SELECT MAX(at) FROM events WHERE kind = 'lease_granted' AND detail = 'burst'";

/// The jobs among the ones `marks` names (the placeholders, `?1, ?2, ..`) whose
/// grant was above a capacity. The index `events_by_job` finds the events of
/// those jobs, so the read is as long as the list, whatever the record holds.
pub(super) fn burst_grants_of(marks: &str) -> String {
    format!(
        "SELECT job_id FROM events WHERE job_id IN ({marks}) AND kind = '{}' AND detail = '{BURST_DETAIL}'",
        crate::domain::event::EventKind::LeaseGranted.name()
    )
}

/// The `detail` a grant of `slot` is written with.
fn slot_detail(slot: Slot) -> Option<String> {
    match slot {
        Slot::Capacity => None,
        Slot::Burst => Some(BURST_DETAIL.to_owned()),
    }
}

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
    use crate::domain::lane::Slot;

    /// The event a stored row holds.
    pub(in crate::infra::store_sqlite) fn event(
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
