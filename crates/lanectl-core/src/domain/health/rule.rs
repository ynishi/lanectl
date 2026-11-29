//! What is watched and how it is judged: one value, [`Watched`], with a name,
//! one or two levels of limits and what to do (rules R-L0, R-L2 and R-L3).
//!
//! ```text
//!   Limits { enter, leave }        short when past `enter`, recovered when past `leave`
//!                                  (the same side as `enter` is short, `leave` is further out)
//!   Step<R>  { limits, hold, reactions }          one level
//!   Ladder<R> { warning: Step, critical: Option<Step>, repeat_after }
//!   Watched::Disk   { slot, path, ladder: Ladder<DiskReaction> }
//!   Watched::Memory { ladder: Ladder<CommandLine> }
//!   Watched::Swap   { ladder: Ladder<CommandLine> }
//!
//!   Watched::step(Level) ──> StepRef { alarm, limits, hold, repeat_after, reactions }   one level, borrowed
//!
//!   disk, memory      warning: enter = 30 GiB  leave = 32 GiB       critical: enter = 10 GiB  leave = 12 GiB
//!   swap              warning: enter =  8 GiB  leave =  6 GiB       critical: enter = 16 GiB  leave = 12 GiB
//! ```
//!
//! # Invariants
//!
//! - The leaving limit lies on the healthy side of the entering limit, or at
//!   it ([`Limits::new`] refuses anything else), so a resource that has just
//!   recovered is not short again at the same reading. The two limits are what
//!   keeps a reading that hovers near the line from alerting and recovering
//!   over and over.
//! - "Past" a limit is strictly past it. A reading exactly at the entering
//!   limit is not short, and one exactly at the leaving limit has not
//!   recovered.
//! - The critical level lies past the warning level: its entering limit is
//!   strictly further into the short side than the warning one, and its
//!   leaving limit is not further into the healthy side than the warning one
//!   ([`InvalidLadder`]). So a resource that is critical is also short of its
//!   warning limit, and one that recovered from warning has recovered from
//!   critical.
//! - `repeat_after` is one value of the rule, not of a level, so no level can
//!   repeat at another interval than the other.
//! - A [`Watched`] is made by the constructor of its kind, which takes the
//!   direction of the limits from [`GaugeId::kind`] and checks them. A watch
//!   whose name and limits disagree about the direction cannot be made, and
//!   [`Limits`], [`Step`] and [`Ladder`] cannot be made outside
//!   `domain::health`: what the rest of the crate hands in is a [`StepSpec`],
//!   which has no direction.
//! - The kind of a watch is [`GaugeId::kind`] of its [`Watched::id`] and
//!   nothing else.
//!
//! # Errors
//!
//! [`InvalidLimits`] names which way the two limits of a level are the wrong
//! way round; [`InvalidLadder`] says that, or which way the critical level
//! must be set against the warning level.

use thiserror::Error;

use super::bytes::Bytes;
use super::gauge_id::{Alarm, DiskSlot, GaugeId, Level};
use super::kind::Direction;
use super::order::{DiskReaction, ReactionOrder, ReactionWhat};
use super::reading::Reading;
use super::subject::Subject;
use super::terms::{Conditioned, Doing, ReactionKey};
use crate::domain::job::CommandLine;
use crate::domain::time::{Span, Timestamp};

/// Why two limits were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidLimits {
    /// A resource that is short below its entering limit has a leaving limit
    /// below it.
    #[error(
        "the leaving limit ({leave}) is below the entering limit ({enter}); it must be at least as high"
    )]
    LeaveBelowEnter {
        /// The entering limit.
        enter: Bytes,
        /// The leaving limit.
        leave: Bytes,
    },
    /// A resource that is short above its entering limit has a leaving limit
    /// above it.
    #[error(
        "the leaving limit ({leave}) is above the entering limit ({enter}); it must be at most as high"
    )]
    LeaveAboveEnter {
        /// The entering limit.
        enter: Bytes,
        /// The leaving limit.
        leave: Bytes,
    },
}

/// Which of the two limits of a level a refusal is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitSide {
    /// The limit a reading must pass to be short.
    Enter,
    /// The limit a reading must pass to be recovered.
    Leave,
}

