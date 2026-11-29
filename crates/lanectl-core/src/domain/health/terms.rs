//! The terms a reaction runs under: when it may run, how often, and how a
//! reaction that did not run is remembered and said (rules R-F1 to R-F6).
//!
//! ```text
//!   Conditioned<R> { what: R, terms: ReactionTerms { when, min_interval }, limit: Limit }
//!        │
//!        │ admit(record, episode, now, quietness)         ReactionKey::of(alarm, what) names the record
//!        │                                                ReactionKey::of_schedule(name) names a schedule's
//!        ▼
//!   1. the clock stepped back (the last attempt is after now)? ──> count again from now: TooSoon
//!   2. min_interval set and shorter than the last attempt ago? ──> TooSoon { again_at }
//!   3. when = Quiet and the machine is Busy(why)?              ──> NotQuiet(why)
//!   4. otherwise                                               ──> Run   (the attempt is `now`)
//!
//!   Admitted { admission: Run | Skip(reason), record: the next ReactionRecord, notice: Say(reason) | Silent }
//!
//!   notice, for a Skip of some kind (TooSoon, Leases, Waiting, Cleaning, BuildsRunning, BuildsUnknown):
//!     Say     the record says it was not waiting, or waiting for another kind, or since before this
//!             shortage began, or since before this daemon started, or since after now
//!     Silent  otherwise: the same kind goes on, in the same shortage, in the same run of the daemon
//!   a Run clears the waiting
//! ```
//!
//! # Invariants
//!
//! - A reaction without terms ([`ReactionTerms::ALWAYS`], no interval) is
//!   [`ReactionTerms::is_unconditional`], and the one who runs reactions runs
//!   it without reading any fact, so a rule that never writes a term behaves as
//!   it did before terms existed.
//! - The order of the checks is fixed: the interval, then quietness. A reaction
//!   that is too soon is not asked whether the machine is quiet in its answer,
//!   so its reason is the interval.
//! - The time of an attempt is written only when the reaction runs (the
//!   attempt is the time it was started, or tried to be, so a program that
//!   cannot start still keeps to the interval). A reaction that did not run
//!   leaves the time as it was, so the next order tries again. The one
//!   exception is a clock that stepped back: the time is then moved to `now`,
//!   which counts the interval from the present and never runs the reaction
//!   sooner than the interval allows.
//! - A skip is said once for as long as its kind stays the same. The kind
//!   ([`SkipKind`]) is compared, never the number inside a reason (how many
//!   leases there are), so a count that moves does not make a new line. The
//!   four points where the saying starts again are all decided here: the
//!   reaction ran, the kind changed, a new shortage began
//!   ([`Episode::short_since`]) and the daemon started
//!   ([`Episode::daemon_started_at`]). A waiting that began after now (the clock
//!   stepped back) is a record of another time: it is said anew and moved to
//!   now.
//! - A [`Limit`] is not a term: a reaction with only a limit is still
//!   unconditional, reads no fact and keeps no record. It only says when the
//!   one who runs the reaction stops it ([`Limit::deadline`]).
//! - Nothing here reads a clock, a store or the queue: the record, the episode,
//!   the time and the quietness come in as values, and the next record comes
//!   out with the answer. Whoever calls it writes the record and the event.

use super::gauge_id::Alarm;
use super::order::{DiskReaction, Reaction, ReactionWhat, SkipReason};
use super::owner::ReactionOwner;
use super::quiet::Quietness;
use super::schedule::{ScheduleName, ScheduledReaction};
use crate::domain::job::CommandLine;
use crate::domain::queue::Deadline;
use crate::domain::time::{Span, Timestamp};

/// When a reaction may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// Whenever an order asks for it.
    Always,
    /// Only when the machine is quiet ([`Quietness::Quiet`]).
    Quiet,
}

impl When {
    /// Every condition.
    pub const ALL: [Self; 2] = [Self::Always, Self::Quiet];

    /// The name, as the settings write it and `config show` shows it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Quiet => "quiet",
        }
    }

    /// The condition a name says.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|when| when.name() == name)
    }

    /// The names, quoted, for a message that lists them.
    pub fn names_text() -> String {
        let quoted: Vec<String> = Self::ALL
            .iter()
            .map(|w| format!("\"{}\"", w.name()))
            .collect();
        quoted.join(" and ")
    }
}

