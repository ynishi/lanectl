//! What the queue is told about the machine before it gives a slot above a
//! lane's capacity: how much load the health check last found, as the memory
//! pressure the system reports ([`Headroom`]), and when the last such slot was
//! given ([`BurstGate`]).
//!
//! ```text
//!   the rules of the settings (the pressure) ─┐
//!   the gauge records the daemon stored ──────┼─ Headroom::of(.., now, health interval) ──> Open | Short | Unknown
//!                                             │
//!   for each gauge of Headroom::NEEDS:        │
//!     no rule, no record, never read ─────────┼──> Unknown
//!     reads fail, or last read more than      │
//!       FRESH_INTERVALS health intervals ago ─┼──> Unknown
//!     a level pending or alerting ────────────┼──> Short
//!     otherwise ──────────────────────────────┴──> Open
//!   all together: any Short ──> Short, else any Unknown ──> Unknown, else Open
//!
//!   BurstGate { headroom, last burst grant, burst_settle } ──> Queue::with_burst ──> read by `place`
//! ```
//!
//! # Invariants
//!
//! - This module only describes the machine; whether a slot above the
//!   capacity is given is decided in `place` alone, from a [`BurstGate`] and
//!   the time of the placement.
//! - Which gauges the gate needs is [`Headroom::NEEDS`] and nowhere else. They
//!   are the load of the machine, which is the memory pressure the system
//!   reports; how much memory is free or how much swap is in use is capacity,
//!   and is watched on its own without closing the gate.
//! - [`Headroom::of`] reads no clock and no store: the rules, the records,
//!   the time and the health interval are its arguments. A record is taken as
//!   the health check keeps it for the rule ([`GaugeRecord::kept_for`]) and
//!   read through [`GaugeRecord::gauge_view`] and
//!   [`GaugeRecord::probe_view`], so "short" here is what `status` calls
//!   short.
//! - Nothing that is not known opens the gate: a missing rule, a resource
//!   that was never read or cannot be read, and a reading older than
//!   [`Headroom::FRESH_INTERVALS`] health intervals are [`Headroom::Unknown`].
//!   A daemon that stopped leaves its last readings to grow old, so it closes
//!   the gate too.
//! - [`BurstGate::closed`] is the gate of a queue that was told nothing; it
//!   never opens.
//! - A queue that gives a slot above a capacity moves its own gate's last
//!   burst to that time, so a second grant in the same transaction waits for
//!   `burst_settle` as one in the next transaction does.

use crate::domain::health::{GaugeId, GaugeRecord, GaugeView, ProbeView, Watched};
use crate::domain::time::{Span, Timestamp};

/// What the health check last found of the load of the machine, as far as a
/// slot above a lane's capacity is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Headroom {
    /// Every gauge of [`Headroom::NEEDS`] has a rule, can be read, was read
    /// recently, and is not short at any level.
    Open,
    /// A gauge of [`Headroom::NEEDS`] is short at some level (pending or
    /// alerting), as last read.
    Short,
    /// It is not known: a rule is missing, or a resource was never read,
    /// cannot be read now, or was not read recently.
    Unknown,
}

impl Headroom {
    /// How many health intervals a reading stays recent enough to open the
    /// gate. The health check reads once per interval, so three intervals
    /// allow for two rounds that were late or failed to write.
    pub const FRESH_INTERVALS: u64 = 3;

    /// The gauges the gate looks at, the one place that says it: the memory
    /// pressure the system reports. A gate that is told only of these is open
    /// only while the system says memory is not under pressure.
    pub const NEEDS: [GaugeId; 1] = [GaugeId::Pressure];

    /// The headroom the rules `watched` and the stored `records` say at `now`,
    /// when the health check reads once every `interval`. Only the gauges of
    /// [`Headroom::NEEDS`] count; every other rule and record is ignored.
    pub fn of(
        watched: &[Watched],
        records: &[GaugeRecord],
        now: Timestamp,
        interval: Span,
    ) -> Self {
        let window = Span::from_micros(interval.as_micros().saturating_mul(Self::FRESH_INTERVALS));
        let each: Vec<Self> = Self::NEEDS
            .iter()
            .map(|gauge| {
                let rule = watched.iter().find(|rule| rule.id() == *gauge);
                let record = records.iter().find(|record| record.id() == *gauge);
                Self::of_one(rule, record, now, window)
            })
            .collect();
        if each.contains(&Self::Short) {
            Self::Short
        } else if each.contains(&Self::Unknown) {
            Self::Unknown
        } else {
            Self::Open
        }
    }