/// Why the levels of a rule were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidLadder {
    /// The two limits of one level are the wrong way round.
    #[error("the {} level: {source}", .level.name())]
    Step {
        /// The level.
        level: Level,
        /// What is wrong with its limits.
        #[source]
        source: InvalidLimits,
    },
    /// The critical level does not start strictly past the warning level.
    #[error(
        "the critical entering limit ({critical}) must be {} the warning one ({warning})",
        .direction.short_side_word()
    )]
    CriticalEnter {
        /// The entering limit of the warning level.
        warning: Bytes,
        /// The entering limit of the critical level.
        critical: Bytes,
        /// Which way short is.
        direction: Direction,
    },
    /// The critical level ends on the healthy side of where the warning level
    /// ends.
    #[error(
        "the critical leaving limit ({critical}) must be {} the warning one ({warning})",
        .direction.leave_word()
    )]
    CriticalLeave {
        /// The leaving limit of the warning level.
        warning: Bytes,
        /// The leaving limit of the critical level.
        critical: Bytes,
        /// Which way short is.
        direction: Direction,
    },
}

impl InvalidLadder {
    /// The level and the limit the refusal is about, which is where the
    /// settings point at.
    pub const fn at(&self) -> (Level, LimitSide) {
        match self {
            Self::Step { level, .. } => (*level, LimitSide::Leave),
            Self::CriticalEnter { .. } => (Level::Critical, LimitSide::Enter),
            Self::CriticalLeave { .. } => (Level::Critical, LimitSide::Leave),
        }
    }
}

impl Direction {
    /// Where the entering limit of a level that is past another lies, in a
    /// message.
    const fn short_side_word(self) -> &'static str {
        match self {
            Self::Below => "below",
            Self::Above => "above",
        }
    }

    /// Where the leaving limit of a level that ends no later than another
    /// lies, in a message.
    const fn leave_word(self) -> &'static str {
        match self {
            Self::Below => "at most",
            Self::Above => "at least",
        }
    }
}

/// The two limits of a resource: where a shortage starts and where it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    direction: Direction,
    enter: Bytes,
    leave: Bytes,
}

impl Limits {
    /// The limits of a resource that is short in `direction`.
    ///
    /// # Errors
    ///
    /// [`InvalidLimits`] when `leave` is not on the healthy side of `enter`,
    /// or at it.
    pub(super) fn new(
        direction: Direction,
        enter: Bytes,
        leave: Bytes,
    ) -> Result<Self, InvalidLimits> {
        match direction {
            Direction::Below if leave < enter => {
                Err(InvalidLimits::LeaveBelowEnter { enter, leave })
            }
            Direction::Above if leave > enter => {
                Err(InvalidLimits::LeaveAboveEnter { enter, leave })
            }
            Direction::Below | Direction::Above => Ok(Self {
                direction,
                enter,
                leave,
            }),
        }
    }

    /// The limit a reading must pass to be short.
    pub const fn enter(&self) -> Bytes {
        self.enter
    }

    /// The limit a reading must pass to be recovered.
    pub const fn leave(&self) -> Bytes {
        self.leave
    }

    /// Whether `amount` is past the entering limit.
    pub fn is_short(&self, amount: Bytes) -> bool {
        match self.direction {
            Direction::Below => amount < self.enter,
            Direction::Above => amount > self.enter,
        }
    }

    /// Whether `amount` is past the leaving limit.
    pub fn has_recovered(&self, amount: Bytes) -> bool {
        match self.direction {
            Direction::Below => amount > self.leave,
            Direction::Above => amount < self.leave,
        }
    }
}

/// One level of a rule as the settings write it: the limits without a
/// direction, the time a shortage must last, and what to do. It is what a
/// [`Watched`] constructor takes, so no caller outside the domain says which
/// way the limits go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSpec<R> {
    /// The limit a reading must pass to be short.
    pub enter: Bytes,
    /// The limit a reading must pass to be recovered.
    pub leave: Bytes,
    /// How long a shortage must last before it is reported. Zero reports it at
    /// the first reading that is short.
    pub hold: Span,
    /// What to do at each alert, in order, under which terms.
    pub reactions: Vec<Conditioned<R>>,
}

