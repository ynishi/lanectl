//! The push rules: a command of the user's that the daemon runs for an event
//! of the daemon, and where the push loop starts.
//!
//! ```text
//!   an event of the daemon ──PushRules::for_event──> the rules whose kinds name it, in the order written
//!   one command of one rule ──> PushOutcome { Delivered | Failed(PushFailure) | Interrupted }
//!   a daemon that starts ──CursorAtStart::of──> Remove | PutAt(seq) | Keep
//! ```
//!
//! # Invariants
//!
//! - A [`PushedKind`] is a kind of an event of the daemon that
//!   [`WatchKind::push_standing`](super::watch::WatchKind::push_standing) says is
//!   [`Pushable`](PushStanding::Pushable):
//!   not the daemon's own start and stop, and not the event of a push that
//!   failed. [`PushRules::for_event`] asks the same function, and matches a
//!   kind as `log --kind` does ([`LogFilter::admits_watch_event`]).
//! - A rule has at least one kind and a time limit longer than zero.
//! - [`CursorAtStart::of`] is the one place that decides what a starting
//!   daemon does to the push cursor.
//!
//! # Errors
//!
//! [`NotPushable`] says why a kind cannot be pushed; [`InvalidPushRule`] says
//! what a rule lacks.

use thiserror::Error;

use super::history::{LogFilter, LogKind};
use super::ids::PushName;
use super::job::CommandLine;
use super::time::Span;
use super::watch::{ProgramSeen, PushFailure, PushStanding, Seq, WatchEvent};

/// A kind of event of the daemon that a push rule may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct PushedKind(LogKind);

/// Why a kind cannot be pushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NotPushable {
    /// It is the kind of an event of a job, not of the daemon.
    #[error("`{}` is the kind of an event of a job; only events of the daemon are pushed", .0.name())]
    ForAJob(LogKind),
    /// It is the daemon's own start or stop.
    #[error("`{}` is the daemon's own start or stop, which cannot be pushed", .0.name())]
    OwnLife(LogKind),
    /// It is the result of a push, and pushing it would make a loop.
    #[error("`{}` is the result of a push, and pushing it would make a loop", .0.name())]
    PushResult(LogKind),
}

impl PushedKind {
    /// The kind `kind`, when a rule may name it.
    ///
    /// # Errors
    ///
    /// [`NotPushable`] for the kind of an event of a job, and for one that
    /// [`WatchKind::push_standing`](super::watch::WatchKind::push_standing) does
    /// not call pushable.
    pub fn new(kind: LogKind) -> Result<Self, NotPushable> {
        let Some(watch) = kind.watch() else {
            return Err(NotPushable::ForAJob(kind));
        };
        match watch.push_standing() {
            PushStanding::Pushable => Ok(Self(kind)),
            PushStanding::OwnLife => Err(NotPushable::OwnLife(kind)),
            PushStanding::PushResult => Err(NotPushable::PushResult(kind)),
        }
    }

    /// The kind as the record names it.
    pub fn log_kind(self) -> LogKind {
        self.0
    }
}

/// What a push rule lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidPushRule {
    /// It names no kind.
    #[error("a rule needs at least one kind of event")]
    NoKinds,
    /// Its time limit is zero.
    #[error("the time limit must be longer than zero")]
    NoTimeout,
}

/// A command to run for the events of some kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct PushRule {
    name: PushName,
    kinds: Vec<PushedKind>,
    filter: LogFilter,
    argv: CommandLine,
    timeout: Span,
}

impl PushRule {
    /// A rule that runs `argv` for the events of `kinds`, for at most
    /// `timeout`.
    ///
    /// # Errors
    ///
    /// [`InvalidPushRule`] when there is no kind or the time limit is zero.
    pub fn new(
        name: PushName,
        kinds: Vec<PushedKind>,
        argv: CommandLine,
        timeout: Span,
    ) -> Result<Self, InvalidPushRule> {
        if kinds.is_empty() {
            return Err(InvalidPushRule::NoKinds);
        }
        if timeout == Span::from_micros(0) {
            return Err(InvalidPushRule::NoTimeout);
        }
        let filter = LogFilter {
            job: None,
            kinds: kinds.iter().map(|kind| kind.log_kind()).collect(),
        };
        Ok(Self {
            name,
            kinds,
            filter,
            argv,
            timeout,
        })
    }

