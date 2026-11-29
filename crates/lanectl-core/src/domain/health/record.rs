//! What is kept of one resource between two rounds, and the one function that
//! takes a round's probe result into it (rule R-H3 on top of R-H1 and R-H2).
//!
//! ```text
//!   GaugeRecord { subject, gauge: GaugeState, probe: ProbeState, read_at }
//!        │ kept_for(subject)   the rule it is judged under is another ──> a new record;
//!        │                     no rule any more ──> nothing
//!        │ assess(Probe, now, rule)
//!        ├─ Probe::Read(reading)  ──> ProbeState::assess(read = true)  ──> GaugeState::assess(reading)
//!        │                            read_at := now
//!        └─ Probe::Failed         ──> ProbeState::assess(read = false) ──> the GaugeState as it was
//!        ▼
//!   Checked { next, events: [probe event?, gauge event?], order, turned_failing }
//!
//!   gauge_view() ──> GaugeView   NotRead | Ok | Short { since, reported }    the one answer for a person
//!   probe_view() ──> ProbeView   Readable | Failing { since }
//! ```
//!
//! # Invariants
//!
//! - A failed read never moves the gauge state: the one function that takes a
//!   round's result is the one that decides it, so no caller can judge a
//!   failure as a shortage or as a recovery.
//! - The events of one round are in the order they happened: a resource that
//!   can be read again says so before it says what the reading found.
//! - A new record is `Normal` and `Readable` and was never read: nothing is
//!   known of the resource until a round reads it, and until then it is
//!   [`GaugeView::NotRead`], not "ok" (a failed read leaves `read_at` as it
//!   was).
//! - `read_at` is the time of the last read that worked, set by
//!   [`GaugeRecord::assess`] on every one and by nothing else. A gauge state
//!   other than `Normal` always has one.
//! - A state belongs to the rule it was judged under: [`GaugeRecord::kept_for`]
//!   is the one place that decides whether a stored record is still the rule's,
//!   and a record of another subject is a new record, with no event, so a
//!   shortage of one volume is never recovered by a reading of another. A
//!   record with no rule is kept for nothing, and the caller deletes it.

use super::kind::GaugeKind;
use super::order::ReactionOrder;
use super::probe_state::ProbeState;
use super::reading::Probe;
use super::rule::GaugeRule;
use super::state::GaugeState;
use super::subject::Subject;
use super::view::{GaugeView, ProbeView};
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;

