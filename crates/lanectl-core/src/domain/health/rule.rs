//! What is watched and how it is judged: one value, [`Watched`], with a name,
//! one or two levels of limits and what to do (rules R-L0, R-L2 and R-L3).
//!
//! ```text
//!   Limits { enter, leave }        short when past `enter`, recovered when past `leave`
//!                                  (the same side as `enter` is short, `leave` is further out);
//!                                  each an Amount: a size (12 GiB) or a share of the total (15%)
//!   Bounds::Amount(Limits)         a level judged by two limits over an amount
//!   Bounds::Stage(PressureLevel)   a level that is short from a stage of memory pressure up, recovered below it
//!   Step<R>  { bounds, hold, reactions }          one level
//!   Ladder<R> { warning: Step, critical: Option<Step>, repeat_after }
//!   Watched::Disk      { slot, path, ladder: Ladder<DiskReaction> }
//!   Watched::Memory    { ladder: Ladder<CommandLine> }
//!   Watched::Swap      { ladder: Ladder<CommandLine> }
//!   Watched::Processes { group: ProcessGroup, ladder: Ladder<CommandLine> }
//!   Watched::Pressure  { ladder: Ladder<CommandLine> }
//!
//!   Watched::step(Level) ──> StepRef { alarm, bounds, hold, repeat_after, reactions }   one level, borrowed
//!   StepRef::judge(&Reading) ──> Option<Standing>   Short | Between | Recovered; None: not this gauge's reading
//!
//!   disk, memory      warning: enter = 30 GiB  leave = 32 GiB       critical: enter = 10 GiB  leave = 12 GiB
//!   memory (shares)   warning: enter = 15%     leave = 20%          critical: enter =  5%     leave =  8%
//!   swap, processes   warning: enter =  8 GiB  leave =  6 GiB       critical: enter = 16 GiB  leave = 12 GiB
//!   pressure          warning: from Elevated                        critical: from Critical      (no limits; no Between)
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
//!   recovered. A share is compared exactly, not rounded
//!   ([`Measured::cmp_limit`]), so this holds for a share as well.
//! - The limits of a rule are all of one unit, all sizes or all shares: a
//!   level's own two ([`Limits::new`], [`InvalidLimits::MixedUnits`]) and the
//!   two levels' ([`Ladder::new`], [`InvalidLadder::MixedUnits`]). Only memory
//!   can be given in shares: the other constructors take sizes, so a share
//!   cannot be passed to them.
//! - A limit that could never be passed on the way back is refused
//!   ([`InvalidLimits::NeverRecovers`]): a level that is short above its
//!   entering limit cannot leave at zero, one that is short below it cannot
//!   leave at the whole (100%, or the largest size). A level that can never be
//!   short is allowed: it watches without alerting.
//! - A reading meets a level in [`StepRef::judge`] and nowhere else. For a
//!   level of limits it asks whether the reading is of this gauge (the same
//!   kind and, for a group, the same name), takes the value in the unit of the
//!   limits and compares it with them ([`Limits::standing`]). For a level of a
//!   stage ([`Bounds::Stage`]) it takes the stage of the reading, and the
//!   level is short when that stage is at or above the level's own and
//!   recovered when it is below: the system's own stage is already smoothed, so
//!   there is no band between, and a level that is short alerts once its hold
//!   has passed and ends the moment the stage falls below it. The answer is
//!   [`Standing`], or `None` for a reading that is not this gauge's, which
//!   changes no state.
//! - The stage of each level of the memory pressure is fixed by
//!   [`Watched::pressure`] (the first level from [`PressureLevel::Elevated`],
//!   the critical level from [`PressureLevel::Critical`]), so the critical
//!   level lies past the first by the order of the stages, and the settings
//!   write no limit for it. A [`Bounds::Stage`] is made nowhere else: a
//!   [`Step`] cannot be made outside this module.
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
//! way round, that they are not of one unit, or that they could never move;
//! [`InvalidLadder`] says that, or that the levels are not of one unit, or
//! which way the critical level must be set against the warning level.

use core::cmp::Ordering;

use thiserror::Error;

use super::amount::{Amount, Measured};
use super::bytes::Bytes;
use super::gauge_id::{Alarm, DiskSlot, GaugeId, Level};
use super::kind::Direction;
use super::order::{DiskReaction, ReactionOrder, ReactionWhat};
use super::pressure::PressureLevel;
use super::process_group::ProcessGroup;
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
        enter: Amount,
        /// The leaving limit.
        leave: Amount,
    },
    /// A resource that is short above its entering limit has a leaving limit
    /// above it.
    #[error(
        "the leaving limit ({leave}) is above the entering limit ({enter}); it must be at most as high"
    )]
    LeaveAboveEnter {
        /// The entering limit.
        enter: Amount,
        /// The leaving limit.
        leave: Amount,
    },
    /// One limit is a size and the other a share.
    #[error(
        "the entering limit ({enter}) and the leaving limit ({leave}) must both be sizes or both be shares"
    )]
    MixedUnits {
        /// The entering limit.
        enter: Amount,
        /// The leaving limit.
        leave: Amount,
    },
    /// The leaving limit can never be passed: a level that is short above its
    /// entering limit that leaves at nothing, or one that is short below it
    /// that leaves at the whole (100%, or the largest size).
    #[error(
        "the leaving limit ({leave}) can never be passed, so the shortage would never end; it must be {}",
        .direction.reachable_leave()
    )]
    NeverRecovers {
        /// Which way short is.
        direction: Direction,
        /// The leaving limit.
        leave: Amount,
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

impl LimitSide {
    /// The side as a message says it.
    const fn word(self) -> &'static str {
        match self {
            Self::Enter => "entering",
            Self::Leave => "leaving",
        }
    }
}

