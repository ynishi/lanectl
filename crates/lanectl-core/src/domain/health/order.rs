//! What a shortage, or a schedule that fell due, asks for: the reactions a rule
//! carries and the order one alert turns them into.
//!
//! ```text
//!   StepRef of a Watched::Disk   (Reactions::Disk(&[Conditioned<DiskReaction>]))   ─┐
//!   StepRef of a Watched::Memory (Reactions::Commands(&[Conditioned<CommandLine>])) ─┼─ GaugeState::assess ──> ReactionOrder
//!   StepRef of a Watched::Swap   (Reactions::Commands(&[Conditioned<CommandLine>])) ─┘     (one per alert, first or repeated)
//!   Schedule { run: Vec<ScheduledReaction> } ── Schedule::order ──> ReactionOrder::Scheduled(ScheduledOrder)
//!
//!   ReactionOrder::Disk      { alarm, volume, since, reactions }   the volume comes from the reading that alerted
//!   ReactionOrder::Other     { alarm, since, commands }            `since` is when the shortage began
//!   ReactionOrder::Scheduled (ScheduledOrder)                      `since` is when the schedule fell due
//!   (an `alarm` is the gauge and the level whose alert it is)
//!
//!   ReactionOrder::owner()     ──> ReactionOwner::Gauge(alarm) | Schedule(name)
//!   ReactionOrder::reactions() ──> Conditioned<Reaction::Command(line) | Reaction::Clean(CleanScope)>
//!                                  (an alert's cleaning: the volume that ran short; a schedule's: all)
//!   ReactionOrder::plan()      ──> Plan { whole: question for the whole order, steps: [Step { what, limit, asks }] }
//! ```
//!
//! # Invariants
//!
//! - What may be done about a shortage depends on the resource, and the types
//!   say so: the disk rule carries [`DiskReaction`]s, the other rules carry
//!   command lines. A reaction that makes no sense for a resource cannot be
//!   written for it, so nothing has to refuse it at run time.
//! - An order of an alert is made by
//!   [`GaugeState::assess`](super::GaugeState::assess) and by nothing else, and
//!   an order of a schedule by [`Schedule::order`](super::Schedule::order) and by nothing else (the
//!   second is held by the type, the first by this text). Whoever runs an
//!   order does not build one.
//! - Which questions an order asks is decided by [`ReactionOrder::plan`] and
//!   by nothing else: an alert asks of each step that has terms, under the
//!   record of that step; a schedule asks once for all of its steps, under
//!   the record of the schedule, and its steps ask nothing. Whoever runs the
//!   order asks what the plan lists and does not look at the kind of the order.
//! - An order lists what to do, in order; the one who runs it takes each in
//!   turn and does not reorder or merge them. Each step carries the terms it
//!   runs under ([`Conditioned`]); whether it runs now is decided by
//!   [`Conditioned::admit`] and by nothing else.
//! - An order knows when the shortage it answers began, which only the state
//!   machine knows, so the saying of a skipped step can start again with a new
//!   shortage ([`Episode`](super::Episode)). Whoever runs the order does not
//!   put a time into it.
//! - Cleaning on a shortage is limited to the volume that ran short, and only
//!   a disk order can say so: [`ReactionOrder::reactions`] builds the
//!   [`CleanScope`] of a [`Reaction::Clean`] from the order's own volume, and
//!   nothing else makes a scope over a volume.

use super::gauge_id::Alarm;
use super::owner::ReactionOwner;
use super::quiet::BusyWhy;
use super::reading::VolumeName;
use super::schedule::ScheduledOrder;
use super::terms::{Conditioned, Limit, ReactionKey, SkipKind};
use crate::domain::cleanup::CleanScope;
use crate::domain::job::CommandLine;
use crate::domain::time::Timestamp;
use crate::domain::worktree::ProjectName;

