//! Reactions that run on a schedule: when one is due, what it orders, and in
//! which order a round hands orders on (rules R-S1 to R-S5, R-S7 and R-S8).
//!
//! ```text
//!   Schedule { name, cadence, timeout, run: [ScheduledReaction] }
//!        │ due(record, now)                       record = first seen, and last started if ever
//!        ▼                                       next = origin + every, or the first time of day after origin
//!   Due::Now { since }   next is not after now   (origin = last started, else first seen)
//!   Due::At(time)        next is after now
//!        │ Schedule::order(since)  ──> ScheduledOrder   (a ReactionOrder::Scheduled)
//!        ▼
//!   RoundOrders::of(alerts, schedules) ──> next: the alert's order of the highest rank, or else the
//!                                              one schedule due longest;  held: the schedules left out
//!        │ the round hands `next` on
//!        ├─ an alert     taken, or cut the running order short, or left: the next round makes it again
//!        └─ a schedule   taken, or not:  ScheduleRounds::busy(name, since) ──> said once for the same due;
//!                                        it stays due and is offered again at the next round
//! ```
//!
//! # Invariants
//!
//! - A [`ScheduleName`] is not empty and holds no control character, `:` or
//!   `/`, so the name of its owner and of its record cannot be taken for a
//!   resource's.
//! - A [`Schedule`] has a [`Cadence`]: an interval longer than zero, or a
//!   [`TimeOfDay`] once a day. Its time limit is longer than zero and it has at
//!   least one reaction: a schedule that could never run, or never end, is not
//!   a value. It has no condition besides its cadence: it is a timer, and what
//!   it runs when it is due is the settings' choice. Its reactions carry no
//!   cooldown of their own: the cadence is the schedule's.
//! - [`Schedule::due`] is the one place that says when a schedule is due. Its
//!   origin is the time it was last started, or else the time it was first
//!   seen, so a restart of the daemon does not move it. An interval schedule
//!   is due at the origin plus the interval; a daily one at the first time of
//!   day after the origin, so the days that were missed make one run and not
//!   one for each. A clock that stepped back puts the origin after now, and
//!   the schedule is due again when the real time passes that moment: it never
//!   runs sooner than its interval after the origin, or before the first time
//!   of day after it, and a large step back stops it for as long.
//! - A [`ScheduledOrder`] is made by [`Schedule::order`] and by nothing else: its
//!   fields are private to this module, so neither the use cases nor the tests
//!   put one together. (The orders of an alert are still made by
//!   [`GaugeState::assess`](super::GaugeState::assess) and kept so by the docs.)
//! - [`RoundOrders::of`] is the one place that says in which order a round
//!   hands orders on: the order of the highest [`OrderRank`] of the alerts'
//!   orders of the round and the schedules that are due. An alert outranks
//!   every schedule, so a schedule goes only in a round with no alert's order,
//!   and then the one that fell due longest ago (ties by name). The channel to
//!   the reaction loop holds one order, so the schedules that are due together
//!   go one a round; a schedule that was left out is not said to be busy, stays
//!   due and is offered again in the next round.
//! - Only a schedule is ever said to be busy ([`ScheduleRounds::busy`]): an
//!   alert's order that finds the loop busy is made again at the next round
//!   while its level is short, so there is nothing to say. A schedule that
//!   could not be handed on stays due and is offered again at the next round.
//!   A schedule that a more pressing order cut short while it ran is not run
//!   again at once: it waits for its next period, since its start was written
//!   before its first step.
//! - [`ScheduleRounds`] remembers only which schedule was said to be busy for
//!   which due moment, so that is said once. It forgets a schedule that is no
//!   longer due, and all of them when the daemon restarts.
//! - Nothing here reads a clock or a store: the record and the time come in as
//!   values.

use std::collections::BTreeMap;

use thiserror::Error;

use super::order::{
    DoKind, InvalidDo, NotHere, ProjectWithoutWorktrees, Reaction, ReactionOrder,
    census_takes_no_words, clean_takes_no_words, command_of, project_of, worktrees_take_no_words,
};
use super::rank::OrderRank;
use super::terms::{Conditioned, Limit, ReactionKey};
use super::time_of_day::TimeOfDay;
use crate::domain::cleanup::CleanScope;
use crate::domain::job::CommandLine;
use crate::domain::time::{Span, Timestamp};
use crate::domain::worktree::{InvalidProjectName, ProjectName};