/// Why the levels of a rule were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidLadder {
    /// The two limits of one level are the wrong way round, or not of one
    /// unit, or could never move.
    #[error("the {} level: {source}", .level.name())]
    Step {
        /// The level.
        level: Level,
        /// What is wrong with its limits.
        #[source]
        source: InvalidLimits,
    },
    /// A limit of the critical level is not of the unit of the warning level's.
    #[error(
        "the {} level's {} limit is not counted in the unit of the warning level's; the limits of a rule are all sizes or all shares",
        .level.name(),
        .side.word()
    )]
    MixedUnits {
        /// The level whose limit is of another unit.
        level: Level,
        /// Which of its limits.
        side: LimitSide,
    },
    /// The critical level does not start strictly past the warning level.
    #[error(
        "the critical entering limit ({critical}) must be {} the warning one ({warning})",
        .direction.short_side_word()
    )]
    CriticalEnter {
        /// The entering limit of the warning level.
        warning: Amount,
        /// The entering limit of the critical level.
        critical: Amount,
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
        warning: Amount,
        /// The leaving limit of the critical level.
        critical: Amount,
        /// Which way short is.
        direction: Direction,
    },
}

impl InvalidLadder {
    /// The level and the limit the refusal is about, which is where the
    /// settings point at.
    pub const fn at(&self) -> (Level, LimitSide) {
        match self {
            Self::Step { level, source } => (*level, source.side()),
            Self::MixedUnits { level, side } => (*level, *side),
            Self::CriticalEnter { .. } => (Level::Critical, LimitSide::Enter),
            Self::CriticalLeave { .. } => (Level::Critical, LimitSide::Leave),
        }
    }
}

impl InvalidLimits {
    /// The limit of the level the refusal is about, which is where the
    /// settings point at. A pair that is not of one unit, or is the wrong way
    /// round, is pointed at by its leaving limit, the one that is set against
    /// the other.
    pub const fn side(&self) -> LimitSide {
        match self {
            Self::LeaveBelowEnter { .. }
            | Self::LeaveAboveEnter { .. }
            | Self::MixedUnits { .. }
            | Self::NeverRecovers { .. } => LimitSide::Leave,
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

    /// Where a leaving limit that can be passed lies, in a message.
    const fn reachable_leave(self) -> &'static str {
        match self {
            Self::Below => "below 100% (or the largest size)",
            Self::Above => "above zero",
        }
    }
}

/// Where a reading stands against the two limits of a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Past the entering limit.
    Short,
    /// Not past the entering limit and not past the leaving limit: at either,
    /// or between them.
    Between,
    /// Past the leaving limit.
    Recovered,
}

/// The two limits of a resource: where a shortage starts and where it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    direction: Direction,
    enter: Amount,
    leave: Amount,
}

impl Limits {
    /// The limits of a resource that is short in `direction`.
    ///
    /// # Errors
    ///
    /// [`InvalidLimits`] when the two are not of one unit, when `leave` is not
    /// on the healthy side of `enter` or at it, or when a limit could never be
    /// passed on the way back: a leave of zero for a level short above, a
    /// leave of 100% or of the largest size for a level short below.
    pub(super) fn new(
        direction: Direction,
        enter: Amount,
        leave: Amount,
    ) -> Result<Self, InvalidLimits> {
        let Some(order) = enter.cmp_same(&leave) else {
            return Err(InvalidLimits::MixedUnits { enter, leave });
        };
        match (direction, order) {
            (Direction::Below, Ordering::Greater) => {
                return Err(InvalidLimits::LeaveBelowEnter { enter, leave });
            }
            (Direction::Above, Ordering::Less) => {
                return Err(InvalidLimits::LeaveAboveEnter { enter, leave });
            }
            _ => {}
        }
        match direction {
            Direction::Above if leave.is_zero() => {
                return Err(InvalidLimits::NeverRecovers { direction, leave });
            }
            Direction::Below if leave.is_whole() => {
                return Err(InvalidLimits::NeverRecovers { direction, leave });
            }
            Direction::Below | Direction::Above => {}
        }
        Ok(Self {
            direction,
            enter,
            leave,
        })
    }

    /// The limit a reading must pass to be short.
    pub const fn enter(&self) -> Amount {
        self.enter
    }

    /// The limit a reading must pass to be recovered.
    pub const fn leave(&self) -> Amount {
        self.leave
    }

    /// What the limits are counted in.
    pub const fn unit(&self) -> super::amount::Unit {
        self.enter.unit()
    }

    /// Where `measured` stands against the limits, strictly: exactly at a
    /// limit is not past it. `None` when `measured` is not in the unit of the
    /// limits, which the one caller ([`StepRef::judge`]) never lets happen
    /// (a test build stops there).
    pub(super) fn standing(&self, measured: Measured) -> Option<Standing> {
        debug_assert_eq!(
            measured.unit(),
            self.unit(),
            "a reading was taken in another unit than the limits"
        );
        let against_enter = measured.cmp_limit(&self.enter)?;
        let against_leave = measured.cmp_limit(&self.leave)?;
        let (short, recovered) = match self.direction {
            Direction::Below => (
                against_enter == Ordering::Less,
                against_leave == Ordering::Greater,
            ),
            Direction::Above => (
                against_enter == Ordering::Greater,
                against_leave == Ordering::Less,
            ),
        };
        Some(if short {
            Standing::Short
        } else if recovered {
            Standing::Recovered
        } else {
            Standing::Between
        })
    }
}

/// One level of a rule as the settings write it: the limits without a
/// direction, the time a shortage must last, and what to do. It is what a
/// [`Watched`] constructor takes, so no caller outside the domain says which
/// way the limits go. The amount is [`Bytes`] unless a constructor takes
/// shares as well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSpec<R, A = Bytes> {
    /// The limit a reading must pass to be short.
    pub enter: A,
    /// The limit a reading must pass to be recovered.
    pub leave: A,
    /// How long a shortage must last before it is reported. Zero reports it at
    /// the first reading that is short.
    pub hold: Span,
    /// What to do at each alert, in order, under which terms.
    pub reactions: Vec<Conditioned<R>>,
}

/// One level of the memory pressure as the settings write it: the time a
/// shortage must last, and what to do. It carries no stage: which stage a
/// level is short from is [`Watched::pressure`]'s, so no caller outside the
/// domain says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSpec<R> {
    /// How long a shortage must last before it is reported. Zero reports it at
    /// the first reading that is short.
    pub hold: Span,
    /// What to do at each alert, in order, under which terms.
    pub reactions: Vec<Conditioned<R>>,
}

