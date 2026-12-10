//! What a shortage, or a schedule that fell due, asks for: the reactions a rule
//! carries and the order one alert turns them into.
//!
//! ```text
//!   StepRef of a Watched::Disk   (Reactions::Disk(&[Conditioned<DiskReaction>]))   ─┐
//!   StepRef of a Watched::Memory (Reactions::Commands(&[Conditioned<CommandLine>])) ─┼─ GaugeState::assess ──> ReactionOrder
//!   StepRef of a Watched::Swap   (Reactions::Commands(&[Conditioned<CommandLine>])) ─┘     (one per round while the level is short)
//!   Schedule { run: Vec<ScheduledReaction> } ── Schedule::order ──> ReactionOrder::Scheduled(ScheduledOrder)
//!
//!   ReactionOrder::Disk      { alarm, volume, since, reactions }   the volume comes from the reading that alerted
//!   ReactionOrder::Other     { alarm, since, commands }            `since` is when the shortage began
//!   ReactionOrder::Scheduled (ScheduledOrder)                      `since` is when the schedule fell due
//!   (an `alarm` is the gauge and the level whose alert it is)
//!
//!   ReactionOrder::owner()     ──> ReactionOwner::Gauge(alarm) | Schedule(name)
//!   ReactionOrder::due(last_ran, now) ──> the order with only the reactions whose cooldown is over; None: none is
//!   ReactionOrder::reactions() ──> Conditioned<Reaction::Command(line) | Reaction::Clean(CleanScope)>
//!                                  (an alert's cleaning: the volume that ran short; a schedule's: all)
//!   ReactionOrder::plan()      ──> Plan { whole: the record a schedule's start is written to,
//!                                         steps: [Step { what, limit, asks: the cooldown and its record }] }
//! ```
//!
//! # Invariants
//!
//! - What may be done about a shortage depends on the resource, and the types
//!   say so: the disk rule carries [`DiskReaction`]s, the other rules carry
//!   command lines. A reaction that makes no sense for a resource cannot be
//!   written for it, so nothing has to refuse it at run time.
//! - What a place may do is decided once for each place, by its first step:
//!   `alert_here`, `DiskReaction::here` and `ScheduledReaction::here`, each one
//!   match over every [`DoKind`]. The first step gives a `Pending` (a
//!   `PendingStep` for a schedule) only for a kind the place allows, and
//!   neither is made anywhere else, so the second step (`build`, which reads
//!   the words of an `argv`) cannot be asked of a kind the place does not
//!   allow. `DoPlace::admitted` lists the kinds from
//!   the same first steps, so a message that lists them cannot differ from
//!   them.
//! - An order of an alert is made by
//!   [`GaugeState::assess`](super::GaugeState::assess) and by nothing else, and
//!   an order of a schedule by [`Schedule::order`](super::Schedule::order) and by nothing else (the
//!   second is held by the type, the first by this text). Whoever runs an
//!   order does not build one.
//! - Which records an order reads and writes is decided by
//!   [`ReactionOrder::plan`] and by nothing else: an alert's step that has a
//!   cooldown asks it of its own record and writes its start there; a schedule
//!   writes its start once, to the record of the schedule, and its steps ask
//!   nothing. Whoever runs the order follows the plan and does not look at the
//!   kind of the order.
//! - An order lists what to do, in order; the one who runs it takes each in
//!   turn and does not reorder or merge them. Each step carries its cooldown
//!   ([`Conditioned`]); whether that is over is decided by
//!   [`Conditioned::cooldown`] and by nothing else. [`ReactionOrder::due`]
//!   leaves out of an alert's order the steps whose cooldown is not over, and
//!   gives no order when none is left, so an order that would do nothing does
//!   not take the place of one that would.
//! - An order knows when the shortage it answers began, which only the state
//!   machine knows. Whoever runs the order does not put a time into it.
//! - Cleaning on a shortage is limited to the volume that ran short, and only
//!   a disk order can say so: [`ReactionOrder::reactions`] builds the
//!   [`CleanScope`] of a [`Reaction::Clean`] from the order's own volume, and
//!   nothing else makes a scope over a volume.

