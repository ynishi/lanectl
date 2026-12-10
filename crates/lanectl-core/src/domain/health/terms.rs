//! The terms a reaction runs under: how soon it may run again after it ran,
//! how long it may run, and what is kept of it between rounds (rules R-F1 and
//! R-F6).
//!
//! ```text
//!   Conditioned<R> { what: R, min_interval: Option<Span>, limit: Limit }
//!        │
//!        │ cooldown(last_ran, now)        ReactionKey::of(alarm, what) names the record of `last_ran`
//!        │                                ReactionKey::of_schedule(name) names a schedule's
//!        ▼
//!   no min_interval, or never ran          ──> Cooldown::Over
//!   now is at or past last_ran + interval  ──> Cooldown::Over
//!   otherwise                              ──> Cooldown::Until(last_ran + interval)
//!
//!   ReactionRecord { last_attempt_at }     the start of its last run; written when it starts, and only then
//! ```
//!
//! # Invariants
//!
//! - A reaction has one condition of its own, its cooldown (`min_interval`),
//!   counted from the start of its last run. A shortage is the trigger: once a
//!   level is short, its reactions are due at every round whose cooldown is
//!   over, and nothing else is asked (rule R-F1). A reaction without a
//!   `min_interval` has no cooldown ([`Conditioned::has_cooldown`]), keeps no
//!   record and is due at every round.
//! - Whether a cooldown is over is decided by [`Conditioned::cooldown`] and by
//!   nothing else: the slow loop asks it to leave out of an order what is not
//!   due, and the reaction loop asks it again just before a step starts (an
//!   order can wait in the channel while a run of the same step ends).
//! - The time of a run is written only when the reaction starts (or tries to:
//!   a program that cannot start still keeps to the interval). Nothing else is
//!   kept: the record says when it last ran and nothing about why it did not,
//!   so a restart or a new settings file finds no state that holds a reaction
//!   back beyond its cooldown.
//! - A last run after `now` (the clock stepped back) is not over until the
//!   real time passes it plus the interval: a cooldown never ends sooner than
//!   the interval after the run it counts from, and a large step back holds
//!   the reaction for as long, as it holds a schedule.
//! - A [`Limit`] is not a term: a reaction with only a limit has no cooldown,
//!   reads no record and keeps none. It only says when the one who runs the
//!   reaction stops it ([`Limit::deadline`]).
//! - Nothing here reads a clock or a store: the last run and the time come in
//!   as values.

use super::gauge_id::Alarm;
use super::order::{DiskReaction, Reaction, ReactionWhat};
use super::owner::ReactionOwner;
use super::schedule::{ScheduleName, ScheduledReaction};
use crate::domain::job::CommandLine;
use crate::domain::queue::Deadline;
use crate::domain::time::{Span, Timestamp};

/// How long one reaction may run (rule R-S10). It is not a term: it does not
/// decide whether the reaction runs, so a reaction with only a limit has no
/// cooldown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Limit {
    /// No limit: the reaction runs until it ends.
    None,
    /// The reaction is stopped when it has run this long.
    Within(Span),
}

impl Limit {
    /// When a reaction that starts at `now` is over by time.
    pub fn deadline(self, now: Timestamp) -> Deadline {
        match self {
            Self::None => Deadline::Never,
            Self::Within(span) => Deadline::At(now.saturating_add(span)),
        }
    }
}

/// Whether a reaction's cooldown is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cooldown {
    /// It may run now.
    Over,
    /// It may not run before this moment.
    Until(Timestamp),
}

/// A reaction with its cooldown and how long it may run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Conditioned<R> {
    /// What to do.
    pub what: R,
    /// The least time from the start of one run to the next; `None` for no
    /// cooldown.
    pub min_interval: Option<Span>,
    /// How long it may run.
    pub limit: Limit,
}

impl<R> Conditioned<R> {
    /// A reaction with no cooldown and no limit.
    pub const fn always(what: R) -> Self {
        Self {
            what,
            min_interval: None,
            limit: Limit::None,
        }
    }

    /// A reaction with the cooldown `min_interval`, and no limit.
    pub const fn new(what: R, min_interval: Option<Span>) -> Self {
        Self {
            what,
            min_interval,
            limit: Limit::None,
        }
    }

    /// A reaction with the cooldown `min_interval` that may run as long as
    /// `limit` says.
    pub const fn limited(what: R, min_interval: Option<Span>, limit: Limit) -> Self {
        Self {
            what,
            min_interval,
            limit,
        }
    }

    /// The same cooldown and limit on another reaction.
    pub fn map<'a, T>(&'a self, change: impl FnOnce(&'a R) -> T) -> Conditioned<T> {
        Conditioned {
            what: change(&self.what),
            min_interval: self.min_interval,
            limit: self.limit,
        }
    }

    /// Whether it has a cooldown, and so a record of its last run.
    pub const fn has_cooldown(&self) -> bool {
        self.min_interval.is_some()
    }