/// What the store keeps of one watched resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GaugeRecord {
    /// What the record was judged for: the resource, and the disk's path.
    pub subject: Subject,
    /// Whether it is short, and since when.
    pub gauge: GaugeState,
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
            gauge: GaugeState::Normal,
            probe: ProbeState::Readable,
            read_at: None,
        }
    }

    /// The resource.
    pub const fn kind(&self) -> GaugeKind {
        self.subject.kind()
    }

    /// The record as it stands for the rule of its resource now, which is
    /// about `subject`, or `None` when no rule is written for the resource.
    /// It is the record itself when it was judged for that subject, a new
    /// record when it was judged for another (the disk rule now names another
    /// path), and nothing when there is no rule to keep it for. Nothing is
    /// recorded for the change: the old state was a finding about something
    /// else, and the caller stores or deletes what comes back.
    #[must_use]
    pub fn kept_for(self, subject: Option<&Subject>) -> Option<Self> {
        match subject {
            Some(subject) if self.subject == *subject => Some(self),
            Some(subject) => Some(Self::new(subject.clone())),
            None => None,
        }
    }

    /// The record as a new run of the daemon takes it over. A shortage or a
    /// failing that was not reported yet was timed by rounds that do not run
    /// on into this run, so it is dropped and its holding time counts again
    /// from this run's first reading; an alert or a reported failing is a
    /// finding and is kept.
    #[must_use]
    pub fn resumed(self) -> Self {
        let gauge = match self.gauge {
            GaugeState::Pending { .. } => GaugeState::Normal,
            other => other,
        };
        let probe = match self.probe {
            ProbeState::Failing { .. } => ProbeState::Readable,
            other => other,
        };
        Self {
            gauge,
            probe,
            ..self
        }
    }

    /// The record after a round at `now` in which the probe gave `probe`,
    /// under `rule`.
    #[must_use]
    pub fn assess(self, probe: &Probe, now: Timestamp, rule: &GaugeRule) -> Checked {
        let read = matches!(probe, Probe::Read(_));
        let hold = rule.terms().hold();
        let (probe_state, probe_event) = self.probe.assess(self.kind(), read, now, hold);
        let turned_failing = self.probe.turned_failing(probe_state);
        let mut events: Vec<WatchEvent> = probe_event.into_iter().collect();
        let (gauge, order, read_at) = match probe {
            Probe::Read(reading) => {
                let assessed = self.gauge.assess(reading, now, rule);
                events.extend(assessed.event);
                (assessed.next, assessed.order, Some(now))
            }
            Probe::Failed => (self.gauge, None, self.read_at),
        };
        Checked {
            next: Self {
                subject: self.subject,
                gauge,
                probe: probe_state,
                read_at,
            },
            events,
            order,
            turned_failing,
        }
    }

    /// Whether the resource is short and since when, as a person is told. It
    /// is [`GaugeView::NotRead`] until a read worked, whatever the probe state
    /// says since.
    pub const fn gauge_view(&self) -> GaugeView {
        match (self.read_at, self.gauge) {
            (None, _) => GaugeView::NotRead,
            (Some(_), GaugeState::Normal) => GaugeView::Ok,
            (Some(_), GaugeState::Pending { since }) => GaugeView::Short {
                since,
                reported: false,
            },
            (Some(_), GaugeState::Alerting { since, .. }) => GaugeView::Short {
                since,
                reported: true,
            },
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
    use crate::domain::health::reading::Reading;
    use crate::domain::health::terms::Conditioned;
    use crate::domain::job::CommandLine;
    use crate::domain::testkit::{at, secs};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(n: u64) -> Bytes {
        Bytes::new(n * GIB)
    }

    fn rule() -> GaugeRule {
        GaugeRule::swap(
            gib(8),
            gib(6),
            secs(60),
            secs(900),
            vec![Conditioned::always(CommandLine::new("notify", vec![]))],
        )
        .unwrap()
    }

    fn used(n: u64) -> Probe {
        Probe::Read(Reading::SwapUsed(gib(n)))
    }

    fn alerting() -> GaugeRecord {
        GaugeRecord {
            subject: Subject::Swap,
            gauge: GaugeState::Alerting {
                since: at(0),
                notified_at: at(60),
            },
            probe: ProbeState::Readable,
            read_at: Some(at(60)),
        }
    }

    fn disk(path: &str) -> Subject {
        Subject::Disk { path: path.into() }
    }

    #[test]
    fn a_new_record_is_normal_readable_and_never_read() {
        let record = GaugeRecord::new(disk("/"));
        assert_eq!(record.kind(), GaugeKind::DiskFree);
        assert_eq!(record.gauge, GaugeState::Normal);
        assert_eq!(record.probe, ProbeState::Readable);
        assert_eq!(record.read_at, None);
        assert_eq!(record.gauge_view(), GaugeView::NotRead);
    }

    #[test]
    fn a_new_run_drops_what_was_not_reported_and_keeps_what_was() {
        let unreported = GaugeRecord {
            subject: Subject::Swap,
            gauge: GaugeState::Pending { since: at(0) },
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
            checked.next.gauge,
            GaugeState::Pending { since: at(10_000) }
        );
        assert!(checked.events.is_empty());
    }

    #[test]
    fn a_reading_moves_the_gauge_and_records_what_it_found() {
        let checked = GaugeRecord::new(Subject::Swap).assess(&used(9), at(0), &rule());
        assert_eq!(checked.next.gauge, GaugeState::Pending { since: at(0) });
        assert!(checked.events.is_empty());
        assert_eq!(checked.order, None);
        assert!(!checked.turned_failing);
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
        assert_eq!(first.next.gauge, GaugeState::Normal);
        assert_eq!(first.next.gauge_view(), GaugeView::NotRead);
        assert_eq!(first.next.probe_view(), ProbeView::Failing { since: at(0) });
        let read = first.next.assess(&used(1), at(60), &rule);
        assert_eq!(read.next.gauge_view(), GaugeView::Ok);
        assert_eq!(read.next.probe_view(), ProbeView::Readable);
    }

    #[test]
    fn the_view_says_whether_a_shortage_was_reported() {
        let pending = GaugeRecord {
            gauge: GaugeState::Pending { since: at(3) },
            ..alerting()
        };
        assert_eq!(
            pending.gauge_view(),
            GaugeView::Short {
                since: at(3),
                reported: false
            }
        );
        assert_eq!(
            alerting().gauge_view(),
            GaugeView::Short {
                since: at(0),
                reported: true
            }
        );
    }

    #[test]
    fn a_record_judged_for_another_subject_is_a_new_record_and_one_for_the_same_is_kept() {
        let judged = GaugeRecord {
            subject: disk("/data"),
            gauge: GaugeState::Alerting {
                since: at(1),
                notified_at: at(2),
            },
            probe: ProbeState::Failing { since: at(3) },
            read_at: Some(at(4)),
        };
        assert_eq!(
            judged.clone().kept_for(Some(&disk("/data"))),
            Some(judged.clone())
        );
        assert_eq!(
            judged.kept_for(Some(&disk("/other"))),
            Some(GaugeRecord::new(disk("/other")))
        );
    }

    #[test]
    fn a_record_of_a_resource_with_no_rule_is_not_kept() {
        assert_eq!(alerting().kept_for(None), None);
    }

    #[test]
    fn a_failed_read_leaves_an_alerting_gauge_exactly_as_it_was() {
        let mut record = alerting();
        for now in [100, 200, 5_000] {
            let checked = record.assess(&Probe::Failed, at(now), &rule());
            assert_eq!(checked.next.gauge, alerting().gauge, "at {now}");
            assert_eq!(checked.order, None);
            record = checked.next;
        }
        assert!(matches!(record.probe, ProbeState::FailingReported { .. }));
    }

    #[test]
    fn a_failed_read_does_not_repeat_an_alert_that_is_due() {
        let checked = alerting().assess(&Probe::Failed, at(60 + 900), &rule());
        assert_eq!(checked.next.gauge, alerting().gauge);
        assert!(
            checked
                .events
                .iter()
                .all(|event| !matches!(event, WatchEvent::GaugeAlert { .. }))
        );
        assert_eq!(checked.order, None);
    }

    #[test]
    fn failing_is_reported_once_and_the_return_is_reported_before_what_the_reading_found() {
        let rule = rule();
        let first = alerting().assess(&Probe::Failed, at(100), &rule);
        assert!(first.turned_failing, "readable to failing");
        let reported = first.next.assess(&Probe::Failed, at(160), &rule);
        assert!(reported.turned_failing, "failing to failing reported");
        assert_eq!(
            reported.events,
            [WatchEvent::ProbeFailing {
                at: at(160),
                kind: GaugeKind::SwapUsed
            }]
        );
        let again = reported.next.assess(&Probe::Failed, at(220), &rule);
        assert!(again.events.is_empty());
        assert!(!again.turned_failing, "it goes on failing");
        let back = again.next.assess(&used(5), at(280), &rule);
        assert_eq!(back.events.len(), 2);
        assert!(matches!(back.events[0], WatchEvent::ProbeBack { .. }));
        assert!(matches!(back.events[1], WatchEvent::GaugeRecovered { .. }));
        assert_eq!(back.next.gauge, GaugeState::Normal);
        assert_eq!(back.next.probe, ProbeState::Readable);
        assert!(!back.turned_failing);
    }
}
