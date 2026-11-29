//! Where one resource stands, and the one function that moves it (rules R-H1
//! and R-H2).
//!
//! ```text
//!                  short                       short for `hold`
//!   Normal ───────────────> Pending { since } ─────────────────────> Alerting { since, notified_at }
//!     ▲                         │ not short                              │  GaugeAlert (repeat: false) + order
//!     │                         ▼                                        │
//!     └───────────────── Normal (nothing recorded)                       │ still short, or between the limits:
//!     ▲                                                                  │   every `repeat_after` since notified_at
//!     │         past the leaving limit                                   │   notified_at = now, GaugeAlert (repeat: true) + order
//!     └──────────────────────────────────────────────────────────────────┘
//!                          GaugeRecovered
//! ```
//!
//! | state | short | between the limits | recovered (past the leaving limit) |
//! |---|---|---|---|
//! | `Normal` | `Pending{since: now}` | unchanged | unchanged |
//! | `Pending{since}` | alert once `now - since >= hold`, else unchanged | `Normal` | `Normal` |
//! | `Alerting{..}` | repeat once `now - notified_at >= repeat_after`, else unchanged | the same as short | `Normal` and `GaugeRecovered` |
//!
//! In the first row, a `hold` of zero alerts at once: `Normal` takes the
//! reading as `Pending{since: now}` and judges that, so `now - since` is zero,
//! which is not less than a hold of zero.
//!
//! # Invariants
//!
//! - [`GaugeState::assess`] is the only function that changes a state, and it
//!   returns the event to record and the order to run together with it. An
//!   order is returned exactly when an alert is, and only when the rule has
//!   something to do. Nothing else builds an order.
//! - A shortage that ends before its holding time records nothing: `Pending`
//!   goes back to `Normal` without an event.
//! - Between the two limits nothing changes. `Pending` counts as not short
//!   there (it goes back to `Normal`), and `Alerting` stays alerting, so a
//!   reading that hovers near the line cannot alert and recover in turn.
//! - A reading of another kind than the rule's says nothing about the
//!   resource, so it changes nothing. The use case pairs readings and rules
//!   by kind and never passes such a pair.
//! - The time of an alert is `now`, and `since` is kept as the state it was
//!   before: the time the shortage began, not the time it was reported.

use super::order::ReactionOrder;
use super::reading::Reading;
use super::rule::GaugeRule;
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// Where a resource stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GaugeState {
    /// Not short.
    Normal,
    /// Short since `since`, and not yet for the holding time.
    Pending {
        /// When the shortage began.
        since: Timestamp,
    },
    /// Short for the holding time, and reported.
    Alerting {
        /// When the shortage began.
        since: Timestamp,
        /// When it was last reported.
        notified_at: Timestamp,
    },
}

/// What assessing one reading decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessed {
    /// The state after the reading.
    pub next: GaugeState,
    /// The alert or the recovery to record, if the reading made one.
    pub event: Option<WatchEvent>,
    /// What an alert asks to be done; `None` when the rule says nothing, and
    /// always `None` without an alert.
    pub order: Option<ReactionOrder>,
}

impl Assessed {
    fn quiet(next: GaugeState) -> Self {
        Self {
            next,
            event: None,
            order: None,
        }
    }
}

impl GaugeState {
    /// The state after `reading` was taken at `now`, under `rule`, with what
    /// to record and what to do about it.
    #[must_use]
    pub fn assess(self, reading: &Reading, now: Timestamp, rule: &GaugeRule) -> Assessed {
        if reading.kind() != rule.kind() {
            return Assessed::quiet(self);
        }
        let limits = rule.terms().limits();
        let amount = reading.amount();
        let short = limits.is_short(amount);
        match self {
            Self::Normal if short => Self::pending(now, reading, now, rule),
            Self::Normal => Assessed::quiet(Self::Normal),
            Self::Pending { since } if short => Self::pending(since, reading, now, rule),
            Self::Pending { .. } => Assessed::quiet(Self::Normal),
            Self::Alerting { since, notified_at } => {
                if limits.has_recovered(amount) {
                    return Assessed {
                        next: Self::Normal,
                        event: Some(WatchEvent::GaugeRecovered {
                            at: now,
                            kind: rule.kind(),
                            reading: reading.clone(),
                        }),
                        order: None,
                    };
                }
                if now.since(notified_at) >= rule.terms().repeat_after() {
                    Self::alert(since, true, reading, now, rule)
                } else {
                    Assessed::quiet(self)
                }
            }
        }
    }