    /// Whether it may run at `now`, given when it last ran, as the module doc
    /// says.
    pub fn cooldown(&self, last_ran: Option<Timestamp>, now: Timestamp) -> Cooldown {
        match (self.min_interval, last_ran) {
            (Some(interval), Some(last)) => {
                let until = last.saturating_add(interval);
                if now >= until {
                    Cooldown::Over
                } else {
                    Cooldown::Until(until)
                }
            }
            (None, _) | (Some(_), None) => Cooldown::Over,
        }
    }
}

/// What a reaction does, as far as its name goes: a command or the cleaning,
/// as one [`ReactionWhat`]. Implemented by every shape a reaction has, so the
/// name comes from one function ([`ReactionKey::of`]) whichever shape it is
/// asked of.
pub trait Doing {
    /// What it does.
    fn doing(&self) -> ReactionWhat;
}

impl Doing for CommandLine {
    fn doing(&self) -> ReactionWhat {
        ReactionWhat::Command(self.clone())
    }
}

impl Doing for DiskReaction {
    fn doing(&self) -> ReactionWhat {
        match self {
            Self::Command(line) => ReactionWhat::Command(line.clone()),
            Self::Clean => ReactionWhat::Clean,
            Self::Census => ReactionWhat::Census,
        }
    }
}

impl Doing for Reaction<'_> {
    fn doing(&self) -> ReactionWhat {
        ReactionWhat::of(self)
    }
}

impl Doing for ScheduledReaction {
    fn doing(&self) -> ReactionWhat {
        match self {
            Self::Command(line) => ReactionWhat::Command(line.clone()),
            Self::CleanAll => ReactionWhat::Clean,
            Self::Worktrees(project) => ReactionWhat::Worktrees(project.clone()),
            Self::Census => ReactionWhat::Census,
        }
    }
}

/// The name of a reaction: the resource it answers and what it does. Rewriting
/// what a reaction does makes another reaction, which starts without a record.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct ReactionKey(String);

impl ReactionKey {
    /// The name of `what` for an alert of `alarm`: its gauge's name, the
    /// level's name unless it is the first level, and what is done. Each word
    /// of a command is written with its length, so no two commands share a
    /// name. The same thing under two levels is two names, and so two records.
    pub fn of<D: Doing + ?Sized>(alarm: &Alarm, what: &D) -> Self {
        let mut text = format!("{}/", alarm.gauge.name());
        if !alarm.level.is_first() {
            text.push_str(alarm.level.name());
            text.push('/');
        }
        let what = what.doing();
        text.push_str(what.name());
        if let ReactionWhat::Command(line) = &what {
            for word in
                std::iter::once(line.program()).chain(line.args().iter().map(String::as_str))
            {
                text.push_str(&format!("/{}:{word}", word.len()));
            }
        }
        Self(text)
    }

    /// The name of the record of a schedule: its owner's name, and nothing of
    /// what it does, so a schedule has one record whatever its list says.
    pub fn of_schedule(schedule: &ScheduleName) -> Self {
        Self(ReactionOwner::Schedule(schedule.clone()).name())
    }

    /// The name as a store keeps it.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A name read back from a store.
    pub fn from_stored(text: String) -> Self {
        Self(text)
    }
}