use super::gauge_id::Alarm;
use super::owner::ReactionOwner;
use super::reading::VolumeName;
use super::schedule::{ScheduledOrder, ScheduledReaction};
use super::terms::{Conditioned, Cooldown, Doing, Limit, ReactionKey};
use crate::domain::cleanup::CleanScope;
use crate::domain::job::CommandLine;
use crate::domain::names::named;
use crate::domain::time::Timestamp;
use crate::domain::worktree::ProjectName;

/// One thing to do when the disk runs short.
///
/// It is a type of its own, not a [`CommandLine`], because the disk is the
/// only resource that has more to do about a shortage than to run a command:
/// removing build output makes sense for a disk and for nothing else. Keeping
/// the disk's reactions apart is what lets only the disk rule ever carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum DiskReaction {
    /// Run this command, as the user lanectl runs as.
    Command(CommandLine),
    /// Clean the workspaces on the volume that ran short, as `lanectl clean`
    /// does, in the mode the settings give (`cleanup.mode`).
    Clean,
    /// Take a census of the disk, as the schedule's `census` does: what no
    /// holding of the ledger accounts for is recorded, so that a shortage of
    /// space comes with where it went. It only reads.
    Census,
}

impl DiskReaction {
    /// What an alert of the disk may do: the one place this is decided.
    pub(crate) fn here(kind: DoKind) -> Result<Pending<Self>, NotHere> {
        match kind {
            DoKind::Command => Ok(Pending::new(|argv| Ok(Self::Command(command_of(argv)?)))),
            DoKind::Clean => Ok(Pending::new(|argv| {
                clean_takes_no_words(argv)?;
                Ok(Self::Clean)
            })),
            DoKind::Census => Ok(Pending::new(|argv| {
                census_takes_no_words(argv)?;
                Ok(Self::Census)
            })),
            DoKind::Worktrees => Err(NotHere),
        }
    }

    /// The kind of thing it does.
    pub const fn kind(&self) -> DoKind {
        match self {
            Self::Command(_) => DoKind::Command,
            Self::Clean => DoKind::Clean,
            Self::Census => DoKind::Census,
        }
    }
}

/// What an alert of memory, swap or a group of processes may do: the one place
/// this is decided.
pub(crate) fn alert_here(kind: DoKind) -> Result<Pending<CommandLine>, NotHere> {
    match kind {
        DoKind::Command => Ok(Pending::new(command_of)),
        DoKind::Clean | DoKind::Worktrees | DoKind::Census => Err(NotHere),
    }
}

/// The places where an entry says what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DoPlace {
    /// An alert of memory, swap or a group of processes.
    ResourceAlert,
    /// An alert of the disk.
    DiskAlert,
    /// A step of a schedule.
    ScheduleStep,
}

impl DoPlace {
    /// The kinds the place allows, in the order of [`DoKind::ALL`]. Each is
    /// asked of the place's own first step, so this and the step agree.
    pub(crate) fn admitted(self) -> Vec<DoKind> {
        DoKind::ALL
            .into_iter()
            .filter(|kind| match self {
                Self::ResourceAlert => alert_here(*kind).is_ok(),
                Self::DiskAlert => DiskReaction::here(*kind).is_ok(),
                Self::ScheduleStep => ScheduledReaction::here(*kind).is_ok(),
            })
            .collect()
    }
}

/// The kind is not one of this place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the place does not do this")]
pub(crate) struct NotHere;

/// A project is written beside a kind that does not remove worktrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("only a removal of worktrees names a project")]
pub(crate) struct ProjectWithoutWorktrees;

/// The way to build the value of a kind a place allows, from the words of an
/// `argv`. Only the first step of the place ([`alert_here`] and
/// [`DiskReaction::here`]) makes one.
#[derive(Debug)]
pub(crate) struct Pending<T> {
    build: fn(Option<Vec<String>>) -> Result<T, InvalidDo>,
}

impl<T> Pending<T> {
    /// Carries `build`; private, so only this module makes one.
    const fn new(build: fn(Option<Vec<String>>) -> Result<T, InvalidDo>) -> Self {
        Self { build }
    }

    /// The value the words of an `argv` make.
    ///
    /// # Errors
    ///
    /// [`InvalidDo`] when the words do not fit the kind.
    pub(crate) fn build(self, argv: Option<Vec<String>>) -> Result<T, InvalidDo> {
        (self.build)(argv)
    }
}