/// Why a text is not the name of a schedule.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidScheduleName {
    /// The text was empty.
    #[error("a schedule name must not be empty")]
    Empty,
    /// The text held a control character, `:` or `/`.
    #[error("a schedule name must not contain {found:?}")]
    BadChar {
        /// The first character that is not allowed.
        found: char,
    },
}

/// The name of a schedule, unique among the schedules of the settings. It is
/// how the record, the events and `status` say which schedule.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct ScheduleName(String);

impl ScheduleName {
    /// Checks `raw` and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidScheduleName`] when `raw` is empty or holds a control
    /// character, `:` or `/`.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidScheduleName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidScheduleName::Empty);
        }
        if let Some(found) = raw
            .chars()
            .find(|c| c.is_control() || matches!(c, ':' | '/'))
        {
            return Err(InvalidScheduleName::BadChar { found });
        }
        Ok(Self(raw))
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ScheduleName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One thing a schedule does when it is due.
///
/// It is a type of its own, apart from the disk rule's
/// [`DiskReaction`](super::DiskReaction): that one cleans the volume that ran
/// short and only the disk rule carries it, this one cleans every volume, as
/// `lanectl clean` does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ScheduledReaction {
    /// Run this command, as the user lanectl runs as.
    Command(CommandLine),
    /// Clean the workspaces on every volume, as `lanectl clean` does, in the
    /// mode the settings give (`cleanup.mode`).
    CleanAll,
    /// Remove the unused worktrees of this project, or of every project, as
    /// `lanectl worktrees` does, in each project's own mode. A project that
    /// the settings do not have is refused when the settings are read.
    Worktrees(Option<ProjectName>),
    /// Take a census of the disk: what no holding of the ledger accounts for is
    /// recorded, and the transcripts and logs that are over their caps are
    /// warned about. It only reads.
    Census,
}

impl ScheduledReaction {
    /// What a step of a schedule may do: the one place this is decided.
    pub(crate) fn here(kind: DoKind) -> Result<PendingStep, NotHere> {
        match kind {
            DoKind::Command => Ok(PendingStep::new(|argv, project| {
                project_of(DoKind::Command, project).map_err(RefusedStep::Project)?;
                let line = command_of(argv).map_err(RefusedStep::Words)?;
                Ok(Self::Command(line))
            })),
            DoKind::Clean => Ok(PendingStep::new(|argv, project| {
                project_of(DoKind::Clean, project).map_err(RefusedStep::Project)?;
                clean_takes_no_words(argv).map_err(RefusedStep::Words)?;
                Ok(Self::CleanAll)
            })),
            DoKind::Worktrees => Ok(PendingStep::new(|argv, project| {
                let project =
                    project_of(DoKind::Worktrees, project).map_err(RefusedStep::Project)?;
                worktrees_take_no_words(argv).map_err(RefusedStep::Words)?;
                let project = project
                    .map(ProjectName::new)
                    .transpose()
                    .map_err(RefusedStep::ProjectName)?;
                Ok(Self::Worktrees(project))
            })),
            DoKind::Census => Ok(PendingStep::new(|argv, project| {
                project_of(DoKind::Census, project).map_err(RefusedStep::Project)?;
                census_takes_no_words(argv).map_err(RefusedStep::Words)?;
                Ok(Self::Census)
            })),
        }
    }

    /// The kind of thing it does.
    pub const fn kind(&self) -> DoKind {
        match self {
            Self::Command(_) => DoKind::Command,
            Self::CleanAll => DoKind::Clean,
            Self::Worktrees(_) => DoKind::Worktrees,
            Self::Census => DoKind::Census,
        }
    }
}

/// The way to build the step of a kind a schedule allows, from the words of an
/// `argv` and the text of a `project`. Only [`ScheduledReaction::here`] makes
/// one.
#[derive(Debug)]
pub(crate) struct PendingStep {
    build: BuildStep,
}

/// What builds a step from the words of an `argv` and the text of a `project`.
type BuildStep = fn(Option<Vec<String>>, Option<String>) -> Result<ScheduledReaction, RefusedStep>;

impl PendingStep {
    /// Carries `build`; private, so only this module makes one.
    const fn new(build: BuildStep) -> Self {
        Self { build }
    }