/// What is kept of one reaction between rounds: when it last started. A
/// record an earlier version wrote may carry more (what the reaction waited
/// for); that is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct ReactionRecord {
    /// When it was last started, or tried to be, if ever.
    pub last_attempt_at: Option<Timestamp>,
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{DiskName, DiskSlot, GaugeId, Level};
    use super::*;
    use crate::domain::testkit::{at, secs};

    const HOUR: u64 = 3600;

    fn hourly() -> Conditioned<&'static str> {
        Conditioned::new("what", Some(secs(HOUR)))
    }

    #[test]
    fn a_reaction_without_a_min_interval_has_no_cooldown_and_is_always_over() {
        let free = Conditioned::always("what");
        assert!(!free.has_cooldown());
        assert!(hourly().has_cooldown());
        for last in [None, Some(at(99)), Some(at(100)), Some(at(5000))] {
            assert_eq!(free.cooldown(last, at(100)), Cooldown::Over, "{last:?}");
        }
    }

    #[test]
    fn a_reaction_that_never_ran_is_over() {
        assert_eq!(hourly().cooldown(None, at(0)), Cooldown::Over);
    }

    #[test]
    fn within_the_interval_it_waits_until_the_last_run_plus_the_interval() {
        let hour = i64::try_from(HOUR).unwrap();
        let until = Cooldown::Until(at(1000 + hour));
        assert_eq!(hourly().cooldown(Some(at(1000)), at(1000)), until);
        assert_eq!(hourly().cooldown(Some(at(1000)), at(999 + hour)), until);
        assert_eq!(
            hourly().cooldown(Some(at(1000)), at(1000 + hour)),
            Cooldown::Over,
            "the cooldown is over at its end"
        );
    }

    #[test]
    fn a_last_run_after_now_holds_until_the_real_time_passes_it_plus_the_interval() {
        let hour = i64::try_from(HOUR).unwrap();
        assert_eq!(
            hourly().cooldown(Some(at(5000)), at(1000)),
            Cooldown::Until(at(5000 + hour))
        );
    }

    #[test]
    fn a_name_is_made_of_the_resource_and_what_is_done_and_by_nothing_else() {
        let notify = CommandLine::new("notify", vec!["disk is low".into()]);
        let other = CommandLine::new("notify", vec!["disk".into(), "is low".into()]);
        let disk = alarm(GaugeId::Disk(DiskSlot::Main), Level::Warning);
        let swap = alarm(GaugeId::Swap, Level::Warning);
        let disk_key = ReactionKey::of(&disk, &notify);
        assert_eq!(disk_key, ReactionKey::of(&disk, &notify));
        assert_eq!(
            disk_key,
            ReactionKey::of(&disk, &DiskReaction::Command(notify.clone())),
            "every shape of a reaction names the same command alike"
        );
        assert_ne!(disk_key, ReactionKey::of(&swap, &notify));
        assert_ne!(
            disk_key,
            ReactionKey::of(&disk, &other),
            "where the words split is part of the name"
        );
        assert_ne!(ReactionKey::of(&disk, &DiskReaction::Clean), disk_key);
        assert_eq!(
            ReactionKey::of(&disk, &DiskReaction::Clean),
            ReactionKey::from_stored("disk/clean".into())
        );
    }

    fn alarm(gauge: GaugeId, level: Level) -> Alarm {
        Alarm { gauge, level }
    }

    #[test]
    fn a_name_has_the_level_unless_it_is_the_first_and_the_disk_name_when_it_is_added() {
        let data = GaugeId::Disk(DiskSlot::Named(DiskName::new("data").unwrap()));
        let cases = [
            (GaugeId::Disk(DiskSlot::Main), Level::Warning, "disk/clean"),
            (
                GaugeId::Disk(DiskSlot::Main),
                Level::Critical,
                "disk/critical/clean",
            ),
            (data.clone(), Level::Warning, "disk:data/clean"),
            (data, Level::Critical, "disk:data/critical/clean"),
        ];
        for (gauge, level, text) in cases {
            assert_eq!(
                ReactionKey::of(&alarm(gauge, level), &DiskReaction::Clean).as_str(),
                text
            );
        }
        let notify = CommandLine::new("notify", vec!["x".into()]);
        assert_eq!(
            ReactionKey::of(&alarm(GaugeId::Memory, Level::Critical), &notify).as_str(),
            "memory/critical/command/6:notify/1:x"
        );
        assert_eq!(
            ReactionKey::of(&alarm(GaugeId::Memory, Level::Warning), &notify).as_str(),
            "memory/command/6:notify/1:x",
            "what was stored before levels existed"
        );
    }

    #[test]
    fn a_limit_ends_that_long_after_the_start_and_no_limit_never() {
        assert_eq!(
            Limit::Within(secs(30)).deadline(at(100)),
            Deadline::At(at(130))
        );
        assert_eq!(Limit::None.deadline(at(100)), Deadline::Never);
    }

    #[test]
    fn a_limit_is_not_a_term_and_every_constructor_carries_it_on() {
        let limited = Conditioned::limited(1, None, Limit::Within(secs(5)));
        assert!(!limited.has_cooldown());
        assert_eq!(Conditioned::always(1).limit, Limit::None);
        assert_eq!(Conditioned::new(1, Some(secs(9))).limit, Limit::None);
        let mapped = limited.map(|n| n + 1);
        assert_eq!(mapped.what, 2);
        assert_eq!(mapped.limit, Limit::Within(secs(5)));
        assert_eq!(
            Conditioned::new(1, Some(secs(9)))
                .map(|n| n * 2)
                .min_interval,
            Some(secs(9))
        );
    }

    #[test]
    fn the_record_of_a_schedule_is_named_by_its_owner_alone() {
        let nightly = ScheduleName::new("nightly").unwrap();
        let key = ReactionKey::of_schedule(&nightly);
        assert_eq!(key, ReactionKey::from_stored("schedule:nightly".into()));
        assert_ne!(
            key,
            ReactionKey::of_schedule(&ScheduleName::new("other").unwrap())
        );
        assert_ne!(
            key.as_str(),
            ReactionKey::of(
                &alarm(GaugeId::Disk(DiskSlot::Main), Level::Warning),
                &DiskReaction::Clean
            )
            .as_str()
        );
    }

    #[cfg(feature = "infra")]
    #[test]
    fn a_record_an_earlier_version_wrote_with_what_it_waited_for_still_reads() {
        let old = r#"{"last_attempt_at":900,"waiting":{"kind":"Leases","since":800}}"#;
        let read: ReactionRecord = serde_json::from_str(old).unwrap();
        assert_eq!(read.last_attempt_at, Some(Timestamp::from_micros(900)));
        let bare: ReactionRecord = serde_json::from_str("{}").unwrap();
        assert_eq!(bare, ReactionRecord::default());
    }
}