    /// The headroom of one resource with its rule and its stored record.
    fn of_one(
        rule: Option<&Watched>,
        record: Option<&GaugeRecord>,
        now: Timestamp,
        window: Span,
    ) -> Self {
        let Some(record) = record.cloned().and_then(|record| record.kept_for(rule)) else {
            return Self::Unknown;
        };
        let Some(read_at) = record.read_at else {
            return Self::Unknown;
        };
        if record.probe_view() != ProbeView::Readable || now.since(read_at) > window {
            return Self::Unknown;
        }
        match record.gauge_view() {
            GaugeView::Ok => Self::Open,
            GaugeView::Short { .. } => Self::Short,
            GaugeView::NotRead => Self::Unknown,
        }
    }
}

/// What the queue is told before it places a job on a slot above a lane's
/// capacity: the headroom, when the last such slot was given, and how long
/// must pass after it before the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurstGate {
    headroom: Headroom,
    last_burst: Option<Timestamp>,
    settle: Span,
}

impl BurstGate {
    /// A gate of `headroom`, whose last slot above a capacity was given at
    /// `last_burst` (`None` when none ever was), and which waits `settle`
    /// after such a slot before it gives another.
    pub const fn new(headroom: Headroom, last_burst: Option<Timestamp>, settle: Span) -> Self {
        Self {
            headroom,
            last_burst,
            settle,
        }
    }

    /// The gate of a queue that was told nothing of the machine: the headroom
    /// is not known, so it never opens.
    pub const fn closed() -> Self {
        Self::new(Headroom::Unknown, None, Span::from_micros(0))
    }

    /// What the health check last found.
    pub const fn headroom(&self) -> Headroom {
        self.headroom
    }

    /// When the last slot above a capacity was given, if one ever was.
    pub const fn last_burst(&self) -> Option<Timestamp> {
        self.last_burst
    }

    /// How long after a slot above a capacity the next one waits.
    pub const fn settle(&self) -> Span {
        self.settle
    }

