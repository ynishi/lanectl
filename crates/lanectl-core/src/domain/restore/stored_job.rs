//! Rebuilding a job from its stored fields.

use super::{Ctx, RestoreError};
use crate::domain::ids::{JobId, LeaseId};
use crate::domain::job::{CancelReason, Job, JobEnd, JobSpec, JobState, WaiterExpiry, WorkKind};
use crate::domain::lease::LeaseExpiry;
use crate::domain::time::Timestamp;

/// The state a stored job claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobStatus {
    Queued,
    Running,
    Finished,
    Cancelled,
    Dropped,
    Expired,
}

impl JobStatus {
    /// The name of the stage: in the errors of `restore`, and as the tag the
    /// store keeps.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
            Self::Dropped => "dropped",
            Self::Expired => "expired",
        }
    }
}

/// The fields a store keeps for a job. A field a state does not own is `None`.
#[derive(Debug, Clone)]
pub(crate) struct JobRecord {
    pub(crate) id: JobId,
    pub(crate) spec: JobSpec,
    pub(crate) status: JobStatus,
    pub(crate) queued_at: Timestamp,
    pub(crate) seen_at: Option<Timestamp>,
    pub(crate) started_at: Option<Timestamp>,
    pub(crate) ended_at: Option<Timestamp>,
    pub(crate) lease: Option<LeaseId>,
    pub(crate) end: Option<JobEnd>,
    pub(crate) cancel_reason: Option<CancelReason>,
    pub(crate) waiter_expiry: Option<WaiterExpiry>,
    pub(crate) lease_expiry: Option<LeaseExpiry>,
}