/// One thing to do when the disk runs short.
///
/// It is a type of its own, not a [`CommandLine`], because the disk is the
/// only resource that has more to do about a shortage than to run a command:
/// removing build output makes sense for a disk and for nothing else. Keeping
/// the disk's reactions apart is what lets only the disk rule ever carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskReaction {
    /// Run this command, as the user lanectl runs as.
    Command(CommandLine),
    /// Clean the workspaces on the volume that ran short, as `lanectl clean`
    /// does, in the mode the settings give (`cleanup.mode`).
    Clean,
}

/// One step of an order, ready to be run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reaction<'a> {
    /// Run this command.
    Command(&'a CommandLine),
    /// Clean the workspaces within this scope.
    Clean(CleanScope),
    /// Remove the unused worktrees of this project, or of every project.
    Worktrees(Option<&'a ProjectName>),
}

/// What one alert asks to be done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReactionOrder {
    /// The disk of a volume is short.
    Disk {
        /// The disk and the level whose alert it is.
        alarm: Alarm,
        /// The volume the reading that alerted was about.
        volume: VolumeName,
        /// When the shortage began.
        since: Timestamp,
        /// What the disk rule says to do, in order, under which terms.
        reactions: Vec<Conditioned<DiskReaction>>,
    },
    /// Memory or swap is short.
    Other {
        /// The resource and the level whose alert it is.
        alarm: Alarm,
        /// When the shortage began.
        since: Timestamp,
        /// The commands the rule says to run, in order, under which terms.
        commands: Vec<Conditioned<CommandLine>>,
    },
    /// A schedule fell due. Only [`Schedule::order`](super::Schedule::order)
    /// makes one.
    Scheduled(ScheduledOrder),
}

impl From<ScheduledOrder> for ReactionOrder {
    fn from(order: ScheduledOrder) -> Self {
        Self::Scheduled(order)
    }
}

/// What a loop that runs an order asks, and in what order: the whole order
/// once (a schedule is one unit), and each step with the question it asks of
/// itself, if it asks any. Made by [`ReactionOrder::plan`]; whoever runs the
/// order follows it and does not decide which of the questions apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan<'a> {
    /// A question asked once before any step; `Skip` leaves every step. The
    /// record it is asked of is named by the key it carries.
    pub whole: Option<Conditioned<ReactionKey>>,
    /// The steps, in order.
    pub steps: Vec<Step<'a>>,
}

/// One step of a [`Plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step<'a> {
    /// What to do.
    pub what: Reaction<'a>,
    /// How long it may run.
    pub limit: Limit,
    /// The question the step asks of itself, with the name of its record;
    /// `None` for a step that runs without reading any fact.
    pub asks: Option<Conditioned<ReactionKey>>,
}

/// The kinds of thing a reaction does. Their names (`command`, `clean`) are
/// spelt here and nowhere else: the settings, the store, the keys of the
/// records and the output all take them from [`DoKind::name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoKind {
    /// Run a command.
    Command,
    /// Clean workspaces.
    Clean,
    /// Remove the unused worktrees of a project (a schedule's only; an alert
    /// of a resource cannot do it).
    Worktrees,
}

impl DoKind {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::Command, Self::Clean, Self::Worktrees];

    /// The name, as the settings write it and the store and output show it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Clean => "clean",
            Self::Worktrees => "worktrees",
        }
    }

    /// The kind a name says.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The names, quoted, for a message that lists them: `"command", "clean"
    /// and "worktrees"`.
    pub fn names_text() -> String {
        let quoted: Vec<String> = Self::ALL
            .iter()
            .map(|kind| format!("\"{}\"", kind.name()))
            .collect();
        match quoted.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            Some((last, _)) => last.clone(),
            None => String::new(),
        }
    }
}

/// What a reaction did, for the record of a time limit: a command with its
/// words, or the cleaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReactionWhat {
    /// A command.
    Command(CommandLine),
    /// A cleaning.
    Clean,
    /// The removal of unused worktrees: of this project, or of every one.
    Worktrees(Option<ProjectName>),
}

impl ReactionWhat {
    /// What `reaction` does. The one way a [`ReactionWhat`] is made from a
    /// reaction that runs.
    pub fn of(reaction: &Reaction<'_>) -> Self {
        match reaction {
            Reaction::Command(line) => Self::Command((*line).clone()),
            Reaction::Clean(_) => Self::Clean,
            Reaction::Worktrees(project) => Self::Worktrees((*project).cloned()),
        }
    }