    /// The step an entry makes. It is checked in this order: the project goes
    /// only with a removal of worktrees, then the words of the `argv`, then the
    /// name of the project.
    ///
    /// # Errors
    ///
    /// [`RefusedStep`] saying which part of the entry is wrong.
    pub(crate) fn build(
        self,
        argv: Option<Vec<String>>,
        project: Option<String>,
    ) -> Result<ScheduledReaction, RefusedStep> {
        (self.build)(argv, project)
    }
}

/// Which part of a step of a schedule is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RefusedStep {
    /// A project beside a kind that does not remove worktrees.
    Project(ProjectWithoutWorktrees),
    /// The words of the `argv` do not fit the kind.
    Words(InvalidDo),
    /// The project is not a name.
    ProjectName(InvalidProjectName),
}

/// Why a schedule cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidSchedule {
    /// The interval was zero.
    #[error("the interval must be longer than zero")]
    NoInterval,
    /// The time limit was zero.
    #[error("the time limit must be longer than zero")]
    NoTimeout,
    /// The list of reactions was empty.
    #[error("a schedule must run at least one reaction")]
    NothingToRun,
}

/// How often a schedule runs: at a fixed interval, or once a day at a time of
/// day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Cadence {
    /// Every so long after the origin.
    Every(Span),
    /// At this time of day, in its offset from UTC.
    Daily(TimeOfDay),
}

impl Cadence {
    /// The length of one run to the next, at the longest: the interval, or one
    /// day.
    pub const fn period(&self) -> Span {
        match self {
            Self::Every(every) => *every,
            Self::Daily(_) => Span::from_secs(SECS_PER_DAY),
        }
    }
}

/// The length of a day, which is the period of a daily schedule.
const SECS_PER_DAY: u64 = 86_400;

/// A reaction that runs every so often.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Schedule {
    name: ScheduleName,
    cadence: Cadence,
    timeout: Span,
    run: Vec<ScheduledReaction>,
}

/// What is kept of one schedule: when it was first seen in the settings by a
/// daemon, and when it was last started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleRecord {
    /// When a daemon first found the schedule in its settings.
    pub first_seen_at: Timestamp,
    /// When it was last started, if it ever was.
    pub last_started_at: Option<Timestamp>,
}

/// Whether a schedule is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    /// It is due, and has been since `since`.
    Now {
        /// The moment it fell due: its origin plus its interval, or the first
        /// time of day after its origin.
        since: Timestamp,
    },
    /// It is not due before this moment.
    At(Timestamp),
}

impl Schedule {
    /// A schedule that runs `run` as `cadence` says, each reaction for at most
    /// `timeout`.
    ///
    /// # Errors
    ///
    /// [`InvalidSchedule`] when the interval of `cadence` or `timeout` is zero
    /// or `run` is empty.
    pub fn new(
        name: ScheduleName,
        cadence: Cadence,
        timeout: Span,
        run: Vec<ScheduledReaction>,
    ) -> Result<Self, InvalidSchedule> {
        if matches!(cadence, Cadence::Every(every) if every.as_micros() == 0) {
            return Err(InvalidSchedule::NoInterval);
        }
        if timeout.as_micros() == 0 {
            return Err(InvalidSchedule::NoTimeout);
        }
        if run.is_empty() {
            return Err(InvalidSchedule::NothingToRun);
        }
        Ok(Self {
            name,
            cadence,
            timeout,
            run,
        })
    }

    /// The name.
    pub fn name(&self) -> &ScheduleName {
        &self.name
    }

    /// How often it runs.
    pub const fn cadence(&self) -> Cadence {
        self.cadence
    }

    /// How long each of its reactions may run.
    pub const fn timeout(&self) -> Span {
        self.timeout
    }

    /// What it does, in order.
    pub fn run(&self) -> &[ScheduledReaction] {
        &self.run
    }

    /// The name of its record.
    pub fn key(&self) -> ReactionKey {
        ReactionKey::of_schedule(&self.name)
    }

    /// Whether it is due at `now`, as the module doc says.
    pub fn due(&self, record: &ScheduleRecord, now: Timestamp) -> Due {
        let origin = record.last_started_at.unwrap_or(record.first_seen_at);
        let at = match self.cadence {
            Cadence::Every(every) => origin.saturating_add(every),
            Cadence::Daily(time) => time.next_after(origin),
        };
        if at <= now {
            Due::Now { since: at }
        } else {
            Due::At(at)
        }
    }

