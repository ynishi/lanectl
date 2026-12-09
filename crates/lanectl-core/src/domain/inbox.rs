//! Telling the owners who worked in a place that something happened there:
//! the notes in an inbox, who they are for, and the push rules that run a
//! command for an event of the daemon.
//!
//! ```text
//!   an event a use case records ──> Recorded { event, about }
//!        about = About::Nobody ──────────────> nothing more is written
//!        about = About::Group(group) ─────────> the owners who used the group (Used)
//!                                                 ──Addressees::of(used, now, lookback)──> BTreeSet<OwnerName>
//!                                                 ──> one Letter for each, unread
//!
//!   an event of the daemon ──PushRules::for_event──> the rules whose kinds name it, in the order written
//!   one command of one rule ──> PushOutcome { Delivered | Failed(PushFailure) | Interrupted }
//! ```
//!
//! # Invariants
//!
//! - Whether an event has addressees is said by the use case that makes it
//!   ([`About`]); who they are is [`Addressees::of`] and nothing else. A name
//!   lanectl gave a `run` that named no owner
//!   ([`OwnerStanding::Unnamed`](super::ids::OwnerStanding)) is never an
//!   addressee: nobody reads the inbox of that name. An owner counts when its
//!   last use of the place is no longer ago than the look-back (and a use that
//!   is later than now counts), and the same owner is one addressee, however
//!   many workspaces of the group it used.
//! - A [`Letter`] holds no words. What a note says is made from the event when
//!   it is read, so the event and its note cannot differ. A letter is unread
//!   or read at a time, never both.
//! - A [`PushedKind`] is a kind of an event of the daemon that
//!   [`WatchKind::push_standing`](super::watch::WatchKind::push_standing) says is
//!   [`Pushable`](PushStanding::Pushable):
//!   not the daemon's own start and stop, and not the event of a push that
//!   failed. [`PushRules::for_event`] asks the same function, and matches a
//!   kind as `log --kind` does ([`LogFilter::admits_watch_event`]).
//! - A rule has at least one kind and a time limit longer than zero.
//!
//! # Errors
//!
//! [`NotPushable`] says why a kind cannot be pushed; [`InvalidPushRule`] says
//! what a rule lacks.

use std::collections::BTreeSet;

use thiserror::Error;

use super::cleanup::WorkspaceGroup;
use super::history::{LogFilter, LogKind};
use super::ids::{OwnerName, OwnerStanding, PushName};
use super::job::CommandLine;
use super::time::{Span, Timestamp};
use super::watch::{ProgramSeen, PushFailure, PushStanding, Seq, WatchEvent};

/// Whom an event is about, which is whom it is written down for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum About {
    /// Nobody: the event is only recorded.
    Nobody,
    /// The owners who used a workspace of this group.
    Group(WorkspaceGroup),
}

/// An event to record, with whom it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    /// The event.
    pub event: WatchEvent,
    /// Whom it is about.
    pub about: About,
}

impl Recorded {
    /// An event that is about nobody.
    pub fn nobody(event: WatchEvent) -> Self {
        Self {
            event,
            about: About::Nobody,
        }
    }

    /// An event that is about the owners who used `group`.
    pub fn about_group(event: WatchEvent, group: WorkspaceGroup) -> Self {
        Self {
            event,
            about: About::Group(group),
        }
    }
}

/// An owner that had a job in a workspace of a group, and the last time it did
/// anything there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Used {
    /// Who.
    pub owner: OwnerName,
    /// The newest time any job of the owner in the group recorded.
    pub last: Timestamp,
}

/// The one decision of whom a note is written for.
#[derive(Debug, Clone, Copy)]
pub struct Addressees;

impl Addressees {
    /// The owners among `used` who are to be told: those that claimed their
    /// name, and used the group no longer ago than `lookback` before `now`.
    pub fn of(used: &[Used], now: Timestamp, lookback: Span) -> BTreeSet<OwnerName> {
        used.iter()
            .filter(|used| used.owner.standing() == OwnerStanding::Named)
            .filter(|used| now.since(used.last) <= lookback)
            .map(|used| used.owner.clone())
            .collect()
    }
}

/// Which note of an inbox, as the store numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct LetterId(i64);

impl LetterId {
    /// The note numbered `number`.
    pub const fn new(number: i64) -> Self {
        Self(number)
    }

    /// The number.
    pub const fn get(self) -> i64 {
        self.0
    }
}

/// Whether a letter was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum Read {
    /// Nobody read it.
    Unread,
    /// It was read at this time.
    ReadAt(Timestamp),
}

