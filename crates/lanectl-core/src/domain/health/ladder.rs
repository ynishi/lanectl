//! Where the levels of one watched thing stand, and the one function that
//! moves them together (rules R-L4 to R-L6, R-L8, R-L10, R-L11 and R-L13).
//!
//! ```text
//!   LadderState { warning: GaugeState, critical: GaugeState }
//!        │ assess(reading, now, &Watched)
//!        │   1. Critical is judged first, as a level of its own:  GaugeState::assess
//!        │   2. Critical is Alerting now?  ── yes ──> Warning is covered:   GaugeState::covered
//!        │                                            (no alert, no repeat, no order)
//!        │                            └── no ───> Warning is judged:        GaugeState::assess
//!        ▼
//!   LadderAssessed { next, events: [Critical's?, Warning's?], order: Critical's or Warning's or none }
//!
//!   view()         ──> GaugeView   Ok | Short { level, since, reported }   the one line `status` shows
//!   short_since(l) ──> Option<Timestamp>                                   one level's shortage
//!   fitted(&Watched) / resumed()                                           the record, taken over
//! ```
//!
//! | `critical` after judging | `warning` |
//! |---|---|
//! | `Alerting` | covered: `Normal` takes a short reading as `Pending{since: now}`; `Pending` and `Alerting` stay |
//! | `Normal`, `Pending` | judged as it always was; a hold that has passed alerts in this round |
//!
//! # Invariants
//!
//! - [`LadderState::assess`] is the one place that decides which level moves
//!   and which is covered. It never lets two levels of one gauge alert in one
//!   round (a level that is covered does not, and the critical level alerts
//!   only when it is the one that is not), so one round of one gauge makes at
//!   most one order, and the order is the one of the level that alerted.
//! - A level that is covered keeps what it knew: an alert that was reported
//!   before stays reported, with its own `notified_at`, so when the critical
//!   level ends and the shortage goes on, the warning level repeats or alerts
//!   as it would have, and at once when its holding time has passed.
//! - A level the rule does not have is `Normal` in every state this module
//!   hands out ([`LadderState::fitted`]), and every combination of the states
//!   of two levels may be stored and read back: a warning that is `Normal`
//!   under a critical that is `Alerting` is a state a covered round makes.
//! - What `status` shows of a gauge is one state, chosen here
//!   ([`LadderState::view`]): the most serious level that was reported, else the
//!   most serious that is pending, else ok. Whether a waiting reaction is of a
//!   shortage that goes on is asked of its own level ([`LadderState::short_since`]),
//!   never of that one state.
//! - A new run of the daemon forgets, per level, a shortage that was not
//!   reported ([`LadderState::resumed`]).
//! - Nothing here reads a clock, a store or the file system.

use super::gauge_id::Level;
use super::order::ReactionOrder;
use super::reading::Reading;
use super::rule::Watched;
use super::state::GaugeState;
use super::view::GaugeView;
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// The state of each level of one watched thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct LadderState {
    warning: GaugeState,
    critical: GaugeState,
}

/// What assessing one reading decided for the levels of a watched thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LadderAssessed {
    /// The states after the reading.
    pub next: LadderState,
    /// What to record, in the order it happened: the critical level's, then
    /// the warning level's. At most one alert among them.
    pub events: Vec<WatchEvent>,
    /// What an alert of this round asks to be done; at most one.
    pub order: Option<ReactionOrder>,
}

impl Default for LadderState {
    fn default() -> Self {
        Self::normal()
    }
}

impl LadderState {
    /// Nothing is short.
    pub const fn normal() -> Self {
        Self {
            warning: GaugeState::Normal,
            critical: GaugeState::Normal,
        }
    }

    /// The states of the two levels.
    pub const fn new(warning: GaugeState, critical: GaugeState) -> Self {
        Self { warning, critical }
    }

    /// The state of one level.
    pub const fn step(&self, level: Level) -> &GaugeState {
        match level {
            Level::Warning => &self.warning,
            Level::Critical => &self.critical,
        }
    }

    /// The state of every level, in order of the levels.
    pub fn steps(&self) -> [(Level, GaugeState); 2] {
        [
            (Level::Warning, self.warning),
            (Level::Critical, self.critical),
        ]
    }