    /// A short reading of a shortage that began at `since`: reported once it
    /// has lasted the holding time.
    fn pending(since: Timestamp, reading: &Reading, now: Timestamp, rule: &GaugeRule) -> Assessed {
        if now.since(since) >= rule.terms().hold() {
            Self::alert(since, false, reading, now, rule)
        } else {
            Assessed::quiet(Self::Pending { since })
        }
    }

    fn alert(
        since: Timestamp,
        repeat: bool,
        reading: &Reading,
        now: Timestamp,
        rule: &GaugeRule,
    ) -> Assessed {
        Assessed {
            next: Self::Alerting {
                since,
                notified_at: now,
            },
            event: Some(WatchEvent::GaugeAlert {
                at: now,
                kind: rule.kind(),
                reading: reading.clone(),
                repeat,
            }),
            order: rule.order_for(reading, since),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::bytes::Bytes;
    use crate::domain::health::kind::GaugeKind;
    use crate::domain::health::order::DiskReaction;
    use crate::domain::health::reading::VolumeName;
    use crate::domain::health::terms::Conditioned;
    use crate::domain::job::CommandLine;
    use crate::domain::testkit::{at, secs};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(n: u64) -> Bytes {
        Bytes::new(n * GIB)
    }

    fn free(n: u64) -> Reading {
        Reading::DiskFree {
            volume: VolumeName::new("/").unwrap(),
            free: gib(n),
        }
    }

    fn command() -> CommandLine {
        CommandLine::new("notify", vec!["disk".into()])
    }

    /// Disk short below 10 GiB, recovered above 12, held 60 s, repeated every
    /// 900 s, with one command.
    fn disk() -> GaugeRule {
        GaugeRule::disk(
            gib(10),
            gib(12),
            secs(60),
            secs(900),
            vec![Conditioned::always(DiskReaction::Command(command()))],
        )
        .unwrap()
    }

    fn alert(now: i64, reading: Reading, repeat: bool) -> WatchEvent {
        WatchEvent::GaugeAlert {
            at: at(now),
            kind: GaugeKind::DiskFree,
            reading,
            repeat,
        }
    }

    fn order() -> ReactionOrder {
        ReactionOrder::Disk {
            volume: VolumeName::new("/").unwrap(),
            since: at(100),
            reactions: vec![Conditioned::always(DiskReaction::Command(command()))],
        }
    }

    #[test]
    fn a_healthy_reading_leaves_a_normal_resource_alone() {
        let done = GaugeState::Normal.assess(&free(50), at(0), &disk());
        assert_eq!(done, Assessed::quiet(GaugeState::Normal));
    }

    #[test]
    fn the_first_short_reading_starts_the_hold_and_records_nothing() {
        let done = GaugeState::Normal.assess(&free(9), at(100), &disk());
        assert_eq!(
            done,
            Assessed::quiet(GaugeState::Pending { since: at(100) })
        );
    }

    #[test]
    fn a_reading_between_the_limits_does_not_start_a_shortage() {
        for n in [10, 11, 12] {
            let done = GaugeState::Normal.assess(&free(n), at(0), &disk());
            assert_eq!(done, Assessed::quiet(GaugeState::Normal), "{n} GiB");
        }
    }

    #[test]
    fn a_shortage_still_inside_its_hold_stays_pending_with_its_first_time() {
        let pending = GaugeState::Pending { since: at(100) };
        let done = pending.assess(&free(9), at(159), &disk());
        assert_eq!(done, Assessed::quiet(pending));
    }

    #[test]
    fn a_shortage_that_has_lasted_the_hold_alerts_once_with_its_order() {
        let pending = GaugeState::Pending { since: at(100) };
        let done = pending.assess(&free(9), at(160), &disk());
        assert_eq!(
            done,
            Assessed {
                next: GaugeState::Alerting {
                    since: at(100),
                    notified_at: at(160)
                },
                event: Some(alert(160, free(9), false)),
                order: Some(order()),
            }
        );
    }

    #[test]
    fn a_shortage_that_ends_before_the_hold_records_nothing() {
        let pending = GaugeState::Pending { since: at(100) };
        let healthy = pending.assess(&free(11), at(130), &disk());
        assert_eq!(healthy, Assessed::quiet(GaugeState::Normal));
        let recovered = pending.assess(&free(13), at(130), &disk());
        assert_eq!(recovered, Assessed::quiet(GaugeState::Normal));
        // And it starts over: the next short reading is a new shortage.
        let again = healthy.next.assess(&free(9), at(140), &disk());
        assert_eq!(again.next, GaugeState::Pending { since: at(140) });
    }

    #[test]
    fn a_hold_of_zero_alerts_at_the_first_short_reading() {
        let rule = GaugeRule::disk(gib(10), gib(12), secs(0), secs(900), vec![]).unwrap();
        let done = GaugeState::Normal.assess(&free(9), at(100), &rule);
        assert_eq!(
            done.next,
            GaugeState::Alerting {
                since: at(100),
                notified_at: at(100)
            }
        );
        assert_eq!(done.event, Some(alert(100, free(9), false)));
    }

    #[test]
    fn a_hold_of_zero_still_ignores_a_reading_that_is_not_short() {
        let rule = GaugeRule::disk(gib(10), gib(12), secs(0), secs(900), vec![]).unwrap();
        let done = GaugeState::Normal.assess(&free(10), at(100), &rule);
        assert_eq!(done, Assessed::quiet(GaugeState::Normal));
    }

    #[test]
    fn a_rule_with_nothing_to_do_alerts_without_an_order() {
        let rule = GaugeRule::disk(gib(10), gib(12), secs(60), secs(900), vec![]).unwrap();
        let pending = GaugeState::Pending { since: at(0) };
        let done = pending.assess(&free(9), at(60), &rule);
        assert!(done.event.is_some());
        assert_eq!(done.order, None);
    }

    fn alerting() -> GaugeState {
        GaugeState::Alerting {
            since: at(100),
            notified_at: at(160),
        }
    }

    #[test]
    fn a_shortage_that_goes_on_is_not_reported_again_before_the_interval() {
        let done = alerting().assess(&free(9), at(160 + 899), &disk());
        assert_eq!(done, Assessed::quiet(alerting()));
    }

    #[test]
    fn a_shortage_that_goes_on_is_reported_again_after_the_interval_with_an_order() {
        let done = alerting().assess(&free(9), at(160 + 900), &disk());
        assert_eq!(
            done,
            Assessed {
                next: GaugeState::Alerting {
                    since: at(100),
                    notified_at: at(1060)
                },
                event: Some(alert(1060, free(9), true)),
                order: Some(order()),
            }
        );
    }

    #[test]
    fn between_the_limits_an_alerting_resource_stays_alerting_and_is_still_repeated() {
        let quiet = alerting().assess(&free(11), at(200), &disk());
        assert_eq!(quiet, Assessed::quiet(alerting()));
        let at_the_leaving_limit = alerting().assess(&free(12), at(200), &disk());
        assert_eq!(at_the_leaving_limit, Assessed::quiet(alerting()));
        let repeated = alerting().assess(&free(11), at(160 + 900), &disk());
        assert_eq!(repeated.event, Some(alert(1060, free(11), true)));
        assert_eq!(repeated.order, Some(order()));
    }

    #[test]
    fn past_the_leaving_limit_an_alerting_resource_recovers_once_without_an_order() {
        let done = alerting().assess(&free(13), at(200), &disk());
        assert_eq!(
            done,
            Assessed {
                next: GaugeState::Normal,
                event: Some(WatchEvent::GaugeRecovered {
                    at: at(200),
                    kind: GaugeKind::DiskFree,
                    reading: free(13),
                }),
                order: None,
            }
        );
        let after = done.next.assess(&free(13), at(260), &disk());
        assert_eq!(after, Assessed::quiet(GaugeState::Normal));
    }

    #[test]
    fn a_recovery_comes_before_a_repeat_that_is_due_at_the_same_reading() {
        let done = alerting().assess(&free(13), at(160 + 900), &disk());
        assert!(matches!(
            done.event,
            Some(WatchEvent::GaugeRecovered { .. })
        ));
        assert_eq!(done.next, GaugeState::Normal);
    }

    #[test]
    fn a_clock_that_stepped_back_does_not_report_again_or_end_a_hold() {
        let done = alerting().assess(&free(9), at(100), &disk());
        assert_eq!(done, Assessed::quiet(alerting()));
        let pending = GaugeState::Pending { since: at(100) };
        let done = pending.assess(&free(9), at(50), &disk());
        assert_eq!(done, Assessed::quiet(pending));
    }

    fn memory() -> GaugeRule {
        GaugeRule::memory(
            gib(2),
            gib(3),
            secs(60),
            secs(900),
            vec![Conditioned::always(command())],
        )
        .unwrap()
    }

    #[test]
    fn memory_goes_through_the_same_steps_below_its_limits() {
        let low = Reading::MemoryAvailable(gib(1));
        let pending = GaugeState::Normal.assess(&low, at(0), &memory());
        assert_eq!(pending.next, GaugeState::Pending { since: at(0) });
        let alerted = pending.next.assess(&low, at(60), &memory());
        assert!(matches!(alerted.next, GaugeState::Alerting { .. }));
        assert_eq!(
            alerted.order,
            Some(ReactionOrder::Other {
                kind: GaugeKind::MemoryAvailable,
                since: at(0),
                commands: vec![Conditioned::always(command())]
            })
        );
        let enough = Reading::MemoryAvailable(gib(4));
        let recovered = alerted.next.assess(&enough, at(70), &memory());
        assert_eq!(recovered.next, GaugeState::Normal);
        assert!(matches!(
            recovered.event,
            Some(WatchEvent::GaugeRecovered { .. })
        ));
    }

    fn swap() -> GaugeRule {
        GaugeRule::swap(
            gib(8),
            gib(6),
            secs(60),
            secs(900),
            vec![Conditioned::always(command())],
        )
        .unwrap()
    }

    #[test]
    fn swap_is_short_above_its_entering_limit_and_recovers_below_its_leaving_limit() {
        let used = |n| Reading::SwapUsed(gib(n));
        assert_eq!(
            GaugeState::Normal.assess(&used(8), at(0), &swap()),
            Assessed::quiet(GaugeState::Normal),
            "exactly at the limit is not past it"
        );
        let pending = GaugeState::Normal.assess(&used(9), at(0), &swap());
        assert_eq!(pending.next, GaugeState::Pending { since: at(0) });
        let alerted = pending.next.assess(&used(9), at(60), &swap());
        assert!(matches!(alerted.next, GaugeState::Alerting { .. }));
        assert_eq!(
            alerted.order,
            Some(ReactionOrder::Other {
                kind: GaugeKind::SwapUsed,
                since: at(0),
                commands: vec![Conditioned::always(command())]
            })
        );
        let between = alerted.next.assess(&used(7), at(70), &swap());
        assert_eq!(between, Assessed::quiet(alerted.next));
        let recovered = alerted.next.assess(&used(5), at(80), &swap());
        assert_eq!(recovered.next, GaugeState::Normal);
        assert!(matches!(
            recovered.event,
            Some(WatchEvent::GaugeRecovered { .. })
        ));
        let pending_back = GaugeState::Pending { since: at(0) }.assess(&used(7), at(10), &swap());
        assert_eq!(pending_back, Assessed::quiet(GaugeState::Normal));
    }

    #[test]
    fn a_reading_of_another_kind_than_the_rule_changes_nothing() {
        let swap_reading = Reading::SwapUsed(gib(100));
        for state in [GaugeState::Normal, alerting()] {
            let done = state.assess(&swap_reading, at(5000), &disk());
            assert_eq!(done, Assessed::quiet(state));
        }
    }
}