impl JobRecord {
    fn present(&self) -> [(&'static str, bool); 8] {
        [
            ("seen_at", self.seen_at.is_some()),
            ("started_at", self.started_at.is_some()),
            ("ended_at", self.ended_at.is_some()),
            ("lease", self.lease.is_some()),
            ("end", self.end.is_some()),
            ("cancel_reason", self.cancel_reason.is_some()),
            ("waiter_expiry", self.waiter_expiry.is_some()),
            ("lease_expiry", self.lease_expiry.is_some()),
        ]
    }
}

/// Rebuilds a job from its stored fields.
///
/// # Errors
///
/// [`RestoreError`] when the fields do not fit the state, or the way the job
/// ended does not fit its work.
pub(crate) fn job(record: JobRecord) -> Result<Job, RestoreError> {
    let ctx = Ctx {
        record: "job",
        state: record.status.name(),
    };
    let state = job_state(&ctx, &record)?;
    Ok(Job::from_parts(record.id, record.spec, state))
}

/// The state the record's status names, built from exactly its own fields.
fn job_state(ctx: &Ctx, r: &JobRecord) -> Result<JobState, RestoreError> {
    let present = r.present();
    let queued_at = r.queued_at;
    match r.status {
        JobStatus::Queued => {
            ctx.only(&present, &["seen_at"])?;
            let seen_at = ctx.need(r.seen_at, "seen_at")?;
            Ok(JobState::Queued { queued_at, seen_at })
        }
        JobStatus::Running => running_state(ctx, &present, r),
        JobStatus::Finished => finished_state(ctx, &present, r),
        JobStatus::Cancelled => {
            ctx.only(&present, &["ended_at", "cancel_reason"])?;
            let at = ctx.need(r.ended_at, "ended_at")?;
            let reason = ctx.need(r.cancel_reason, "cancel_reason")?;
            Ok(JobState::Cancelled {
                queued_at,
                at,
                reason,
            })
        }
        JobStatus::Dropped => {
            ctx.only(&present, &["ended_at", "waiter_expiry"])?;
            let at = ctx.need(r.ended_at, "ended_at")?;
            let reason = ctx.need(r.waiter_expiry, "waiter_expiry")?;
            Ok(JobState::Dropped {
                queued_at,
                at,
                reason,
            })
        }
        JobStatus::Expired => {
            ctx.only(&present, &["started_at", "ended_at", "lease_expiry"])?;
            Ok(JobState::Expired {
                queued_at,
                started_at: ctx.need(r.started_at, "started_at")?,
                at: ctx.need(r.ended_at, "ended_at")?,
                reason: ctx.need(r.lease_expiry, "lease_expiry")?,
            })
        }
    }
}

fn running_state(
    ctx: &Ctx,
    present: &[(&'static str, bool)],
    r: &JobRecord,
) -> Result<JobState, RestoreError> {
    ctx.only(present, &["started_at", "lease"])?;
    Ok(JobState::Running {
        queued_at: r.queued_at,
        started_at: ctx.need(r.started_at, "started_at")?,
        lease: ctx.need(r.lease, "lease")?,
    })
}

fn finished_state(
    ctx: &Ctx,
    present: &[(&'static str, bool)],
    r: &JobRecord,
) -> Result<JobState, RestoreError> {
    ctx.only(present, &["started_at", "ended_at", "end"])?;
    let end = ctx.need(r.end.clone(), "end")?;
    check_job_end(r.spec.work().kind(), &end)?;
    Ok(JobState::Finished {
        queued_at: r.queued_at,
        started_at: ctx.need(r.started_at, "started_at")?,
        finished_at: ctx.need(r.ended_at, "ended_at")?,
        end,
    })
}

fn check_job_end(work: WorkKind, end: &JobEnd) -> Result<(), RestoreError> {
    match (work, end) {
        (WorkKind::Command, JobEnd::Ran(_)) | (WorkKind::Manual, JobEnd::Released { .. }) => Ok(()),
        (work, JobEnd::Ran(_)) => Err(RestoreError::WorkEndMismatch {
            record: "job",
            work,
            end: "Ran",
        }),
        (work, JobEnd::Released { .. }) => Err(RestoreError::WorkEndMismatch {
            record: "job",
            work,
            end: "Released",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::{ChildExit, RunOutcome};
    use crate::domain::testkit::{at, command_spec, job_id, lease_id, manual_spec};

    fn job_record(spec: JobSpec, status: JobStatus) -> JobRecord {
        JobRecord {
            id: job_id(1),
            spec,
            status,
            queued_at: at(1),
            seen_at: None,
            started_at: None,
            ended_at: None,
            lease: None,
            end: None,
            cancel_reason: None,
            waiter_expiry: None,
            lease_expiry: None,
        }
    }

    fn ran() -> JobEnd {
        JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(0)))
    }

    fn released() -> JobEnd {
        JobEnd::Released { result: None }
    }

    fn finished(spec: JobSpec, end: JobEnd) -> JobRecord {
        JobRecord {
            started_at: Some(at(2)),
            ended_at: Some(at(3)),
            end: Some(end),
            ..job_record(spec, JobStatus::Finished)
        }
    }

    #[test]
    fn every_state_with_exactly_its_fields_is_restored_as_that_state() {
        let spec = command_spec;
        let cases: Vec<(JobRecord, JobState)> = vec![
            (
                JobRecord {
                    seen_at: Some(at(5)),
                    ..job_record(spec(), JobStatus::Queued)
                },
                JobState::Queued {
                    queued_at: at(1),
                    seen_at: at(5),
                },
            ),
            (
                JobRecord {
                    started_at: Some(at(2)),
                    lease: Some(lease_id(9)),
                    ..job_record(spec(), JobStatus::Running)
                },
                JobState::Running {
                    queued_at: at(1),
                    started_at: at(2),
                    lease: lease_id(9),
                },
            ),
            (
                finished(spec(), ran()),
                JobState::Finished {
                    queued_at: at(1),
                    started_at: at(2),
                    finished_at: at(3),
                    end: ran(),
                },
            ),
            (
                JobRecord {
                    ended_at: Some(at(4)),
                    cancel_reason: Some(CancelReason::WaitTimeout),
                    ..job_record(spec(), JobStatus::Cancelled)
                },
                JobState::Cancelled {
                    queued_at: at(1),
                    at: at(4),
                    reason: CancelReason::WaitTimeout,
                },
            ),
            (
                JobRecord {
                    ended_at: Some(at(4)),
                    waiter_expiry: Some(WaiterExpiry::SeenStale),
                    ..job_record(spec(), JobStatus::Dropped)
                },
                JobState::Dropped {
                    queued_at: at(1),
                    at: at(4),
                    reason: WaiterExpiry::SeenStale,
                },
            ),
            (
                JobRecord {
                    started_at: Some(at(2)),
                    ended_at: Some(at(4)),
                    lease_expiry: Some(LeaseExpiry::OwnerGone),
                    ..job_record(spec(), JobStatus::Expired)
                },
                JobState::Expired {
                    queued_at: at(1),
                    started_at: at(2),
                    at: at(4),
                    reason: LeaseExpiry::OwnerGone,
                },
            ),
        ];
        for (record, expected) in cases {
            let restored = job(record).unwrap();
            assert_eq!(restored.state(), &expected);
            assert_eq!(restored.id(), job_id(1));
        }
    }

    #[test]
    fn a_command_job_that_was_released_and_a_manual_job_that_ran_are_refused() {
        let command_released = job(finished(command_spec(), released())).unwrap_err();
        assert_eq!(
            command_released,
            RestoreError::WorkEndMismatch {
                record: "job",
                work: WorkKind::Command,
                end: "Released"
            }
        );
        let manual_ran = job(finished(manual_spec(), ran())).unwrap_err();
        assert_eq!(
            manual_ran,
            RestoreError::WorkEndMismatch {
                record: "job",
                work: WorkKind::Manual,
                end: "Ran"
            }
        );
        assert!(job(finished(manual_spec(), released())).is_ok());
    }

    #[test]
    fn a_missing_field_is_refused_with_the_state_and_the_field() {
        let err = job(job_record(command_spec(), JobStatus::Queued)).unwrap_err();
        assert_eq!(
            err,
            RestoreError::MissingField {
                record: "job",
                state: "queued",
                field: "seen_at"
            }
        );
        let running = JobRecord {
            started_at: Some(at(2)),
            ..job_record(command_spec(), JobStatus::Running)
        };
        assert_eq!(
            job(running).unwrap_err(),
            RestoreError::MissingField {
                record: "job",
                state: "running",
                field: "lease"
            }
        );
    }

    #[test]
    fn a_field_that_belongs_to_another_state_is_refused() {
        let queued_with_end = JobRecord {
            seen_at: Some(at(5)),
            ended_at: Some(at(6)),
            ..job_record(command_spec(), JobStatus::Queued)
        };
        assert_eq!(
            job(queued_with_end).unwrap_err(),
            RestoreError::UnexpectedField {
                record: "job",
                state: "queued",
                field: "ended_at"
            }
        );
        let running_with_reason = JobRecord {
            started_at: Some(at(2)),
            lease: Some(lease_id(1)),
            cancel_reason: Some(CancelReason::NoWait),
            ..job_record(command_spec(), JobStatus::Running)
        };
        assert_eq!(
            job(running_with_reason).unwrap_err(),
            RestoreError::UnexpectedField {
                record: "job",
                state: "running",
                field: "cancel_reason"
            }
        );
    }
}