    /// The same states with the one of `level` replaced.
    #[must_use]
    pub const fn with(self, level: Level, state: GaugeState) -> Self {
        match level {
            Level::Warning => Self {
                warning: state,
                ..self
            },
            Level::Critical => Self {
                critical: state,
                ..self
            },
        }
    }

    /// The states after `reading` was taken at `now`, under `watched`: the
    /// critical level is judged first, and the warning level is covered while
    /// the critical one is alerting.
    #[must_use]
    pub fn assess(self, reading: &Reading, now: Timestamp, watched: &Watched) -> LadderAssessed {
        let mut events = Vec::new();
        let mut order = None;
        let critical = match watched.step(Level::Critical) {
            Some(step) => {
                let done = self.critical.assess(reading, now, &step);
                events.extend(done.event);
                order = done.order;
                done.next
            }
            None => GaugeState::Normal,
        };
        let warning = match watched.step(Level::Warning) {
            Some(step) if matches!(critical, GaugeState::Alerting { .. }) => {
                self.warning.covered(reading, now, &step)
            }
            Some(step) => {
                let done = self.warning.assess(reading, now, &step);
                events.extend(done.event);
                order = order.or(done.order);
                done.next
            }
            None => GaugeState::Normal,
        };
        LadderAssessed {
            next: Self { warning, critical },
            events,
            order,
        }
    }

    /// The same states for the rule of now: a level the rule does not have is
    /// `Normal`, with no event (the shortage it knew is a finding about a rule
    /// that is not written any more).
    #[must_use]
    pub fn fitted(self, watched: &Watched) -> Self {
        let keep = |level: Level| {
            if watched.step(level).is_some() {
                *self.step(level)
            } else {
                GaugeState::Normal
            }
        };
        Self {
            warning: keep(Level::Warning),
            critical: keep(Level::Critical),
        }
    }

    /// The states as a new run of the daemon takes them over: a shortage of a
    /// level that was not reported yet was timed by rounds that do not run on
    /// into this run, so it is dropped and its holding time counts again; an
    /// alert is a finding and is kept.
    #[must_use]
    pub fn resumed(self) -> Self {
        let resumed = |state| match state {
            GaugeState::Pending { .. } => GaugeState::Normal,
            other => other,
        };
        Self {
            warning: resumed(self.warning),
            critical: resumed(self.critical),
        }
    }

    /// The one state `status` shows: the most serious level that was
    /// reported, else the most serious that is pending, else ok.
    pub fn view(&self) -> GaugeView {
        let steps = self.steps();
        let reported = steps.iter().rev().find_map(|(level, state)| match state {
            GaugeState::Alerting { since, .. } => Some(GaugeView::Short {
                level: *level,
                since: *since,
                reported: true,
            }),
            GaugeState::Normal | GaugeState::Pending { .. } => None,
        });
        let pending = || {
            steps.iter().rev().find_map(|(level, state)| match state {
                GaugeState::Pending { since } => Some(GaugeView::Short {
                    level: *level,
                    since: *since,
                    reported: false,
                }),
                GaugeState::Normal | GaugeState::Alerting { .. } => None,
            })
        };
        reported.or_else(pending).unwrap_or(GaugeView::Ok)
    }