/// One level of a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step<R> {
    limits: Limits,
    hold: Span,
    reactions: Vec<Conditioned<R>>,
}

impl<R> Step<R> {
    fn new(direction: Direction, spec: StepSpec<R>) -> Result<Self, InvalidLimits> {
        Ok(Self {
            limits: Limits::new(direction, spec.enter, spec.leave)?,
            hold: spec.hold,
            reactions: spec.reactions,
        })
    }
}

/// The levels of one rule, and the interval at which a report that still holds
/// is repeated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ladder<R> {
    warning: Step<R>,
    critical: Option<Step<R>>,
    repeat_after: Span,
}

impl<R> Ladder<R> {
    /// The levels of a rule for a resource that is short in `direction`.
    ///
    /// # Errors
    ///
    /// [`InvalidLadder`] when the limits of a level are the wrong way round,
    /// or the critical level is not past the warning level.
    pub(super) fn new(
        direction: Direction,
        warning: StepSpec<R>,
        critical: Option<StepSpec<R>>,
        repeat_after: Span,
    ) -> Result<Self, InvalidLadder> {
        let warning = Step::new(direction, warning).map_err(|source| InvalidLadder::Step {
            level: Level::Warning,
            source,
        })?;
        let critical = critical
            .map(|spec| -> Result<Step<R>, InvalidLadder> {
                let step = Step::new(direction, spec).map_err(|source| InvalidLadder::Step {
                    level: Level::Critical,
                    source,
                })?;
                check_past(direction, &warning.limits, &step.limits)?;
                Ok(step)
            })
            .transpose()?;
        Ok(Self {
            warning,
            critical,
            repeat_after,
        })
    }

    fn step(&self, level: Level) -> Option<&Step<R>> {
        match level {
            Level::Warning => Some(&self.warning),
            Level::Critical => self.critical.as_ref(),
        }
    }

    /// How long reads must fail before that is reported: the holding time of
    /// the first level.
    pub const fn probe_hold(&self) -> Span {
        self.warning.hold
    }

    /// How long after a report, while a shortage lasts, it is reported again.
    pub const fn repeat_after(&self) -> Span {
        self.repeat_after
    }
}

/// Whether the critical limits lie past the warning ones.
fn check_past(
    direction: Direction,
    warning: &Limits,
    critical: &Limits,
) -> Result<(), InvalidLadder> {
    let enter_past = match direction {
        Direction::Below => critical.enter() < warning.enter(),
        Direction::Above => critical.enter() > warning.enter(),
    };
    if !enter_past {
        return Err(InvalidLadder::CriticalEnter {
            warning: warning.enter(),
            critical: critical.enter(),
            direction,
        });
    }
    let leave_ok = match direction {
        Direction::Below => critical.leave() <= warning.leave(),
        Direction::Above => critical.leave() >= warning.leave(),
    };
    if !leave_ok {
        return Err(InvalidLadder::CriticalLeave {
            warning: warning.leave(),
            critical: critical.leave(),
            direction,
        });
    }
    Ok(())
}

/// What the reactions of one level are, by the resource: the disk's may clean,
/// the others' are commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reactions<'a> {
    /// What a disk does at an alert.
    Disk(&'a [Conditioned<DiskReaction>]),
    /// The commands memory or swap runs at an alert.
    Commands(&'a [Conditioned<CommandLine>]),
}

/// One level of a [`Watched`], lent to the judgement: which alarm it is, its
/// limits and times, and what it does. Only [`Watched::step`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRef<'a> {
    alarm: Alarm,
    limits: &'a Limits,
    hold: Span,
    repeat_after: Span,
    reactions: Reactions<'a>,
}

impl<'a> StepRef<'a> {
    /// The gauge and the level.
    pub const fn alarm(&self) -> &Alarm {
        &self.alarm
    }

    /// The two limits.
    pub const fn limits(&self) -> &Limits {
        self.limits
    }

    /// How long a shortage must last before it is reported.
    pub const fn hold(&self) -> Span {
        self.hold
    }

    /// How long after a report, while a shortage lasts, it is reported again.
    pub const fn repeat_after(&self) -> Span {
        self.repeat_after
    }