    /// The order a schedule that fell due at `since` makes. Only this makes
    /// one.
    pub fn order(&self, since: Timestamp) -> ScheduledOrder {
        ScheduledOrder {
            name: self.name.clone(),
            since,
            timeout: self.timeout,
            run: self.run.clone(),
        }
    }
}

/// What a schedule that is due asks to be done. It is made by
/// [`Schedule::order`] and by nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledOrder {
    name: ScheduleName,
    since: Timestamp,
    timeout: Span,
    run: Vec<ScheduledReaction>,
}

impl ScheduledOrder {
    /// The schedule that made the order.
    pub fn name(&self) -> &ScheduleName {
        &self.name
    }

    /// When the schedule fell due.
    pub const fn since(&self) -> Timestamp {
        self.since
    }

    /// The commands of the order, in order; its cleaning is not one.
    pub fn commands(&self) -> Vec<&CommandLine> {
        self.run
            .iter()
            .filter_map(|step| match step {
                ScheduledReaction::Command(line) => Some(line),
                ScheduledReaction::CleanAll
                | ScheduledReaction::Worktrees(_)
                | ScheduledReaction::Census => None,
            })
            .collect()
    }

    /// What the order asks to be done, in order. No step has a cooldown of its
    /// own, and each has the schedule's time limit.
    pub fn reactions(&self) -> Vec<Conditioned<Reaction<'_>>> {
        self.run
            .iter()
            .map(|step| {
                let what = match step {
                    ScheduledReaction::Command(line) => Reaction::Command(line),
                    ScheduledReaction::CleanAll => Reaction::Clean(CleanScope::All),
                    ScheduledReaction::Worktrees(project) => Reaction::Worktrees(project.as_ref()),
                    ScheduledReaction::Census => Reaction::Census,
                };
                Conditioned::limited(what, None, Limit::Within(self.timeout))
            })
            .collect()
    }

    /// The record the start of the whole schedule is written to: the
    /// schedule's own.
    pub fn whole(&self) -> ReactionKey {
        ReactionKey::of_schedule(&self.name)
    }
}

/// The one order a round hands on, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handed {
    /// The alert's order of the highest rank of the round.
    Alert(ReactionOrder),
    /// The order of the schedule that fell due longest ago.
    Schedule(ScheduledOrder),
    /// No alert ordered anything and no schedule is due.
    Nothing,
}

/// What a round hands on, and what it leaves for the next round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundOrders {
    /// The order to hand on.
    pub next: Handed,
    /// The schedules that were left out: because an alert goes first, or
    /// because another schedule that fell due earlier does. Read by the tests
    /// and the debugging log only; nothing remembers them, and each is a
    /// candidate again in the next round.
    pub held: Vec<ScheduleName>,
}

impl RoundOrders {
    /// What a round hands on: of the alerts' orders of the round and the
    /// schedules that are due, the one of the highest [`OrderRank`]. Every
    /// alert outranks every schedule, so a schedule goes only when no alert
    /// ordered anything, and then the one that fell due longest ago (the
    /// earliest `since`; the first name when they fell due together). The other
    /// schedules are held, and all of them when an alert goes. The alerts that
    /// do not go are left: the next round makes their orders again while their
    /// levels are short. The channel to the reaction loop holds one order, so
    /// handing on more would only make the rest look busy.
    pub fn of(alerts: Vec<ReactionOrder>, mut candidates: Vec<ScheduledOrder>) -> Self {
        candidates.sort_by(|a, b| (a.since(), a.name()).cmp(&(b.since(), b.name())));
        let mut ordered = candidates.into_iter();
        let best = alerts
            .into_iter()
            .max_by_key(|order| OrderRank::of(&order.owner()));
        let (next, left_out) = match (best, ordered.next()) {
            (Some(alert), schedule) => (Handed::Alert(alert), schedule),
            (None, Some(order)) => (Handed::Schedule(order), None),
            (None, None) => (Handed::Nothing, None),
        };
        Self {
            next,
            held: left_out
                .into_iter()
                .chain(ordered)
                .map(|order| order.name().clone())
                .collect(),
        }
    }
}

/// What the round of the health check remembers about its schedules, between
/// rounds: for which due moment each was handed on or said to be busy. It
/// holds nothing back (a schedule that is due is a candidate at every round);
/// it only keeps a line from being said twice. It lives in the slow loop and
/// is lost when the daemon ends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleRounds {
    said_busy: BTreeMap<ScheduleName, Timestamp>,
}

