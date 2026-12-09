//! What is kept of one resource between two rounds, and the one function that
//! takes a round's probe result into it (rule R-H3 on top of R-H1 and R-H2).
//!
//! ```text
//!   GaugeRecord { subject, ladder: LadderState, probe: ProbeState, read_at }
//!        │ kept_for(Some(&watched))  the same subject ──> the record, its levels fitted to the rule
//!        │                           another subject ──> a new record;  no watch any more ──> nothing
//!        │ assess(Probe, now, &watched)
//!        ├─ Probe::Read(reading)  ──> ProbeState::assess(read = true)  ──> LadderState::assess(reading)
//!        │                            read_at := now
//!        └─ Probe::Failed         ──> ProbeState::assess(read = false) ──> the LadderState as it was
//!        ▼
//!   Checked { next, events: [probe event?, gauge events…], order, statuses, turned_failing }
//!                                                      statuses: one AlarmStatus per level of the rule
//!                                                      (Alerting | Cleared after a read, Unread after a failed read)
//!
//!   gauge_view() ──> GaugeView   NotRead | Ok | Short { level, since, reported }    the one answer for a person
//!   probe_view() ──> ProbeView   Readable | Failing { since }
//! ```
//!
//! # Invariants
//!
//! - A failed read never moves the levels: the one function that takes a
//!   round's result is the one that decides it, so no caller can judge a
//!   failure as a shortage or as a recovery.
//! - The events of one round are in the order they happened: a resource that
//!   can be read again says so before it says what the reading found.
//! - A new record is `Normal` in every level and `Readable` and was never
//!   read: nothing is known of the resource until a round reads it, and until
//!   then it is [`GaugeView::NotRead`], not "ok" (a failed read leaves
//!   `read_at` as it was).
//! - `read_at` is the time of the last read that worked, set by
//!   [`GaugeRecord::assess`] on every one and by nothing else. A level other
//!   than `Normal` always has one.
//! - A state belongs to the rule it was judged under: [`GaugeRecord::kept_for`]
//!   is the one place that decides whether a stored record is still the
//!   watch's and fits it to the levels the rule has now. A record of another
//!   subject is a new record, with no event, so a shortage of one volume is
//!   never recovered by a reading of another; a level the rule does not have
//!   any more is `Normal`. A record with no watch is kept for nothing, and the
//!   caller deletes it. [`GaugeRecord::assess`] is called with the record
//!   [`GaugeRecord::kept_for`] gave back, and with the [`Watched`] it was kept
//!   for (the round calls it in one place).
//! - How long reads must fail before that is said is the holding time of the
//!   first level ([`Watched::probe_hold`]); the critical level's is not used.

use super::gauge_id::{Alarm, GaugeId, Level};
use super::ladder::LadderState;
use super::order::ReactionOrder;
use super::pending::AlarmStatus;
use super::probe_state::ProbeState;
use super::reading::Probe;
use super::rule::Watched;
use super::subject::Subject;
use super::view::{GaugeView, ProbeView};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// What the store keeps of one watched resource.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct GaugeRecord {
    /// What the record was judged for: the name, and the disk's path.
    pub subject: Subject,
    /// Whether it is short at each level, and since when.
    pub ladder: LadderState,
    /// Whether it can be read.
    pub probe: ProbeState,
    /// When it was last read successfully; `None` until then.
    pub read_at: Option<Timestamp>,
}

/// What one round did to a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// The record after the round.
    pub next: GaugeRecord,
    /// What to record, in the order it happened.
    pub events: Vec<WatchEvent>,
    /// What an alert of this round asks to be done.
    pub order: Option<ReactionOrder>,
    /// Whether each alarm of the rule is still short after the round, so that
    /// an order that waits for an alarm that is over is not answered; every
    /// alarm is [`AlarmStatus::Unread`] when the resource could not be read.
    pub statuses: Vec<(Alarm, AlarmStatus)>,
    /// Whether this round moved the resource into a failing state (it could
    /// be read and now fails, or the failing now lasted the holding time). A
    /// resource that goes on failing is not a turn; the use case words the
    /// first one louder than the rest.
    pub turned_failing: bool,
}