    /// What it does at an alert.
    pub const fn reactions(&self) -> Reactions<'a> {
        self.reactions
    }

    /// Every reaction of the level that has terms, in order, with its name and
    /// what it does. A reaction without terms is left out: it keeps no record.
    fn named_reactions(&self) -> Vec<(Alarm, ReactionKey, ReactionWhat)> {
        match self.reactions {
            Reactions::Disk(list) => self.named(list),
            Reactions::Commands(list) => self.named(list),
        }
    }

    fn named<D: Doing>(&self, list: &[Conditioned<D>]) -> Vec<(Alarm, ReactionKey, ReactionWhat)> {
        list.iter()
            .filter(|step| !step.terms.is_unconditional())
            .map(|step| {
                (
                    self.alarm.clone(),
                    ReactionKey::of(&self.alarm, &step.what),
                    step.what.doing(),
                )
            })
            .collect()
    }

    /// The order an alert about `reading` turns into, for a shortage that
    /// began at `since`: `None` when the level says to do nothing, or when
    /// `reading` is not of the level's kind.
    pub(super) fn order_for(&self, reading: &Reading, since: Timestamp) -> Option<ReactionOrder> {
        match (self.reactions, reading) {
            (Reactions::Disk(reactions), Reading::DiskFree { volume, .. })
                if !reactions.is_empty() =>
            {
                Some(ReactionOrder::Disk {
                    alarm: self.alarm.clone(),
                    volume: volume.clone(),
                    since,
                    reactions: reactions.to_vec(),
                })
            }
            (Reactions::Commands(commands), Reading::MemoryAvailable(_) | Reading::SwapUsed(_))
                if !commands.is_empty() =>
            {
                Some(ReactionOrder::Other {
                    alarm: self.alarm.clone(),
                    since,
                    commands: commands.to_vec(),
                })
            }
            _ => None,
        }
    }
}

/// One thing the health check watches, with how it is judged: the name, the
/// path of a disk, the levels and what to do at an alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Watched {
    /// The free space of a volume.
    Disk {
        /// Which disk of the settings.
        slot: DiskSlot,
        /// A path on the volume, as the settings file wrote it.
        path: String,
        /// The levels, and what a disk does.
        ladder: Ladder<DiskReaction>,
    },
    /// The memory available to programs.
    Memory {
        /// The levels, and the commands to run.
        ladder: Ladder<CommandLine>,
    },
    /// The swap in use.
    Swap {
        /// The levels, and the commands to run.
        ladder: Ladder<CommandLine>,
    },
}

impl Watched {
    /// The free space of the volume that holds `path`: short below the
    /// entering limits, recovered above the leaving ones.
    ///
    /// # Errors
    ///
    /// [`InvalidLadder`] when a level's `leave` is below its `enter`, or the
    /// critical level is not past the warning one.
    pub fn disk(
        slot: DiskSlot,
        path: impl Into<String>,
        warning: StepSpec<DiskReaction>,
        critical: Option<StepSpec<DiskReaction>>,
        repeat_after: Span,
    ) -> Result<Self, InvalidLadder> {
        let direction = GaugeId::Disk(slot.clone()).kind().direction();
        Ok(Self::Disk {
            ladder: Ladder::new(direction, warning, critical, repeat_after)?,
            slot,
            path: path.into(),
        })
    }

    /// The memory available to programs: short below the entering limits,
    /// recovered above the leaving ones.
    ///
    /// # Errors
    ///
    /// [`InvalidLadder`] when a level's `leave` is below its `enter`, or the
    /// critical level is not past the warning one.
    pub fn memory(
        warning: StepSpec<CommandLine>,
        critical: Option<StepSpec<CommandLine>>,
        repeat_after: Span,
    ) -> Result<Self, InvalidLadder> {
        let direction = GaugeId::Memory.kind().direction();
        Ok(Self::Memory {
            ladder: Ladder::new(direction, warning, critical, repeat_after)?,
        })
    }

    /// The swap in use: short above the entering limits, recovered below the
    /// leaving ones.
    ///
    /// # Errors
    ///
    /// [`InvalidLadder`] when a level's `leave` is above its `enter`, or the
    /// critical level is not past the warning one.
    pub fn swap(
        warning: StepSpec<CommandLine>,
        critical: Option<StepSpec<CommandLine>>,
        repeat_after: Span,
    ) -> Result<Self, InvalidLadder> {
        let direction = GaugeId::Swap.kind().direction();
        Ok(Self::Swap {
            ladder: Ladder::new(direction, warning, critical, repeat_after)?,
        })
    }

