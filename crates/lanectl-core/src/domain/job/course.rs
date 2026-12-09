//! What a job has done so far: how long it waited, how long it ran, and how it
//! stands or ended (rules R-H1 to R-H3).
//!
//! The times of a job are in its state, one set for each stage. [`JobCourse`]
//! is the only code that turns them into a wait and a run, so `history` and
//! `wait` never count a length of time themselves.
//!
//! ```text
//!   JobState                   waited                      ran                       outcome
//!   Queued                     SoFar(now - queued)         NotStarted                Waiting
//!   Running                    Done(started - queued)      SoFar(now - started)      Running
//!   Finished                   Done(started - queued)      Done(finished - started)  Finished(end)
//!   Cancelled | Dropped        Done(at - queued)           NotStarted                Cancelled | Dropped
//!   Expired                    Done(started - queued)      Done(at - started)        Expired(reason)
//! ```
//!
//! # Invariants
//!
//! - A length that is still growing is `SoFar`, never `Done`: a job that waits
//!   has no finished wait, and one that runs has no finished run.
//! - A job that never started has no run at all ([`RunSpan::NotStarted`]), not
//!   a run of zero.
//! - A job that ended without starting waited until it ended.
//! - A clock that stepped backwards never gives a negative length
//!   ([`Timestamp::since`]).

use super::{CancelReason, Job, JobEnd, JobState, WaiterExpiry};
use crate::domain::lease::LeaseExpiry;
use crate::domain::time::{Span, Timestamp};

/// How long a job waited for its slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum WaitSpan {
    /// The wait is over: it ended this long after the job was queued.
    Done(Span),
    /// The job still waits, and has waited this long.
    SoFar(Span),
}

/// How long a job ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum RunSpan {
    /// The run is over: it lasted this long.
    Done(Span),
    /// The job still runs, and has run this long.
    SoFar(Span),
    /// The job never got a slot.
    NotStarted,
}

/// How a job stands, or how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum JobOutcome {
    /// It waits for a slot.
    Waiting,
    /// It holds a slot and runs.
    Running,
    /// It ran and ended this way.
    Finished(JobEnd),
    /// Its requester stopped waiting.
    Cancelled(CancelReason),
    /// It was removed from the line while it waited.
    Dropped(WaiterExpiry),
    /// Its slot was taken away because its holder was lost.
    Expired(LeaseExpiry),
}

/// A job's wait, run and outcome as of one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct JobCourse {
    /// How long it waited.
    pub waited: WaitSpan,
    /// How long it ran.
    pub ran: RunSpan,
    /// How it stands or ended.
    pub outcome: JobOutcome,
}

