//! Whether the machine is quiet: the one question a reaction that asks to run
//! only when quiet is answered by (rule R-F2).
//!
//! ```text
//!   Queue (reaped)  ──┐
//!                     ├─ Quietness::of ──> Quiet
//!   BuildsAnywhere  ──┘                    Busy(BusyWhy)
//!
//!   the first that holds names the reason, in this order:
//!     a lease is active                  ──> Leases(n)
//!     a job waits                        ──> Waiting(n)
//!     a cleaning holds a workspace       ──> Cleaning(n)
//!     a build is known to run            ──> BuildsRunning(n)
//!     whether a build runs is not known  ──> BuildsUnknown
//! ```
//!
//! # Invariants
//!
//! - Quiet means all five are absent. Not knowing whether a build runs is not
//!   quiet: the doubt is on the side of not acting.
//! - The reason is the first of the fixed order, never the biggest or the
//!   latest, so the same facts always give the same kind of reason and a
//!   reason that is repeated can be told from one that changed
//!   ([`BusyWhy::kind`]).
//! - The holds of a cleaning are counted whoever took them, so a hold left
//!   behind by an earlier reaction of the same order that could not release it
//!   keeps a later reaction from running.
//! - Nothing here reads the queue, the process table or a clock: the queue and
//!   the answer about builds come in as values.

use super::terms::SkipKind;
use crate::domain::guard::BuildsAnywhere;
use crate::domain::queue::Queue;

/// Why the machine is not quiet. The number is how many there are of what the
/// variant names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum BusyWhy {
    /// Leases are active.
    Leases(usize),
    /// Jobs are waiting for a slot.
    Waiting(usize),
    /// Cleanings hold workspaces.
    Cleaning(usize),
    /// Processes are builds, whatever place they work in.
    BuildsRunning(usize),
    /// Whether a build runs could not be told.
    BuildsUnknown,
}

impl BusyWhy {
    /// What sort of reason this is, without its number.
    pub const fn kind(&self) -> SkipKind {
        match self {
            Self::Leases(_) => SkipKind::Leases,
            Self::Waiting(_) => SkipKind::Waiting,
            Self::Cleaning(_) => SkipKind::Cleaning,
            Self::BuildsRunning(_) => SkipKind::BuildsRunning,
            Self::BuildsUnknown => SkipKind::BuildsUnknown,
        }
    }

    /// The reason of this kind with this count, for a reason read back from a
    /// record. `None` when the pair is not one a reason has: a count missing
    /// where the kind counts, a count given where it does not, or the kind of
    /// an interval.
    pub const fn from_parts(kind: SkipKind, count: Option<usize>) -> Option<Self> {
        match (kind, count) {
            (SkipKind::Leases, Some(n)) => Some(Self::Leases(n)),
            (SkipKind::Waiting, Some(n)) => Some(Self::Waiting(n)),
            (SkipKind::Cleaning, Some(n)) => Some(Self::Cleaning(n)),
            (SkipKind::BuildsRunning, Some(n)) => Some(Self::BuildsRunning(n)),
            (SkipKind::BuildsUnknown, None) => Some(Self::BuildsUnknown),
            _ => None,
        }
    }

    /// How many there are of what the reason names; `None` when it names no
    /// count ([`BusyWhy::BuildsUnknown`]).
    pub const fn count(&self) -> Option<usize> {
        match self {
            Self::Leases(n) | Self::Waiting(n) | Self::Cleaning(n) | Self::BuildsRunning(n) => {
                Some(*n)
            }
            Self::BuildsUnknown => None,
        }
    }
}

/// Whether the machine is quiet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quietness {
    /// Nothing holds a slot or a workspace, nothing waits and no build runs.
    Quiet,
    /// Something does not allow it, and this is the first reason.
    Busy(BusyWhy),
}