    /// What is watched: the name, and a disk's path.
    pub fn subject(&self) -> Subject {
        match self {
            Self::Disk { slot, path, .. } => Subject::Disk {
                slot: slot.clone(),
                path: path.clone(),
            },
            Self::Memory { .. } => Subject::Memory,
            Self::Swap { .. } => Subject::Swap,
        }
    }

    /// The name of what is watched.
    pub fn id(&self) -> GaugeId {
        self.subject().id()
    }

    /// One level of the rule, or `None` when the rule has none. The first
    /// level is always there.
    pub fn step(&self, level: Level) -> Option<StepRef<'_>> {
        let alarm = Alarm {
            gauge: self.id(),
            level,
        };
        match self {
            Self::Disk { ladder, .. } => ladder.step(level).map(|step| StepRef {
                alarm,
                limits: &step.limits,
                hold: step.hold,
                repeat_after: ladder.repeat_after,
                reactions: Reactions::Disk(&step.reactions),
            }),
            Self::Memory { ladder } | Self::Swap { ladder } => {
                ladder.step(level).map(|step| StepRef {
                    alarm,
                    limits: &step.limits,
                    hold: step.hold,
                    repeat_after: ladder.repeat_after,
                    reactions: Reactions::Commands(&step.reactions),
                })
            }
        }
    }

    /// How long reads must fail before that is reported.
    pub const fn probe_hold(&self) -> Span {
        match self {
            Self::Disk { ladder, .. } => ladder.probe_hold(),
            Self::Memory { ladder } | Self::Swap { ladder } => ladder.probe_hold(),
        }
    }

    /// How long after a report, while a shortage lasts, it is reported again.
    pub const fn repeat_after(&self) -> Span {
        match self {
            Self::Disk { ladder, .. } => ladder.repeat_after(),
            Self::Memory { ladder } | Self::Swap { ladder } => ladder.repeat_after(),
        }
    }

    /// Every reaction the rule carries that has terms, level by level and in
    /// order, with its alarm, its name and what it does. This is how a record
    /// found in the store is matched to what is written now. A reaction
    /// without terms is left out: it keeps no record, so a row left from when
    /// it had terms is not about it any more.
    pub fn named_reactions(&self) -> Vec<(Alarm, ReactionKey, ReactionWhat)> {
        Level::ALL
            .into_iter()
            .filter_map(|level| self.step(level))
            .flat_map(|step| step.named_reactions())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::gauge_id::DiskName;
    use crate::domain::health::kind::GaugeKind;
    use crate::domain::health::reading::VolumeName;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(n: u64) -> Bytes {
        Bytes::new(n * GIB)
    }

    fn spec<R>(enter: u64, leave: u64) -> StepSpec<R> {
        StepSpec {
            enter: gib(enter),
            leave: gib(leave),
            hold: Span::from_secs(60),
            reactions: vec![],
        }
    }

    #[test]
    fn a_resource_short_below_leaves_at_or_above_its_entering_limit() {
        assert!(Limits::new(Direction::Below, gib(10), gib(12)).is_ok());
        assert!(Limits::new(Direction::Below, gib(10), gib(10)).is_ok());
        assert_eq!(
            Limits::new(Direction::Below, gib(10), gib(9)),
            Err(InvalidLimits::LeaveBelowEnter {
                enter: gib(10),
                leave: gib(9)
            })
        );
    }

    #[test]
    fn a_resource_short_above_leaves_at_or_below_its_entering_limit() {
        assert!(Limits::new(Direction::Above, gib(8), gib(6)).is_ok());
        assert!(Limits::new(Direction::Above, gib(8), gib(8)).is_ok());
        assert_eq!(
            Limits::new(Direction::Above, gib(8), gib(9)),
            Err(InvalidLimits::LeaveAboveEnter {
                enter: gib(8),
                leave: gib(9)
            })
        );
    }

    #[test]
    fn the_error_says_which_limit_is_on_the_wrong_side() {
        let below = Limits::new(Direction::Below, gib(10), gib(9)).unwrap_err();
        assert_eq!(
            below.to_string(),
            "the leaving limit (9 GiB) is below the entering limit (10 GiB); it must be at least as high"
        );
        let above = Limits::new(Direction::Above, gib(8), gib(9)).unwrap_err();
        assert!(above.to_string().contains("above the entering limit"));
    }

    #[test]
    fn below_is_short_under_the_entering_limit_and_recovered_over_the_leaving_one() {
        let limits = Limits::new(Direction::Below, gib(10), gib(12)).unwrap();
        assert!(limits.is_short(gib(9)));
        assert!(
            !limits.is_short(gib(10)),
            "exactly at the limit is not past it"
        );
        assert!(!limits.is_short(gib(11)));
        assert!(
            !limits.has_recovered(gib(12)),
            "exactly at the limit is not past it"
        );
        assert!(limits.has_recovered(Bytes::new(12 * GIB + 1)));
        assert!(!limits.has_recovered(gib(11)));
        assert_eq!((limits.enter(), limits.leave()), (gib(10), gib(12)));
    }

    #[test]
    fn above_is_short_over_the_entering_limit_and_recovered_under_the_leaving_one() {
        let limits = Limits::new(Direction::Above, gib(8), gib(6)).unwrap();
        assert!(limits.is_short(gib(9)));
        assert!(!limits.is_short(gib(8)));
        assert!(!limits.is_short(gib(7)));
        assert!(!limits.has_recovered(gib(6)));
        assert!(limits.has_recovered(gib(5)));
        assert!(!limits.has_recovered(gib(7)));
    }

    #[test]
    fn each_constructor_checks_the_limits_against_the_direction_of_its_kind() {
        let span = Span::from_secs(60);
        let main = || DiskSlot::Main;
        assert!(Watched::disk(main(), "/", spec(10, 12), None, span).is_ok());
        assert!(Watched::disk(main(), "/", spec(10, 9), None, span).is_err());
        assert!(Watched::memory(spec(2, 3), None, span).is_ok());
        assert!(Watched::memory(spec(2, 1), None, span).is_err());
        assert!(Watched::swap(spec(8, 6), None, span).is_ok());
        assert!(Watched::swap(spec(8, 10), None, span).is_err());
    }

    /// (kind, warning enter and leave, critical enter and leave, what is refused).
    /// Disk and memory are short below, swap above.
    #[allow(clippy::type_complexity, reason = "a table of cases")]
    fn ladder_cases() -> Vec<(GaugeKind, (u64, u64), (u64, u64), Option<InvalidLadder>)> {
        use GaugeKind::{DiskFree, MemoryAvailable, SwapUsed};
        let enter = |warning, critical, direction| InvalidLadder::CriticalEnter {
            warning: gib(warning),
            critical: gib(critical),
            direction,
        };
        let leave = |warning, critical, direction| InvalidLadder::CriticalLeave {
            warning: gib(warning),
            critical: gib(critical),
            direction,
        };
        let step = |level, enter, leave| InvalidLadder::Step {
            level,
            source: InvalidLimits::LeaveBelowEnter {
                enter: gib(enter),
                leave: gib(leave),
            },
        };
        vec![
            (DiskFree, (30, 32), (10, 12), None),
            (DiskFree, (30, 32), (10, 32), None),
            (DiskFree, (30, 32), (10, 10), None),
            (MemoryAvailable, (4, 5), (1, 2), None),
            (SwapUsed, (8, 6), (16, 12), None),
            (SwapUsed, (8, 6), (16, 6), None),
            // The critical entering limit is at, or on the healthy side of, the warning one.
            (
                DiskFree,
                (30, 32),
                (30, 32),
                Some(enter(30, 30, Direction::Below)),
            ),
            (
                DiskFree,
                (30, 32),
                (31, 33),
                Some(enter(30, 31, Direction::Below)),
            ),
            (
                SwapUsed,
                (8, 6),
                (8, 6),
                Some(enter(8, 8, Direction::Above)),
            ),
            (
                SwapUsed,
                (8, 6),
                (7, 5),
                Some(enter(8, 7, Direction::Above)),
            ),
            // The critical leaving limit is on the healthy side of the warning one.
            (
                DiskFree,
                (30, 32),
                (10, 33),
                Some(leave(32, 33, Direction::Below)),
            ),
            (
                MemoryAvailable,
                (4, 5),
                (1, 6),
                Some(leave(5, 6, Direction::Below)),
            ),
            (
                SwapUsed,
                (8, 6),
                (16, 5),
                Some(leave(6, 5, Direction::Above)),
            ),
            // One level's own limits are the wrong way round.
            (
                DiskFree,
                (30, 29),
                (10, 12),
                Some(step(Level::Warning, 30, 29)),
            ),
            (
                DiskFree,
                (30, 32),
                (10, 9),
                Some(step(Level::Critical, 10, 9)),
            ),
        ]
    }

    #[test]
    fn the_critical_level_must_lie_past_the_warning_level_in_both_directions() {
        let span = Span::from_secs(60);
        for (kind, (warn_enter, warn_leave), (crit_enter, crit_leave), expected) in ladder_cases() {
            let made = match kind {
                GaugeKind::DiskFree => Watched::disk(
                    DiskSlot::Main,
                    "/",
                    spec(warn_enter, warn_leave),
                    Some(spec(crit_enter, crit_leave)),
                    span,
                ),
                GaugeKind::MemoryAvailable => Watched::memory(
                    spec(warn_enter, warn_leave),
                    Some(spec(crit_enter, crit_leave)),
                    span,
                ),
                GaugeKind::SwapUsed => Watched::swap(
                    spec(warn_enter, warn_leave),
                    Some(spec(crit_enter, crit_leave)),
                    span,
                ),
            };
            assert_eq!(
                made.map(|_| ()),
                expected.map_or(Ok(()), Err),
                "{kind:?} {expected:?}"
            );
        }
    }

    #[test]
    fn a_refusal_says_which_way_the_critical_limit_must_lie_and_where_it_is() {
        let span = Span::from_secs(60);
        let enter = Watched::memory(spec(4, 5), Some(spec(4, 5)), span).unwrap_err();
        assert_eq!(
            enter.to_string(),
            "the critical entering limit (4 GiB) must be below the warning one (4 GiB)"
        );
        assert_eq!(enter.at(), (Level::Critical, LimitSide::Enter));
        let enter_swap = Watched::swap(spec(8, 6), Some(spec(8, 6)), span).unwrap_err();
        assert!(
            enter_swap
                .to_string()
                .contains("must be above the warning one")
        );
        let leave = Watched::memory(spec(4, 5), Some(spec(1, 6)), span).unwrap_err();
        assert_eq!(
            leave.to_string(),
            "the critical leaving limit (6 GiB) must be at most the warning one (5 GiB)"
        );
        assert_eq!(leave.at(), (Level::Critical, LimitSide::Leave));
        let leave_swap = Watched::swap(spec(8, 6), Some(spec(16, 5)), span).unwrap_err();
        assert!(
            leave_swap
                .to_string()
                .contains("must be at least the warning one")
        );
        let own = Watched::memory(spec(4, 3), None, span).unwrap_err();
        assert!(own.to_string().starts_with("the warning level: "));
        assert_eq!(own.at(), (Level::Warning, LimitSide::Leave));
    }

    #[test]
    fn a_watch_knows_its_name_its_levels_and_its_times() {
        let hold = Span::from_secs(60);
        let repeat = Span::from_secs(900);
        let one = Watched::swap(spec(8, 6), None, repeat).unwrap();
        assert_eq!(one.id(), GaugeId::Swap);
        assert_eq!(one.subject(), Subject::Swap);
        assert_eq!(one.probe_hold(), hold);
        assert_eq!(one.repeat_after(), repeat);
        let warning = one.step(Level::Warning).unwrap();
        assert_eq!(warning.hold(), hold);
        assert_eq!(warning.repeat_after(), repeat);
        assert_eq!(warning.limits().enter(), gib(8));
        assert_eq!(
            warning.alarm(),
            &Alarm {
                gauge: GaugeId::Swap,
                level: Level::Warning
            }
        );
        assert_eq!(one.step(Level::Critical), None);
        let two = Watched::swap(
            spec(8, 6),
            Some(StepSpec {
                hold: Span::from_secs(0),
                ..spec(16, 12)
            }),
            repeat,
        )
        .unwrap();
        assert_eq!(
            two.step(Level::Critical).map(|step| step.hold()),
            Some(Span::from_secs(0))
        );
        assert_eq!(two.probe_hold(), hold, "the warning level's hold");
    }

    #[test]
    fn an_added_disk_is_named_and_keeps_its_path() {
        let slot = DiskSlot::Named(DiskName::new("data").unwrap());
        let watched = Watched::disk(
            slot.clone(),
            "/vol/data",
            spec(10, 12),
            None,
            Span::from_secs(1),
        )
        .unwrap();
        assert_eq!(watched.id().name(), "disk:data");
        assert_eq!(
            watched.subject(),
            Subject::Disk {
                slot,
                path: "/vol/data".into()
            }
        );
    }

    #[test]
    fn an_order_is_made_only_when_the_level_has_something_to_do_and_the_reading_is_its_own() {
        let span = Span::from_secs(1);
        let line = CommandLine::new("notify", vec![]);
        let volume = VolumeName::new("/").unwrap();
        let disk_reading = Reading::DiskFree {
            volume: volume.clone(),
            free: gib(1),
        };
        let began = Timestamp::from_micros(5_000_000);
        let at = |n: u64| StepSpec {
            hold: span,
            ..spec(10, n + 2)
        };
        let silent = Watched::disk(DiskSlot::Main, "/", at(10), None, span).unwrap();
        let silent = silent.step(Level::Warning).unwrap();
        assert_eq!(silent.order_for(&disk_reading, began), None);
        let acting = Watched::disk(
            DiskSlot::Main,
            "/",
            StepSpec {
                reactions: vec![Conditioned::always(DiskReaction::Command(line.clone()))],
                ..at(10)
            },
            None,
            span,
        )
        .unwrap();
        let acting_step = acting.step(Level::Warning).unwrap();
        assert_eq!(
            acting_step.order_for(&disk_reading, began),
            Some(ReactionOrder::Disk {
                alarm: Alarm {
                    gauge: GaugeId::Disk(DiskSlot::Main),
                    level: Level::Warning
                },
                volume,
                since: began,
                reactions: vec![Conditioned::always(DiskReaction::Command(line.clone()))]
            })
        );
        assert_eq!(
            acting_step.order_for(&Reading::SwapUsed(gib(1)), began),
            None
        );
        let memory = Watched::memory(
            StepSpec {
                reactions: vec![Conditioned::always(line.clone())],
                ..spec(2, 3)
            },
            None,
            span,
        )
        .unwrap();
        assert_eq!(
            memory
                .step(Level::Warning)
                .unwrap()
                .order_for(&Reading::MemoryAvailable(gib(1)), began),
            Some(ReactionOrder::Other {
                alarm: Alarm {
                    gauge: GaugeId::Memory,
                    level: Level::Warning
                },
                since: began,
                commands: vec![Conditioned::always(line)]
            })
        );
    }

    #[test]
    fn the_reactions_with_terms_are_named_level_by_level() {
        use crate::domain::health::terms::{ReactionTerms, When};
        let quiet = ReactionTerms {
            when: When::Quiet,
            min_interval: None,
        };
        let clean = |terms| vec![Conditioned::new(DiskReaction::Clean, terms)];
        let watched = Watched::disk(
            DiskSlot::Main,
            "/",
            StepSpec {
                reactions: clean(quiet),
                ..spec(30, 32)
            },
            Some(StepSpec {
                reactions: [clean(quiet), clean(ReactionTerms::ALWAYS)].concat(),
                ..spec(10, 12)
            }),
            Span::from_secs(1),
        )
        .unwrap();
        let keys: Vec<(String, String)> = watched
            .named_reactions()
            .into_iter()
            .map(|(alarm, key, _)| (alarm.name(), key.as_str().to_owned()))
            .collect();
        assert_eq!(
            keys,
            [
                ("disk".to_owned(), "disk/clean".to_owned()),
                ("disk critical".to_owned(), "disk/critical/clean".to_owned()),
            ]
        );
    }
}