    /// The rule's name.
    pub fn name(&self) -> &PushName {
        &self.name
    }

    /// The kinds of event it runs for, in the order written.
    pub fn kinds(&self) -> &[PushedKind] {
        &self.kinds
    }

    /// The command it runs.
    pub fn argv(&self) -> &CommandLine {
        &self.argv
    }

    /// How long the command may run.
    pub fn timeout(&self) -> Span {
        self.timeout
    }
}

/// The push rules of the settings, in the order written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushRules(Vec<PushRule>);

impl PushRules {
    /// The rules, in this order.
    pub fn new(rules: Vec<PushRule>) -> Self {
        Self(rules)
    }

    /// The rules, in the order written.
    pub fn all(&self) -> &[PushRule] {
        &self.0
    }

    /// The rules to run for `event`: every one whose kinds name its kind, in
    /// the order written. None for an event that cannot be pushed.
    pub fn for_event<'a>(&'a self, event: &'a WatchEvent) -> impl Iterator<Item = &'a PushRule> {
        let pushable = event.kind().push_standing() == PushStanding::Pushable;
        self.0
            .iter()
            .filter(move |rule| pushable && rule.filter.admits_watch_event(event))
    }
}

/// What a starting daemon does to the push cursor: the one decision.
///
/// The rule it keeps: a cursor is stored only when the daemon that started last
/// had rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorAtStart {
    /// The cursor is removed (nothing happens when there is none).
    Remove,
    /// The cursor is put at this place (the event of the start).
    PutAt(Seq),
    /// The cursor stays: the events recorded while no daemon ran are pushed.
    Keep,
}

impl CursorAtStart {
    /// What to do, given whether any rule is written, the cursor that is stored
    /// and the place of the event of the start. With no rule the cursor is
    /// removed, so a daemon that later has rules begins at its own start and
    /// does not push what was recorded while there were none; with rules and no
    /// cursor it is made at the start; with rules and a cursor it is left, so
    /// that what was recorded while the daemon was down is delivered.
    pub fn of(has_rules: bool, stored: Option<Seq>, started: Seq) -> Self {
        match (has_rules, stored) {
            (false, _) => Self::Remove,
            (true, Some(_)) => Self::Keep,
            (true, None) => Self::PutAt(started),
        }
    }
}

/// The program a daemon names itself by, for the commands it pushes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushExe {
    /// An absolute path: commands are told it.
    Named(String),
    /// The daemon could not name its program file (the path is empty or not
    /// absolute): commands are told nothing.
    Unnamed,
}

impl PushExe {
    /// The name of `program`, when it is an absolute path.
    pub fn of(program: &ProgramSeen) -> Self {
        let shown = program.shown.as_str();
        if !shown.is_empty() && std::path::Path::new(shown).is_absolute() {
            Self::Named(shown.to_owned())
        } else {
            Self::Unnamed
        }
    }
}