/// The command an `argv` makes: it needs words, the first being the program.
/// The one place this rule is written.
///
/// # Errors
///
/// [`InvalidDo`] when there is no `argv` or it has no word.
pub(crate) fn command_of(argv: Option<Vec<String>>) -> Result<CommandLine, InvalidDo> {
    let mut words = argv.ok_or(InvalidDo::CommandWithoutArgv)?.into_iter();
    let program = words.next().ok_or(InvalidDo::CommandWithEmptyArgv)?;
    Ok(CommandLine::new(program, words.collect()))
}

/// That a cleaning has no `argv`. The one place this rule is written.
///
/// # Errors
///
/// [`InvalidDo::CleanWithArgv`] when there is an `argv`, even an empty one.
pub(crate) fn clean_takes_no_words(argv: Option<Vec<String>>) -> Result<(), InvalidDo> {
    argv.map_or(Ok(()), |_| Err(InvalidDo::CleanWithArgv))
}

/// That a removal of worktrees has no `argv`. The one place this rule is
/// written.
///
/// # Errors
///
/// [`InvalidDo::WorktreesWithArgv`] when there is an `argv`, even an empty
/// one.
pub(crate) fn worktrees_take_no_words(argv: Option<Vec<String>>) -> Result<(), InvalidDo> {
    argv.map_or(Ok(()), |_| Err(InvalidDo::WorktreesWithArgv))
}

/// That a census has no `argv`. The one place this rule is written.
///
/// # Errors
///
/// [`InvalidDo::CensusWithArgv`] when there is an `argv`, even an empty one.
pub(crate) fn census_takes_no_words(argv: Option<Vec<String>>) -> Result<(), InvalidDo> {
    argv.map_or(Ok(()), |_| Err(InvalidDo::CensusWithArgv))
}

/// The project of a `kind`: only a removal of worktrees has one. The one place
/// this rule is written; it takes the project as the caller has it, whether
/// still the text of the file or already a name.
///
/// # Errors
///
/// [`ProjectWithoutWorktrees`] when a project is given to another kind.
pub(crate) fn project_of<P>(
    kind: DoKind,
    project: Option<P>,
) -> Result<Option<P>, ProjectWithoutWorktrees> {
    match (kind, project) {
        (DoKind::Worktrees, project) => Ok(project),
        (DoKind::Command | DoKind::Clean | DoKind::Census, None) => Ok(None),
        (DoKind::Command | DoKind::Clean | DoKind::Census, Some(_)) => Err(ProjectWithoutWorktrees),
    }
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
    /// Take a census of the disk: it reads, and removes nothing.
    Census,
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

/// What a loop that runs an order reads and writes, and in what order: the
/// start of the whole order once (a schedule is one unit), and each step with
/// the cooldown it asks of itself, if it has one. Made by
/// [`ReactionOrder::plan`]; whoever runs the order follows it and does not
/// decide which of the records apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan<'a> {
    /// The record the start of the whole order is written to before any step:
    /// a schedule's, which says when it last started and so when it is due
    /// again. A start that cannot be written leaves every step.
    pub whole: Option<ReactionKey>,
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
    /// The cooldown the step asks of itself, with the name of the record of
    /// its last run; `None` for a step that runs without reading any record.
    pub asks: Option<Conditioned<ReactionKey>>,
}

named! {
    lists(pub)
    /// The kinds of thing a reaction does. Their names (`command`, `clean`)
    /// are spelt here and nowhere else: the settings, the store, the keys of
    /// the records and the output all take them from [`DoKind::name`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DoKind {
        /// Run a command.
        Command => "command",
        /// Clean workspaces.
        Clean => "clean",
        /// Remove the unused worktrees of a project (a schedule's only; an
        /// alert of a resource cannot do it).
        Worktrees => "worktrees",
        /// Take a census of the disk: what no holding of the ledger accounts
        /// for (a schedule's, or a disk alert's).
        Census => "census",
    }
}

/// What a reaction did, for the record of a time limit: a command with its
/// words, or the cleaning.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum ReactionWhat {
    /// A command.
    Command(CommandLine),
    /// A cleaning.
    Clean,
    /// The removal of unused worktrees: of this project, or of every one.
    Worktrees(Option<ProjectName>),
    /// A census of the disk.
    Census,
}