/// What decides whether a reading is short at one level of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bounds {
    /// Two limits over an amount: short past the entering limit, recovered
    /// past the leaving limit.
    Amount(Limits),
    /// A stage of memory pressure: short when the reading's stage is at or
    /// above this one, recovered when it is below. Only [`Watched::pressure`]
    /// makes a level of this kind.
    Stage(PressureLevel),
}

impl Bounds {
    /// The limits, when the level is judged by limits.
    pub const fn limits(&self) -> Option<&Limits> {
        match self {
            Self::Amount(limits) => Some(limits),
            Self::Stage(_) => None,
        }
    }

    /// The stage the level is short from, when the level is judged by a stage.
    pub const fn stage(&self) -> Option<PressureLevel> {
        match self {
            Self::Amount(_) => None,
            Self::Stage(at) => Some(*at),
        }
    }

    /// Where `reading` of `gauge` stands against these bounds; `None` when the
    /// reading is not of `gauge`'s kind (or group). Only [`StepRef::judge`]
    /// calls it.
    fn judge(&self, gauge: &GaugeId, reading: &Reading) -> Option<Standing> {
        match self {
            Self::Amount(limits) => {
                let measured = reading.measured_for(gauge, limits.unit())?;
                limits.standing(measured)
            }
            Self::Stage(at) => {
                let stage = reading.pressure()?;
                Some(if stage >= *at {
                    Standing::Short
                } else {
                    Standing::Recovered
                })
            }
        }
    }
}

/// One level of a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step<R> {
    bounds: Bounds,
    hold: Span,
    reactions: Vec<Conditioned<R>>,
}

impl<R> Step<R> {
    /// A level of limits, and the limits it was made of.
    fn new<A: Into<Amount>>(
        direction: Direction,
        spec: StepSpec<R, A>,
    ) -> Result<(Self, Limits), InvalidLimits> {
        let limits = Limits::new(direction, spec.enter.into(), spec.leave.into())?;
        let step = Self {
            bounds: Bounds::Amount(limits),
            hold: spec.hold,
            reactions: spec.reactions,
        };
        Ok((step, limits))
    }