/// The two conditions a reaction can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReactionTerms {
    /// When it may run.
    pub when: When,
    /// The least time between two attempts to start it; `None` for no limit.
    pub min_interval: Option<Span>,
}

impl ReactionTerms {
    /// No condition: it runs whenever an order asks for it.
    pub const ALWAYS: Self = Self {
        when: When::Always,
        min_interval: None,
    };

    /// Whether there is no condition at all, so that nothing needs to be read
    /// to decide.
    pub const fn is_unconditional(&self) -> bool {
        matches!(self.when, When::Always) && self.min_interval.is_none()
    }
}

/// How long one reaction may run (rule R-S10). It is not a term: it does not
/// decide whether the reaction runs, so a reaction with only a limit is still
/// [`ReactionTerms::is_unconditional`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// A reaction with the terms it runs under, and how long it may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conditioned<R> {
    /// What to do.
    pub what: R,
    /// The terms it runs under.
    pub terms: ReactionTerms,
    /// How long it may run.
    pub limit: Limit,
}

impl<R> Conditioned<R> {
    /// A reaction with no condition and no limit.
    pub const fn always(what: R) -> Self {
        Self {
            what,
            terms: ReactionTerms::ALWAYS,
            limit: Limit::None,
        }
    }

    /// A reaction under `terms`, with no limit.
    pub const fn new(what: R, terms: ReactionTerms) -> Self {
        Self {
            what,
            terms,
            limit: Limit::None,
        }
    }

    /// A reaction under `terms` that may run as long as `limit` says.
    pub const fn limited(what: R, terms: ReactionTerms, limit: Limit) -> Self {
        Self { what, terms, limit }
    }

    /// The same terms and limit on another reaction.
    pub fn map<'a, T>(&'a self, change: impl FnOnce(&'a R) -> T) -> Conditioned<T> {
        Conditioned {
            what: change(&self.what),
            terms: self.terms,
            limit: self.limit,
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
        }
    }
}

/// The name of a reaction: the resource it answers and what it does. Rewriting
/// what a reaction does makes another reaction, which starts without a record.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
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

/// What sort of reason kept a reaction from running. The saying of a skip is
/// once for each kind ([`SkipReason::kind`],
/// [`BusyWhy::kind`](super::BusyWhy::kind)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipKind {
    /// The interval since the last attempt is not over.
    TooSoon,
    /// Leases are active.
    Leases,
    /// Jobs are waiting.
    Waiting,
    /// A cleaning holds a workspace.
    Cleaning,
    /// A build runs.
    BuildsRunning,
    /// Whether a build runs could not be told.
    BuildsUnknown,
}

impl SkipKind {
    /// Every kind, in the order of the reasons.
    pub const ALL: [Self; 6] = [
        Self::TooSoon,
        Self::Leases,
        Self::Waiting,
        Self::Cleaning,
        Self::BuildsRunning,
        Self::BuildsUnknown,
    ];

    /// The kind a name says.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The kind's name, as it is stored and shown.
    pub const fn name(self) -> &'static str {
        match self {
            Self::TooSoon => "too_soon",
            Self::Leases => "leases",
            Self::Waiting => "waiting",
            Self::Cleaning => "cleaning",
            Self::BuildsRunning => "builds_running",
            Self::BuildsUnknown => "builds_unknown",
        }
    }
}

/// What a reaction was waiting for, and since when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiting {
    /// What sort of reason it was said for.
    pub kind: SkipKind,
    /// When it was first said.
    pub since: Timestamp,
}

/// What is kept of one reaction between orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReactionRecord {
    /// When it was last started, or tried to be, if ever.
    pub last_attempt_at: Option<Timestamp>,
    /// What it waits for now, if it does.
    pub waiting: Option<Waiting>,
}

/// The two moments that end the saying of a skip, because what came before is
/// another shortage or another run of the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Episode {
    /// When the shortage that made the order began.
    pub short_since: Timestamp,
    /// When the daemon that runs the order started.
    pub daemon_started_at: Timestamp,
}