    /// The kind of thing it was.
    pub const fn kind(&self) -> DoKind {
        match self {
            Self::Command(_) => DoKind::Command,
            Self::Clean => DoKind::Clean,
            Self::Worktrees(_) => DoKind::Worktrees,
        }
    }

    /// The project a removal of worktrees was for, when one was named.
    pub const fn project(&self) -> Option<&ProjectName> {
        match self {
            Self::Worktrees(Some(project)) => Some(project),
            Self::Command(_) | Self::Clean | Self::Worktrees(None) => None,
        }
    }

    /// The name, as it is stored and shown.
    pub const fn name(&self) -> &'static str {
        self.kind().name()
    }

    /// The command line, or `None` for the cleaning.
    pub const fn command(&self) -> Option<&CommandLine> {
        match self {
            Self::Command(line) => Some(line),
            Self::Clean | Self::Worktrees(_) => None,
        }
    }

    /// What a stored name and command line say: a command needs its line and
    /// a cleaning has none. `None` for any other name or any other pairing.
    pub fn from_stored(name: &str, command: Option<CommandLine>) -> Option<Self> {
        Self::from_stored_with(name, command, None)
    }

    /// Like [`from_stored`](Self::from_stored), with the project a stored
    /// removal of worktrees names. A project goes only with `worktrees`.
    pub fn from_stored_with(
        name: &str,
        command: Option<CommandLine>,
        project: Option<ProjectName>,
    ) -> Option<Self> {
        let words = command.map(|line| {
            let mut words = vec![line.program().to_owned()];
            words.extend(line.args().iter().cloned());
            words
        });
        let what = Self::from_parts(DoKind::from_name(name)?, words).ok()?;
        match (what, project) {
            (Self::Worktrees(_), project) => Some(Self::Worktrees(project)),
            (what, None) => Some(what),
            (_, Some(_)) => None,
        }
    }

    /// What a kind and the words of an `argv` say: a command needs words, the
    /// first being its program, and a cleaning takes none. The one place this
    /// rule is written; the settings and the store both read it.
    ///
    /// # Errors
    ///
    /// [`InvalidDo`] saying which way the words do not fit the kind.
    pub fn from_parts(kind: DoKind, argv: Option<Vec<String>>) -> Result<Self, InvalidDo> {
        match (kind, argv) {
            (DoKind::Command, Some(words)) => {
                let mut words = words.into_iter();
                let program = words.next().ok_or(InvalidDo::CommandWithEmptyArgv)?;
                Ok(Self::Command(CommandLine::new(program, words.collect())))
            }
            (DoKind::Command, None) => Err(InvalidDo::CommandWithoutArgv),
            (DoKind::Clean, None) => Ok(Self::Clean),
            (DoKind::Clean, Some(_)) => Err(InvalidDo::CleanWithArgv),
            (DoKind::Worktrees, None) => Ok(Self::Worktrees(None)),
            (DoKind::Worktrees, Some(_)) => Err(InvalidDo::WorktreesWithArgv),
        }
    }
}

/// How the words of an `argv` do not fit the kind of a reaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidDo {
    /// A command without an `argv`.
    #[error("a command needs an argv")]
    CommandWithoutArgv,
    /// A command whose `argv` has no word, so no program.
    #[error("a command needs a program: argv must name at least one word")]
    CommandWithEmptyArgv,
    /// A cleaning with an `argv`.
    #[error("a cleaning takes no argv")]
    CleanWithArgv,
    /// A removal of worktrees with an `argv`.
    #[error("a removal of worktrees takes no argv")]
    WorktreesWithArgv,
}

impl ReactionOrder {
    /// Who the order answers: the resource whose shortage it is, or the
    /// schedule that fell due.
    pub fn owner(&self) -> ReactionOwner {
        match self {
            Self::Disk { alarm, .. } | Self::Other { alarm, .. } => {
                ReactionOwner::Gauge(alarm.clone())
            }
            Self::Scheduled(order) => ReactionOwner::Schedule(order.name().clone()),
        }
    }