    /// The same gate after a slot above a capacity was given at `at`, so a
    /// queue that gives one waits `settle` before the next even before the
    /// grant is stored.
    pub(in crate::domain) const fn after_burst(self, at: Timestamp) -> Self {
        Self {
            last_burst: Some(at),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::{
        Amount, Bytes, GaugeState, LadderState, Level, ProbeState, StageSpec, StepSpec, Subject,
    };
    use crate::domain::testkit::{at, secs};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(n: u64) -> Bytes {
        Bytes::new(n * GIB)
    }

    fn memory_rule() -> Watched {
        Watched::memory(
            StepSpec {
                enter: Amount::Size(gib(4)),
                leave: Amount::Size(gib(6)),
                hold: secs(60),
                reactions: vec![],
            },
            None,
            secs(900),
        )
        .unwrap()
    }

    fn swap_rule() -> Watched {
        Watched::swap(
            StepSpec {
                enter: gib(8),
                leave: gib(6),
                hold: secs(60),
                reactions: vec![],
            },
            None,
            secs(900),
        )
        .unwrap()
    }

    fn pressure_rule() -> Watched {
        Watched::pressure(
            StageSpec {
                hold: secs(60),
                reactions: vec![],
            },
            None,
            secs(900),
        )
    }

    /// The pressure, and the capacity rules a settings file carries beside it.
    fn rules() -> Vec<Watched> {
        vec![pressure_rule(), memory_rule(), swap_rule()]
    }

    /// A record of `subject`, normal, readable and read at `read_secs`.
    fn read(subject: Subject, read_secs: i64) -> GaugeRecord {
        GaugeRecord {
            read_at: Some(at(read_secs)),
            ..GaugeRecord::new(subject)
        }
    }

    fn pending(subject: Subject, read_secs: i64) -> GaugeRecord {
        GaugeRecord {
            ladder: LadderState::normal().with(
                Level::Warning,
                GaugeState::Pending {
                    since: at(read_secs),
                },
            ),
            ..read(subject, read_secs)
        }
    }

    fn alerting(subject: Subject, read_secs: i64) -> GaugeRecord {
        GaugeRecord {
            ladder: LadderState::normal().with(
                Level::Warning,
                GaugeState::Alerting {
                    since: at(read_secs),
                    notified_at: at(read_secs),
                },
            ),
            ..read(subject, read_secs)
        }
    }

    const INTERVAL: Span = Span::from_secs(60);

    #[test]
    fn a_pressure_that_is_normal_readable_and_read_recently_opens_the_headroom() {
        let records = [read(Subject::Pressure, 100)];
        assert_eq!(
            Headroom::of(&rules(), &records, at(130), INTERVAL),
            Headroom::Open
        );
        // Three intervals after the reading is still recent.
        assert_eq!(
            Headroom::of(&rules(), &records, at(280), INTERVAL),
            Headroom::Open
        );
    }

    #[test]
    fn a_pressure_that_is_pending_or_alerting_makes_the_headroom_short() {
        for short in [
            pending(Subject::Pressure, 100),
            alerting(Subject::Pressure, 100),
        ] {
            assert_eq!(
                Headroom::of(&rules(), &[short], at(130), INTERVAL),
                Headroom::Short
            );
        }
    }

    #[test]
    fn only_the_pressure_counts_and_the_capacity_gauges_are_not_looked_at() {
        // Memory and swap are short, and the system says there is no pressure:
        // the gate is open, because they are capacity and not load.
        let records = [
            read(Subject::Pressure, 100),
            alerting(Subject::Memory, 100),
            alerting(Subject::Swap, 100),
        ];
        assert_eq!(
            Headroom::of(&rules(), &records, at(130), INTERVAL),
            Headroom::Open
        );
        // And memory and swap that are fine do not open it by themselves.
        let without = [read(Subject::Memory, 100), read(Subject::Swap, 100)];
        assert_eq!(
            Headroom::of(&rules(), &without, at(130), INTERVAL),
            Headroom::Unknown
        );
        assert_eq!(Headroom::NEEDS, [GaugeId::Pressure]);
    }

    #[test]
    fn a_missing_rule_makes_the_headroom_unknown() {
        let records = [
            read(Subject::Pressure, 100),
            read(Subject::Memory, 100),
            read(Subject::Swap, 100),
        ];
        for rules in [
            vec![memory_rule(), swap_rule()],
            vec![memory_rule()],
            vec![],
        ] {
            assert_eq!(
                Headroom::of(&rules, &records, at(130), INTERVAL),
                Headroom::Unknown
            );
        }
    }

    #[test]
    fn a_pressure_never_read_or_with_no_record_makes_the_headroom_unknown() {
        let never = [GaugeRecord::new(Subject::Pressure)];
        assert_eq!(
            Headroom::of(&rules(), &never, at(130), INTERVAL),
            Headroom::Unknown
        );
        let missing = [read(Subject::Swap, 100)];
        assert_eq!(
            Headroom::of(&rules(), &missing, at(130), INTERVAL),
            Headroom::Unknown
        );
    }

    #[test]
    fn a_pressure_whose_reads_fail_makes_the_headroom_unknown() {
        let failing = GaugeRecord {
            probe: ProbeState::Failing { since: at(110) },
            ..read(Subject::Pressure, 100)
        };
        assert_eq!(
            Headroom::of(&rules(), &[failing], at(130), INTERVAL),
            Headroom::Unknown
        );
    }

    #[test]
    fn a_reading_older_than_three_health_intervals_makes_the_headroom_unknown() {
        let records = [read(Subject::Pressure, 100)];
        assert_eq!(
            Headroom::of(&rules(), &records, at(281), INTERVAL),
            Headroom::Unknown
        );
        // An old reading that was short is not known any more either.
        let old_short = [alerting(Subject::Pressure, 100)];
        assert_eq!(
            Headroom::of(&rules(), &old_short, at(1_000), INTERVAL),
            Headroom::Unknown
        );
    }

    #[test]
    fn records_of_other_resources_are_ignored() {
        let disk = Subject::Disk {
            slot: crate::domain::health::DiskSlot::Main,
            path: "/".into(),
        };
        let records = [alerting(disk, 100), read(Subject::Pressure, 100)];
        assert_eq!(
            Headroom::of(&rules(), &records, at(130), INTERVAL),
            Headroom::Open
        );
    }

    #[test]
    fn a_closed_gate_is_not_known_and_has_no_burst() {
        let gate = BurstGate::closed();
        assert_eq!(gate.headroom(), Headroom::Unknown);
        assert_eq!(gate.last_burst(), None);
        let told = BurstGate::new(Headroom::Open, Some(at(5)), secs(60));
        assert_eq!(
            (told.headroom(), told.last_burst(), told.settle()),
            (Headroom::Open, Some(at(5)), secs(60))
        );
    }
}
