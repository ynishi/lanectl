//! How long the work of one workspace may take, and when it is told to stop
//! (rule R-U9 of the cleanup).
//!
//! The work of one workspace after its hold is taken (the reading again, the
//! search for places, the removals and the tools) runs inside one time budget
//! counted from the moment the hold was taken, and a caller may cancel the
//! whole cleaning. Both end the work the same way, so one value answers both.
//!
//! ```text
//!   hold taken at t ──WorkBudget::from_hold(t, cleanup.work_budget)──> WorkBudget { deadline }
//!   the caller's cancel ──> CancelState { Calm | Raised }
//!
//!   WorkBudget::standing(now, cancel) ──> Standing
//!        Go                        nothing says stop
//!        Stop(StopCause::Cancelled)   the cancel is raised (it is said first when both hold)
//!        Stop(StopCause::Budget)      now is at or past the deadline
//!   Standing::of_run(cancel)       the same for the run as a whole, which has no budget
//! ```
//!
//! # Invariants
//!
//! - [`WorkBudget::standing`] is the one place that decides whether the work
//!   goes on; the use case asks it between directories, before it starts a tool
//!   and while a tool runs, and matches on the answer.
//! - What was started is not abandoned: the removal of a directory that has
//!   started is awaited to its end, and the hold is not released before it
//!   returns. A [`Standing::Stop`] is therefore seen between two directories,
//!   or at a tool, which is asked to end and killed after
//!   `timing.signal_grace`.
//! - A cancel that is raised closes the run: no workspace after it is started
//!   ([`Standing::of_run`]).
//! - The budget is shorter than `cleanup.max_hold`, which the settings check,
//!   so the work ends before its hold would.

use crate::domain::time::{Span, Timestamp};

/// Whether the caller of a cleaning has cancelled it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelState {
    /// Not cancelled.
    Calm,
    /// Cancelled: the work is to end as soon as it can.
    Raised,
}

/// Why the work was stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopCause {
    /// The time budget of the workspace was over.
    Budget,
    /// The caller cancelled the cleaning.
    Cancelled,
}

impl StopCause {
    /// Every cause.
    pub const ALL: [Self; 2] = [Self::Budget, Self::Cancelled];

    /// The name of the cause, as the report and the record write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::Cancelled => "cancelled",
        }
    }

    /// The cause a name gives.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cause| cause.name() == name)
    }
}

/// What the work does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// It goes on.
    Go,
    /// It stops, for this reason.
    Stop(StopCause),
}

impl Standing {
    /// What a run as a whole does next: it has no budget, only the cancel.
    pub fn of_run(cancel: CancelState) -> Self {
        match cancel {
            CancelState::Calm => Self::Go,
            CancelState::Raised => Self::Stop(StopCause::Cancelled),
        }
    }
}

/// The time the work of one workspace may take, as the moment it must be over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkBudget {
    deadline: Timestamp,
}

impl WorkBudget {
    /// The budget of work whose hold was taken at `taken` and which may last
    /// `span`.
    pub fn from_hold(taken: Timestamp, span: Span) -> Self {
        Self {
            deadline: taken.saturating_add(span),
        }
    }

    /// The moment the budget is over.
    pub fn deadline(&self) -> Timestamp {
        self.deadline
    }

    /// Whether the work goes on at `now` with the caller's `cancel`. This is
    /// the one place that decides it.
    pub fn standing(&self, now: Timestamp, cancel: CancelState) -> Standing {
        match cancel {
            CancelState::Raised => Standing::Stop(StopCause::Cancelled),
            CancelState::Calm if now >= self.deadline => Standing::Stop(StopCause::Budget),
            CancelState::Calm => Standing::Go,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::at;

    #[test]
    fn the_work_goes_on_until_the_deadline_which_counts_from_the_hold() {
        let budget = WorkBudget::from_hold(at(100), Span::from_secs(60));
        assert_eq!(budget.deadline(), at(160));
        assert_eq!(budget.standing(at(100), CancelState::Calm), Standing::Go);
        assert_eq!(budget.standing(at(159), CancelState::Calm), Standing::Go);
        assert_eq!(
            budget.standing(at(160), CancelState::Calm),
            Standing::Stop(StopCause::Budget)
        );
        assert_eq!(
            budget.standing(at(500), CancelState::Calm),
            Standing::Stop(StopCause::Budget)
        );
    }

    #[test]
    fn a_cancel_stops_the_work_before_the_deadline_and_is_the_cause_when_both_hold() {
        let budget = WorkBudget::from_hold(at(100), Span::from_secs(60));
        for now in [at(100), at(159), at(160), at(900)] {
            assert_eq!(
                budget.standing(now, CancelState::Raised),
                Standing::Stop(StopCause::Cancelled),
                "{now:?}"
            );
        }
    }

    #[test]
    fn a_run_stops_only_when_cancelled_and_the_causes_have_names() {
        assert_eq!(Standing::of_run(CancelState::Calm), Standing::Go);
        assert_eq!(
            Standing::of_run(CancelState::Raised),
            Standing::Stop(StopCause::Cancelled)
        );
        for cause in StopCause::ALL {
            assert_eq!(StopCause::from_name(cause.name()), Some(cause));
        }
        assert_eq!(StopCause::from_name("tired"), None);
    }
}