impl GaugeRecord {
    /// The record of a resource nothing is known against, judged for
    /// `subject`.
    pub const fn new(subject: Subject) -> Self {
        Self {
            subject,
            ladder: LadderState::normal(),
            probe: ProbeState::Readable,
            read_at: None,
        }
    }

    /// The name of what the record is about.
    pub fn id(&self) -> GaugeId {
        self.subject.id()
    }

    /// The record as it stands for the watch of its name now, or `None` when
    /// nothing is watched under it. It is the record itself, with the levels
    /// the rule does not have made `Normal` ([`LadderState::fitted`]), when it
    /// was judged for the same subject; a new record when it was judged for
    /// another (the disk rule now names another path); and nothing when there
    /// is no watch to keep it for. Nothing is recorded for the change: the old
    /// state was a finding about something else, and the caller stores or
    /// deletes what comes back.
    #[must_use]
    pub fn kept_for(self, watched: Option<&Watched>) -> Option<Self> {
        let watched = watched?;
        let subject = watched.subject();
        if self.subject == subject {
            Some(Self {
                ladder: self.ladder.fitted(watched),
                ..self
            })
        } else {
            Some(Self::new(subject))
        }
    }

    /// The record as a new run of the daemon takes it over. A shortage or a
    /// failing that was not reported yet was timed by rounds that do not run
    /// on into this run, so it is dropped and its holding time counts again
    /// from this run's first reading; an alert or a reported failing is a
    /// finding and is kept.
    #[must_use]
    pub fn resumed(self) -> Self {
        let probe = match self.probe {
            ProbeState::Failing { .. } => ProbeState::Readable,
            other => other,
        };
        Self {
            ladder: self.ladder.resumed(),
            probe,
            ..self
        }
    }

    /// The record after a round at `now` in which the probe gave `probe`,
    /// under `watched`.
    #[must_use]
    pub fn assess(self, probe: &Probe, now: Timestamp, watched: &Watched) -> Checked {
        let read = matches!(probe, Probe::Read(_));
        let (probe_state, probe_event) =
            self.probe
                .assess(&self.id(), read, now, watched.probe_hold());
        let turned_failing = self.probe.turned_failing(probe_state);
        let mut events: Vec<WatchEvent> = probe_event.into_iter().collect();
        let (ladder, order, read_at) = match probe {
            Probe::Read(reading) => {
                let assessed = self.ladder.assess(reading, now, watched);
                events.extend(assessed.events);
                (assessed.next, assessed.order, Some(now))
            }
            Probe::Failed => (self.ladder, None, self.read_at),
        };
        let statuses = Self::statuses(&ladder, read, watched);
        Checked {
            next: Self {
                subject: self.subject,
                ladder,
                probe: probe_state,
                read_at,
            },
            events,
            order,
            statuses,
            turned_failing,
        }
    }

    /// Whether each alarm of the rule still asks to be answered, after a round
    /// that left the levels as `ladder`: [`AlarmStatus::of`] their state when
    /// the resource was read, [`AlarmStatus::Unread`] when it was not (nothing
    /// is known then, so nothing is dropped).
    fn statuses(ladder: &LadderState, read: bool, watched: &Watched) -> Vec<(Alarm, AlarmStatus)> {
        Level::ALL
            .into_iter()
            .filter(|level| watched.step(*level).is_some())
            .map(|level| {
                let status = if read {
                    AlarmStatus::of(ladder.step(level))
                } else {
                    AlarmStatus::Unread
                };
                (
                    Alarm {
                        gauge: watched.id(),
                        level,
                    },
                    status,
                )
            })
            .collect()
    }

    /// Whether the resource is short and since when, as a person is told. It
    /// is [`GaugeView::NotRead`] until a read worked, whatever the probe state
    /// says since.
    pub fn gauge_view(&self) -> GaugeView {
        match self.read_at {
            None => GaugeView::NotRead,
            Some(_) => self.ladder.view(),
        }
    }