impl ScheduleRounds {
    /// Nothing is remembered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remembers that the order of `name`, due since `since`, was handed on.
    /// Until it starts, the schedule stays due and finds the loop busy with
    /// its own order: that is not worth a line.
    pub fn sent(&mut self, name: &ScheduleName, since: Timestamp) {
        self.said_busy.insert(name.clone(), since);
    }

    /// Remembers that the order of `name`, due since `since`, could not be
    /// handed on, and answers whether that is worth a line: it is, once for
    /// the same due moment. The schedule stays due and is offered again at the
    /// next round.
    pub fn busy(&mut self, name: &ScheduleName, since: Timestamp) -> bool {
        let said = self.said_busy.get(name) == Some(&since);
        self.said_busy.insert(name.clone(), since);
        !said
    }

    /// Forgets every schedule that is not [`Due::Now`] in `dues`, which lists
    /// each schedule of the settings with its due: one that ran is not due any
    /// more, and one the settings no longer have is not listed.
    pub fn keep_due(&mut self, dues: &[(&ScheduleName, Due)]) {
        self.said_busy.retain(|name, _| {
            dues.iter()
                .any(|(listed, due)| *listed == name && matches!(due, Due::Now { .. }))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{at, secs};

    const HOUR: u64 = 3600;

    fn name(text: &str) -> ScheduleName {
        ScheduleName::new(text).unwrap()
    }

    fn command(program: &str) -> ScheduledReaction {
        ScheduledReaction::Command(CommandLine::new(program, vec!["--now".into()]))
    }

    fn schedule(text: &str, every: u64) -> Schedule {
        Schedule::new(
            name(text),
            Cadence::Every(secs(every)),
            secs(60),
            vec![command("free")],
        )
        .unwrap()
    }

    /// A schedule that runs daily at `hour`:00 at `offset_minutes` from UTC.
    fn daily(text: &str, hour: u8, offset_minutes: i16) -> Schedule {
        Schedule::new(
            name(text),
            Cadence::Daily(TimeOfDay::new(hour, 0, offset_minutes).unwrap()),
            secs(60),
            vec![command("free")],
        )
        .unwrap()
    }

    fn record(first: i64, last: Option<i64>) -> ScheduleRecord {
        ScheduleRecord {
            first_seen_at: at(first),
            last_started_at: last.map(at),
        }
    }

    fn alarm(gauge: super::super::GaugeId, level: super::super::Level) -> super::super::Alarm {
        super::super::Alarm { gauge, level }
    }

    fn alert_at(alarm: super::super::Alarm) -> super::super::ReactionOrder {
        super::super::ReactionOrder::Other {
            alarm,
            since: at(1),
            commands: vec![Conditioned::always(CommandLine::new("notify", vec![]))],
        }
    }

    /// The orders the alerts of these alarms made in a round.
    fn ordered(alarms: Vec<super::super::Alarm>) -> Vec<ReactionOrder> {
        alarms.into_iter().map(alert_at).collect()
    }

    fn words(w: &[&str]) -> Option<Vec<String>> {
        Some(w.iter().map(|s| (*s).to_owned()).collect())
    }

    fn step(kind: DoKind) -> PendingStep {
        ScheduledReaction::here(kind).unwrap()
    }

    #[test]
    fn the_second_step_of_a_schedule_makes_the_step_of_its_kind() {
        let project = || Some("web".to_owned());
        let made = [
            (
                DoKind::Command,
                step(DoKind::Command).build(words(&["free", "--now"]), None),
                ScheduledReaction::Command(CommandLine::new("free", vec!["--now".into()])),
            ),
            (
                DoKind::Clean,
                step(DoKind::Clean).build(None, None),
                ScheduledReaction::CleanAll,
            ),
            (
                DoKind::Worktrees,
                step(DoKind::Worktrees).build(None, None),
                ScheduledReaction::Worktrees(None),
            ),
            (
                DoKind::Worktrees,
                step(DoKind::Worktrees).build(None, project()),
                ScheduledReaction::Worktrees(Some(ProjectName::new("web").unwrap())),
            ),
            (
                DoKind::Census,
                step(DoKind::Census).build(None, None),
                ScheduledReaction::Census,
            ),
        ];
        for (kind, built, expected) in made {
            let built = built.unwrap();
            assert_eq!(built, expected);
            assert_eq!(built.kind(), kind);
        }
    }

    #[test]
    fn a_step_that_is_refused_says_which_part_of_the_entry_is_wrong() {
        let refused =
            |kind, argv, project: Option<&str>| step(kind).build(argv, project.map(str::to_owned));
        assert_eq!(
            refused(DoKind::Command, None, None),
            Err(RefusedStep::Words(InvalidDo::CommandWithoutArgv))
        );
        assert_eq!(
            refused(DoKind::Command, words(&[]), None),
            Err(RefusedStep::Words(InvalidDo::CommandWithEmptyArgv))
        );
        assert_eq!(
            refused(DoKind::Clean, words(&["x"]), None),
            Err(RefusedStep::Words(InvalidDo::CleanWithArgv))
        );
        assert_eq!(
            refused(DoKind::Worktrees, words(&["x"]), None),
            Err(RefusedStep::Words(InvalidDo::WorktreesWithArgv))
        );
        assert_eq!(
            refused(DoKind::Census, words(&["x"]), None),
            Err(RefusedStep::Words(InvalidDo::CensusWithArgv))
        );
        assert_eq!(
            refused(DoKind::Census, None, Some("web")),
            Err(RefusedStep::Project(ProjectWithoutWorktrees))
        );
        assert_eq!(
            refused(DoKind::Command, words(&["x"]), Some("web")),
            Err(RefusedStep::Project(ProjectWithoutWorktrees))
        );
    }

    #[test]
    fn a_step_is_checked_for_its_project_then_its_words_then_the_name_of_its_project() {
        let refused = |kind, argv, project: &str| {
            step(kind)
                .build(argv, Some(project.to_owned()))
                .unwrap_err()
        };
        assert_eq!(
            refused(DoKind::Clean, None, "web"),
            RefusedStep::Project(ProjectWithoutWorktrees)
        );
        assert_eq!(
            refused(DoKind::Clean, words(&["x"]), "not a name"),
            RefusedStep::Project(ProjectWithoutWorktrees),
            "the project first, though the words are wrong too"
        );
        assert_eq!(
            refused(DoKind::Worktrees, words(&["x"]), "not a name"),
            RefusedStep::Words(InvalidDo::WorktreesWithArgv),
            "the words before the name"
        );
        assert!(matches!(
            refused(DoKind::Worktrees, None, "not a name"),
            RefusedStep::ProjectName(_)
        ));
    }

    #[test]
    fn a_name_is_not_empty_and_has_no_control_character_colon_or_slash() {
        for good in ["free-disk", "a b", "日本語", "x.y_z"] {
            assert_eq!(ScheduleName::new(good).unwrap().as_str(), good);
        }
        assert_eq!(ScheduleName::new(""), Err(InvalidScheduleName::Empty));
        for (bad, found) in [("a:b", ':'), ("a/b", '/'), ("a\nb", '\n'), ("\t", '\t')] {
            assert_eq!(
                ScheduleName::new(bad),
                Err(InvalidScheduleName::BadChar { found }),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_schedule_needs_an_interval_a_limit_and_something_to_run() {
        let make = |every, timeout, run| {
            Schedule::new(name("s"), Cadence::Every(secs(every)), secs(timeout), run)
        };
        assert!(make(1, 1, vec![ScheduledReaction::CleanAll]).is_ok());
        assert_eq!(
            make(0, 1, vec![ScheduledReaction::CleanAll]),
            Err(InvalidSchedule::NoInterval)
        );
        assert_eq!(
            make(1, 0, vec![ScheduledReaction::CleanAll]),
            Err(InvalidSchedule::NoTimeout)
        );
        assert_eq!(make(1, 1, Vec::new()), Err(InvalidSchedule::NothingToRun));
    }

    #[test]
    fn it_is_due_an_interval_after_the_last_start_or_else_after_it_was_first_seen() {
        let every = 100;
        let s = schedule("s", every);
        // (first seen, last started, now, due)
        let cases = [
            (1000, None, 1000, Due::At(at(1100))),
            (1000, None, 1099, Due::At(at(1100))),
            (1000, None, 1100, Due::Now { since: at(1100) }),
            (1000, None, 5000, Due::Now { since: at(1100) }),
            (1000, Some(4000), 4050, Due::At(at(4100))),
            (1000, Some(4000), 4100, Due::Now { since: at(4100) }),
            // The last start counts, not the first sighting.
            (0, Some(4000), 1100, Due::At(at(4100))),
        ];
        for (first, last, now, due) in cases {
            assert_eq!(
                s.due(&record(first, last), at(now)),
                due,
                "{first} {last:?} {now}"
            );
        }
    }

    #[test]
    fn a_clock_that_stepped_back_does_not_make_it_due_sooner() {
        let s = schedule("s", 100);
        // Started at 9000, the clock is at 1000 now: due only once the time
        // passes 9100 again.
        assert_eq!(s.due(&record(0, Some(9000)), at(1000)), Due::At(at(9100)));
        assert_eq!(
            s.due(&record(0, Some(9000)), at(9100)),
            Due::Now { since: at(9100) }
        );
    }

    #[test]
    fn a_daily_schedule_is_due_at_the_first_time_of_day_after_its_origin() {
        const H: i64 = 3600;
        const DAY: i64 = 24 * H;
        let s = daily("s", 3, 0);
        // First seen at 10:00 with the time at 03:00: tomorrow's 03:00.
        assert_eq!(
            s.due(&record(10 * H, None), at(10 * H)),
            Due::At(at(DAY + 3 * H))
        );
        // Started yesterday at 03:00, now it is 05:00 today: due since 03:00.
        assert_eq!(
            s.due(&record(0, Some(3 * H)), at(DAY + 5 * H)),
            Due::Now {
                since: at(DAY + 3 * H)
            }
        );
        // Not due before the time of day, and due at it.
        assert_eq!(
            s.due(&record(0, Some(3 * H)), at(DAY + 3 * H - 1)),
            Due::At(at(DAY + 3 * H))
        );
        assert_eq!(
            s.due(&record(0, Some(3 * H)), at(DAY + 3 * H)),
            Due::Now {
                since: at(DAY + 3 * H)
            }
        );
    }

    #[test]
    fn a_daily_schedule_that_missed_days_is_due_once_since_the_first_time_after_its_origin() {
        const H: i64 = 3600;
        const DAY: i64 = 24 * H;
        let s = daily("s", 3, 0);
        // Last started on day 0 at 03:00, now it is day 3 at 05:00: one run,
        // due since the 03:00 after the start.
        assert_eq!(
            s.due(&record(0, Some(3 * H)), at(3 * DAY + 5 * H)),
            Due::Now {
                since: at(DAY + 3 * H)
            }
        );
    }

    #[test]
    fn a_daily_schedule_is_read_in_its_offset() {
        // 03:00 at +09:00 is 18:00 UTC of the day before.
        let s = daily("s", 3, 540);
        assert_eq!(
            s.due(&record(0, None), at(0)),
            Due::At(at(18 * 3600)),
            "0:00 UTC is 09:00 local: the time of day is tomorrow's, 18:00 UTC"
        );
        assert_eq!(
            s.due(&record(0, None), at(18 * 3600)),
            Due::Now {
                since: at(18 * 3600)
            }
        );
    }

    #[test]
    fn a_clock_that_stepped_back_does_not_make_a_daily_schedule_due_sooner() {
        let s = daily("s", 3, 0);
        let day = 86_400;
        // Started on day 4 at 03:00, the clock is at day 1 now: due only once
        // the time passes the 03:00 of day 5.
        assert_eq!(
            s.due(&record(0, Some(4 * day + 3 * 3600)), at(day)),
            Due::At(at(5 * day + 3 * 3600))
        );
    }

    #[test]
    fn the_period_of_a_cadence_is_its_interval_or_one_day() {
        assert_eq!(Cadence::Every(secs(300)).period(), secs(300));
        let daily = Cadence::Daily(TimeOfDay::new(3, 0, 0).unwrap());
        assert_eq!(daily.period(), secs(86_400));
    }

    #[test]
    fn the_order_of_a_schedule_carries_its_name_and_due_moment_and_a_limit_on_every_step() {
        let s = Schedule::new(
            name("free-disk"),
            Cadence::Every(secs(HOUR)),
            secs(1800),
            vec![command("free"), ScheduledReaction::CleanAll],
        )
        .unwrap();
        let order = s.order(at(77));
        assert_eq!(order.name(), s.name());
        assert_eq!(order.since(), at(77));
        assert_eq!(
            order.commands(),
            [&CommandLine::new("free", vec!["--now".into()])]
        );
        let steps = order.reactions();
        assert_eq!(steps.len(), 2);
        for step in &steps {
            assert!(!step.has_cooldown(), "no cooldown of its own");
            assert_eq!(step.limit, Limit::Within(secs(1800)));
        }
        assert!(matches!(steps[1].what, Reaction::Clean(CleanScope::All)));
        assert_eq!(order.whole(), s.key());
    }

    #[test]
    fn a_round_hands_the_order_of_the_highest_rank_on_and_holds_the_schedules_it_leaves() {
        use super::super::{DiskSlot, GaugeId, Level};
        let disk = GaugeId::Disk(DiskSlot::Main);
        let a = schedule("a", 10).order(at(5));
        let b = schedule("b", 10).order(at(6));
        let c = schedule("c", 10).order(at(4));
        let a_too = schedule("a", 10).order(at(6));
        let warning = alarm(GaugeId::Swap, Level::Warning);
        let critical = alarm(disk, Level::Critical);
        let alert_of = |alarm: &super::super::Alarm| Handed::Alert(alert_at(alarm.clone()));
        // (alerts of the round, schedules due, what goes, the schedules held)
        let cases = [
            (vec![], vec![], Handed::Nothing, vec![]),
            (vec![], vec![a.clone()], Handed::Schedule(a.clone()), vec![]),
            // Two due at once: only the one due longest goes, the other waits.
            (
                vec![],
                vec![b.clone(), a.clone()],
                Handed::Schedule(a.clone()),
                vec!["b"],
            ),
            // Three: the earliest first, the rest held in the order they fell due.
            (
                vec![],
                vec![a.clone(), b.clone(), c.clone()],
                Handed::Schedule(c.clone()),
                vec!["a", "b"],
            ),
            // A tie goes by name.
            (
                vec![],
                vec![b.clone(), a_too.clone()],
                Handed::Schedule(a_too.clone()),
                vec!["b"],
            ),
            // An alert goes before every schedule, which all wait.
            (
                vec![warning.clone()],
                vec![a, b],
                alert_of(&warning),
                vec!["a", "b"],
            ),
            (
                vec![critical.clone()],
                vec![c, a_too],
                alert_of(&critical),
                vec!["c", "a"],
            ),
            // Of two alerts the more pressing goes; the other is made again next round.
            (
                vec![warning.clone(), critical.clone()],
                vec![],
                alert_of(&critical),
                vec![],
            ),
        ];
        for (alerts, candidates, next, held) in cases {
            let round = RoundOrders::of(ordered(alerts), candidates);
            assert_eq!(round.next, next);
            let held_names: Vec<&str> = round.held.iter().map(ScheduleName::as_str).collect();
            assert_eq!(held_names, held);
        }
    }

    #[test]
    fn a_schedule_that_was_not_handed_on_is_said_busy_once_per_due_moment() {
        let s = schedule("s", HOUR);
        let mut rounds = ScheduleRounds::new();
        assert!(rounds.busy(s.name(), at(100)), "the first time is said");
        assert!(!rounds.busy(s.name(), at(100)));
        assert!(!rounds.busy(s.name(), at(100)));
        assert!(
            rounds.busy(s.name(), at(9000)),
            "another due moment is said anew"
        );
    }

    #[test]
    fn a_schedule_that_was_handed_on_is_not_said_busy_for_the_same_due_moment() {
        let s = schedule("s", HOUR);
        let mut rounds = ScheduleRounds::new();
        rounds.sent(s.name(), at(100));
        assert!(!rounds.busy(s.name(), at(100)), "busy with its own order");
        assert!(
            rounds.busy(s.name(), at(9000)),
            "another due moment is said"
        );
    }

    #[test]
    fn what_is_no_longer_due_is_forgotten() {
        let (a, b) = (name("a"), name("b"));
        let mut rounds = ScheduleRounds::new();
        assert!(rounds.busy(&a, at(1)));
        assert!(rounds.busy(&b, at(1)));
        let now = Due::Now { since: at(1) };
        // a is listed but not due any more; b is due.
        rounds.keep_due(&[(&a, Due::At(at(9))), (&b, now)]);
        assert!(
            rounds.busy(&a, at(1)),
            "a was forgotten, so it is said again"
        );
        assert!(!rounds.busy(&b, at(1)), "b was kept");
        // c is due but was never remembered; a and b are not listed any more.
        let c = name("c");
        rounds.keep_due(&[(&c, now)]);
        assert_eq!(rounds, ScheduleRounds::new());
    }
}