    /// A level that is short from the stage `at`. Only [`Watched::pressure`]
    /// calls it.
    fn staged(at: PressureLevel, spec: StageSpec<R>) -> Self {
        Self {
            bounds: Bounds::Stage(at),
            hold: spec.hold,
            reactions: spec.reactions,
        }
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
    /// [`InvalidLadder`] when the limits of a level are the wrong way round, of
    /// two units or could never move, the two levels are not of one unit, or
    /// the critical level is not past the warning level.
    pub(super) fn new<A: Into<Amount>>(
        direction: Direction,
        warning: StepSpec<R, A>,
        critical: Option<StepSpec<R, A>>,
        repeat_after: Span,
    ) -> Result<Self, InvalidLadder> {
        let (warning, warning_limits) =
            Step::new(direction, warning).map_err(|source| InvalidLadder::Step {
                level: Level::Warning,
                source,
            })?;
        let critical = critical
            .map(|spec| -> Result<Step<R>, InvalidLadder> {
                let (step, limits) =
                    Step::new(direction, spec).map_err(|source| InvalidLadder::Step {
                        level: Level::Critical,
                        source,
                    })?;
                check_units(&warning_limits, &limits)?;
                check_past(direction, &warning_limits, &limits)?;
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

/// Whether the critical limits are counted in the unit of the warning ones.
fn check_units(warning: &Limits, critical: &Limits) -> Result<(), InvalidLadder> {
    for (side, found, expected) in [
        (LimitSide::Enter, critical.enter(), warning.enter()),
        (LimitSide::Leave, critical.leave(), warning.leave()),
    ] {
        if found.unit() != expected.unit() {
            return Err(InvalidLadder::MixedUnits {
                level: Level::Critical,
                side,
            });
        }
    }
    Ok(())
}

/// Whether the critical limits lie past the warning ones. The two levels are
/// of one unit ([`check_units`]), so every comparison here answers.
fn check_past(
    direction: Direction,
    warning: &Limits,
    critical: &Limits,
) -> Result<(), InvalidLadder> {
    let enter_past = matches!(
        (direction, critical.enter().cmp_same(&warning.enter())),
        (Direction::Below, Some(Ordering::Less)) | (Direction::Above, Some(Ordering::Greater))
    );
    if !enter_past {
        return Err(InvalidLadder::CriticalEnter {
            warning: warning.enter(),
            critical: critical.enter(),
            direction,
        });
    }
    let leave_ok = matches!(
        (direction, critical.leave().cmp_same(&warning.leave())),
        (Direction::Below, Some(Ordering::Less | Ordering::Equal))
            | (Direction::Above, Some(Ordering::Greater | Ordering::Equal))
    );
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
    /// The commands memory, swap or a group of processes runs at an alert.
    Commands(&'a [Conditioned<CommandLine>]),
}

/// One level of a [`Watched`], lent to the judgement: which alarm it is, its
/// bounds and times, and what it does. Only [`Watched::step`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRef<'a> {
    alarm: Alarm,
    bounds: &'a Bounds,
    hold: Span,
    repeat_after: Span,
    reactions: Reactions<'a>,
}

impl<'a> StepRef<'a> {
    /// The gauge and the level.
    pub const fn alarm(&self) -> &Alarm {
        &self.alarm
    }

    /// What decides whether a reading is short at this level: the two limits,
    /// or the stage of memory pressure it is short from.
    pub const fn bounds(&self) -> &Bounds {
        self.bounds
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

    /// Where `reading` stands against this level: short, between the limits
    /// or recovered. `None` when the reading is not of this level's gauge (not
    /// the same kind of resource, or the reading of another group), which says
    /// nothing about it. This is the one place a reading meets a level.
    pub fn judge(&self, reading: &Reading) -> Option<Standing> {
        self.bounds.judge(&self.alarm.gauge, reading)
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
            (
                Reactions::Commands(commands),
                Reading::MemoryAvailable { .. }
                | Reading::SwapUsed(_)
                | Reading::ProcessMemory { .. }
                | Reading::MemoryPressure(_),
            ) if !commands.is_empty() => Some(ReactionOrder::Other {
                alarm: self.alarm.clone(),
                since,
                commands: commands.to_vec(),
            }),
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
    /// The resident memory of a group of processes.
    Processes {
        /// Which processes are counted, under which name.
        group: ProcessGroup,
        /// The levels, and the commands to run.
        ladder: Ladder<CommandLine>,
    },
    /// How hard the system says the memory is pressed.
    Pressure {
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
    /// recovered above the leaving ones. The limits are sizes or shares of the
    /// total, all of one unit.
    ///
    /// # Errors
    ///
    /// [`InvalidLadder`] when a level's `leave` is below its `enter`, the
    /// limits are not of one unit or could never move, or the critical level
    /// is not past the warning one.
    pub fn memory<A: Into<Amount>>(
        warning: StepSpec<CommandLine, A>,
        critical: Option<StepSpec<CommandLine, A>>,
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
    /// [`InvalidLadder`] when a level's `leave` is above its `enter`, a limit
    /// could never move, or the critical level is not past the warning one.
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

    /// The resident memory of the processes of `group`: short above the
    /// entering limits, recovered below the leaving ones.
    ///
    /// # Errors
    ///
    /// [`InvalidLadder`] when a level's `leave` is above its `enter`, a limit
    /// could never move, or the critical level is not past the warning one.
    pub fn processes(
        group: ProcessGroup,
        warning: StepSpec<CommandLine>,
        critical: Option<StepSpec<CommandLine>>,
        repeat_after: Span,
    ) -> Result<Self, InvalidLadder> {
        let direction = GaugeId::Processes(group.name().clone()).kind().direction();
        Ok(Self::Processes {
            ladder: Ladder::new(direction, warning, critical, repeat_after)?,
            group,
        })
    }

    /// The memory pressure the system reports: the first level is short from
    /// [`PressureLevel::Elevated`] up, the critical level from
    /// [`PressureLevel::Critical`]. A level has no limits to give: the stage a
    /// level is short from is fixed here and nowhere else, and the stages are
    /// ordered, so the critical level lies past the first one. Nothing can be
    /// refused, so this is no `Result`.
    pub fn pressure(
        warning: StageSpec<CommandLine>,
        critical: Option<StageSpec<CommandLine>>,
        repeat_after: Span,
    ) -> Self {
        Self::Pressure {
            ladder: Ladder {
                warning: Step::staged(PressureLevel::Elevated, warning),
                critical: critical.map(|spec| Step::staged(PressureLevel::Critical, spec)),
                repeat_after,
            },
        }
    }

    /// The group of processes the watch counts, when it is one.
    pub const fn group(&self) -> Option<&ProcessGroup> {
        match self {
            Self::Processes { group, .. } => Some(group),
            Self::Disk { .. } | Self::Memory { .. } | Self::Swap { .. } | Self::Pressure { .. } => {
                None
            }
        }
    }

    /// What is watched: the name, a disk's path, what a group counts.
    pub fn subject(&self) -> Subject {
        match self {
            Self::Disk { slot, path, .. } => Subject::Disk {
                slot: slot.clone(),
                path: path.clone(),
            },
            Self::Memory { .. } => Subject::Memory,
            Self::Swap { .. } => Subject::Swap,
            Self::Processes { group, .. } => Subject::Processes {
                name: group.name().clone(),
                selection: group.selection().mark(),
            },
            Self::Pressure { .. } => Subject::Pressure,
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
                bounds: &step.bounds,
                hold: step.hold,
                repeat_after: ladder.repeat_after,
                reactions: Reactions::Disk(&step.reactions),
            }),
            Self::Memory { ladder }
            | Self::Swap { ladder }
            | Self::Processes { ladder, .. }
            | Self::Pressure { ladder } => ladder.step(level).map(|step| StepRef {
                alarm,
                bounds: &step.bounds,
                hold: step.hold,
                repeat_after: ladder.repeat_after,
                reactions: Reactions::Commands(&step.reactions),
            }),
        }
    }

    /// How long reads must fail before that is reported.
    pub const fn probe_hold(&self) -> Span {
        match self {
            Self::Disk { ladder, .. } => ladder.probe_hold(),
            Self::Memory { ladder }
            | Self::Swap { ladder }
            | Self::Processes { ladder, .. }
            | Self::Pressure { ladder } => ladder.probe_hold(),
        }
    }

    /// How long after a report, while a shortage lasts, it is reported again.
    pub const fn repeat_after(&self) -> Span {
        match self {
            Self::Disk { ladder, .. } => ladder.repeat_after(),
            Self::Memory { ladder }
            | Self::Swap { ladder }
            | Self::Processes { ladder, .. }
            | Self::Pressure { ladder } => ladder.repeat_after(),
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
    use crate::domain::guard::ProcessPattern;
    use crate::domain::health::amount::{Percent, Unit};
    use crate::domain::health::gauge_id::{DiskName, GroupName};
    use crate::domain::health::kind::GaugeKind;
    use crate::domain::health::process_group::Selection;
    use crate::domain::health::reading::VolumeName;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(n: u64) -> Bytes {
        Bytes::new(n * GIB)
    }

    /// `n` GiB as a limit.
    fn size(n: u64) -> Amount {
        Amount::Size(gib(n))
    }

    /// `n` percent as a limit.
    fn share(n: u8) -> Amount {
        Amount::Share(Percent::new(n).unwrap())
    }

    fn spec<R>(enter: u64, leave: u64) -> StepSpec<R> {
        StepSpec {
            enter: gib(enter),
            leave: gib(leave),
            hold: Span::from_secs(60),
            reactions: vec![],
        }
    }

    fn share_spec<R>(enter: u8, leave: u8) -> StepSpec<R, Amount> {
        StepSpec {
            enter: share(enter),
            leave: share(leave),
            hold: Span::from_secs(60),
            reactions: vec![],
        }
    }

    #[test]
    fn a_resource_short_below_leaves_at_or_above_its_entering_limit() {
        assert!(Limits::new(Direction::Below, size(10), size(12)).is_ok());
        assert!(Limits::new(Direction::Below, size(10), size(10)).is_ok());
        assert_eq!(
            Limits::new(Direction::Below, size(10), size(9)),
            Err(InvalidLimits::LeaveBelowEnter {
                enter: size(10),
                leave: size(9)
            })
        );
        assert!(Limits::new(Direction::Below, share(15), share(20)).is_ok());
        assert!(Limits::new(Direction::Below, share(15), share(15)).is_ok());
        assert_eq!(
            Limits::new(Direction::Below, share(15), share(14)),
            Err(InvalidLimits::LeaveBelowEnter {
                enter: share(15),
                leave: share(14)
            })
        );
    }

    #[test]
    fn a_resource_short_above_leaves_at_or_below_its_entering_limit() {
        assert!(Limits::new(Direction::Above, size(8), size(6)).is_ok());
        assert!(Limits::new(Direction::Above, size(8), size(8)).is_ok());
        assert_eq!(
            Limits::new(Direction::Above, size(8), size(9)),
            Err(InvalidLimits::LeaveAboveEnter {
                enter: size(8),
                leave: size(9)
            })
        );
    }

    #[test]
    fn the_error_says_which_limit_is_on_the_wrong_side() {
        let below = Limits::new(Direction::Below, size(10), size(9)).unwrap_err();
        assert_eq!(
            below.to_string(),
            "the leaving limit (9 GiB) is below the entering limit (10 GiB); it must be at least as high"
        );
        let above = Limits::new(Direction::Above, size(8), size(9)).unwrap_err();
        assert!(above.to_string().contains("above the entering limit"));
        let share = Limits::new(Direction::Below, share(15), share(10)).unwrap_err();
        assert_eq!(
            share.to_string(),
            "the leaving limit (10%) is below the entering limit (15%); it must be at least as high"
        );
    }

    /// Every way `Limits::new` refuses a pair, and what it says.
    #[test]
    fn limits_that_are_mixed_or_could_never_move_are_refused() {
        use Direction::{Above, Below};
        let cases = [
            // (direction, enter, leave, refusal)
            (
                Below,
                size(10),
                share(20),
                Some(InvalidLimits::MixedUnits {
                    enter: size(10),
                    leave: share(20),
                }),
            ),
            (
                Above,
                share(20),
                size(10),
                Some(InvalidLimits::MixedUnits {
                    enter: share(20),
                    leave: size(10),
                }),
            ),
            // A level short above that leaves at nothing never recovers.
            (
                Above,
                size(8),
                Amount::Size(Bytes::new(0)),
                Some(InvalidLimits::NeverRecovers {
                    direction: Above,
                    leave: Amount::Size(Bytes::new(0)),
                }),
            ),
            (Above, size(8), Amount::Size(Bytes::new(1)), None),
            // A level short below that leaves at the whole never recovers.
            (
                Below,
                share(50),
                share(100),
                Some(InvalidLimits::NeverRecovers {
                    direction: Below,
                    leave: share(100),
                }),
            ),
            (Below, share(50), share(99), None),
            (
                Below,
                share(100),
                share(100),
                Some(InvalidLimits::NeverRecovers {
                    direction: Below,
                    leave: share(100),
                }),
            ),
            // A level short below that leaves at the largest size never recovers.
            (
                Below,
                size(1),
                Amount::Size(Bytes::new(u64::MAX)),
                Some(InvalidLimits::NeverRecovers {
                    direction: Below,
                    leave: Amount::Size(Bytes::new(u64::MAX)),
                }),
            ),
            (Below, size(1), Amount::Size(Bytes::new(u64::MAX - 1)), None),
            // A level that enters at nothing is never short, which is allowed:
            // it watches without alerting, and leaving at nothing can recover.
            (Below, Amount::Size(Bytes::new(0)), size(1), None),
            (Below, share(0), share(10), None),
            (
                Below,
                Amount::Size(Bytes::new(0)),
                Amount::Size(Bytes::new(0)),
                None,
            ),
            (Below, Amount::Size(Bytes::new(1)), size(1), None),
            (Below, share(1), share(1), None),
            // A level short above that enters at nothing is short at anything.
            (
                Above,
                Amount::Size(Bytes::new(0)),
                Amount::Size(Bytes::new(0)),
                Some(InvalidLimits::NeverRecovers {
                    direction: Above,
                    leave: Amount::Size(Bytes::new(0)),
                }),
            ),
            // A size is not a whole, whatever it is.
            (Below, size(1), size(100), None),
        ];
        for (direction, enter, leave, expected) in cases {
            assert_eq!(
                Limits::new(direction, enter, leave).err(),
                expected,
                "{direction:?} {enter} {leave}"
            );
        }
    }

    #[test]
    fn a_refusal_of_limits_that_never_move_says_what_would_do() {
        let never_back = Limits::new(Direction::Above, size(8), Amount::Size(Bytes::new(0)))
            .unwrap_err()
            .to_string();
        assert!(never_back.contains("can never be passed"), "{never_back}");
        assert!(never_back.contains("above zero"), "{never_back}");
        let never_back = Limits::new(Direction::Below, share(50), share(100))
            .unwrap_err()
            .to_string();
        assert!(never_back.contains("below 100%"), "{never_back}");
        let mixed = Limits::new(Direction::Below, size(10), share(20))
            .unwrap_err()
            .to_string();
        assert!(mixed.contains("both be sizes or both be shares"), "{mixed}");
    }

    /// The measured value of a size.
    fn measured(n: u64) -> Measured {
        Measured::Size(gib(n))
    }

    /// A share of 1000 bytes: `part` of them are available.
    fn ratio(part: u64) -> Measured {
        Measured::Ratio {
            part: Bytes::new(part),
            whole: Bytes::new(1000),
        }
    }

    #[test]
    fn below_is_short_under_the_entering_limit_and_recovered_over_the_leaving_one() {
        let limits = Limits::new(Direction::Below, size(10), size(12)).unwrap();
        let cases = [
            (measured(9), Standing::Short),
            (measured(10), Standing::Between),
            (measured(11), Standing::Between),
            (measured(12), Standing::Between),
            (
                Measured::Size(Bytes::new(12 * GIB + 1)),
                Standing::Recovered,
            ),
            (Measured::Size(Bytes::new(10 * GIB - 1)), Standing::Short),
        ];
        for (reading, expected) in cases {
            assert_eq!(limits.standing(reading), Some(expected), "{reading:?}");
        }
        assert_eq!((limits.enter(), limits.leave()), (size(10), size(12)));
        assert_eq!(limits.unit(), Unit::Size);
    }

    /// Limits of 15% and 20%, and 1000 bytes in all: 150 and 200 bytes.
    #[test]
    fn a_share_is_judged_exactly_at_and_around_each_limit() {
        let limits = Limits::new(Direction::Below, share(15), share(20)).unwrap();
        let cases = [
            (0, Standing::Short),
            (149, Standing::Short),
            (150, Standing::Between),
            (151, Standing::Between),
            (199, Standing::Between),
            (200, Standing::Between),
            (201, Standing::Recovered),
            (1000, Standing::Recovered),
        ];
        for (part, expected) in cases {
            assert_eq!(
                limits.standing(ratio(part)),
                Some(expected),
                "{part} of 1000"
            );
        }
        assert_eq!(limits.unit(), Unit::Share);
    }

    #[test]
    fn a_share_of_a_total_that_does_not_divide_is_not_rounded() {
        // 15% of 7 bytes is 1.05 bytes and 20% is 1.4: 1 byte is short, and
        // 2 bytes are past the leaving limit. Rounding either limit to a whole
        // byte would put 1 byte at the limit, not short.
        let limits = Limits::new(Direction::Below, share(15), share(20)).unwrap();
        let of_seven = |part| Measured::Ratio {
            part: Bytes::new(part),
            whole: Bytes::new(7),
        };
        assert_eq!(limits.standing(of_seven(0)), Some(Standing::Short));
        assert_eq!(limits.standing(of_seven(1)), Some(Standing::Short));
        assert_eq!(limits.standing(of_seven(2)), Some(Standing::Recovered));
        // 50% of 7 bytes is 3.5 bytes.
        let half = Limits::new(Direction::Below, share(50), share(60)).unwrap();
        assert_eq!(half.standing(of_seven(3)), Some(Standing::Short));
        assert_eq!(half.standing(of_seven(4)), Some(Standing::Between));
    }

    #[test]
    fn above_is_short_over_the_entering_limit_and_recovered_under_the_leaving_one() {
        let limits = Limits::new(Direction::Above, size(8), size(6)).unwrap();
        let cases = [
            (measured(9), Standing::Short),
            (measured(8), Standing::Between),
            (measured(7), Standing::Between),
            (measured(6), Standing::Between),
            (measured(5), Standing::Recovered),
            (Measured::Size(Bytes::new(8 * GIB + 1)), Standing::Short),
        ];
        for (reading, expected) in cases {
            assert_eq!(limits.standing(reading), Some(expected), "{reading:?}");
        }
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
        assert!(Watched::processes(java_group(), spec(8, 6), None, span).is_ok());
        assert!(Watched::processes(java_group(), spec(8, 10), None, span).is_err());
    }

    fn java_group() -> ProcessGroup {
        let pattern = ProcessPattern::new(vec!["java".into()], vec![], vec![]).unwrap();
        ProcessGroup::new(
            GroupName::new("java").unwrap(),
            Selection::new(vec![pattern], None, None).unwrap(),
        )
    }

    #[test]
    fn only_memory_takes_shares_and_a_share_rule_is_made_of_shares_only() {
        let span = Span::from_secs(60);
        assert!(Watched::memory(share_spec(15, 20), None, span).is_ok());
        assert!(
            Watched::memory(share_spec(15, 20), Some(share_spec(5, 8)), span).is_ok(),
            "two levels of shares"
        );
        // A size and a share in one level.
        let mixed_level = StepSpec {
            enter: size(2),
            leave: share(20),
            hold: Span::from_secs(60),
            reactions: vec![],
        };
        assert_eq!(
            Watched::memory(mixed_level, None, span).unwrap_err(),
            InvalidLadder::Step {
                level: Level::Warning,
                source: InvalidLimits::MixedUnits {
                    enter: size(2),
                    leave: share(20)
                }
            }
        );
        // Sizes in the warning level and shares in the critical one.
        let sizes: StepSpec<CommandLine, Amount> = StepSpec {
            enter: size(4),
            leave: size(5),
            hold: Span::from_secs(60),
            reactions: vec![],
        };
        let refused = Watched::memory(sizes.clone(), Some(share_spec(5, 8)), span).unwrap_err();
        assert_eq!(
            refused,
            InvalidLadder::MixedUnits {
                level: Level::Critical,
                side: LimitSide::Enter
            }
        );
        assert_eq!(refused.at(), (Level::Critical, LimitSide::Enter));
        assert!(refused.to_string().contains("all sizes or all shares"));
        // And the other way round.
        let refused = Watched::memory(share_spec(15, 20), Some(sizes), span).unwrap_err();
        assert!(matches!(refused, InvalidLadder::MixedUnits { .. }));
        // A limit that never moves, in a level of a ladder.
        let never = Watched::memory(share_spec(15, 100), None, span).unwrap_err();
        assert_eq!(
            never,
            InvalidLadder::Step {
                level: Level::Warning,
                source: InvalidLimits::NeverRecovers {
                    direction: Direction::Below,
                    leave: share(100)
                }
            }
        );
        assert_eq!(never.at(), (Level::Warning, LimitSide::Leave));
        assert!(Watched::memory(share_spec(0, 5), None, span).is_ok());
        let swap_never = Watched::swap(spec(8, 0), None, span).unwrap_err();
        assert!(swap_never.to_string().contains("can never be passed"));
    }

    #[test]
    fn the_critical_level_of_shares_must_lie_past_the_warning_level() {
        let span = Span::from_secs(60);
        // Below: the critical share is lower to enter, and no higher to leave.
        assert!(Watched::memory(share_spec(15, 20), Some(share_spec(5, 8)), span).is_ok());
        assert!(Watched::memory(share_spec(15, 20), Some(share_spec(5, 20)), span).is_ok());
        assert_eq!(
            Watched::memory(share_spec(15, 20), Some(share_spec(15, 20)), span).unwrap_err(),
            InvalidLadder::CriticalEnter {
                warning: share(15),
                critical: share(15),
                direction: Direction::Below
            }
        );
        assert_eq!(
            Watched::memory(share_spec(15, 20), Some(share_spec(5, 21)), span).unwrap_err(),
            InvalidLadder::CriticalLeave {
                warning: share(20),
                critical: share(21),
                direction: Direction::Below
            }
        );
        let message = Watched::memory(share_spec(15, 20), Some(share_spec(15, 20)), span)
            .unwrap_err()
            .to_string();
        assert_eq!(
            message,
            "the critical entering limit (15%) must be below the warning one (15%)"
        );
    }

    /// (kind, warning enter and leave, critical enter and leave, what is refused).
    /// Disk and memory are short below, swap and processes above.
    #[allow(clippy::type_complexity, reason = "a table of cases")]
    fn ladder_cases() -> Vec<(GaugeKind, (u64, u64), (u64, u64), Option<InvalidLadder>)> {
        use GaugeKind::{DiskFree, MemoryAvailable, ProcessMemory, SwapUsed};
        let enter = |warning, critical, direction| InvalidLadder::CriticalEnter {
            warning: size(warning),
            critical: size(critical),
            direction,
        };
        let leave = |warning, critical, direction| InvalidLadder::CriticalLeave {
            warning: size(warning),
            critical: size(critical),
            direction,
        };
        let step = |level, enter, leave| InvalidLadder::Step {
            level,
            source: InvalidLimits::LeaveBelowEnter {
                enter: size(enter),
                leave: size(leave),
            },
        };
        vec![
            (DiskFree, (30, 32), (10, 12), None),
            (DiskFree, (30, 32), (10, 32), None),
            (DiskFree, (30, 32), (10, 10), None),
            (MemoryAvailable, (4, 5), (1, 2), None),
            (SwapUsed, (8, 6), (16, 12), None),
            (SwapUsed, (8, 6), (16, 6), None),
            (ProcessMemory, (8, 6), (16, 12), None),
            (
                ProcessMemory,
                (8, 6),
                (8, 6),
                Some(enter(8, 8, Direction::Above)),
            ),
            (
                ProcessMemory,
                (8, 6),
                (16, 5),
                Some(leave(6, 5, Direction::Above)),
            ),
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
                GaugeKind::ProcessMemory => Watched::processes(
                    java_group(),
                    spec(warn_enter, warn_leave),
                    Some(spec(crit_enter, crit_leave)),
                    span,
                ),
                // No limits to put out of order: the table has no such case.
                GaugeKind::MemoryPressure => {
                    Ok(Watched::pressure(stage_spec(60), Some(stage_spec(0)), span))
                }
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
        assert_eq!(warning.bounds().limits().map(Limits::enter), Some(size(8)));
        assert_eq!(warning.bounds().stage(), None);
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
                .order_for(&memory_reading(1, 8), began),
            Some(ReactionOrder::Other {
                alarm: Alarm {
                    gauge: GaugeId::Memory,
                    level: Level::Warning
                },
                since: began,
                commands: vec![Conditioned::always(line.clone())]
            })
        );
        let group = Watched::processes(
            java_group(),
            StepSpec {
                reactions: vec![Conditioned::always(line.clone())],
                ..spec(2, 1)
            },
            None,
            span,
        )
        .unwrap();
        let reading = Reading::ProcessMemory {
            group: GroupName::new("java").unwrap(),
            resident: gib(3),
            count: 1,
            unread: 0,
        };
        assert_eq!(
            group
                .step(Level::Warning)
                .unwrap()
                .order_for(&reading, began),
            Some(ReactionOrder::Other {
                alarm: Alarm {
                    gauge: GaugeId::Processes(GroupName::new("java").unwrap()),
                    level: Level::Warning
                },
                since: began,
                commands: vec![Conditioned::always(line)]
            })
        );
    }

    fn memory_reading(available_gib: u64, total_gib: u64) -> Reading {
        Reading::MemoryAvailable {
            available: gib(available_gib),
            total: gib(total_gib),
        }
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

    fn disk_reading(n: u64) -> Reading {
        Reading::DiskFree {
            volume: VolumeName::new("/").unwrap(),
            free: gib(n),
        }
    }

    fn bytes_of_memory(available: u64, total: u64) -> Reading {
        Reading::MemoryAvailable {
            available: Bytes::new(available),
            total: Bytes::new(total),
        }
    }

    fn processes_reading(name: &str, n: u64) -> Reading {
        Reading::ProcessMemory {
            group: GroupName::new(name).unwrap(),
            resident: gib(n),
            count: 1,
            unread: 0,
        }
    }

    /// The first level of a rule of each unit and direction, with the
    /// readings of its own gauge and where each stands. A reading of another
    /// gauge is always no answer, whatever its number is.
    #[test]
    fn judge_answers_for_the_readings_of_its_own_gauge_and_for_no_other() {
        use Standing::{Between, Recovered, Short};
        let span = Span::from_secs(1);
        let total = 1000;
        type Case = (&'static str, Watched, Vec<(Reading, Standing)>);
        let cases: Vec<Case> = vec![
            (
                // size, below
                "disk",
                Watched::disk(DiskSlot::Main, "/", spec(10, 12), None, span).unwrap(),
                vec![
                    (disk_reading(9), Short),
                    (disk_reading(10), Between),
                    (disk_reading(12), Between),
                    (disk_reading(13), Recovered),
                ],
            ),
            (
                // size, below, of a memory reading that has a total
                "memory",
                Watched::memory(spec(4, 5), None, span).unwrap(),
                vec![
                    (memory_reading(3, 100), Short),
                    (memory_reading(4, 100), Between),
                    (memory_reading(5, 100), Between),
                    (memory_reading(6, 100), Recovered),
                ],
            ),
            (
                // share, below: 15% and 20% of 1000 bytes are 150 and 200
                "memory",
                Watched::memory(share_spec(15, 20), None, span).unwrap(),
                vec![
                    (bytes_of_memory(149, total), Short),
                    (bytes_of_memory(150, total), Between),
                    (bytes_of_memory(151, total), Between),
                    (bytes_of_memory(200, total), Between),
                    (bytes_of_memory(201, total), Recovered),
                ],
            ),
            (
                // size, above
                "swap",
                Watched::swap(spec(8, 6), None, span).unwrap(),
                vec![
                    (Reading::SwapUsed(gib(9)), Short),
                    (Reading::SwapUsed(gib(8)), Between),
                    (Reading::SwapUsed(gib(6)), Between),
                    (Reading::SwapUsed(gib(5)), Recovered),
                ],
            ),
            (
                // size, above, of the group of that name
                "java",
                Watched::processes(java_group(), spec(8, 6), None, span).unwrap(),
                vec![
                    (processes_reading("java", 9), Short),
                    (processes_reading("java", 8), Between),
                    (processes_reading("java", 6), Between),
                    (processes_reading("java", 5), Recovered),
                ],
            ),
        ];
        let foreign: Vec<(&str, Reading)> = vec![
            ("disk", disk_reading(1)),
            ("disk", disk_reading(100)),
            ("memory", memory_reading(1, 100)),
            ("memory", memory_reading(100, 100)),
            ("swap", Reading::SwapUsed(gib(0))),
            ("swap", Reading::SwapUsed(gib(100))),
            ("java", processes_reading("java", 0)),
            ("java", processes_reading("java", 100)),
            ("other", processes_reading("other", 0)),
            ("other", processes_reading("other", 100)),
        ];
        for (label, watched, own) in cases {
            let step = watched.step(Level::Warning).unwrap();
            for (reading, expected) in own {
                assert_eq!(step.judge(&reading), Some(expected), "{label}: {reading:?}");
            }
            for (other, reading) in &foreign {
                if *other != label {
                    assert_eq!(step.judge(reading), None, "{label} given {reading:?}");
                }
            }
        }
    }

    #[test]
    fn a_critical_level_judges_by_its_own_limits() {
        let span = Span::from_secs(1);
        let watched = Watched::memory(share_spec(15, 20), Some(share_spec(5, 8)), span).unwrap();
        let warning = watched.step(Level::Warning).unwrap();
        let critical = watched.step(Level::Critical).unwrap();
        let reading = bytes_of_memory(100, 1000); // 10%
        assert_eq!(warning.judge(&reading), Some(Standing::Short));
        assert_eq!(critical.judge(&reading), Some(Standing::Recovered));
        assert_eq!(
            critical.judge(&bytes_of_memory(50, 1000)),
            Some(Standing::Between)
        );
        assert_eq!(
            critical.judge(&bytes_of_memory(49, 1000)),
            Some(Standing::Short)
        );
    }

    fn stage_spec(hold: u64) -> StageSpec<CommandLine> {
        StageSpec {
            hold: Span::from_secs(hold),
            reactions: vec![],
        }
    }

    fn stage(level: PressureLevel) -> Reading {
        Reading::MemoryPressure(level)
    }

    /// The first level is short from Elevated and the critical level from
    /// Critical, whatever the settings say; below its stage a level is
    /// recovered at once, and there is no band between.
    #[test]
    fn the_levels_of_pressure_are_short_from_their_own_stage_and_recovered_below_it() {
        use PressureLevel::{Critical, Elevated, Normal};
        use Standing::{Recovered, Short};
        let watched = Watched::pressure(stage_spec(60), Some(stage_spec(0)), Span::from_secs(900));
        assert_eq!(watched.id(), GaugeId::Pressure);
        assert_eq!(watched.subject(), Subject::Pressure);
        let warning = watched.step(Level::Warning).unwrap();
        let critical = watched.step(Level::Critical).unwrap();
        assert_eq!(warning.bounds().stage(), Some(Elevated));
        assert_eq!(critical.bounds().stage(), Some(Critical));
        assert_eq!(warning.bounds().limits(), None);
        for (reading, first, second) in [
            (Normal, Recovered, Recovered),
            (Elevated, Short, Recovered),
            (Critical, Short, Short),
        ] {
            assert_eq!(warning.judge(&stage(reading)), Some(first), "{reading:?}");
            assert_eq!(critical.judge(&stage(reading)), Some(second), "{reading:?}");
        }
        assert_eq!(watched.probe_hold(), Span::from_secs(60));
        assert_eq!(watched.repeat_after(), Span::from_secs(900));
        assert_eq!(critical.hold(), Span::from_secs(0));
        assert_eq!(
            watched.step(Level::Warning).map(|step| step.alarm().name()),
            Some("pressure".to_owned())
        );
    }

    #[test]
    fn a_level_of_pressure_gives_no_answer_for_another_resource_and_no_other_level_for_pressure() {
        let span = Span::from_secs(1);
        let watched = Watched::pressure(stage_spec(1), None, span);
        assert!(watched.step(Level::Critical).is_none());
        let warning = watched.step(Level::Warning).unwrap();
        for other in [
            disk_reading(1),
            memory_reading(1, 8),
            Reading::SwapUsed(gib(100)),
            processes_reading("java", 100),
        ] {
            assert_eq!(warning.judge(&other), None, "{other:?}");
        }
        let swap = Watched::swap(spec(8, 6), None, span).unwrap();
        assert_eq!(
            swap.step(Level::Warning)
                .unwrap()
                .judge(&stage(PressureLevel::Critical)),
            None
        );
    }

    #[test]
    fn an_alert_of_pressure_orders_commands_like_memory_does() {
        let line = CommandLine::new("notify", vec![]);
        let began = Timestamp::from_micros(5_000_000);
        let watched = Watched::pressure(
            StageSpec {
                hold: Span::from_secs(1),
                reactions: vec![Conditioned::always(line.clone())],
            },
            None,
            Span::from_secs(1),
        );
        let warning = watched.step(Level::Warning).unwrap();
        assert_eq!(
            warning.order_for(&stage(PressureLevel::Elevated), began),
            Some(ReactionOrder::Other {
                alarm: Alarm {
                    gauge: GaugeId::Pressure,
                    level: Level::Warning
                },
                since: began,
                commands: vec![Conditioned::always(line)]
            })
        );
    }
}
