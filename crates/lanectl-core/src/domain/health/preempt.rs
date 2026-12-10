//! Whether a waiting order cuts the running one short, and how an order is
//! stopped.
//!
//! ```text
//!   running: (OrderSeq, OrderRank)   best waiting: OrderRank
//!        └──────────────┬─────────────────────┘
//!                Preemption::decide ──> Preempt { Keep | Cut { seq } }
//!
//!   what stops an order, the strongest that came:   OrderCut { Preempted < Shutdown }
//!                                                    OrderCut::waits()  Preempted: true  (cancel, wait for the end)
//!                                                                       Shutdown:  false (cancel, grace, then drop)
//! ```
//!
//! # Invariants
//!
//! - Only a critical order cuts another short, and only one of a tier below
//!   critical. Two orders of one tier never cut each other, and a warning cuts
//!   nothing: a warning is not pressing enough to stop work that has started,
//!   and its order is made again at the next round anyway. The tiers are compared in
//!   [`Preemption::decide`] and nowhere else.
//! - A cut names the order it is meant for ([`OrderSeq`]). The one that applies
//!   it checks the number against the order that is running, so a cut that
//!   comes late, after the order it was decided for has ended, stops nothing.
//! - [`OrderCut`] is ordered by strength: of the cuts that came, the strongest
//!   is the one that counts, so a shutdown is never weakened by a cut that comes
//!   after it. Whether an order that is cut is waited for is [`OrderCut::waits`]
//!   and nothing else.
//! - A step's time limit is not a cut: it ends one step and the next one runs.
//!   A cut ends the order.

use super::rank::{OrderRank, Tier};

/// Which order a cut is meant for: a number the daemon gives each order it
/// starts, in the order they start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OrderSeq(u64);

impl OrderSeq {
    /// The number of the first order.
    pub const fn first() -> Self {
        Self(0)
    }

    /// The number of the order that starts after this one.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// Why a running order is to stop. Ordered by strength: [`Preempted`](Self::Preempted)
/// is weaker than [`Shutdown`](Self::Shutdown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OrderCut {
    /// A more pressing order is waiting.
    Preempted,
    /// The daemon is ending.
    Shutdown,
}

impl OrderCut {
    /// Whether what was running is waited for after it is told to stop: for
    /// a preemption it is, so everything it holds is let go of; for a shutdown
    /// it is not, past the grace.
    pub const fn waits(self) -> bool {
        match self {
            Self::Preempted => true,
            Self::Shutdown => false,
        }
    }
}

/// What to do about the running order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preempt {
    /// Let it run.
    Keep,
    /// Cut the order numbered `seq` short ([`OrderCut::Preempted`]).
    Cut {
        /// The order the cut is meant for.
        seq: OrderSeq,
    },
}

/// The decision whether a waiting order cuts the running one short.
#[derive(Debug, Clone, Copy)]
pub struct Preemption;

impl Preemption {
    /// Cuts the running order short when the most pressing waiting order is of
    /// the critical tier and the running one is of a tier below it; otherwise
    /// lets it run.
    pub fn decide(running: (OrderSeq, &OrderRank), best_waiting: &OrderRank) -> Preempt {
        let (seq, running) = running;
        if best_waiting.tier() == Tier::Critical && running.tier() < Tier::Critical {
            Preempt::Cut { seq }
        } else {
            Preempt::Keep
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{Alarm, DiskSlot, GaugeId, Level};
    use super::*;

    fn alarm(gauge: GaugeId, level: Level) -> Alarm {
        Alarm { gauge, level }
    }

    fn critical() -> OrderRank {
        OrderRank::of_alarm(&alarm(GaugeId::Disk(DiskSlot::Main), Level::Critical))
    }

    fn other_critical() -> OrderRank {
        OrderRank::of_alarm(&alarm(GaugeId::Memory, Level::Critical))
    }

    fn warning() -> OrderRank {
        OrderRank::of_alarm(&alarm(GaugeId::Swap, Level::Warning))
    }

    fn seq(n: u64) -> OrderSeq {
        (0..n).fold(OrderSeq::first(), |seq, _| seq.next())
    }

    #[test]
    fn a_critical_order_cuts_a_schedule_and_a_warning_short() {
        for running in [OrderRank::Schedule, warning()] {
            assert_eq!(
                Preemption::decide((seq(3), &running), &critical()),
                Preempt::Cut { seq: seq(3) },
                "{running:?}"
            );
        }
    }

    #[test]
    fn orders_of_one_tier_do_not_cut_each_other() {
        assert_eq!(
            Preemption::decide((seq(1), &critical()), &other_critical()),
            Preempt::Keep
        );
        assert_eq!(
            Preemption::decide((seq(1), &warning()), &warning()),
            Preempt::Keep
        );
        assert_eq!(
            Preemption::decide((seq(1), &OrderRank::Schedule), &OrderRank::Schedule),
            Preempt::Keep
        );
    }

    #[test]
    fn a_warning_cuts_nothing_short() {
        assert_eq!(
            Preemption::decide((seq(1), &OrderRank::Schedule), &warning()),
            Preempt::Keep
        );
    }

    #[test]
    fn nothing_less_pressing_cuts_a_critical_order_short() {
        for waiting in [OrderRank::Schedule, warning()] {
            assert_eq!(
                Preemption::decide((seq(1), &critical()), &waiting),
                Preempt::Keep,
                "{waiting:?}"
            );
        }
    }

    #[test]
    fn the_cut_names_the_order_that_was_running() {
        assert_ne!(
            Preemption::decide((seq(1), &OrderRank::Schedule), &critical()),
            Preemption::decide((seq(2), &OrderRank::Schedule), &critical())
        );
    }

    #[test]
    fn a_shutdown_is_stronger_than_a_preemption_and_only_a_preemption_is_waited_for() {
        assert!(OrderCut::Preempted < OrderCut::Shutdown);
        assert_eq!(
            OrderCut::Preempted.max(OrderCut::Shutdown),
            OrderCut::Shutdown
        );
        assert_eq!(
            OrderCut::Shutdown.max(OrderCut::Preempted),
            OrderCut::Shutdown
        );
        assert!(OrderCut::Preempted.waits());
        assert!(!OrderCut::Shutdown.waits());
    }

    #[test]
    fn the_numbers_of_orders_go_up_one_by_one() {
        assert!(OrderSeq::first() < OrderSeq::first().next());
        assert_eq!(seq(2), OrderSeq::first().next().next());
    }
}
