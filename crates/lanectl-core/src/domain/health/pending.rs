//! The orders of alerts that wait for the reaction loop, and what is still worth
//! answering when it is free.
//!
//! ```text
//!   health round ──> offer(order)             an alarm's order replaces the one it has (the latest wins)
//!                    settle(statuses)         [(Alarm, AlarmStatus)]:  Cleared ──> its order is dropped
//!                                                                      Alerting | Unread ──> it stays
//!   reaction loop free ──> take_next()        the order of the highest OrderRank, taken out
//!   an order that was cut short ──> return_preempted(order)
//!                                             put back, unless its alarm has a newer order already
//! ```
//!
//! # Invariants
//!
//! - An order of an alert is not dropped because the reaction loop was busy. It
//!   leaves only by being taken ([`PendingAlerts::take_next`]), by being
//!   replaced by a newer order of the same alarm ([`PendingAlerts::offer`]), or
//!   because its alarm was found [`AlarmStatus::Cleared`]
//!   ([`PendingAlerts::settle`]): a shortage that is over is not answered. A
//!   round that could not read the resource ([`AlarmStatus::Unread`]) says
//!   nothing about it, so the order stays.
//! - There is at most one order for an alarm: the newest, since it was made
//!   from the latest reading. An order that was cut short and comes back is
//!   older than one made since, so the newer one is kept
//!   ([`PendingAlerts::return_preempted`]).
//! - [`PendingAlerts::take_next`] gives the order of the highest
//!   [`OrderRank`](super::OrderRank): every critical alert before every
//!   warning, and nothing else decides the order.
//! - What is kept is the orders of alerts. An order of a schedule is not:
//!   [`ScheduleRounds`](super::ScheduleRounds) remembers a schedule that is due,
//!   and a schedule that was cut short waits for its next period.
//! - Which [`AlarmStatus`] a gauge has is [`AlarmStatus::of`]'s answer about the
//!   state [`GaugeRecord::assess`](super::GaugeRecord::assess) left it in, and
//!   a reading that could not be taken is [`AlarmStatus::Unread`]. Nothing here
//!   judges a reading.
//! - Nothing here reads a clock or a store; the daemon keeps one value of this
//!   type in memory, and it is lost when the daemon ends.

use std::collections::BTreeMap;

use super::gauge_id::Alarm;
use super::order::ReactionOrder;
use super::rank::OrderRank;
use super::state::GaugeState;

/// Whether an alarm still asks for what its order asked for, as the latest
/// round of the health check found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlarmStatus {
    /// The shortage goes on: the alarm is reported and not recovered.
    Alerting,
    /// The shortage is over, or has not lasted its holding time: nothing is
    /// left to answer.
    Cleared,
    /// The resource could not be read in this round, so nothing is known.
    Unread,
}

impl AlarmStatus {
    /// What a level that is in `state` after a round that read the resource
    /// says: alerting while it is reported, cleared otherwise. The one place
    /// that is said.
    pub const fn of(state: &GaugeState) -> Self {
        match state {
            GaugeState::Alerting { .. } => Self::Alerting,
            GaugeState::Normal | GaugeState::Pending { .. } => Self::Cleared,
        }
    }
}

/// The orders of alerts that no reaction loop has taken yet: at most one for
/// each alarm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingAlerts {
    orders: BTreeMap<OrderRank, ReactionOrder>,
}

impl PendingAlerts {
    /// Nothing is waiting.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether nothing is waiting.
    pub fn is_empty(&self) -> bool {
        self.orders.is_empty()
    }

    /// How many orders wait.
    pub fn len(&self) -> usize {
        self.orders.len()
    }

    /// The rank of the order [`take_next`](Self::take_next) would give.
    pub fn best(&self) -> Option<&OrderRank> {
        self.orders.last_key_value().map(|(rank, _)| rank)
    }

    /// Keeps `order`, which an alert just made, in place of the order its
    /// alarm had. An order that is not an alert's (a schedule's) is not kept
    /// here and is ignored.
    pub fn offer(&mut self, order: ReactionOrder) {
        if let Some(rank) = OrderRank::of_alert(&order.owner()) {
            self.orders.insert(rank, order);
        }
    }

    /// Drops the order of every alarm that `statuses` says is
    /// [`Cleared`](AlarmStatus::Cleared). The others stay, an
    /// [`Unread`](AlarmStatus::Unread) one included.
    pub fn settle(&mut self, statuses: &[(Alarm, AlarmStatus)]) {
        for (alarm, status) in statuses {
            if *status == AlarmStatus::Cleared {
                self.orders.remove(&OrderRank::of_alarm(alarm));
            }
        }
    }

    /// Takes the order of the highest rank out.
    pub fn take_next(&mut self) -> Option<ReactionOrder> {
        self.orders.pop_last().map(|(_, order)| order)
    }