/// Whether the reaction runs now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// Run it.
    Run,
    /// Leave it, for this reason.
    Skip(SkipReason),
}

/// Whether a skip is worth a line in the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// Say it, for this reason.
    Say(SkipReason),
    /// It was said already, and nothing began again.
    Silent,
}

/// What [`Conditioned::admit`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admitted {
    /// Run it or not.
    pub admission: Admission,
    /// The record after this decision.
    pub record: ReactionRecord,
    /// Whether to say it.
    pub notice: Notice,
}

impl<R> Conditioned<R> {
    /// Decides whether the reaction runs at `now`, and what is kept and said of
    /// it, as the module doc says.
    #[must_use]
    pub fn admit(
        &self,
        record: &ReactionRecord,
        episode: &Episode,
        now: Timestamp,
        quietness: &Quietness,
    ) -> Admitted {
        let mut next = *record;
        let Some(reason) = self.terms.refusal(&mut next, now, quietness) else {
            next.last_attempt_at = Some(now);
            next.waiting = None;
            return Admitted {
                admission: Admission::Run,
                record: next,
                notice: Notice::Silent,
            };
        };
        let notice = if says_again(record.waiting, reason, episode, now) {
            next.waiting = reason.kind().map(|kind| Waiting { kind, since: now });
            Notice::Say(reason)
        } else {
            Notice::Silent
        };
        Admitted {
            admission: Admission::Skip(reason),
            record: next,
            notice,
        }
    }
}

impl ReactionTerms {
    /// The reason the reaction may not run now, if there is one. The interval
    /// is checked first, then quietness. A clock that stepped back moves the
    /// time of the last attempt in `next` to `now`.
    fn refusal(
        &self,
        next: &mut ReactionRecord,
        now: Timestamp,
        quietness: &Quietness,
    ) -> Option<SkipReason> {
        if let (Some(interval), Some(last)) = (self.min_interval, next.last_attempt_at) {
            if last > now {
                next.last_attempt_at = Some(now);
                return Some(SkipReason::TooSoon {
                    again_at: now.saturating_add(interval),
                });
            }
            if now.since(last) < interval {
                return Some(SkipReason::TooSoon {
                    again_at: last.saturating_add(interval),
                });
            }
        }
        match (self.when, quietness) {
            (When::Quiet, Quietness::Busy(why)) => Some(SkipReason::NotQuiet(*why)),
            (When::Quiet | When::Always, Quietness::Quiet) | (When::Always, Quietness::Busy(_)) => {
                None
            }
        }
    }
}