impl Quietness {
    /// Whether the machine is quiet, from the queue as it is after reaping and
    /// from whether a build runs anywhere.
    pub fn of(queue: &Queue, builds: BuildsAnywhere) -> Self {
        let leases = queue.active_leases().count();
        if leases > 0 {
            return Self::Busy(BusyWhy::Leases(leases));
        }
        let waiting = queue.waiting_len();
        if waiting > 0 {
            return Self::Busy(BusyWhy::Waiting(waiting));
        }
        let cleaning = queue.cleanings().len();
        if cleaning > 0 {
            return Self::Busy(BusyWhy::Cleaning(cleaning));
        }
        match builds {
            BuildsAnywhere::Running(n) => Self::Busy(BusyWhy::BuildsRunning(n)),
            BuildsAnywhere::Unknown(_) => Self::Busy(BusyWhy::BuildsUnknown),
            BuildsAnywhere::None => Self::Quiet,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::cleanup::WorkspaceGroup;
    use crate::domain::ids::WorkspaceKey;
    use crate::domain::job::Priority;
    use crate::domain::testkit::{at, enqueue_job, grant_next, name, pid, queue_of};

    fn empty() -> Queue {
        queue_of(&[("local", &[("build", 1)])])
    }

    /// One lease, and one job that waits for the only slot.
    fn leased_and_waiting() -> Queue {
        let mut queue = empty();
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        grant_next(&mut queue, 1, at(2));
        enqueue_job(&mut queue, 2, Priority::default(), "build", at(3));
        queue
    }

    /// One job waiting for a slot that no lease holds: the lane has none.
    fn waiting_only() -> Queue {
        let mut queue = queue_of(&[("local", &[("test", 1)])]);
        enqueue_job(&mut queue, 1, Priority::default(), "build", at(1));
        queue
    }

    fn cleaning_only() -> Queue {
        let mut queue = empty();
        let target = WorkspaceKey::new("/work/ws").unwrap();
        queue.hold_for_cleaning(
            WorkspaceGroup::new(target, std::iter::empty()),
            name("lanectl-daemon"),
            pid(7, 1),
            at(10),
            at(100),
        );
        queue
    }

    #[test]
    fn nothing_in_the_queue_and_no_build_is_quiet() {
        assert_eq!(
            Quietness::of(&empty(), BuildsAnywhere::None),
            Quietness::Quiet
        );
    }

    #[test]
    fn a_build_that_runs_or_that_cannot_be_told_is_not_quiet() {
        assert_eq!(
            Quietness::of(&empty(), BuildsAnywhere::Running(2)),
            Quietness::Busy(BusyWhy::BuildsRunning(2))
        );
        assert_eq!(
            Quietness::of(&empty(), BuildsAnywhere::unlisted()),
            Quietness::Busy(BusyWhy::BuildsUnknown)
        );
    }

    #[test]
    fn the_reason_names_the_first_in_the_fixed_order_and_a_count_beats_a_doubt() {
        assert_eq!(
            Quietness::of(&leased_and_waiting(), BuildsAnywhere::Running(3)),
            Quietness::Busy(BusyWhy::Leases(1)),
            "a lease comes before the waiting job and the build"
        );
        assert_eq!(
            Quietness::of(&waiting_only(), BuildsAnywhere::unlisted()),
            Quietness::Busy(BusyWhy::Waiting(1))
        );
        assert_eq!(
            Quietness::of(&cleaning_only(), BuildsAnywhere::Running(1)),
            Quietness::Busy(BusyWhy::Cleaning(1)),
            "a hold of a cleaning comes before a build"
        );
        assert_eq!(
            Quietness::of(&cleaning_only(), BuildsAnywhere::unlisted()),
            Quietness::Busy(BusyWhy::Cleaning(1)),
            "and before a doubt about builds"
        );
    }

    #[test]
    fn the_kind_of_a_reason_ignores_its_number() {
        assert_eq!(BusyWhy::Leases(1).kind(), BusyWhy::Leases(9).kind());
        assert_ne!(BusyWhy::Leases(1).kind(), BusyWhy::Waiting(1).kind());
        assert_eq!(BusyWhy::BuildsUnknown.count(), None);
        assert_eq!(BusyWhy::Cleaning(4).count(), Some(4));
    }
}