/// How the run of one command of one rule for one event ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// It ended with status 0 in time.
    Delivered,
    /// It could not be started, ended badly, or ran out of time; it is not
    /// tried again.
    Failed(PushFailure),
    /// The daemon was told to stop while it was started or running: whether
    /// it delivered is not known, and the event is delivered again by the next
    /// daemon.
    Interrupted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::ScheduleName;
    use crate::domain::testkit::{at, secs};
    use crate::domain::watch::{Mark, WatchKind};

    fn kind(text: &str) -> LogKind {
        LogKind::parse(text).unwrap()
    }

    fn rule(rule_name: &str, kinds: &[&str]) -> PushRule {
        PushRule::new(
            PushName::new(rule_name).unwrap(),
            kinds
                .iter()
                .map(|text| PushedKind::new(kind(text)).unwrap())
                .collect(),
            CommandLine::new("/abs/path/notify", Vec::new()),
            secs(30),
        )
        .unwrap()
    }

    fn skipped() -> WatchEvent {
        WatchEvent::schedule_busy(at(1), ScheduleName::new("free").unwrap())
    }

    #[test]
    fn a_kind_of_a_job_cannot_be_pushed() {
        assert_eq!(
            PushedKind::new(kind("job_queued")),
            Err(NotPushable::ForAJob(kind("job_queued")))
        );
    }

    #[test]
    fn the_daemon_s_own_life_and_the_result_of_a_push_cannot_be_pushed() {
        assert_eq!(
            PushedKind::new(kind("daemon_started")),
            Err(NotPushable::OwnLife(kind("daemon_started")))
        );
        assert_eq!(
            PushedKind::new(kind("daemon_stopped")),
            Err(NotPushable::OwnLife(kind("daemon_stopped")))
        );
        assert_eq!(
            PushedKind::new(kind("push_failed")),
            Err(NotPushable::PushResult(kind("push_failed")))
        );
    }

    #[test]
    fn every_other_kind_of_the_daemon_can_be_pushed() {
        for watch in WatchKind::ALL {
            let made = PushedKind::new(kind(watch.name()));
            assert_eq!(
                made.is_ok(),
                watch.push_standing() == PushStanding::Pushable,
                "{watch:?}"
            );
        }
    }

    #[test]
    fn a_rule_needs_a_kind_and_a_time_limit() {
        let argv = CommandLine::new("/abs/path/notify", Vec::new());
        let named = || PushName::new("tell").unwrap();
        assert_eq!(
            PushRule::new(named(), Vec::new(), argv.clone(), secs(1)),
            Err(InvalidPushRule::NoKinds)
        );
        let one = vec![PushedKind::new(kind("reaction_skipped")).unwrap()];
        assert_eq!(
            PushRule::new(named(), one, argv, Span::from_micros(0)),
            Err(InvalidPushRule::NoTimeout)
        );
    }

    #[test]
    fn every_rule_that_names_the_kind_is_returned_in_the_order_written() {
        let rules = PushRules::new(vec![
            rule("first", &["reaction_skipped"]),
            rule("other", &["space_removed"]),
            rule("third", &["space_removed", "reaction_skipped"]),
        ]);
        let event = skipped();
        let names: Vec<&str> = rules
            .for_event(&event)
            .map(|rule| rule.name().as_str())
            .collect();
        assert_eq!(names, ["first", "third"]);
    }

    #[test]
    fn no_rule_is_returned_for_an_event_that_cannot_be_pushed() {
        let rules = PushRules::new(vec![rule("first", &["reaction_skipped"])]);
        for event in [
            WatchEvent::DaemonStarted { at: at(1) },
            WatchEvent::DaemonStopped { at: at(1) },
            WatchEvent::PushFailed {
                at: at(1),
                seq: Seq::new(3),
                rule: PushName::new("first").unwrap(),
                why: PushFailure::EndUnknown,
            },
        ] {
            assert_eq!(rules.for_event(&event).count(), 0);
        }
    }

    #[test]
    fn the_cursor_at_a_start_is_removed_with_no_rule_put_with_no_cursor_and_kept_otherwise() {
        let started = Seq::new(9);
        let old = Some(Seq::new(2));
        assert_eq!(
            CursorAtStart::of(false, None, started),
            CursorAtStart::Remove
        );
        assert_eq!(
            CursorAtStart::of(false, old, started),
            CursorAtStart::Remove,
            "with no rule an old cursor is removed"
        );
        assert_eq!(
            CursorAtStart::of(true, None, started),
            CursorAtStart::PutAt(started)
        );
        assert_eq!(CursorAtStart::of(true, old, started), CursorAtStart::Keep);
    }

    #[test]
    fn a_program_is_named_only_by_an_absolute_path() {
        let seen = |shown: &str| ProgramSeen {
            shown: shown.to_owned(),
            mark: Mark::Unread,
        };
        assert_eq!(
            PushExe::of(&seen("/abs/path/bin/lanectl")),
            PushExe::Named("/abs/path/bin/lanectl".to_owned())
        );
        assert_eq!(PushExe::of(&seen("lanectl")), PushExe::Unnamed);
        assert_eq!(PushExe::of(&seen("./lanectl")), PushExe::Unnamed);
        assert_eq!(PushExe::of(&seen("")), PushExe::Unnamed);
    }
}