/// A note in the inbox of an owner: that something happened, which is an event
/// of the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Letter {
    /// Which note.
    pub id: LetterId,
    /// Whose inbox.
    pub to: OwnerName,
    /// The event it is about, with its place in the record.
    pub about: (Seq, WatchEvent),
    /// When the note was written.
    pub at: Timestamp,
    /// Whether it was read.
    pub read: Read,
}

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
///
/// The rule it keeps: a cursor is stored only when the daemon that started last
/// had rules.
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
    use crate::domain::cleanup::WorkspaceGroup;
    use crate::domain::ids::WorkspaceKey;
    use crate::domain::testkit::{at, name, secs};
    use crate::domain::watch::{Mark, WatchKind};
    use crate::domain::worktree::ProjectName;

    fn used(owner: OwnerName, last: i64) -> Used {
        Used {
            owner,
            last: at(last),
        }
    }

    const WEEK: u64 = 7 * 24 * 60 * 60;

    fn lookback() -> Span {
        secs(WEEK)
    }

    #[test]
    fn an_owner_that_used_the_place_inside_the_look_back_is_an_addressee() {
        let now = at(10_000_000);
        let inside = used(name("agent-a"), 10_000_000 - 100);
        assert_eq!(
            Addressees::of(&[inside], now, lookback()),
            BTreeSet::from([name("agent-a")])
        );
    }

    #[test]
    fn an_owner_that_used_the_place_before_the_look_back_is_not() {
        let now = at(10_000_000);
        let outside = used(name("agent-a"), 10_000_000 - WEEK as i64 - 1);
        assert!(Addressees::of(&[outside], now, lookback()).is_empty());
    }

    #[test]
    fn the_look_back_includes_its_boundary() {
        let now = at(10_000_000);
        let on_the_line = used(name("agent-a"), 10_000_000 - WEEK as i64);
        assert_eq!(
            Addressees::of(&[on_the_line], now, lookback()).len(),
            1,
            "a use exactly the look-back ago counts"
        );
    }

    #[test]
    fn a_use_later_than_now_counts() {
        let now = at(100);
        let ahead = used(name("agent-a"), 200);
        assert_eq!(Addressees::of(&[ahead], now, lookback()).len(), 1);
    }

    #[test]
    fn an_owner_that_used_two_workspaces_is_one_addressee() {
        let now = at(10_000_000);
        let twice = [
            used(name("agent-a"), 10_000_000 - 5),
            used(name("agent-a"), 10_000_000 - 50),
        ];
        assert_eq!(Addressees::of(&twice, now, lookback()).len(), 1);
    }

    #[test]
    fn the_name_lanectl_gives_a_run_is_not_an_addressee() {
        let now = at(10_000_000);
        let unnamed = Used {
            owner: OwnerName::unnamed_run(4242),
            last: at(10_000_000 - 5),
        };
        let named = used(name("agent-a"), 10_000_000 - 5);
        assert_eq!(
            Addressees::of(&[unnamed, named], now, lookback()),
            BTreeSet::from([name("agent-a")])
        );
    }

    #[test]
    fn nobody_having_used_the_place_means_no_addressee() {
        assert!(Addressees::of(&[], at(100), lookback()).is_empty());
    }

    #[test]
    fn two_owners_are_two_addressees_in_name_order() {
        let now = at(10_000_000);
        let both = [
            used(name("agent-b"), 10_000_000 - 1),
            used(name("agent-a"), 10_000_000 - 1),
        ];
        let names: Vec<String> = Addressees::of(&both, now, lookback())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(names, ["agent-a", "agent-b"]);
    }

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

    fn removed() -> WatchEvent {
        WatchEvent::WorktreeRemoved {
            at: at(1),
            project: ProjectName::new("webapp").unwrap(),
            path: "/abs/path/trees/a".to_owned(),
            branch: None,
        }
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
        let one = vec![PushedKind::new(kind("worktree_removed")).unwrap()];
        assert_eq!(
            PushRule::new(named(), one, argv, Span::from_micros(0)),
            Err(InvalidPushRule::NoTimeout)
        );
    }

    #[test]
    fn every_rule_that_names_the_kind_is_returned_in_the_order_written() {
        let rules = PushRules::new(vec![
            rule("first", &["worktree_removed"]),
            rule("other", &["workspace_kept"]),
            rule("third", &["workspace_kept", "worktree_removed"]),
        ]);
        let event = removed();
        let names: Vec<&str> = rules
            .for_event(&event)
            .map(|rule| rule.name().as_str())
            .collect();
        assert_eq!(names, ["first", "third"]);
    }

    #[test]
    fn no_rule_is_returned_for_an_event_that_cannot_be_pushed() {
        let rules = PushRules::new(vec![rule("first", &["worktree_removed"])]);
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

    #[test]
    fn a_group_and_an_event_make_a_recorded_thing_about_them() {
        let key = WorkspaceKey::new("/abs/path/trees/a").unwrap();
        let group = WorkspaceGroup::alone(key);
        let recorded = Recorded::about_group(removed(), group.clone());
        assert_eq!(recorded.about, About::Group(group));
        assert_eq!(Recorded::nobody(removed()).about, About::Nobody);
    }
}
