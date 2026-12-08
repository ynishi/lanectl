//! Which order goes first: the rank of an order, and how pressing it is.
//!
//! ```text
//!   ReactionOwner ──> OrderRank::of ──> OrderRank { Schedule | Warning(Alarm) | Critical(Alarm) }   (derive Ord)
//!   Alarm         ──> OrderRank::of_alarm                 Schedule < Warning < Critical,
//!                                                         and within a variant by the Alarm
//!
//!   OrderRank::tier()    ──> Tier { Schedule | Warning | Critical }     what an order is compared by to cut another
//!   OrderRank::urgency() ──> Urgency { Routine | Critical }             what a cleaning of the order is asked at
//! ```
//!
//! # Invariants
//!
//! - [`OrderRank::of_alarm`] is the one place that reads the [`Level`] of an
//!   alarm to say how pressing its order is. What goes first
//!   ([`PendingAlerts::take_next`](super::PendingAlerts::take_next),
//!   [`RoundOrders::of`](super::RoundOrders::of)), what may cut another short
//!   ([`Preemption::decide`](super::Preemption::decide)) and what a cleaning is
//!   asked at ([`OrderRank::urgency`]) go by the rank, and nothing else
//!   looks at the level again.
//! - The order of the ranks is the order the type derives: a schedule goes
//!   after every alert, a warning after every critical alert, and of two
//!   alerts of one level the alarm says (the same alarm, the same rank, so an
//!   order of an alarm has one place).
//! - A tier is what the ranks are compared by to cut one order short; the
//!   alarm is not part of it: two orders of one tier never cut each other.

use super::gauge_id::{Alarm, Level};
use super::owner::ReactionOwner;
use crate::domain::cleanup::Urgency;

/// How pressing an order is, as a value that can be put in order and kept as a
/// key. Greater is first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OrderRank {
    /// A schedule's order.
    Schedule,
    /// The order of an alert of the first level of a rule.
    Warning(Alarm),
    /// The order of an alert of the critical level of a rule.
    Critical(Alarm),
}

/// The part of an [`OrderRank`] that says whether one order may cut another
/// short: the three kinds of order, without which alarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// A schedule's order.
    Schedule,
    /// An alert of the first level.
    Warning,
    /// An alert of the critical level.
    Critical,
}

impl OrderRank {
    /// The rank of the order of `owner`.
    pub fn of(owner: &ReactionOwner) -> Self {
        match owner {
            ReactionOwner::Schedule(_) => Self::Schedule,
            ReactionOwner::Gauge(alarm) => Self::of_alarm(alarm),
        }
    }

    /// The rank of the order of an alert of `alarm`: the one place a level is
    /// read for it.
    pub fn of_alarm(alarm: &Alarm) -> Self {
        match alarm.level {
            Level::Warning => Self::Warning(alarm.clone()),
            Level::Critical => Self::Critical(alarm.clone()),
        }
    }

    /// The rank of the order of `owner` when it is an alert's, `None` for a
    /// schedule's: what is kept for an alert and not for a schedule is asked
    /// with this.
    pub fn of_alert(owner: &ReactionOwner) -> Option<Self> {
        owner.alarm().map(Self::of_alarm)
    }

    /// The alarm of an alert's rank; `None` for a schedule's.
    pub const fn alarm(&self) -> Option<&Alarm> {
        match self {
            Self::Schedule => None,
            Self::Warning(alarm) | Self::Critical(alarm) => Some(alarm),
        }
    }

    /// The tier of the rank.
    pub const fn tier(&self) -> Tier {
        match self {
            Self::Schedule => Tier::Schedule,
            Self::Warning(_) => Tier::Warning,
            Self::Critical(_) => Tier::Critical,
        }
    }

    /// How pressing a cleaning of this order is: critical for the order of a
    /// critical alert, routine for every other.
    pub const fn urgency(&self) -> Urgency {
        match self.tier() {
            Tier::Critical => Urgency::Critical,
            Tier::Schedule | Tier::Warning => Urgency::Routine,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{DiskSlot, GaugeId};
    use super::super::schedule::ScheduleName;
    use super::*;

    fn alarm(gauge: GaugeId, level: Level) -> Alarm {
        Alarm { gauge, level }
    }

    fn disk() -> GaugeId {
        GaugeId::Disk(DiskSlot::Main)
    }

    fn schedule() -> ReactionOwner {
        ReactionOwner::Schedule(ScheduleName::new("free").unwrap())
    }

    #[test]
    fn a_schedule_goes_after_a_warning_and_a_warning_after_a_critical_whatever_the_alarm() {
        let schedule = OrderRank::of(&schedule());
        let warning = OrderRank::of_alarm(&alarm(GaugeId::Swap, Level::Warning));
        let critical = OrderRank::of_alarm(&alarm(disk(), Level::Critical));
        let late_warning = OrderRank::of_alarm(&alarm(GaugeId::Memory, Level::Warning));
        assert!(schedule < warning);
        assert!(warning < critical);
        assert!(schedule < critical);
        // Within one level the alarm decides, so two ranks are never a tie.
        assert_ne!(late_warning.cmp(&warning), std::cmp::Ordering::Equal);
        assert_eq!(
            late_warning.cmp(&warning),
            warning.cmp(&late_warning).reverse()
        );
    }

    #[test]
    fn the_rank_of_an_order_is_the_rank_of_its_alarm() {
        for level in Level::ALL {
            let alarm = alarm(disk(), level);
            assert_eq!(
                OrderRank::of(&ReactionOwner::Gauge(alarm.clone())),
                OrderRank::of_alarm(&alarm)
            );
        }
        assert_eq!(OrderRank::of(&schedule()), OrderRank::Schedule);
    }

    #[test]
    fn only_the_order_of_an_alert_has_a_rank_as_an_alert() {
        assert_eq!(OrderRank::of_alert(&schedule()), None);
        let alarm = alarm(disk(), Level::Critical);
        assert_eq!(
            OrderRank::of_alert(&ReactionOwner::Gauge(alarm.clone())),
            Some(OrderRank::Critical(alarm))
        );
    }

    #[test]
    fn the_rank_of_an_alert_gives_its_alarm_back_and_a_schedule_has_none() {
        let alarm = alarm(disk(), Level::Critical);
        assert_eq!(OrderRank::of_alarm(&alarm).alarm(), Some(&alarm));
        assert_eq!(OrderRank::Schedule.alarm(), None);
    }

    #[test]
    fn the_tier_leaves_the_alarm_out_and_only_a_critical_rank_is_urgent() {
        let cases = [
            (OrderRank::Schedule, Tier::Schedule, Urgency::Routine),
            (
                OrderRank::of_alarm(&alarm(disk(), Level::Warning)),
                Tier::Warning,
                Urgency::Routine,
            ),
            (
                OrderRank::of_alarm(&alarm(GaugeId::Swap, Level::Critical)),
                Tier::Critical,
                Urgency::Critical,
            ),
        ];
        for (rank, tier, urgency) in cases {
            assert_eq!(rank.tier(), tier, "{rank:?}");
            assert_eq!(rank.urgency(), urgency, "{rank:?}");
        }
        assert!(Tier::Schedule < Tier::Warning && Tier::Warning < Tier::Critical);
        assert_eq!(
            OrderRank::of_alarm(&alarm(disk(), Level::Critical)).tier(),
            OrderRank::of_alarm(&alarm(GaugeId::Memory, Level::Critical)).tier(),
            "two critical alarms are of one tier"
        );
    }
}
