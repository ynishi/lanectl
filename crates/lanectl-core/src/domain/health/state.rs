//! Where one resource stands, and the one function that moves it (rules R-H1
//! and R-H2).
//!
//! ```text
//!                  short                       short for `hold`
//!   Normal ───────────────> Pending { since } ─────────────────────> Alerting { since, notified_at }
//!     ▲                         │ not short                              │  GaugeAlert (repeat: false) + order
//!     │                         ▼                                        │
//!     └───────────────── Normal (nothing recorded)                       │ still short, or between the limits:
//!     ▲                                                                  │   the order, at every reading
//!     │                                                                  │   every `repeat_after` since notified_at:
//!     │         past the leaving limit                                   │   notified_at = now, GaugeAlert (repeat: true)
//!     └──────────────────────────────────────────────────────────────────┘
//!                          GaugeRecovered
//! ```
//!
//! | state | short | between the limits | recovered (past the leaving limit) |
//! |---|---|---|---|
//! | `Normal` | `Pending{since: now}` | unchanged | unchanged |
//! | `Pending{since}` | alert once `now - since >= hold`, else unchanged | `Normal` | `Normal` |
//! | `Alerting{..}` | the order; and the alert again once `now - notified_at >= repeat_after` | the same as short | `Normal` and `GaugeRecovered` |
//!
//! In the first row, a `hold` of zero alerts at once: `Normal` takes the
//! reading as `Pending{since: now}` and judges that, so `now - since` is zero,
//! which is not less than a hold of zero.
//!
//! One state is the state of one level of a rule ([`StepRef`]); a rule with
//! two levels has two of them, which [`LadderState`](super::LadderState) moves
//! together. A level that a more serious one covers is moved by
//! [`GaugeState::covered`] instead, which says and orders nothing:
//!
//! | state | short | not short |
//! |---|---|---|
//! | `Normal` | `Pending{since: now}` | unchanged |
//! | `Pending{..}`, `Alerting{..}` | unchanged | unchanged |
//!
//! # Invariants
//!
//! - [`GaugeState::assess`] and [`GaugeState::covered`] are the only functions
//!   that change a state. `assess` returns the event to record and the order
//!   to run. A level that is short is the trigger of its reactions: an order
//!   is returned at every reading that leaves the level `Alerting` (the first
//!   alert, and every reading after it until the level recovers), and only
//!   when the level has something to do. Whether a reaction of it runs then is
//!   its cooldown's question ([`Conditioned::cooldown`](super::Conditioned::cooldown)),
//!   not the state's. Nothing else builds an order.
//! - `repeat_after` says only how often an alert that goes on is recorded
//!   again ([`WatchEvent::GaugeAlert`] with `repeat: true`, which a push rule
//!   may pass on); it never holds an order back. `notified_at` is the time of
//!   the last of those records and nothing else.
//! - A shortage that ends before its holding time records nothing: `Pending`
//!   goes back to `Normal` without an event.
//! - Between the two limits nothing changes. `Pending` counts as not short
//!   there (it goes back to `Normal`), and `Alerting` stays alerting, so a
//!   reading that hovers near the line cannot alert and recover in turn.
//! - What a reading says of a level is [`StepRef::judge`]'s answer and nothing
//!   else is compared here. A reading that is not of the level's gauge (another
//!   kind, or another group) gets no answer, says nothing about the resource,
//!   and changes nothing. The use case pairs readings and rules and never
//!   passes such a pair.
//! - An event carries what a person reads of the reading ([`Reading::note`]),
//!   not the reading.
//! - The time of an alert is `now`, and `since` is kept as the state it was
//!   before: the time the shortage began, not the time it was reported.