impl ReactionWhat {
    /// What `reaction` does. The one way a [`ReactionWhat`] is made from a
    /// reaction that runs.
    pub fn of(reaction: &Reaction<'_>) -> Self {
        match reaction {
            Reaction::Command(line) => Self::Command((*line).clone()),
            Reaction::Clean(_) => Self::Clean,
            Reaction::Worktrees(project) => Self::Worktrees((*project).cloned()),
            Reaction::Census => Self::Census,
        }
    }

    /// The kind of thing it was.
    pub const fn kind(&self) -> DoKind {
        match self {
            Self::Command(_) => DoKind::Command,
            Self::Clean => DoKind::Clean,
            Self::Worktrees(_) => DoKind::Worktrees,
            Self::Census => DoKind::Census,
        }
    }

    /// The project a removal of worktrees was for, when one was named.
    pub const fn project(&self) -> Option<&ProjectName> {
        match self {
            Self::Worktrees(Some(project)) => Some(project),
            Self::Command(_) | Self::Clean | Self::Worktrees(None) | Self::Census => None,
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
            Self::Clean | Self::Worktrees(_) | Self::Census => None,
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
        let kind = DoKind::from_name(name)?;
        let project = project_of(kind, project).ok()?;
        let what = Self::from_parts(kind, command.as_ref().map(CommandLine::words)).ok()?;
        Some(match what {
            Self::Worktrees(_) => Self::Worktrees(project),
            other => other,
        })
    }

    /// What a kind and the words of an `argv` say: a command needs words, the
    /// first being its program, and a cleaning takes none. The one place this
    /// rule is written; the settings and the store both read it.
    ///
    /// # Errors
    ///
    /// [`InvalidDo`] saying which way the words do not fit the kind.
    pub fn from_parts(kind: DoKind, argv: Option<Vec<String>>) -> Result<Self, InvalidDo> {
        match kind {
            DoKind::Command => command_of(argv).map(Self::Command),
            DoKind::Clean => clean_takes_no_words(argv).map(|()| Self::Clean),
            DoKind::Worktrees => worktrees_take_no_words(argv).map(|()| Self::Worktrees(None)),
            DoKind::Census => census_takes_no_words(argv).map(|()| Self::Census),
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
    /// A census with an `argv`.
    #[error("a census takes no argv")]
    CensusWithArgv,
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
                    DiskReaction::Clean | DiskReaction::Census => None,
                })
                .collect(),
            Self::Other { commands, .. } => commands.iter().map(|step| &step.what).collect(),
            Self::Scheduled(order) => order.commands(),
        }
    }

    /// The order with only the reactions whose cooldown is over at `now`,
    /// each asked of [`Conditioned::cooldown`] with the start of its last run
    /// as `last_ran` gives it (a reaction without a cooldown reads nothing and
    /// is always due); `None` when no reaction of the order is due. A
    /// schedule's order is due as a whole by [`Schedule::due`](super::Schedule::due)
    /// and comes back as it is.
    #[must_use]
    pub fn due(
        self,
        last_ran: impl Fn(&ReactionKey) -> Option<Timestamp>,
        now: Timestamp,
    ) -> Option<Self> {
        match self {
            Self::Scheduled(_) => Some(self),
            Self::Disk {
                alarm,
                volume,
                since,
                reactions,
            } => {
                let reactions = due_only(&alarm, reactions, &last_ran, now);
                (!reactions.is_empty()).then_some(Self::Disk {
                    alarm,
                    volume,
                    since,
                    reactions,
                })
            }
            Self::Other {
                alarm,
                since,
                commands,
            } => {
                let commands = due_only(&alarm, commands, &last_ran, now);
                (!commands.is_empty()).then_some(Self::Other {
                    alarm,
                    since,
                    commands,
                })
            }
        }
    }

    /// How an order is run: the record its start is written to once, and for
    /// each step the cooldown it asks and the limit it has. An alert writes
    /// nothing for the whole, and a step asks only when it has a cooldown; a
    /// schedule writes its start once, to its own record, and its steps ask
    /// nothing.
    pub fn plan(&self) -> Plan<'_> {
        let owner = self.owner();
        let steps = self
            .reactions()
            .into_iter()
            .map(|step| {
                let asks = match owner.alarm() {
                    Some(alarm) if step.has_cooldown() => Some(Conditioned::new(
                        ReactionKey::of(alarm, &step.what),
                        step.min_interval,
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
                        DiskReaction::Census => Reaction::Census,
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

/// The reactions of an alert of `alarm` whose cooldown is over at `now`, in
/// their order.
fn due_only<D: Doing>(
    alarm: &Alarm,
    reactions: Vec<Conditioned<D>>,
    last_ran: &impl Fn(&ReactionKey) -> Option<Timestamp>,
    now: Timestamp,
) -> Vec<Conditioned<D>> {
    reactions
        .into_iter()
        .filter(|reaction| {
            !reaction.has_cooldown()
                || reaction.cooldown(last_ran(&ReactionKey::of(alarm, &reaction.what)), now)
                    == Cooldown::Over
        })
        .collect()
}

/// Why an order, or one step of it, was not run. A step whose cooldown is not
/// over is not a skip: it is not due, and nothing is recorded for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum SkipReason {
    /// The previous order was still running, or the place that holds the next
    /// one was full. Only a schedule's order is said to be left out for it
    /// ([`WatchEvent::schedule_busy`](crate::domain::watch::WatchEvent::schedule_busy));
    /// an alert's order is made again at the next round while its level is
    /// short.
    Busy,
    /// The daemon was stopping.
    ShuttingDown,
    /// A critical alert's order cut this order short
    /// ([`Preemption::decide`](super::Preemption::decide)): the steps of it
    /// that were not run are left out for this, once.
    Preempted,
    /// Its record could not be read or written (the store failed), so the
    /// step, or a schedule's whole order, was not run.
    Unchecked,
}

named! {
    /// Which sort of [`SkipReason`] it is, without what it carries. The one
    /// place the names of the reasons are spelt: the record, the output and
    /// the log all take them from here.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SkipLabel {
        /// [`SkipReason::Busy`].
        Busy => "busy",
        /// [`SkipReason::ShuttingDown`].
        ShuttingDown => "shutting_down",
        /// [`SkipReason::Preempted`].
        Preempted => "preempted",
        /// [`SkipReason::Unchecked`].
        Unchecked => "unchecked",
    }
}

impl SkipReason {
    /// Which sort of reason this is.
    pub const fn label(&self) -> SkipLabel {
        match self {
            Self::Busy => SkipLabel::Busy,
            Self::ShuttingDown => SkipLabel::ShuttingDown,
            Self::Preempted => SkipLabel::Preempted,
            Self::Unchecked => SkipLabel::Unchecked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::{DiskSlot, GaugeId, Level};
    use super::*;
    use crate::domain::testkit::{at, secs};
    use crate::domain::time::Span;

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
    fn each_step_keeps_the_cooldown_it_was_written_with() {
        let hourly = Some(secs(3600));
        let order = ReactionOrder::Disk {
            alarm: disk_alarm(Level::Warning),
            volume: VolumeName::new("/").unwrap(),
            since: at(0),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("notify"))),
                Conditioned::new(DiskReaction::Clean, hourly),
            ],
        };
        let cooldowns: Vec<Option<Span>> = order
            .reactions()
            .iter()
            .map(|step| step.min_interval)
            .collect();
        assert_eq!(cooldowns, [None, hourly]);
        let other = ReactionOrder::Other {
            alarm: Alarm {
                gauge: GaugeId::Memory,
                level: Level::Warning,
            },
            since: at(0),
            commands: vec![Conditioned::new(line("free"), hourly)],
        };
        assert_eq!(
            other.reactions().first().map(|step| step.min_interval),
            Some(hourly)
        );
    }

    /// A disk order of a clean every hour and a notification with no
    /// cooldown.
    fn clean_and_notify() -> ReactionOrder {
        ReactionOrder::Disk {
            alarm: disk_alarm(Level::Warning),
            volume: VolumeName::new("/").unwrap(),
            since: at(0),
            reactions: vec![
                Conditioned::new(DiskReaction::Clean, Some(secs(3600))),
                Conditioned::always(DiskReaction::Command(line("notify"))),
            ],
        }
    }

    #[test]
    fn a_due_order_keeps_the_reactions_whose_cooldown_is_over_and_those_without_one() {
        let clean_key = ReactionKey::of(&disk_alarm(Level::Warning), &DiskReaction::Clean);
        let ran_at = |at_secs: i64| {
            let clean_key = clean_key.clone();
            move |key: &ReactionKey| (*key == clean_key).then_some(at(at_secs))
        };
        // The clean ran at 1000: within the hour only the notification is due.
        let soon = clean_and_notify().due(ran_at(1000), at(2000)).unwrap();
        assert_eq!(soon.commands(), [&line("notify")]);
        assert_eq!(soon.reactions().len(), 1);
        // An hour after it ran, both are due again, in their order.
        let later = clean_and_notify().due(ran_at(1000), at(4600)).unwrap();
        assert_eq!(later, clean_and_notify());
        // Never ran: due.
        assert_eq!(
            clean_and_notify().due(|_| None, at(0)),
            Some(clean_and_notify())
        );
    }

    #[test]
    fn an_order_with_no_reaction_due_is_no_order_and_a_schedule_is_due_as_it_is() {
        let only_clean = ReactionOrder::Other {
            alarm: swap_alarm(),
            since: at(0),
            commands: vec![Conditioned::new(line("free"), Some(secs(60)))],
        };
        assert_eq!(only_clean.clone().due(|_| Some(at(100)), at(130)), None);
        assert_eq!(
            only_clean.clone().due(|_| Some(at(100)), at(160)),
            Some(only_clean)
        );
        let schedule = scheduled();
        assert_eq!(
            schedule.clone().due(|_| Some(at(100)), at(101)),
            Some(schedule)
        );
    }

    fn scheduled() -> ReactionOrder {
        use super::super::schedule::{Cadence, Schedule, ScheduleName, ScheduledReaction};
        Schedule::new(
            ScheduleName::new("free").unwrap(),
            Cadence::Every(secs(3600)),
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
        let order = scheduled();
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
    fn the_plan_of_an_alert_asks_of_each_step_that_has_a_cooldown_and_not_of_the_whole() {
        let hourly = Some(secs(3600));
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
        let hourly = Some(secs(3600));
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
                None,
                Limit::Within(secs(5)),
            )],
        };
        let plan = order.plan();
        assert_eq!(plan.steps[0].asks, None);
        assert_eq!(plan.steps[0].limit, Limit::Within(secs(5)));
    }

    #[test]
    fn the_plan_of_a_schedule_writes_its_start_once_for_the_whole_and_its_steps_ask_nothing() {
        let order = scheduled();
        let plan = order.plan();
        assert_eq!(
            plan.whole,
            Some(ReactionKey::from_stored("schedule:free".into()))
        );
        assert!(plan.steps.iter().all(|step| step.asks.is_none()));
        assert!(
            plan.steps
                .iter()
                .all(|step| step.limit == Limit::Within(secs(60)))
        );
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

    fn words(w: &[&str]) -> Option<Vec<String>> {
        Some(w.iter().map(|s| (*s).to_owned()).collect())
    }

    #[test]
    fn each_place_allows_the_kinds_its_first_step_gives_a_pending_for() {
        // (kind, a resource alert, an alert of the disk, a step of a schedule)
        let table = [
            (DoKind::Command, true, true, true),
            (DoKind::Clean, false, true, true),
            (DoKind::Worktrees, false, false, true),
            (DoKind::Census, false, true, true),
        ];
        for (kind, resource, disk, step) in table {
            assert_eq!(alert_here(kind).is_ok(), resource, "{kind:?} on a resource");
            assert_eq!(
                DiskReaction::here(kind).is_ok(),
                disk,
                "{kind:?} on the disk"
            );
            assert_eq!(
                ScheduledReaction::here(kind).is_ok(),
                step,
                "{kind:?} in a schedule"
            );
        }
        assert!(matches!(alert_here(DoKind::Clean), Err(NotHere)));
        assert!(matches!(alert_here(DoKind::Census), Err(NotHere)));
        assert!(matches!(
            DiskReaction::here(DoKind::Worktrees),
            Err(NotHere)
        ));
    }

    #[test]
    fn a_census_takes_no_words_and_is_a_disk_reaction_that_asks_nothing_of_a_volume() {
        assert_eq!(
            DiskReaction::here(DoKind::Census).unwrap().build(None),
            Ok(DiskReaction::Census)
        );
        assert_eq!(
            DiskReaction::here(DoKind::Census)
                .unwrap()
                .build(words(&[])),
            Err(InvalidDo::CensusWithArgv)
        );
        assert_eq!(DiskReaction::Census.kind(), DoKind::Census);
        assert_eq!(
            ReactionWhat::from_parts(DoKind::Census, None),
            Ok(ReactionWhat::Census)
        );
        assert_eq!(ReactionWhat::Census.name(), "census");
        assert_eq!(ReactionWhat::of(&Reaction::Census), ReactionWhat::Census);
        assert_eq!(
            project_of(DoKind::Census, Some("a".to_owned())),
            Err(ProjectWithoutWorktrees)
        );
    }

    #[test]
    fn a_place_lists_the_kinds_it_allows_from_its_own_first_step() {
        assert_eq!(DoPlace::ResourceAlert.admitted(), [DoKind::Command]);
        assert_eq!(
            DoPlace::DiskAlert.admitted(),
            [DoKind::Command, DoKind::Clean, DoKind::Census]
        );
        assert_eq!(DoPlace::ScheduleStep.admitted(), DoKind::ALL);
    }

    #[test]
    fn the_second_step_of_an_alert_makes_the_value_of_its_kind_or_says_how_the_words_do_not_fit() {
        let line = alert_here(DoKind::Command)
            .unwrap()
            .build(words(&["free", "--now"]));
        assert_eq!(line, Ok(CommandLine::new("free", vec!["--now".into()])));
        assert_eq!(
            alert_here(DoKind::Command).unwrap().build(None),
            Err(InvalidDo::CommandWithoutArgv)
        );
        assert_eq!(
            alert_here(DoKind::Command).unwrap().build(words(&[])),
            Err(InvalidDo::CommandWithEmptyArgv)
        );

        let command = DiskReaction::here(DoKind::Command)
            .unwrap()
            .build(words(&["free"]))
            .unwrap();
        assert_eq!(
            command,
            DiskReaction::Command(CommandLine::new("free", vec![]))
        );
        assert_eq!(command.kind(), DoKind::Command);
        let clean = DiskReaction::here(DoKind::Clean)
            .unwrap()
            .build(None)
            .unwrap();
        assert_eq!(clean, DiskReaction::Clean);
        assert_eq!(clean.kind(), DoKind::Clean);
        assert_eq!(
            DiskReaction::here(DoKind::Clean).unwrap().build(words(&[])),
            Err(InvalidDo::CleanWithArgv)
        );
        assert_eq!(
            DiskReaction::here(DoKind::Command).unwrap().build(None),
            Err(InvalidDo::CommandWithoutArgv)
        );
        assert_eq!(
            DiskReaction::here(DoKind::Command)
                .unwrap()
                .build(words(&[])),
            Err(InvalidDo::CommandWithEmptyArgv)
        );
    }

    #[test]
    fn a_kind_that_takes_no_words_refuses_any_argv() {
        assert_eq!(clean_takes_no_words(None), Ok(()));
        assert_eq!(worktrees_take_no_words(None), Ok(()));
        assert_eq!(
            clean_takes_no_words(words(&["x"])),
            Err(InvalidDo::CleanWithArgv)
        );
        assert_eq!(
            clean_takes_no_words(words(&[])),
            Err(InvalidDo::CleanWithArgv)
        );
        assert_eq!(
            worktrees_take_no_words(words(&[])),
            Err(InvalidDo::WorktreesWithArgv)
        );
    }

    #[test]
    fn only_a_removal_of_worktrees_has_a_project_whether_it_is_text_or_a_name() {
        assert_eq!(
            project_of(DoKind::Worktrees, Some("a".to_owned())),
            Ok(Some("a".to_owned()))
        );
        assert_eq!(project_of::<String>(DoKind::Worktrees, None), Ok(None));
        assert_eq!(project_of::<String>(DoKind::Clean, None), Ok(None));
        let name = ProjectName::new("a").unwrap();
        assert_eq!(
            project_of(DoKind::Worktrees, Some(name.clone())),
            Ok(Some(name.clone()))
        );
        for kind in [DoKind::Command, DoKind::Clean] {
            assert_eq!(
                project_of(kind, Some(name.clone())),
                Err(ProjectWithoutWorktrees)
            );
            assert_eq!(
                project_of(kind, Some("a".to_owned())),
                Err(ProjectWithoutWorktrees)
            );
        }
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
            (SkipReason::Preempted, "preempted"),
            (SkipReason::Unchecked, "unchecked"),
        ];
        for (reason, name) in reasons {
            assert_eq!(reason.label().name(), name);
        }
        assert_eq!(SkipLabel::from_name("not_quiet"), None, "removed");
        assert_eq!(SkipLabel::from_name("too_soon"), None, "removed");
    }
}