impl JobCourse {
    /// The course of `job` at `now`.
    pub fn of(job: &Job, now: Timestamp) -> Self {
        match job.state() {
            JobState::Queued { queued_at, .. } => Self {
                waited: WaitSpan::SoFar(now.since(*queued_at)),
                ran: RunSpan::NotStarted,
                outcome: JobOutcome::Waiting,
            },
            JobState::Running {
                queued_at,
                started_at,
                ..
            } => Self {
                waited: WaitSpan::Done(started_at.since(*queued_at)),
                ran: RunSpan::SoFar(now.since(*started_at)),
                outcome: JobOutcome::Running,
            },
            JobState::Finished {
                queued_at,
                started_at,
                finished_at,
                end,
            } => Self {
                waited: WaitSpan::Done(started_at.since(*queued_at)),
                ran: RunSpan::Done(finished_at.since(*started_at)),
                outcome: JobOutcome::Finished(end.clone()),
            },
            JobState::Cancelled {
                queued_at,
                at,
                reason,
            } => Self {
                waited: WaitSpan::Done(at.since(*queued_at)),
                ran: RunSpan::NotStarted,
                outcome: JobOutcome::Cancelled(*reason),
            },
            JobState::Dropped {
                queued_at,
                at,
                reason,
            } => Self {
                waited: WaitSpan::Done(at.since(*queued_at)),
                ran: RunSpan::NotStarted,
                outcome: JobOutcome::Dropped(*reason),
            },
            JobState::Expired {
                queued_at,
                started_at,
                at,
                reason,
            } => Self {
                waited: WaitSpan::Done(started_at.since(*queued_at)),
                ran: RunSpan::Done(at.since(*started_at)),
                outcome: JobOutcome::Expired(*reason),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::job::{ChildExit, RunOutcome};
    use crate::domain::lane::Slot;
    use crate::domain::testkit::{at, dropped_job, lease_id, queued_job, secs, waiting_job};

    fn course_of(job: &Job, now: i64) -> JobCourse {
        JobCourse::of(job, at(now))
    }

    #[test]
    fn a_job_that_waits_has_waited_so_far_and_has_not_run() {
        let job = waiting_job(1, at(10));
        assert_eq!(
            course_of(&job, 25),
            JobCourse {
                waited: WaitSpan::SoFar(secs(15)),
                ran: RunSpan::NotStarted,
                outcome: JobOutcome::Waiting,
            }
        );
    }

    #[test]
    fn a_job_that_runs_has_a_finished_wait_and_a_run_so_far() {
        let (queued, _) = queued_job(1, at(1));
        let (running, _) = queued.start(lease_id(1), at(4), Slot::Capacity);
        assert_eq!(
            course_of(running.job(), 10),
            JobCourse {
                waited: WaitSpan::Done(secs(3)),
                ran: RunSpan::SoFar(secs(6)),
                outcome: JobOutcome::Running,
            }
        );
    }

    #[test]
    fn a_job_that_finished_has_both_lengths_and_its_end() {
        let (queued, _) = queued_job(1, at(1));
        let (running, _) = queued.start(lease_id(1), at(4), Slot::Capacity);
        let end = JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(0)));
        let (finished, _) = running.finish(at(9), end.clone());
        assert_eq!(
            course_of(&finished, 1_000),
            JobCourse {
                waited: WaitSpan::Done(secs(3)),
                ran: RunSpan::Done(secs(5)),
                outcome: JobOutcome::Finished(end),
            }
        );
    }

    #[test]
    fn a_job_cancelled_while_it_waited_waited_until_then_and_never_ran() {
        let (queued, _) = queued_job(1, at(10));
        let (cancelled, _) = queued.cancel(at(40), CancelReason::WaitTimeout);
        assert_eq!(
            course_of(&cancelled, 1_000),
            JobCourse {
                waited: WaitSpan::Done(secs(30)),
                ran: RunSpan::NotStarted,
                outcome: JobOutcome::Cancelled(CancelReason::WaitTimeout),
            }
        );
    }

    #[test]
    fn a_job_dropped_from_the_line_waited_until_then_and_never_ran() {
        // Queued at 0 and dropped at 1: see `dropped_job`.
        let dropped = dropped_job(1, WaiterExpiry::OwnerGone);
        assert_eq!(
            course_of(&dropped, 1_000),
            JobCourse {
                waited: WaitSpan::Done(secs(1)),
                ran: RunSpan::NotStarted,
                outcome: JobOutcome::Dropped(WaiterExpiry::OwnerGone),
            }
        );
    }

    #[test]
    fn a_job_whose_slot_was_taken_away_ran_until_then() {
        let (queued, _) = queued_job(1, at(2));
        let (running, _) = queued.start(lease_id(1), at(3), Slot::Capacity);
        let (expired, _) = running.expire(at(9), LeaseExpiry::OwnerGone);
        assert_eq!(
            course_of(&expired, 1_000),
            JobCourse {
                waited: WaitSpan::Done(secs(1)),
                ran: RunSpan::Done(secs(6)),
                outcome: JobOutcome::Expired(LeaseExpiry::OwnerGone),
            }
        );
    }

    #[test]
    fn a_clock_that_stepped_backwards_gives_a_length_of_zero() {
        let job = waiting_job(1, at(10));
        assert_eq!(course_of(&job, 5).waited, WaitSpan::SoFar(secs(0)));
    }
}