use super::order::ReactionOrder;
use super::reading::Reading;
use super::rule::{Standing, StepRef};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// Where a resource stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum GaugeState {
    /// Not short.
    Normal,
    /// Short since `since`, and not yet for the holding time.
    Pending {
        /// When the shortage began.
        since: Timestamp,
    },
    /// Short for the holding time, and reported: its reactions are due.
    Alerting {
        /// When the shortage began.
        since: Timestamp,
        /// When the alert was last recorded.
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
    /// What a level that is alerting after the reading asks to be done;
    /// `None` when the rule says nothing, and always `None` when the level is
    /// not alerting.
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
    /// The state after `reading` was taken at `now`, under one level of a
    /// rule, with what to record and what to do about it.
    #[must_use]
    pub fn assess(self, reading: &Reading, now: Timestamp, rule: &StepRef<'_>) -> Assessed {
        let Some(standing) = rule.judge(reading) else {
            return Assessed::quiet(self);
        };
        let short = standing == Standing::Short;
        match self {
            Self::Normal if short => Self::pending(now, reading, now, rule),
            Self::Normal => Assessed::quiet(Self::Normal),
            Self::Pending { since } if short => Self::pending(since, reading, now, rule),
            Self::Pending { .. } => Assessed::quiet(Self::Normal),
            Self::Alerting { since, notified_at } => {
                if standing == Standing::Recovered {
                    return Assessed {
                        next: Self::Normal,
                        event: Some(WatchEvent::GaugeRecovered {
                            at: now,
                            alarm: rule.alarm().clone(),
                            reading: reading.note(),
                        }),
                        order: None,
                    };
                }
                if now.since(notified_at) >= rule.repeat_after() {
                    Self::alert(since, true, reading, now, rule)
                } else {
                    Assessed {
                        next: self,
                        event: None,
                        order: rule.order_for(reading, since),
                    }
                }
            }
        }
    }

    /// The state of a level that a more serious level covers (rule R-L5): it
    /// says nothing and orders nothing, and what it already knows is kept.
    /// `Normal` takes a short `reading` as a shortage that began at `now`, so
    /// its holding time counts from the round it was covered in; `Pending`
    /// and `Alerting` stay as they are, with their own times, and a level
    /// asked about a reading of another resource stays as it is.
    #[must_use]
    pub fn covered(self, reading: &Reading, now: Timestamp, rule: &StepRef<'_>) -> Self {
        match self {
            Self::Normal if rule.judge(reading) == Some(Standing::Short) => {
                Self::Pending { since: now }
            }
            Self::Normal | Self::Pending { .. } | Self::Alerting { .. } => self,
        }
    }

    /// A short reading of a shortage that began at `since`: reported once it
    /// has lasted the holding time.
    fn pending(
        since: Timestamp,
        reading: &Reading,
        now: Timestamp,
        rule: &StepRef<'_>,
    ) -> Assessed {
        if now.since(since) >= rule.hold() {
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
        rule: &StepRef<'_>,
    ) -> Assessed {
        Assessed {
            next: Self::Alerting {
                since,
                notified_at: now,
            },
            event: Some(WatchEvent::GaugeAlert {
                at: now,
                alarm: rule.alarm().clone(),
                reading: reading.note(),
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
    use crate::domain::health::gauge_id::{Alarm, DiskSlot, GaugeId, Level};
    use crate::domain::health::order::DiskReaction;
    use crate::domain::health::pressure::PressureLevel;
    use crate::domain::health::reading::{ReadingNote, VolumeName};
    use crate::domain::health::rule::{StageSpec, StepSpec, Watched};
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

    /// The first level of `watched`, for the whole test: the rule is leaked so
    /// that the borrowed level can be passed around as a plain value.
    fn level(watched: Watched) -> StepRef<'static> {
        let watched: &'static Watched = Box::leak(Box::new(watched));
        watched.step(Level::Warning).unwrap()
    }

    fn spec<R>(enter: u64, leave: u64, hold: u64, reactions: Vec<Conditioned<R>>) -> StepSpec<R> {
        StepSpec {
            enter: gib(enter),
            leave: gib(leave),
            hold: secs(hold),
            reactions,
        }
    }

    /// A disk rule that is short below 10 GiB, recovered above 12, held for
    /// `hold` seconds, repeated every 900 s, with `reactions`.
    fn disk_with(hold: u64, reactions: Vec<Conditioned<DiskReaction>>) -> StepRef<'static> {
        level(
            Watched::disk(
                DiskSlot::Main,
                "/",
                spec(10, 12, hold, reactions),
                None,
                secs(900),
            )
            .unwrap(),
        )
    }

    /// Disk short below 10 GiB, recovered above 12, held 60 s, repeated every
    /// 900 s, with one command.
    fn disk() -> StepRef<'static> {
        disk_with(
            60,
            vec![Conditioned::always(DiskReaction::Command(command()))],
        )
    }

    fn disk_alarm() -> Alarm {
        Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level: Level::Warning,
        }
    }

    fn alert(now: i64, reading: Reading, repeat: bool) -> WatchEvent {
        WatchEvent::GaugeAlert {
            at: at(now),
            alarm: disk_alarm(),
            reading: reading.note(),
            repeat,
        }
    }

    fn order() -> ReactionOrder {
        ReactionOrder::Disk {
            alarm: disk_alarm(),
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
        let rule = disk_with(0, vec![]);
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
        let rule = disk_with(0, vec![]);
        let done = GaugeState::Normal.assess(&free(10), at(100), &rule);
        assert_eq!(done, Assessed::quiet(GaugeState::Normal));
    }

    #[test]
    fn a_rule_with_nothing_to_do_alerts_without_an_order() {
        let rule = disk_with(60, vec![]);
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

    /// What a reading that leaves `alerting()` as it is gives: no event, and
    /// the order again.
    fn ordered_again() -> Assessed {
        Assessed {
            next: alerting(),
            event: None,
            order: Some(order()),
        }
    }

    #[test]
    fn a_shortage_that_goes_on_orders_at_every_reading_without_a_new_alert() {
        for now in [161, 200, 160 + 899] {
            let done = alerting().assess(&free(9), at(now), &disk());
            assert_eq!(done, ordered_again(), "at {now}");
        }
    }

    #[test]
    fn a_level_with_nothing_to_do_orders_nothing_while_it_goes_on() {
        let rule = disk_with(60, vec![]);
        let done = alerting().assess(&free(9), at(200), &rule);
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
    fn between_the_limits_an_alerting_resource_stays_alerting_and_is_still_ordered_and_repeated() {
        let between = alerting().assess(&free(11), at(200), &disk());
        assert_eq!(between, ordered_again());
        let at_the_leaving_limit = alerting().assess(&free(12), at(200), &disk());
        assert_eq!(at_the_leaving_limit, ordered_again());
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
                    alarm: disk_alarm(),
                    reading: free(13).note(),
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
        assert_eq!(done, ordered_again(), "still short, so still ordered");
        let pending = GaugeState::Pending { since: at(100) };
        let done = pending.assess(&free(9), at(50), &disk());
        assert_eq!(done, Assessed::quiet(pending));
    }

    fn memory() -> StepRef<'static> {
        level(
            Watched::memory(
                spec(2, 3, 60, vec![Conditioned::always(command())]),
                None,
                secs(900),
            )
            .unwrap(),
        )
    }

    #[test]
    fn memory_goes_through_the_same_steps_below_its_limits() {
        let low = Reading::MemoryAvailable {
            available: gib(1),
            total: gib(16),
        };
        let pending = GaugeState::Normal.assess(&low, at(0), &memory());
        assert_eq!(pending.next, GaugeState::Pending { since: at(0) });
        let alerted = pending.next.assess(&low, at(60), &memory());
        assert!(matches!(alerted.next, GaugeState::Alerting { .. }));
        assert_eq!(
            alerted.order,
            Some(ReactionOrder::Other {
                alarm: Alarm {
                    gauge: GaugeId::Memory,
                    level: Level::Warning
                },
                since: at(0),
                commands: vec![Conditioned::always(command())]
            })
        );
        let enough = Reading::MemoryAvailable {
            available: gib(4),
            total: gib(16),
        };
        let recovered = alerted.next.assess(&enough, at(70), &memory());
        assert_eq!(recovered.next, GaugeState::Normal);
        assert!(matches!(
            recovered.event,
            Some(WatchEvent::GaugeRecovered { .. })
        ));
    }

    fn swap() -> StepRef<'static> {
        level(
            Watched::swap(
                spec(8, 6, 60, vec![Conditioned::always(command())]),
                None,
                secs(900),
            )
            .unwrap(),
        )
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
                alarm: Alarm {
                    gauge: GaugeId::Swap,
                    level: Level::Warning
                },
                since: at(0),
                commands: vec![Conditioned::always(command())]
            })
        );
        let between = alerted.next.assess(&used(7), at(70), &swap());
        assert_eq!(between.next, alerted.next);
        assert_eq!(between.event, None);
        assert_eq!(
            between.order, alerted.order,
            "still ordered between the limits"
        );
        let recovered = alerted.next.assess(&used(5), at(80), &swap());
        assert_eq!(recovered.next, GaugeState::Normal);
        assert!(matches!(
            recovered.event,
            Some(WatchEvent::GaugeRecovered { .. })
        ));
        let pending_back = GaugeState::Pending { since: at(0) }.assess(&used(7), at(10), &swap());
        assert_eq!(pending_back, Assessed::quiet(GaugeState::Normal));
    }

    fn pressure(hold: u64) -> StepRef<'static> {
        level(Watched::pressure(
            StageSpec {
                hold: secs(hold),
                reactions: vec![Conditioned::always(command())],
            },
            None,
            secs(900),
        ))
    }

    fn stage(level: PressureLevel) -> Reading {
        Reading::MemoryPressure(level)
    }

    /// An elevated stage that lasts the hold alerts, and a drop to normal ends
    /// it at once: there is no band between, as there is between two limits.
    #[test]
    fn pressure_alerts_from_elevated_after_its_hold_and_recovers_the_moment_it_is_normal() {
        let rule = pressure(60);
        let pending = GaugeState::Normal.assess(&stage(PressureLevel::Elevated), at(0), &rule);
        assert_eq!(pending.next, GaugeState::Pending { since: at(0) });
        let alerted = pending
            .next
            .assess(&stage(PressureLevel::Elevated), at(60), &rule);
        assert_eq!(
            alerted.next,
            GaugeState::Alerting {
                since: at(0),
                notified_at: at(60)
            }
        );
        assert_eq!(
            alerted.order,
            Some(ReactionOrder::Other {
                alarm: Alarm {
                    gauge: GaugeId::Pressure,
                    level: Level::Warning
                },
                since: at(0),
                commands: vec![Conditioned::always(command())]
            })
        );
        assert!(matches!(
            alerted.event,
            Some(WatchEvent::GaugeAlert {
                repeat: false,
                reading: ReadingNote::MemoryPressure(PressureLevel::Elevated),
                ..
            })
        ));
        let recovered = alerted
            .next
            .assess(&stage(PressureLevel::Normal), at(70), &rule);
        assert_eq!(recovered.next, GaugeState::Normal);
        assert!(matches!(
            recovered.event,
            Some(WatchEvent::GaugeRecovered {
                reading: ReadingNote::MemoryPressure(PressureLevel::Normal),
                ..
            })
        ));
        assert_eq!(recovered.order, None);
    }

    #[test]
    fn a_pressure_that_drops_before_its_hold_records_nothing_and_a_critical_stage_is_short_too() {
        let rule = pressure(60);
        let pending = GaugeState::Pending { since: at(0) };
        assert_eq!(
            pending.assess(&stage(PressureLevel::Normal), at(10), &rule),
            Assessed::quiet(GaugeState::Normal)
        );
        assert!(matches!(
            GaugeState::Normal
                .assess(&stage(PressureLevel::Critical), at(0), &pressure(0))
                .next,
            GaugeState::Alerting { .. }
        ));
    }

    #[test]
    fn a_reading_of_another_kind_than_the_rule_changes_nothing() {
        let swap_reading = Reading::SwapUsed(gib(100));
        for state in [GaugeState::Normal, alerting()] {
            let done = state.assess(&swap_reading, at(5000), &disk());
            assert_eq!(done, Assessed::quiet(state));
        }
    }

    #[test]
    fn a_covered_level_takes_a_short_reading_as_a_shortage_that_began_now() {
        let done = GaugeState::Normal.covered(&free(9), at(100), &disk());
        assert_eq!(done, GaugeState::Pending { since: at(100) });
    }

    #[test]
    fn a_covered_level_does_not_start_a_shortage_for_a_reading_that_is_not_short() {
        for n in [10, 11, 12, 13, 50] {
            let done = GaugeState::Normal.covered(&free(n), at(100), &disk());
            assert_eq!(done, GaugeState::Normal, "{n} GiB");
        }
    }

    #[test]
    fn a_covered_level_keeps_a_pending_or_alerting_state_with_its_own_times() {
        let pending = GaugeState::Pending { since: at(50) };
        for state in [pending, alerting()] {
            for n in [9, 11, 13] {
                let done = state.covered(&free(n), at(5000), &disk());
                assert_eq!(done, state, "{state:?} at {n} GiB");
            }
        }
    }

    #[test]
    fn a_covered_level_says_and_orders_nothing_even_when_its_hold_is_zero() {
        // `covered` returns a state and nothing else: no event, no order.
        let rule = disk_with(0, vec![Conditioned::always(DiskReaction::Clean)]);
        let done = GaugeState::Normal.covered(&free(9), at(100), &rule);
        assert_eq!(done, GaugeState::Pending { since: at(100) });
        assert_eq!(
            GaugeState::Normal.assess(&free(9), at(100), &rule).next,
            GaugeState::Alerting {
                since: at(100),
                notified_at: at(100)
            },
            "the same reading, judged and not covered, alerts"
        );
    }

    #[test]
    fn a_covered_level_leaves_a_reading_of_another_kind_alone() {
        let swap_reading = Reading::SwapUsed(gib(100));
        assert_eq!(
            GaugeState::Normal.covered(&swap_reading, at(5), &disk()),
            GaugeState::Normal
        );
    }
}