    /// When the shortage of `level` began, or `None` when that level is not
    /// short.
    pub const fn short_since(&self, level: Level) -> Option<Timestamp> {
        match self.step(level) {
            GaugeState::Normal => None,
            GaugeState::Pending { since } | GaugeState::Alerting { since, .. } => Some(*since),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::bytes::Bytes;
    use crate::domain::health::gauge_id::{Alarm, DiskSlot, GaugeId};
    use crate::domain::health::order::DiskReaction;
    use crate::domain::health::pressure::PressureLevel;
    use crate::domain::health::reading::VolumeName;
    use crate::domain::health::rule::{StageSpec, StepSpec};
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

    fn notify(word: &str) -> Vec<Conditioned<DiskReaction>> {
        vec![Conditioned::always(DiskReaction::Command(
            CommandLine::new(word, vec![]),
        ))]
    }

    /// Warning: short below 30 GiB, recovered above 32. Critical: short below
    /// 10, recovered above 12. Repeated every 900 s.
    fn disk(warning_hold: u64, critical_hold: u64) -> Watched {
        Watched::disk(
            DiskSlot::Main,
            "/",
            StepSpec {
                enter: gib(30),
                leave: gib(32),
                hold: secs(warning_hold),
                reactions: notify("warn"),
            },
            Some(StepSpec {
                enter: gib(10),
                leave: gib(12),
                hold: secs(critical_hold),
                reactions: notify("crit"),
            }),
            secs(900),
        )
        .unwrap()
    }

    fn alarm(level: Level) -> Alarm {
        Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level,
        }
    }

    fn normal() -> GaugeState {
        GaugeState::Normal
    }

    fn pending(since: i64) -> GaugeState {
        GaugeState::Pending { since: at(since) }
    }

    fn alerting(since: i64, notified_at: i64) -> GaugeState {
        GaugeState::Alerting {
            since: at(since),
            notified_at: at(notified_at),
        }
    }

    /// The readings of the four bands of `disk`: healthy, between the two
    /// levels (short of warning only), short of warning and not past the
    /// critical limit, and short of critical.
    const HEALTHY: u64 = 40;
    const BETWEEN: u64 = 20;
    const CRITICAL_SHORT: u64 = 5;

    /// What a round did, as the levels' states and which levels spoke.
    fn spoke(done: &LadderAssessed) -> Vec<(&'static str, Level)> {
        done.events
            .iter()
            .map(|event| match event {
                WatchEvent::GaugeAlert { alarm, repeat, .. } => {
                    (if *repeat { "repeat" } else { "alert" }, alarm.level)
                }
                WatchEvent::GaugeRecovered { alarm, .. } => ("recovered", alarm.level),
                other => panic!("not a gauge event: {other:?}"),
            })
            .collect()
    }

    /// Every pair of states of the two levels that a round can start from,
    /// with the reading band: what the states are after, and which levels
    /// spoke. Warning hold 60 s, critical hold 0 s, repeat after 900 s, the
    /// round is at 1000 s.
    #[test]
    fn the_covering_table_every_pair_of_states_against_every_band() {
        use Level::{Critical, Warning};
        // (warning before, critical before, reading, warning after, critical after, spoke, order of)
        #[allow(clippy::type_complexity, reason = "a table of cases")]
        let cases: Vec<(
            GaugeState,
            GaugeState,
            u64,
            GaugeState,
            GaugeState,
            Vec<(&str, Level)>,
            Option<Level>,
        )> = vec![
            // Nothing is short.
            (
                normal(),
                normal(),
                HEALTHY,
                normal(),
                normal(),
                vec![],
                None,
            ),
            (
                normal(),
                normal(),
                BETWEEN,
                pending(1000),
                normal(),
                vec![],
                None,
            ),
            (
                normal(),
                normal(),
                CRITICAL_SHORT,
                pending(1000),
                alerting(1000, 1000),
                vec![("alert", Critical)],
                Some(Critical),
            ),
            // A warning that is pending.
            (
                pending(900),
                normal(),
                HEALTHY,
                normal(),
                normal(),
                vec![],
                None,
            ),
            (
                pending(900),
                normal(),
                BETWEEN,
                alerting(900, 1000),
                normal(),
                vec![("alert", Warning)],
                Some(Warning),
            ),
            (
                pending(990),
                normal(),
                BETWEEN,
                pending(990),
                normal(),
                vec![],
                None,
            ),
            (
                pending(900),
                normal(),
                CRITICAL_SHORT,
                pending(900),
                alerting(1000, 1000),
                vec![("alert", Critical)],
                Some(Critical),
            ),
            // A warning that is alerting.
            (
                alerting(100, 500),
                normal(),
                HEALTHY,
                normal(),
                normal(),
                vec![("recovered", Warning)],
                None,
            ),
            (
                alerting(100, 500),
                normal(),
                BETWEEN,
                alerting(100, 500),
                normal(),
                vec![],
                None,
            ),
            (
                alerting(100, 100),
                normal(),
                BETWEEN,
                alerting(100, 1000),
                normal(),
                vec![("repeat", Warning)],
                Some(Warning),
            ),
            (
                alerting(100, 500),
                normal(),
                CRITICAL_SHORT,
                alerting(100, 500),
                alerting(1000, 1000),
                vec![("alert", Critical)],
                Some(Critical),
            ),
            // A critical that is pending cannot hold: a hold of zero alerts in the round it
            // starts, so pending criticals are only met under a longer hold (below).
            // A critical that is alerting, the warning under it normal, as a covered round leaves it.
            (
                normal(),
                alerting(900, 950),
                CRITICAL_SHORT,
                pending(1000),
                alerting(900, 950),
                vec![],
                None,
            ),
            (
                normal(),
                alerting(900, 950),
                BETWEEN,
                pending(1000),
                normal(),
                vec![("recovered", Critical)],
                None,
            ),
            (
                normal(),
                alerting(900, 950),
                HEALTHY,
                normal(),
                normal(),
                vec![("recovered", Critical)],
                None,
            ),
            // A critical that is alerting and a warning that was covered while pending.
            (
                pending(900),
                alerting(900, 950),
                BETWEEN,
                alerting(900, 1000),
                normal(),
                vec![("recovered", Critical), ("alert", Warning)],
                Some(Warning),
            ),
            (
                pending(990),
                alerting(990, 995),
                BETWEEN,
                pending(990),
                normal(),
                vec![("recovered", Critical)],
                None,
            ),
            (
                pending(900),
                alerting(900, 950),
                CRITICAL_SHORT,
                pending(900),
                alerting(900, 950),
                vec![],
                None,
            ),
            (
                pending(900),
                alerting(900, 950),
                HEALTHY,
                normal(),
                normal(),
                vec![("recovered", Critical)],
                None,
            ),
            // A critical that is alerting and a warning that was reported before: while covered it
            // does not repeat, and when the critical ends in the band it repeats if it is due.
            (
                alerting(100, 100),
                alerting(500, 500),
                CRITICAL_SHORT,
                alerting(100, 100),
                alerting(500, 500),
                vec![],
                None,
            ),
            (
                alerting(100, 100),
                alerting(500, 500),
                BETWEEN,
                alerting(100, 1000),
                normal(),
                vec![("recovered", Critical), ("repeat", Warning)],
                Some(Warning),
            ),
            (
                alerting(100, 700),
                alerting(500, 500),
                BETWEEN,
                alerting(100, 700),
                normal(),
                vec![("recovered", Critical)],
                None,
            ),
            (
                alerting(100, 100),
                alerting(500, 500),
                HEALTHY,
                normal(),
                normal(),
                vec![("recovered", Critical), ("recovered", Warning)],
                None,
            ),
            // The critical alert repeats on its own interval while it goes on.
            (
                normal(),
                alerting(100, 100),
                CRITICAL_SHORT,
                pending(1000),
                alerting(100, 1000),
                vec![("repeat", Critical)],
                Some(Critical),
            ),
        ];
        let watched = disk(60, 0);
        for (index, (warning, critical, band, next_warning, next_critical, said, order_of)) in
            cases.into_iter().enumerate()
        {
            let done = LadderState::new(warning, critical).assess(&free(band), at(1000), &watched);
            let case = format!("case {index}: {warning:?} {critical:?} at {band} GiB");
            assert_eq!(
                done.next,
                LadderState::new(next_warning, next_critical),
                "{case}"
            );
            assert_eq!(spoke(&done), said, "{case}");
            assert_eq!(
                done.order.as_ref().map(|order| order.owner().name()),
                order_of.map(|level| alarm(level).name()),
                "{case}"
            );
            let alerts = done
                .events
                .iter()
                .filter(|event| matches!(event, WatchEvent::GaugeAlert { .. }))
                .count();
            assert!(alerts <= 1, "never two alerts in one round: {case}");
            assert_eq!(alerts == 1, done.order.is_some(), "{case}");
        }
    }

    #[test]
    fn a_critical_hold_longer_than_the_warning_hold_lets_the_warning_alert_first() {
        let watched = disk(60, 300);
        // A straight drop below the critical limit at 0 s.
        let first = LadderState::normal().assess(&free(CRITICAL_SHORT), at(0), &watched);
        assert_eq!(first.next, LadderState::new(pending(0), pending(0)));
        assert!(first.events.is_empty());
        // At 60 s the critical level is still held, so the warning level is judged and alerts.
        let second = first.next.assess(&free(CRITICAL_SHORT), at(60), &watched);
        assert_eq!(second.next, LadderState::new(alerting(0, 60), pending(0)));
        assert_eq!(spoke(&second), [("alert", Level::Warning)]);
        assert_eq!(
            second.order.map(|order| order.owner().name()),
            Some("disk".to_owned())
        );
        // At 300 s the critical level alerts, and the warning level, covered, does not repeat.
        let third = second.next.assess(&free(CRITICAL_SHORT), at(300), &watched);
        assert_eq!(
            third.next,
            LadderState::new(alerting(0, 60), alerting(0, 300))
        );
        assert_eq!(spoke(&third), [("alert", Level::Critical)]);
        assert_eq!(
            third.order.map(|order| order.owner().name()),
            Some("disk critical".to_owned())
        );
    }

    #[test]
    fn a_straight_drop_with_a_critical_hold_of_zero_alerts_critical_and_holds_the_warning() {
        let watched = disk(60, 0);
        let first = LadderState::normal().assess(&free(CRITICAL_SHORT), at(0), &watched);
        assert_eq!(first.next, LadderState::new(pending(0), alerting(0, 0)));
        assert_eq!(spoke(&first), [("alert", Level::Critical)]);
        // Back into the warning band after 30 s: the warning hold (60 s) has not passed.
        let back = first.next.assess(&free(BETWEEN), at(30), &watched);
        assert_eq!(back.next, LadderState::new(pending(0), normal()));
        assert_eq!(spoke(&back), [("recovered", Level::Critical)]);
        assert_eq!(back.order, None);
        // At 60 s the warning level alerts.
        let later = back.next.assess(&free(BETWEEN), at(60), &watched);
        assert_eq!(later.next, LadderState::new(alerting(0, 60), normal()));
        assert_eq!(spoke(&later), [("alert", Level::Warning)]);
    }

    fn commands(word: &str) -> Vec<Conditioned<CommandLine>> {
        vec![Conditioned::always(CommandLine::new(word, vec![]))]
    }

    /// Memory pressure with a first level held 60 s and a critical level held
    /// 0 s, repeated every 900 s.
    fn pressure() -> Watched {
        Watched::pressure(
            StageSpec {
                hold: secs(60),
                reactions: commands("warn"),
            },
            Some(StageSpec {
                hold: secs(0),
                reactions: commands("crit"),
            }),
            secs(900),
        )
    }

    fn stage(level: PressureLevel) -> Reading {
        Reading::MemoryPressure(level)
    }

    /// The first level is short from Elevated and the critical level from
    /// Critical; the critical level covers the first while it alerts and gives
    /// it back when the stage falls to Elevated.
    #[test]
    fn the_levels_of_pressure_move_together_by_the_stage() {
        let watched = pressure();
        // Elevated: only the first level is short.
        let first = LadderState::normal().assess(&stage(PressureLevel::Elevated), at(0), &watched);
        assert_eq!(first.next, LadderState::new(pending(0), normal()));
        assert!(first.events.is_empty());
        let second = first
            .next
            .assess(&stage(PressureLevel::Elevated), at(60), &watched);
        assert_eq!(second.next, LadderState::new(alerting(0, 60), normal()));
        assert_eq!(second.events.len(), 1);
        // Critical: the critical level alerts at once and covers the first.
        let third = second
            .next
            .assess(&stage(PressureLevel::Critical), at(70), &watched);
        assert_eq!(
            third.next,
            LadderState::new(alerting(0, 60), alerting(70, 70))
        );
        assert_eq!(spoke(&third), [("alert", Level::Critical)]);
        // Back to Elevated: the critical level recovers and the first goes on.
        let fourth = third
            .next
            .assess(&stage(PressureLevel::Elevated), at(80), &watched);
        assert_eq!(fourth.next, LadderState::new(alerting(0, 60), normal()));
        assert_eq!(spoke(&fourth), [("recovered", Level::Critical)]);
        // Normal: the first level recovers.
        let fifth = fourth
            .next
            .assess(&stage(PressureLevel::Normal), at(90), &watched);
        assert_eq!(fifth.next, LadderState::normal());
        assert_eq!(spoke(&fifth), [("recovered", Level::Warning)]);
    }

    #[test]
    fn a_reading_of_pressure_moves_no_level_of_a_disk_and_a_disk_reading_none_of_pressure() {
        let state = LadderState::new(pending(1), alerting(2, 3));
        let done = state.assess(&stage(PressureLevel::Critical), at(1000), &disk(60, 0));
        assert_eq!(done.next, state);
        assert!(done.events.is_empty());
        let done = state.assess(&free(CRITICAL_SHORT), at(1000), &pressure());
        assert_eq!(done.next, state);
        assert!(done.events.is_empty());
    }

    #[test]
    fn a_rule_without_a_critical_level_moves_the_warning_level_as_before() {
        let watched = Watched::disk(
            DiskSlot::Main,
            "/",
            StepSpec {
                enter: gib(30),
                leave: gib(32),
                hold: secs(0),
                reactions: notify("warn"),
            },
            None,
            secs(900),
        )
        .unwrap();
        let done = LadderState::normal().assess(&free(CRITICAL_SHORT), at(5), &watched);
        assert_eq!(done.next, LadderState::new(alerting(5, 5), normal()));
        assert_eq!(spoke(&done), [("alert", Level::Warning)]);
    }

    #[test]
    fn a_reading_of_another_kind_moves_neither_level() {
        let watched = disk(60, 0);
        let swap = Reading::SwapUsed(gib(100));
        for state in [
            LadderState::normal(),
            LadderState::new(pending(1), alerting(2, 3)),
        ] {
            let done = state.assess(&swap, at(1000), &watched);
            assert_eq!(done.next, state);
            assert!(done.events.is_empty());
            assert_eq!(done.order, None);
        }
    }

    #[test]
    fn fitting_to_a_rule_without_the_critical_level_makes_that_level_normal() {
        let with = disk(60, 0);
        let without = Watched::disk(
            DiskSlot::Main,
            "/",
            StepSpec {
                enter: gib(30),
                leave: gib(32),
                hold: secs(60),
                reactions: vec![],
            },
            None,
            secs(900),
        )
        .unwrap();
        let state = LadderState::new(pending(1), alerting(2, 3));
        assert_eq!(state.fitted(&with), state);
        assert_eq!(
            state.fitted(&without),
            LadderState::new(pending(1), normal())
        );
        assert_eq!(
            LadderState::new(alerting(1, 1), alerting(2, 3)).fitted(&without),
            LadderState::new(alerting(1, 1), normal())
        );
    }

    #[test]
    fn a_new_run_forgets_what_was_pending_in_each_level_and_keeps_what_was_reported() {
        let state = LadderState::new(pending(1), alerting(2, 3));
        assert_eq!(state.resumed(), LadderState::new(normal(), alerting(2, 3)));
        let both = LadderState::new(pending(1), pending(2));
        assert_eq!(both.resumed(), LadderState::normal());
        assert_eq!(
            LadderState::new(alerting(1, 2), pending(3)).resumed(),
            LadderState::new(alerting(1, 2), normal())
        );
    }

    #[test]
    fn the_view_is_the_most_serious_reported_level_else_the_most_serious_pending_else_ok() {
        let short = |level, since, reported| GaugeView::Short {
            level,
            since: at(since),
            reported,
        };
        let cases = [
            (normal(), normal(), GaugeView::Ok),
            (pending(1), normal(), short(Level::Warning, 1, false)),
            (alerting(1, 2), normal(), short(Level::Warning, 1, true)),
            (normal(), alerting(5, 6), short(Level::Critical, 5, true)),
            (
                alerting(1, 2),
                alerting(5, 6),
                short(Level::Critical, 5, true),
            ),
            (alerting(1, 2), pending(5), short(Level::Warning, 1, true)),
            (pending(1), pending(5), short(Level::Critical, 5, false)),
            (pending(1), alerting(5, 6), short(Level::Critical, 5, true)),
        ];
        for (warning, critical, expected) in cases {
            assert_eq!(
                LadderState::new(warning, critical).view(),
                expected,
                "{warning:?} {critical:?}"
            );
        }
    }

    #[test]
    fn each_level_says_since_when_it_is_short_on_its_own() {
        let state = LadderState::new(alerting(1, 2), pending(5));
        assert_eq!(state.short_since(Level::Warning), Some(at(1)));
        assert_eq!(state.short_since(Level::Critical), Some(at(5)));
        let covered = LadderState::new(normal(), alerting(5, 6));
        assert_eq!(covered.short_since(Level::Warning), None);
        assert_eq!(covered.short_since(Level::Critical), Some(at(5)));
        assert_eq!(*covered.step(Level::Critical), alerting(5, 6));
    }

    #[test]
    fn a_state_can_be_built_level_by_level() {
        let built = LadderState::normal()
            .with(Level::Warning, pending(1))
            .with(Level::Critical, alerting(2, 3));
        assert_eq!(built, LadderState::new(pending(1), alerting(2, 3)));
        assert_eq!(LadderState::default(), LadderState::normal());
    }
}