    /// When the shortage this order answers began, or when the schedule it
    /// answers fell due.
    pub fn since(&self) -> Timestamp {
        match self {
            Self::Disk { since, .. } | Self::Other { since, .. } => *since,
            Self::Scheduled(order) => order.since(),
        }
    }

    /// The commands of the order, in order. For the disk these are the
    /// [`DiskReaction::Command`]s; its cleanings are not commands.
    pub fn commands(&self) -> Vec<&CommandLine> {
        match self {
            Self::Disk { reactions, .. } => reactions
                .iter()
                .filter_map(|reaction| match &reaction.what {
                    DiskReaction::Command(line) => Some(line),
                    DiskReaction::Clean => None,
                })
                .collect(),
            Self::Other { commands, .. } => commands.iter().map(|step| &step.what).collect(),
            Self::Scheduled(order) => order.commands(),
        }
    }

    /// How an order is run: what is asked once, and for each step what is
    /// asked and what limit it has. An alert asks nothing of the whole, and a
    /// step asks only when it has terms; a schedule asks once, of its own
    /// record, and its steps ask nothing.
    pub fn plan(&self) -> Plan<'_> {
        let owner = self.owner();
        let steps = self
            .reactions()
            .into_iter()
            .map(|step| {
                let asks = match owner.alarm() {
                    Some(alarm) if !step.terms.is_unconditional() => Some(Conditioned::new(
                        ReactionKey::of(alarm, &step.what),
                        step.terms,
                    )),
                    Some(_) | None => None,
                };
                Step {
                    what: step.what,
                    limit: step.limit,
                    asks,
                }
            })
            .collect();
        let whole = match self {
            Self::Scheduled(order) => Some(order.whole()),
            Self::Disk { .. } | Self::Other { .. } => None,
        };
        Plan { whole, steps }
    }

    /// What the order asks to be done, in order, with the terms of each. A
    /// cleaning is limited to the volume of the reading that alerted, and a
    /// scheduled one is not.
    pub fn reactions(&self) -> Vec<Conditioned<Reaction<'_>>> {
        match self {
            Self::Scheduled(order) => order.reactions(),
            Self::Disk {
                volume, reactions, ..
            } => reactions
                .iter()
                .map(|reaction| {
                    reaction.map(|what| match what {
                        DiskReaction::Command(line) => Reaction::Command(line),
                        DiskReaction::Clean => Reaction::Clean(CleanScope::of_disk(volume.clone())),
                    })
                })
                .collect(),
            Self::Other { commands, .. } => commands
                .iter()
                .map(|command| command.map(Reaction::Command))
                .collect(),
        }
    }
}

/// Why an order, or one step of it, was not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The previous order was still running, or the place that holds the next
    /// one was full.
    Busy,
    /// The daemon was stopping.
    ShuttingDown,
    /// The step is not run before `again_at`: its `min_interval` since the last
    /// time it was started is not over.
    TooSoon {
        /// When the interval is over.
        again_at: Timestamp,
    },
    /// The step asks for a quiet machine, and the machine is not.
    NotQuiet(BusyWhy),
    /// What its terms ask could not be checked (a read or a write of the
    /// store failed), so the step was not run.
    Unchecked,
}

/// Which sort of [`SkipReason`] it is, without what it carries. The one place
/// the names of the reasons are spelt: the record, the output and the log all
/// take them from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipLabel {
    /// [`SkipReason::Busy`].
    Busy,
    /// [`SkipReason::ShuttingDown`].
    ShuttingDown,
    /// [`SkipReason::TooSoon`].
    TooSoon,
    /// [`SkipReason::NotQuiet`].
    NotQuiet,
    /// [`SkipReason::Unchecked`].
    Unchecked,
}

impl SkipLabel {
    /// Every label.
    pub const ALL: [Self; 5] = [
        Self::Busy,
        Self::ShuttingDown,
        Self::TooSoon,
        Self::NotQuiet,
        Self::Unchecked,
    ];