    /// Whether the resource can be read, as a person is told.
    pub const fn probe_view(&self) -> ProbeView {
        self.probe.view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::bytes::Bytes;
    use crate::domain::health::gauge_id::{DiskName, DiskSlot, Level};
    use crate::domain::health::reading::Reading;
    use crate::domain::health::rule::StepSpec;
    use crate::domain::health::state::GaugeState;
    use crate::domain::health::terms::Conditioned;
    use crate::domain::job::CommandLine;
    use crate::domain::testkit::{at, secs};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(n: u64) -> Bytes {
        Bytes::new(n * GIB)
    }

    fn rule() -> Watched {
        Watched::swap(
            StepSpec {
                enter: gib(8),
                leave: gib(6),
                hold: secs(60),
                reactions: vec![Conditioned::always(CommandLine::new("notify", vec![]))],
            },
            None,
            secs(900),
        )
        .unwrap()
    }

    /// Swap with a critical level (short above 16 GiB, recovered below 12)
    /// whose hold is `critical_hold`.
    fn rule_with_critical(critical_hold: u64) -> Watched {
        Watched::swap(
            StepSpec {
                enter: gib(8),
                leave: gib(6),
                hold: secs(60),
                reactions: vec![],
            },
            Some(StepSpec {
                enter: gib(16),
                leave: gib(12),
                hold: secs(critical_hold),
                reactions: vec![],
            }),
            secs(900),
        )
        .unwrap()
    }

    fn used(n: u64) -> Probe {
        Probe::Read(Reading::SwapUsed(gib(n)))
    }

    fn alerting_state() -> GaugeState {
        GaugeState::Alerting {
            since: at(0),
            notified_at: at(60),
        }
    }

    fn alerting() -> GaugeRecord {
        GaugeRecord {
            subject: Subject::Swap,
            ladder: LadderState::normal().with(Level::Warning, alerting_state()),
            probe: ProbeState::Readable,
            read_at: Some(at(60)),
        }
    }

    fn disk(path: &str) -> Subject {
        Subject::Disk {
            slot: DiskSlot::Main,
            path: path.into(),
        }
    }

    fn disk_rule(path: &str) -> Watched {
        Watched::disk(
            DiskSlot::Main,
            path,
            StepSpec {
                enter: gib(10),
                leave: gib(12),
                hold: secs(60),
                reactions: vec![],
            },
            None,
            secs(900),
        )
        .unwrap()
    }

    #[test]
    fn a_new_record_is_normal_readable_and_never_read() {
        let record = GaugeRecord::new(disk("/"));
        assert_eq!(
            record.id().kind(),
            crate::domain::health::GaugeKind::DiskFree
        );
        assert_eq!(record.ladder, LadderState::normal());
        assert_eq!(record.probe, ProbeState::Readable);
        assert_eq!(record.read_at, None);
        assert_eq!(record.gauge_view(), GaugeView::NotRead);
    }

    #[test]
    fn a_new_run_drops_what_was_not_reported_and_keeps_what_was() {
        let unreported = GaugeRecord {
            subject: Subject::Swap,
            ladder: LadderState::normal()
                .with(Level::Warning, GaugeState::Pending { since: at(0) }),
            probe: ProbeState::Failing { since: at(0) },
            read_at: Some(at(0)),
        };
        let dropped = GaugeRecord {
            read_at: Some(at(0)),
            ..GaugeRecord::new(Subject::Swap)
        };
        assert_eq!(unreported.clone().resumed(), dropped);
        let reported = GaugeRecord {
            probe: ProbeState::FailingReported { since: at(0) },
            ..alerting()
        };
        assert_eq!(reported.clone().resumed(), reported);
        let checked = unreported.resumed().assess(&used(9), at(10_000), &rule());
        assert_eq!(
            *checked.next.ladder.step(Level::Warning),
            GaugeState::Pending { since: at(10_000) }
        );
        assert!(checked.events.is_empty());
    }

    #[test]
    fn a_reading_moves_the_levels_and_records_what_it_found() {
        let checked = GaugeRecord::new(Subject::Swap).assess(&used(9), at(0), &rule());
        assert_eq!(
            *checked.next.ladder.step(Level::Warning),
            GaugeState::Pending { since: at(0) }
        );
        assert!(checked.events.is_empty());
        assert_eq!(checked.order, None);
        assert!(!checked.turned_failing);
    }

    fn swap_alarm(level: Level) -> Alarm {
        Alarm {
            gauge: GaugeId::Swap,
            level,
        }
    }

    #[test]
    fn a_read_says_for_each_level_of_the_rule_whether_it_still_alerts() {
        let still = alerting().assess(&used(7), at(120), &rule_with_critical(60));
        assert_eq!(
            still.statuses,
            [
                (swap_alarm(Level::Warning), AlarmStatus::Alerting),
                (swap_alarm(Level::Critical), AlarmStatus::Cleared),
            ]
        );
        let over = alerting().assess(&used(2), at(120), &rule());
        assert_eq!(
            over.statuses,
            [(swap_alarm(Level::Warning), AlarmStatus::Cleared)],
            "a rule without a critical level says nothing of one"
        );
    }

    #[test]
    fn a_failed_read_leaves_every_level_unread() {
        let checked = alerting().assess(&Probe::Failed, at(120), &rule_with_critical(60));
        assert_eq!(
            checked.statuses,
            [
                (swap_alarm(Level::Warning), AlarmStatus::Unread),
                (swap_alarm(Level::Critical), AlarmStatus::Unread),
            ]
        );
    }

    #[test]
    fn every_reading_that_worked_says_when_and_a_failed_one_does_not() {
        let rule = rule();
        let first = GaugeRecord::new(Subject::Swap).assess(&used(1), at(5), &rule);
        assert_eq!(first.next.read_at, Some(at(5)));
        let second = first.next.assess(&used(2), at(65), &rule);
        assert_eq!(second.next.read_at, Some(at(65)));
        let failed = second.next.assess(&Probe::Failed, at(125), &rule);
        assert_eq!(failed.next.read_at, Some(at(65)));
    }

    #[test]
    fn a_resource_that_was_never_read_is_not_ok_even_when_its_reads_fail() {
        let rule = rule();
        let first = GaugeRecord::new(Subject::Swap).assess(&Probe::Failed, at(0), &rule);
        assert_eq!(first.next.ladder, LadderState::normal());
        assert_eq!(first.next.gauge_view(), GaugeView::NotRead);
        assert_eq!(first.next.probe_view(), ProbeView::Failing { since: at(0) });
        let read = first.next.assess(&used(1), at(60), &rule);
        assert_eq!(read.next.gauge_view(), GaugeView::Ok);
        assert_eq!(read.next.probe_view(), ProbeView::Readable);
    }

    #[test]
    fn the_view_says_whether_a_shortage_was_reported_and_at_which_level() {
        let pending = GaugeRecord {
            ladder: LadderState::normal()
                .with(Level::Warning, GaugeState::Pending { since: at(3) }),
            ..alerting()
        };
        assert_eq!(
            pending.gauge_view(),
            GaugeView::Short {
                level: Level::Warning,
                since: at(3),
                reported: false
            }
        );
        assert_eq!(
            alerting().gauge_view(),
            GaugeView::Short {
                level: Level::Warning,
                since: at(0),
                reported: true
            }
        );
        let critical = GaugeRecord {
            ladder: alerting().ladder.with(
                Level::Critical,
                GaugeState::Alerting {
                    since: at(70),
                    notified_at: at(70),
                },
            ),
            ..alerting()
        };
        assert_eq!(
            critical.gauge_view(),
            GaugeView::Short {
                level: Level::Critical,
                since: at(70),
                reported: true
            }
        );
    }

    #[test]
    fn a_record_judged_for_another_subject_is_a_new_record_and_one_for_the_same_is_kept() {
        let judged = GaugeRecord {
            subject: disk("/data"),
            ladder: LadderState::normal().with(
                Level::Warning,
                GaugeState::Alerting {
                    since: at(1),
                    notified_at: at(2),
                },
            ),
            probe: ProbeState::Failing { since: at(3) },
            read_at: Some(at(4)),
        };
        assert_eq!(
            judged.clone().kept_for(Some(&disk_rule("/data"))),
            Some(judged.clone())
        );
        assert_eq!(
            judged.clone().kept_for(Some(&disk_rule("/other"))),
            Some(GaugeRecord::new(disk("/other")))
        );
        let named = Watched::disk(
            DiskSlot::Named(DiskName::new("data").unwrap()),
            "/data",
            StepSpec {
                enter: gib(10),
                leave: gib(12),
                hold: secs(60),
                reactions: vec![],
            },
            None,
            secs(900),
        )
        .unwrap();
        assert_eq!(
            judged.kept_for(Some(&named)),
            Some(GaugeRecord::new(named.subject())),
            "the same path under another name is another subject"
        );
    }

    #[test]
    fn a_record_of_a_resource_with_no_rule_is_not_kept() {
        assert_eq!(alerting().kept_for(None), None);
    }

    #[test]
    fn a_level_the_rule_no_longer_has_is_normal_in_the_record_that_is_kept() {
        let critical = GaugeState::Alerting {
            since: at(5),
            notified_at: at(6),
        };
        let record = GaugeRecord {
            ladder: alerting().ladder.with(Level::Critical, critical),
            ..alerting()
        };
        let kept = record.clone().kept_for(Some(&rule_with_critical(0)));
        assert_eq!(kept, Some(record.clone()));
        let fitted = record.kept_for(Some(&rule()));
        assert_eq!(
            fitted,
            Some(alerting()),
            "no event, and the warning level stays"
        );
    }

    #[test]
    fn a_failed_read_leaves_every_level_exactly_as_it_was() {
        let mut record = alerting();
        for now in [100, 200, 5_000] {
            let checked = record.assess(&Probe::Failed, at(now), &rule());
            assert_eq!(checked.next.ladder, alerting().ladder, "at {now}");
            assert_eq!(checked.order, None);
            record = checked.next;
        }
        assert!(matches!(record.probe, ProbeState::FailingReported { .. }));
    }

    #[test]
    fn a_failed_read_moves_neither_level_of_a_gauge_with_two() {
        let both = GaugeRecord {
            ladder: LadderState::new(
                GaugeState::Pending { since: at(1) },
                GaugeState::Alerting {
                    since: at(2),
                    notified_at: at(3),
                },
            ),
            read_at: Some(at(3)),
            ..GaugeRecord::new(Subject::Swap)
        };
        let checked = both
            .clone()
            .assess(&Probe::Failed, at(10_000), &rule_with_critical(0));
        assert_eq!(checked.next.ladder, both.ladder);
        assert_eq!(checked.order, None);
        assert!(
            checked
                .events
                .iter()
                .all(|event| !matches!(event, WatchEvent::GaugeAlert { .. }))
        );
    }

    #[test]
    fn a_failed_read_does_not_repeat_an_alert_that_is_due() {
        let checked = alerting().assess(&Probe::Failed, at(60 + 900), &rule());
        assert_eq!(checked.next.ladder, alerting().ladder);
        assert!(
            checked
                .events
                .iter()
                .all(|event| !matches!(event, WatchEvent::GaugeAlert { .. }))
        );
        assert_eq!(checked.order, None);
    }

    #[test]
    fn failing_is_reported_once_with_the_first_levels_hold_and_the_return_before_what_the_reading_found()
     {
        let rule = rule_with_critical(0);
        let first = alerting().assess(&Probe::Failed, at(100), &rule);
        assert!(first.turned_failing, "readable to failing");
        let reported = first.next.assess(&Probe::Failed, at(160), &rule);
        assert!(reported.turned_failing, "failing to failing reported");
        assert_eq!(
            reported.events,
            [WatchEvent::ProbeFailing {
                at: at(160),
                gauge: GaugeId::Swap
            }]
        );
        let again = reported.next.assess(&Probe::Failed, at(220), &rule);
        assert!(again.events.is_empty());
        assert!(!again.turned_failing, "it goes on failing");
        let back = again.next.assess(&used(5), at(280), &rule);
        assert_eq!(back.events.len(), 2);
        assert!(matches!(back.events[0], WatchEvent::ProbeBack { .. }));
        assert!(matches!(back.events[1], WatchEvent::GaugeRecovered { .. }));
        assert_eq!(back.next.ladder, LadderState::normal());
        assert_eq!(back.next.probe, ProbeState::Readable);
        assert!(!back.turned_failing);
    }

    #[test]
    fn the_critical_hold_is_not_the_hold_of_a_failing_read() {
        // Critical hold 600 s, warning hold 60 s: failing is said after 60 s.
        let rule = rule_with_critical(600);
        let first = GaugeRecord::new(Subject::Swap).assess(&Probe::Failed, at(0), &rule);
        assert!(first.events.is_empty());
        let second = first.next.assess(&Probe::Failed, at(60), &rule);
        assert_eq!(second.events.len(), 1);
    }
}