/// Whether a skip of `reason` is said, given what the record says it waited
/// for.
fn says_again(
    waiting: Option<Waiting>,
    reason: SkipReason,
    episode: &Episode,
    now: Timestamp,
) -> bool {
    let Some(waiting) = waiting else {
        return true;
    };
    reason.kind() != Some(waiting.kind)
        || waiting.since < episode.short_since
        || waiting.since < episode.daemon_started_at
        || waiting.since > now
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{DiskName, DiskSlot, GaugeId, Level};
    use super::super::quiet::BusyWhy;
    use super::*;
    use crate::domain::testkit::{at, secs};

    const HOUR: u64 = 3600;

    fn quiet_only() -> ReactionTerms {
        ReactionTerms {
            when: When::Quiet,
            min_interval: None,
        }
    }

    fn every_hour(when: When) -> ReactionTerms {
        ReactionTerms {
            when,
            min_interval: Some(secs(HOUR)),
        }
    }

    fn episode() -> Episode {
        Episode {
            short_since: at(100),
            daemon_started_at: at(50),
        }
    }

    fn waiting(kind: SkipKind, since: i64) -> Option<Waiting> {
        Some(Waiting {
            kind,
            since: at(since),
        })
    }

    fn record(last: Option<i64>, waiting: Option<Waiting>) -> ReactionRecord {
        ReactionRecord {
            last_attempt_at: last.map(at),
            waiting,
        }
    }

    fn admit(
        terms: ReactionTerms,
        record: &ReactionRecord,
        now: i64,
        quietness: Quietness,
    ) -> Admitted {
        Conditioned::new("what", terms).admit(record, &episode(), at(now), &quietness)
    }

    #[test]
    fn a_reaction_without_terms_is_unconditional_and_any_other_is_not() {
        assert!(ReactionTerms::ALWAYS.is_unconditional());
        assert!(Conditioned::always(1).terms.is_unconditional());
        assert!(!quiet_only().is_unconditional());
        assert!(!every_hour(When::Always).is_unconditional());
    }

    #[test]
    fn a_reaction_that_may_run_runs_and_its_attempt_is_now() {
        let busy = Quietness::Busy(BusyWhy::Leases(1));
        let cases = [
            (ReactionTerms::ALWAYS, record(None, None), busy),
            (quiet_only(), record(None, None), Quietness::Quiet),
            (
                every_hour(When::Quiet),
                record(Some(200), None),
                Quietness::Quiet,
            ),
            (
                every_hour(When::Always),
                record(Some(200), waiting(SkipKind::TooSoon, 300)),
                busy,
            ),
        ];
        for (terms, before, quietness) in cases {
            let done = admit(
                terms,
                &before,
                200 + 2 * i64::try_from(HOUR).unwrap(),
                quietness,
            );
            assert_eq!(done.admission, Admission::Run, "{terms:?}");
            assert_eq!(done.notice, Notice::Silent);
            assert_eq!(
                done.record,
                record(Some(200 + 2 * i64::try_from(HOUR).unwrap()), None),
                "the attempt is now and the waiting is over"
            );
        }
    }

    #[test]
    fn the_first_skip_of_a_kind_is_said_and_starts_the_waiting() {
        let why = BusyWhy::Leases(2);
        let done = admit(quiet_only(), &record(None, None), 120, Quietness::Busy(why));
        assert_eq!(done.admission, Admission::Skip(SkipReason::NotQuiet(why)));
        assert_eq!(done.notice, Notice::Say(SkipReason::NotQuiet(why)));
        assert_eq!(done.record, record(None, waiting(SkipKind::Leases, 120)));
    }

    #[test]
    fn the_same_kind_goes_on_without_a_word_whatever_its_number() {
        let before = record(None, waiting(SkipKind::Leases, 120));
        let done = admit(
            quiet_only(),
            &before,
            180,
            Quietness::Busy(BusyWhy::Leases(5)),
        );
        assert_eq!(
            done.admission,
            Admission::Skip(SkipReason::NotQuiet(BusyWhy::Leases(5)))
        );
        assert_eq!(done.notice, Notice::Silent);
        assert_eq!(done.record, before, "nothing changes");
    }

    #[test]
    fn another_kind_is_said_and_the_waiting_moves_to_it() {
        let before = record(None, waiting(SkipKind::Leases, 120));
        let done = admit(
            quiet_only(),
            &before,
            180,
            Quietness::Busy(BusyWhy::BuildsUnknown),
        );
        assert_eq!(
            done.notice,
            Notice::Say(SkipReason::NotQuiet(BusyWhy::BuildsUnknown))
        );
        assert_eq!(
            done.record,
            record(None, waiting(SkipKind::BuildsUnknown, 180))
        );
    }

    #[test]
    fn a_waiting_from_before_this_shortage_or_this_daemon_is_said_again() {
        let busy = Quietness::Busy(BusyWhy::Waiting(1));
        // The shortage began at 100: a waiting since 90 is from the one before.
        let earlier_shortage = record(None, waiting(SkipKind::Waiting, 90));
        let done = admit(quiet_only(), &earlier_shortage, 130, busy);
        assert!(matches!(done.notice, Notice::Say(_)));
        assert_eq!(done.record, record(None, waiting(SkipKind::Waiting, 130)));
        // The daemon started at 50, and this shortage at 10.
        let earlier_daemon = Conditioned::new("what", quiet_only()).admit(
            &record(None, waiting(SkipKind::Waiting, 40)),
            &Episode {
                short_since: at(10),
                daemon_started_at: at(50),
            },
            at(130),
            &busy,
        );
        assert!(matches!(earlier_daemon.notice, Notice::Say(_)));
        // A waiting that began when the shortage did is of the same one.
        let same = admit(
            quiet_only(),
            &record(None, waiting(SkipKind::Waiting, 100)),
            130,
            busy,
        );
        assert_eq!(same.notice, Notice::Silent);
    }

    #[test]
    fn within_the_interval_it_is_too_soon_until_the_last_attempt_plus_the_interval() {
        let before = record(Some(1000), None);
        let done = admit(every_hour(When::Always), &before, 1500, Quietness::Quiet);
        let again_at = at(1000 + i64::try_from(HOUR).unwrap());
        assert_eq!(
            done.admission,
            Admission::Skip(SkipReason::TooSoon { again_at })
        );
        assert_eq!(done.notice, Notice::Say(SkipReason::TooSoon { again_at }));
        assert_eq!(
            done.record,
            record(Some(1000), waiting(SkipKind::TooSoon, 1500)),
            "the attempt is not moved by a skip"
        );
        let at_the_end = admit(
            every_hour(When::Always),
            &before,
            1000 + i64::try_from(HOUR).unwrap(),
            Quietness::Quiet,
        );
        assert_eq!(
            at_the_end.admission,
            Admission::Run,
            "the interval is over at its end"
        );
    }

    #[test]
    fn the_interval_is_checked_before_quietness() {
        let before = record(Some(1000), None);
        let done = admit(
            every_hour(When::Quiet),
            &before,
            1500,
            Quietness::Busy(BusyWhy::Leases(1)),
        );
        assert!(matches!(
            done.admission,
            Admission::Skip(SkipReason::TooSoon { .. })
        ));
    }

    #[test]
    fn a_skip_for_the_interval_then_for_quietness_is_a_new_kind_and_is_said() {
        let before = record(Some(1000), waiting(SkipKind::TooSoon, 1500));
        let done = admit(
            every_hour(When::Quiet),
            &before,
            1000 + i64::try_from(HOUR).unwrap() + 1,
            Quietness::Busy(BusyWhy::Cleaning(1)),
        );
        assert_eq!(
            done.admission,
            Admission::Skip(SkipReason::NotQuiet(BusyWhy::Cleaning(1)))
        );
        assert!(matches!(done.notice, Notice::Say(_)));
    }

    #[test]
    fn an_attempt_after_now_counts_the_interval_again_from_now() {
        // The clock stepped back: the last attempt is at 5000 and it is 1000.
        let before = record(Some(5000), None);
        let done = admit(every_hour(When::Always), &before, 1000, Quietness::Quiet);
        let again_at = at(1000 + i64::try_from(HOUR).unwrap());
        assert_eq!(
            done.admission,
            Admission::Skip(SkipReason::TooSoon { again_at })
        );
        assert_eq!(
            done.record.last_attempt_at,
            Some(at(1000)),
            "the record is put right"
        );
    }

    #[test]
    fn a_waiting_after_now_is_said_anew_and_moved_to_now() {
        let before = record(None, waiting(SkipKind::Leases, 9000));
        let done = admit(
            quiet_only(),
            &before,
            1000,
            Quietness::Busy(BusyWhy::Leases(1)),
        );
        assert!(matches!(done.notice, Notice::Say(_)));
        assert_eq!(done.record, record(None, waiting(SkipKind::Leases, 1000)));
    }

    #[test]
    fn a_reaction_that_asks_nothing_of_quietness_runs_when_busy() {
        let done = admit(
            every_hour(When::Always),
            &record(None, None),
            10,
            Quietness::Busy(BusyWhy::BuildsRunning(3)),
        );
        assert_eq!(done.admission, Admission::Run);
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
        let limited = Conditioned::limited(1, ReactionTerms::ALWAYS, Limit::Within(secs(5)));
        assert!(limited.terms.is_unconditional());
        assert_eq!(Conditioned::always(1).limit, Limit::None);
        assert_eq!(Conditioned::new(1, quiet_only()).limit, Limit::None);
        let mapped = limited.map(|n| n + 1);
        assert_eq!(mapped.what, 2);
        assert_eq!(mapped.limit, Limit::Within(secs(5)));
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

    #[test]
    fn every_kind_has_one_name() {
        let mut names: Vec<&str> = SkipKind::ALL.iter().map(|kind| kind.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SkipKind::ALL.len());
    }
}