    /// The name, as it is stored and shown.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::ShuttingDown => "shutting_down",
            Self::TooSoon => "too_soon",
            Self::NotQuiet => "not_quiet",
            Self::Unchecked => "unchecked",
        }
    }

    /// The label a name says.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|label| label.name() == name)
    }
}

impl SkipReason {
    /// Which sort of reason this is.
    pub const fn label(&self) -> SkipLabel {
        match self {
            Self::Busy => SkipLabel::Busy,
            Self::ShuttingDown => SkipLabel::ShuttingDown,
            Self::TooSoon { .. } => SkipLabel::TooSoon,
            Self::NotQuiet(_) => SkipLabel::NotQuiet,
            Self::Unchecked => SkipLabel::Unchecked,
        }
    }

    /// What sort of reason this is, for the reasons a step can wait for:
    /// `None` for the reasons of a whole order.
    pub const fn kind(&self) -> Option<SkipKind> {
        match self {
            Self::Busy | Self::ShuttingDown | Self::Unchecked => None,
            Self::TooSoon { .. } => Some(SkipKind::TooSoon),
            Self::NotQuiet(why) => Some(why.kind()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{DiskSlot, GaugeId, Level};
    use super::super::quiet::BusyWhy;
    use super::super::terms::{ReactionTerms, When};
    use super::*;
    use crate::domain::testkit::{at, secs};

    fn line(program: &str) -> CommandLine {
        CommandLine::new(program, vec!["--now".into()])
    }

    fn disk_alarm(level: Level) -> Alarm {
        Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level,
        }
    }

    fn swap_alarm() -> Alarm {
        Alarm {
            gauge: GaugeId::Swap,
            level: Level::Warning,
        }
    }

    #[test]
    fn an_order_knows_the_resource_it_answers_and_lists_its_commands_in_order() {
        let disk = ReactionOrder::Disk {
            alarm: disk_alarm(Level::Warning),
            volume: VolumeName::new("/").unwrap(),
            since: at(7),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("first"))),
                Conditioned::always(DiskReaction::Command(line("second"))),
            ],
        };
        assert_eq!(disk.owner().alarm(), Some(&disk_alarm(Level::Warning)));
        assert_eq!(disk.since(), at(7));
        assert_eq!(disk.commands(), [&line("first"), &line("second")]);
        let swap = ReactionOrder::Other {
            alarm: swap_alarm(),
            since: at(9),
            commands: vec![Conditioned::always(line("third"))],
        };
        assert_eq!(swap.owner().alarm(), Some(&swap_alarm()));
        assert_eq!(swap.since(), at(9));
        assert_eq!(swap.commands(), [&line("third")]);
    }

    #[test]
    fn a_cleaning_of_a_disk_order_is_limited_to_the_volume_of_that_order_and_is_not_a_command() {
        let volume = VolumeName::new("/data").unwrap();
        let order = ReactionOrder::Disk {
            alarm: disk_alarm(Level::Warning),
            volume: volume.clone(),
            since: at(0),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("first"))),
                Conditioned::always(DiskReaction::Clean),
                Conditioned::always(DiskReaction::Command(line("second"))),
            ],
        };
        assert_eq!(order.commands(), [&line("first"), &line("second")]);
        let line_first = line("first");
        let line_second = line("second");
        let reactions = order.reactions();
        assert_eq!(reactions.len(), 3);
        assert_eq!(
            reactions.first().map(|step| &step.what),
            Some(&Reaction::Command(&line_first))
        );
        assert_eq!(
            reactions.get(2).map(|step| &step.what),
            Some(&Reaction::Command(&line_second))
        );
        let Some(Reaction::Clean(scope)) = reactions.get(1).map(|step| &step.what) else {
            panic!("the second step is a cleaning: {reactions:?}");
        };
        assert_eq!(scope.volume(), Some(&volume));
    }

    #[test]
    fn each_step_keeps_the_terms_it_was_written_with() {
        let quiet_hourly = ReactionTerms {
            when: When::Quiet,
            min_interval: Some(secs(3600)),
        };
        let order = ReactionOrder::Disk {
            alarm: disk_alarm(Level::Warning),
            volume: VolumeName::new("/").unwrap(),
            since: at(0),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("notify"))),
                Conditioned::new(DiskReaction::Clean, quiet_hourly),
            ],
        };
        let terms: Vec<ReactionTerms> = order.reactions().iter().map(|step| step.terms).collect();
        assert_eq!(terms, [ReactionTerms::ALWAYS, quiet_hourly]);
        let other = ReactionOrder::Other {
            alarm: Alarm {
                gauge: GaugeId::Memory,
                level: Level::Warning,
            },
            since: at(0),
            commands: vec![Conditioned::new(line("free"), quiet_hourly)],
        };
        assert_eq!(
            other.reactions().first().map(|step| step.terms),
            Some(quiet_hourly)
        );
    }

    fn scheduled(when: When) -> ReactionOrder {
        use super::super::schedule::{Schedule, ScheduleName, ScheduledReaction};
        Schedule::new(
            ScheduleName::new("free").unwrap(),
            secs(3600),
            when,
            secs(60),
            vec![
                ScheduledReaction::Command(line("first")),
                ScheduledReaction::CleanAll,
            ],
        )
        .unwrap()
        .order(at(5))
        .into()
    }

    #[test]
    fn a_scheduled_order_is_owned_by_its_schedule_and_cleans_every_volume() {
        let order = scheduled(When::Always);
        assert_eq!(order.owner().name(), "schedule:free");
        assert_eq!(order.since(), at(5));
        assert_eq!(order.commands(), [&line("first")]);
        let steps = order.reactions();
        let Some(Reaction::Clean(scope)) = steps.get(1).map(|step| &step.what) else {
            panic!("the second step is a cleaning: {steps:?}");
        };
        assert_eq!(scope.volume(), None, "not limited to a volume");
    }

    #[test]
    fn the_plan_of_an_alert_asks_of_each_step_that_has_terms_and_not_of_the_whole() {
        let hourly = ReactionTerms {
            when: When::Quiet,
            min_interval: Some(secs(3600)),
        };
        let order = ReactionOrder::Disk {
            alarm: disk_alarm(Level::Warning),
            volume: VolumeName::new("/").unwrap(),
            since: at(0),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("notify"))),
                Conditioned::limited(DiskReaction::Clean, hourly, Limit::Within(secs(9))),
            ],
        };
        let plan = order.plan();
        assert_eq!(plan.whole, None);
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[0].asks, None);
        assert_eq!(plan.steps[0].limit, Limit::None);
        assert_eq!(
            plan.steps[1].asks,
            Some(Conditioned::new(
                ReactionKey::of(&disk_alarm(Level::Warning), &DiskReaction::Clean),
                hourly
            ))
        );
        assert_eq!(plan.steps[1].limit, Limit::Within(secs(9)));
    }

    #[test]
    fn the_plan_of_a_critical_alert_asks_under_the_key_of_its_own_level() {
        let hourly = ReactionTerms {
            when: When::Quiet,
            min_interval: Some(secs(3600)),
        };
        let order = ReactionOrder::Disk {
            alarm: disk_alarm(Level::Critical),
            volume: VolumeName::new("/").unwrap(),
            since: at(0),
            reactions: vec![Conditioned::new(DiskReaction::Clean, hourly)],
        };
        let asks = order.plan().steps[0].asks.clone().map(|asks| asks.what);
        assert_eq!(
            asks.as_ref().map(ReactionKey::as_str),
            Some("disk/critical/clean")
        );
        assert_eq!(order.owner().name(), "disk critical");
    }

    #[test]
    fn a_limit_alone_is_no_term_so_the_step_asks_nothing() {
        let order = ReactionOrder::Other {
            alarm: swap_alarm(),
            since: at(0),
            commands: vec![Conditioned::limited(
                line("free"),
                ReactionTerms::ALWAYS,
                Limit::Within(secs(5)),
            )],
        };
        let plan = order.plan();
        assert_eq!(plan.steps[0].asks, None);
        assert_eq!(plan.steps[0].limit, Limit::Within(secs(5)));
    }

    #[test]
    fn the_plan_of_a_schedule_asks_once_for_the_whole_and_its_steps_ask_nothing() {
        for when in When::ALL {
            let order = scheduled(when);
            let plan = order.plan();
            let Some(whole) = plan.whole else {
                panic!("a schedule asks once");
            };
            assert_eq!(whole.what, ReactionKey::from_stored("schedule:free".into()));
            assert_eq!(whole.terms.when, when);
            assert_eq!(whole.terms.min_interval, None);
            assert!(plan.steps.iter().all(|step| step.asks.is_none()));
            assert!(
                plan.steps
                    .iter()
                    .all(|step| step.limit == Limit::Within(secs(60)))
            );
        }
    }

    #[test]
    fn a_kind_and_the_words_of_an_argv_make_a_reaction_or_say_how_they_do_not_fit() {
        let words = |w: &[&str]| Some(w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        assert_eq!(
            ReactionWhat::from_parts(DoKind::Command, words(&["free", "--now"])),
            Ok(ReactionWhat::Command(CommandLine::new(
                "free",
                vec!["--now".into()]
            )))
        );
        assert_eq!(
            ReactionWhat::from_parts(DoKind::Clean, None),
            Ok(ReactionWhat::Clean)
        );
        assert_eq!(
            ReactionWhat::from_parts(DoKind::Command, None),
            Err(InvalidDo::CommandWithoutArgv)
        );
        assert_eq!(
            ReactionWhat::from_parts(DoKind::Command, words(&[])),
            Err(InvalidDo::CommandWithEmptyArgv)
        );
        assert_eq!(
            ReactionWhat::from_parts(DoKind::Clean, words(&[])),
            Err(InvalidDo::CleanWithArgv),
            "an empty argv is still an argv"
        );
    }

    #[test]
    fn what_a_reaction_did_has_one_name_that_reads_back() {
        let first = line("first");
        let command = ReactionWhat::of(&Reaction::Command(&first));
        assert_eq!(command.name(), "command");
        assert_eq!(command.command(), Some(&first));
        assert_eq!(
            ReactionWhat::from_stored("command", Some(first.clone())),
            Some(command)
        );
        let clean = ReactionWhat::of(&Reaction::Clean(CleanScope::All));
        assert_eq!(clean.name(), "clean");
        assert_eq!(clean.command(), None);
        assert_eq!(ReactionWhat::from_stored("clean", None), Some(clean));
        for (name, command) in [
            ("clean", Some(first.clone())),
            ("command", None),
            ("run", None),
        ] {
            assert_eq!(ReactionWhat::from_stored(name, command), None, "{name}");
        }
    }

    #[test]
    fn every_label_has_one_name_that_reads_back() {
        for label in SkipLabel::ALL {
            assert_eq!(SkipLabel::from_name(label.name()), Some(label));
        }
        assert_eq!(SkipLabel::from_name("soon"), None);
        let reasons = [
            (SkipReason::Busy, "busy"),
            (SkipReason::ShuttingDown, "shutting_down"),
            (SkipReason::TooSoon { again_at: at(1) }, "too_soon"),
            (SkipReason::NotQuiet(BusyWhy::BuildsUnknown), "not_quiet"),
            (SkipReason::Unchecked, "unchecked"),
        ];
        for (reason, name) in reasons {
            assert_eq!(reason.label().name(), name);
        }
    }

    #[test]
    fn a_reason_a_step_waits_for_has_a_kind_and_a_reason_of_a_whole_order_has_none() {
        assert_eq!(SkipReason::Unchecked.kind(), None);
        assert_eq!(SkipReason::Busy.kind(), None);
        assert_eq!(SkipReason::ShuttingDown.kind(), None);
        assert_eq!(
            SkipReason::TooSoon { again_at: at(5) }.kind(),
            Some(SkipKind::TooSoon)
        );
        assert_eq!(
            SkipReason::NotQuiet(BusyWhy::Leases(3)).kind(),
            Some(SkipKind::Leases)
        );
    }
}