    /// Puts back an order that was cut short, unless its alarm has an order
    /// that is newer: that one was made from a later reading and stays. An
    /// order that is not an alert's is ignored.
    pub fn return_preempted(&mut self, order: ReactionOrder) {
        if let Some(rank) = OrderRank::of_alert(&order.owner()) {
            self.orders.entry(rank).or_insert(order);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{DiskSlot, GaugeId, Level};
    use super::super::schedule::{Cadence, Schedule, ScheduleName, ScheduledReaction};
    use super::super::terms::{Conditioned, When};
    use super::*;
    use crate::domain::job::CommandLine;
    use crate::domain::testkit::{at, secs};

    fn alarm(gauge: GaugeId, level: Level) -> Alarm {
        Alarm { gauge, level }
    }

    fn disk() -> GaugeId {
        GaugeId::Disk(DiskSlot::Main)
    }

    /// An order of `alarm` that began at `since`.
    fn order(alarm: &Alarm, since: i64) -> ReactionOrder {
        ReactionOrder::Other {
            alarm: alarm.clone(),
            since: at(since),
            commands: vec![Conditioned::always(CommandLine::new("notify", vec![]))],
        }
    }

    fn scheduled() -> ReactionOrder {
        Schedule::new(
            ScheduleName::new("free").unwrap(),
            Cadence::Every(secs(60)),
            When::Always,
            secs(60),
            vec![ScheduledReaction::CleanAll],
        )
        .unwrap()
        .order(at(1))
        .into()
    }

    /// What `pending` gives, in the order it gives it: the name of each owner
    /// and the second its order began.
    fn drained(pending: &mut PendingAlerts) -> Vec<(String, i64)> {
        let mut taken = Vec::new();
        while let Some(order) = pending.take_next() {
            taken.push((order.owner().name(), order.since().as_micros() / 1_000_000));
        }
        taken
    }

    fn sorted(mut taken: Vec<(String, i64)>) -> Vec<(String, i64)> {
        taken.sort();
        taken
    }

    #[test]
    fn a_newer_order_of_an_alarm_takes_the_place_of_its_older_one() {
        let swap = alarm(GaugeId::Swap, Level::Warning);
        let mut pending = PendingAlerts::new();
        pending.offer(order(&swap, 1));
        pending.offer(order(&swap, 9));
        assert_eq!(pending.len(), 1);
        assert_eq!(drained(&mut pending), [("swap".to_owned(), 9)]);
        assert!(pending.is_empty());
    }

    #[test]
    fn the_two_levels_of_a_gauge_are_two_alarms_with_an_order_each() {
        let warning = alarm(disk(), Level::Warning);
        let critical = alarm(disk(), Level::Critical);
        let mut pending = PendingAlerts::new();
        pending.offer(order(&warning, 1));
        pending.offer(order(&critical, 2));
        assert_eq!(pending.len(), 2);
    }

    #[test]
    fn the_order_of_the_highest_rank_is_taken_first_and_a_critical_one_before_every_warning() {
        let mut pending = PendingAlerts::new();
        pending.offer(order(&alarm(GaugeId::Swap, Level::Warning), 1));
        pending.offer(order(&alarm(disk(), Level::Critical), 5));
        pending.offer(order(&alarm(GaugeId::Memory, Level::Warning), 3));
        assert_eq!(
            pending.best(),
            Some(&OrderRank::of_alarm(&alarm(disk(), Level::Critical)))
        );
        let taken = drained(&mut pending);
        assert_eq!(taken.first(), Some(&("disk critical".to_owned(), 5)));
        assert_eq!(taken.len(), 3);
        assert_eq!(pending.best(), None);
    }

    #[test]
    fn only_a_cleared_alarm_loses_its_order_and_one_that_was_not_read_keeps_it() {
        let swap = alarm(GaugeId::Swap, Level::Warning);
        let memory = alarm(GaugeId::Memory, Level::Warning);
        let unread = alarm(disk(), Level::Warning);
        let critical = alarm(disk(), Level::Critical);
        let mut pending = PendingAlerts::new();
        for (alarm, since) in [(&swap, 1), (&memory, 2), (&unread, 3), (&critical, 4)] {
            pending.offer(order(alarm, since));
        }
        pending.settle(&[
            (swap, AlarmStatus::Cleared),
            (memory, AlarmStatus::Alerting),
            (unread, AlarmStatus::Unread),
        ]);
        let taken = drained(&mut pending);
        assert_eq!(
            taken.first().map(|(name, _)| name.as_str()),
            Some("disk critical"),
            "the critical one that was not cleared is the first"
        );
        assert_eq!(
            sorted(taken),
            [
                ("disk".to_owned(), 3),
                ("disk critical".to_owned(), 4),
                ("memory".to_owned(), 2)
            ]
        );
    }

    #[test]
    fn a_status_of_an_alarm_that_waits_for_nothing_changes_nothing() {
        let mut pending = PendingAlerts::new();
        pending.settle(&[(alarm(GaugeId::Swap, Level::Warning), AlarmStatus::Cleared)]);
        assert!(pending.is_empty());
    }

    #[test]
    fn an_order_that_was_cut_short_comes_back_unless_its_alarm_has_a_newer_one() {
        let swap = alarm(GaugeId::Swap, Level::Warning);
        let memory = alarm(GaugeId::Memory, Level::Warning);
        let mut pending = PendingAlerts::new();
        pending.offer(order(&swap, 20));
        pending.return_preempted(order(&swap, 10));
        pending.return_preempted(order(&memory, 11));
        assert_eq!(
            sorted(drained(&mut pending)),
            [("memory".to_owned(), 11), ("swap".to_owned(), 20)],
            "the order that was there is the newer one, and an alarm with none gets its order back"
        );
    }

    #[test]
    fn an_order_of_a_schedule_is_not_kept() {
        let mut pending = PendingAlerts::new();
        pending.offer(scheduled());
        pending.return_preempted(scheduled());
        assert!(pending.is_empty());
    }

    #[test]
    fn a_status_is_alerting_only_for_a_level_that_is_reported() {
        let alerting = GaugeState::Alerting {
            since: at(1),
            notified_at: at(2),
        };
        assert_eq!(AlarmStatus::of(&alerting), AlarmStatus::Alerting);
        assert_eq!(AlarmStatus::of(&GaugeState::Normal), AlarmStatus::Cleared);
        assert_eq!(
            AlarmStatus::of(&GaugeState::Pending { since: at(1) }),
            AlarmStatus::Cleared
        );
    }
}
