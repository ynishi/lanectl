//! A rule for one resource: two limits, a time to hold, an interval to repeat
//! at, and what to do.
//!
//! ```text
//!   Limits { enter, leave }      short when past `enter`, recovered when past `leave`
//!                                (the same side as `enter` is short, `leave` is further out)
//!   Terms  { limits, hold, repeat_after }
//!   GaugeRule::Disk   { terms, reactions: Vec<Conditioned<DiskReaction>> }
//!   GaugeRule::Memory { terms, commands:  Vec<Conditioned<CommandLine>>  }
//!   GaugeRule::Swap   { terms, commands:  Vec<Conditioned<CommandLine>>  }
//!
//!   disk, memory      enter = 10 GiB   leave = 12 GiB      short below 10, recovered above 12
//!   swap              enter =  8 GiB   leave =  6 GiB      short above  8, recovered below  6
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
//! - A rule is built by the constructor of its kind, which checks the limits
//!   against the direction of that kind. A rule whose variant and limits
//!   disagree about the direction cannot be made.
//!
//! # Errors
//!
//! [`InvalidLimits`] names which way the two limits are the wrong way round.

use thiserror::Error;

use super::bytes::Bytes;
use super::kind::{Direction, GaugeKind};
use super::order::{DiskReaction, ReactionOrder};
use super::reading::Reading;
use super::terms::{Conditioned, ReactionKey};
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
    pub fn new(direction: Direction, enter: Bytes, leave: Bytes) -> Result<Self, InvalidLimits> {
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

/// What every rule has: the limits, the time a shortage must last before it is
/// reported, and how often a report that still holds is repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terms {
    limits: Limits,
    hold: Span,
    repeat_after: Span,
}

impl Terms {
    /// The terms of a rule for `kind`.
    ///
    /// # Errors
    ///
    /// [`InvalidLimits`] when `leave` is not on the healthy side of `enter`
    /// for `kind`.
    pub fn new(
        kind: GaugeKind,
        enter: Bytes,
        leave: Bytes,
        hold: Span,
        repeat_after: Span,
    ) -> Result<Self, InvalidLimits> {
        Ok(Self {
            limits: Limits::new(kind.direction(), enter, leave)?,
            hold,
            repeat_after,
        })
    }

    /// The two limits.
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// How long a shortage must last before it is reported. Zero reports it at
    /// the first reading that is short.
    pub const fn hold(&self) -> Span {
        self.hold
    }

    /// How long after a report, while the shortage lasts, it is reported
    /// again.
    pub const fn repeat_after(&self) -> Span {
        self.repeat_after
    }
}

/// A rule for one resource. What it says to do depends on the resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GaugeRule {
    /// A rule for the free space of a volume.
    Disk {
        /// The limits and times.
        terms: Terms,
        /// What to do at each alert, in order, under which terms.
        reactions: Vec<Conditioned<DiskReaction>>,
    },
    /// A rule for the memory available to programs.
    Memory {
        /// The limits and times.
        terms: Terms,
        /// The commands to run at each alert, in order, under which terms.
        commands: Vec<Conditioned<CommandLine>>,
    },
    /// A rule for the swap in use.
    Swap {
        /// The limits and times.
        terms: Terms,
        /// The commands to run at each alert, in order, under which terms.
        commands: Vec<Conditioned<CommandLine>>,
    },
}

impl GaugeRule {
    /// A rule for the free space of a volume: short below `enter`, recovered
    /// above `leave`.
    ///
    /// # Errors
    ///
    /// [`InvalidLimits`] when `leave` is below `enter`.
    pub fn disk(
        enter: Bytes,
        leave: Bytes,
        hold: Span,
        repeat_after: Span,
        reactions: Vec<Conditioned<DiskReaction>>,
    ) -> Result<Self, InvalidLimits> {
        Ok(Self::Disk {
            terms: Terms::new(GaugeKind::DiskFree, enter, leave, hold, repeat_after)?,
            reactions,
        })
    }

    /// A rule for the memory available to programs: short below `enter`,
    /// recovered above `leave`.
    ///
    /// # Errors
    ///
    /// [`InvalidLimits`] when `leave` is below `enter`.
    pub fn memory(
        enter: Bytes,
        leave: Bytes,
        hold: Span,
        repeat_after: Span,
        commands: Vec<Conditioned<CommandLine>>,
    ) -> Result<Self, InvalidLimits> {
        Ok(Self::Memory {
            terms: Terms::new(GaugeKind::MemoryAvailable, enter, leave, hold, repeat_after)?,
            commands,
        })
    }

    /// A rule for the swap in use: short above `enter`, recovered below
    /// `leave`.
    ///
    /// # Errors
    ///
    /// [`InvalidLimits`] when `leave` is above `enter`.
    pub fn swap(
        enter: Bytes,
        leave: Bytes,
        hold: Span,
        repeat_after: Span,
        commands: Vec<Conditioned<CommandLine>>,
    ) -> Result<Self, InvalidLimits> {
        Ok(Self::Swap {
            terms: Terms::new(GaugeKind::SwapUsed, enter, leave, hold, repeat_after)?,
            commands,
        })
    }

    /// The resource the rule is for.
    pub fn kind(&self) -> GaugeKind {
        match self {
            Self::Disk { .. } => GaugeKind::DiskFree,
            Self::Memory { .. } => GaugeKind::MemoryAvailable,
            Self::Swap { .. } => GaugeKind::SwapUsed,
        }
    }

    /// The limits and times.
    pub fn terms(&self) -> &Terms {
        match self {
            Self::Disk { terms, .. } | Self::Memory { terms, .. } | Self::Swap { terms, .. } => {
                terms
            }
        }
    }

    /// Every reaction the rule carries that has terms, in order, with its name
    /// and the command it runs (`None` for a cleaning). This is how a record
    /// found in the store is matched to what is written now. A reaction without
    /// terms is left out: it keeps no record, so a row left from when it had
    /// terms is not about it any more.
    pub fn named_reactions(&self) -> Vec<(ReactionKey, Option<&CommandLine>)> {
        let kind = self.kind();
        match self {
            Self::Disk { reactions, .. } => reactions
                .iter()
                .filter(|step| !step.terms.is_unconditional())
                .map(|step| {
                    (
                        ReactionKey::of(kind, &step.what),
                        match &step.what {
                            DiskReaction::Command(line) => Some(line),
                            DiskReaction::Clean => None,
                        },
                    )
                })
                .collect(),
            Self::Memory { commands, .. } | Self::Swap { commands, .. } => commands
                .iter()
                .filter(|step| !step.terms.is_unconditional())
                .map(|step| (ReactionKey::of(kind, &step.what), Some(&step.what)))
                .collect(),
        }
    }

    /// The order an alert about `reading` turns into, for a shortage that
    /// began at `since`: `None` when the rule says to do nothing, or when
    /// `reading` is not of the rule's kind.
    pub(super) fn order_for(&self, reading: &Reading, since: Timestamp) -> Option<ReactionOrder> {
        match (self, reading) {
            (Self::Disk { reactions, .. }, Reading::DiskFree { volume, .. })
                if !reactions.is_empty() =>
            {
                Some(ReactionOrder::Disk {
                    volume: volume.clone(),
                    since,
                    reactions: reactions.clone(),
                })
            }
            (Self::Memory { commands, .. }, Reading::MemoryAvailable(_))
            | (Self::Swap { commands, .. }, Reading::SwapUsed(_))
                if !commands.is_empty() =>
            {
                Some(ReactionOrder::Other {
                    kind: self.kind(),
                    since,
                    commands: commands.clone(),
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::reading::VolumeName;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn gib(n: u64) -> Bytes {
        Bytes::new(n * GIB)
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
        assert!(GaugeRule::disk(gib(10), gib(12), span, span, vec![]).is_ok());
        assert!(GaugeRule::disk(gib(10), gib(9), span, span, vec![]).is_err());
        assert!(GaugeRule::memory(gib(2), gib(3), span, span, vec![]).is_ok());
        assert!(GaugeRule::memory(gib(2), gib(1), span, span, vec![]).is_err());
        assert!(GaugeRule::swap(gib(8), gib(6), span, span, vec![]).is_ok());
        assert!(GaugeRule::swap(gib(8), gib(10), span, span, vec![]).is_err());
    }

    #[test]
    fn a_rule_knows_its_kind_and_its_terms() {
        let hold = Span::from_secs(60);
        let repeat = Span::from_secs(900);
        let rule = GaugeRule::swap(gib(8), gib(6), hold, repeat, vec![]).unwrap();
        assert_eq!(rule.kind(), GaugeKind::SwapUsed);
        assert_eq!(rule.terms().hold(), hold);
        assert_eq!(rule.terms().repeat_after(), repeat);
        assert_eq!(rule.terms().limits().enter(), gib(8));
    }

    #[test]
    fn an_order_is_made_only_when_the_rule_has_something_to_do_and_the_reading_is_its_own() {
        let span = Span::from_secs(1);
        let line = CommandLine::new("notify", vec![]);
        let volume = VolumeName::new("/").unwrap();
        let disk_reading = Reading::DiskFree {
            volume: volume.clone(),
            free: gib(1),
        };
        let began = Timestamp::from_micros(5_000_000);
        let silent = GaugeRule::disk(gib(10), gib(12), span, span, vec![]).unwrap();
        assert_eq!(silent.order_for(&disk_reading, began), None);
        let acting = GaugeRule::disk(
            gib(10),
            gib(12),
            span,
            span,
            vec![Conditioned::always(DiskReaction::Command(line.clone()))],
        )
        .unwrap();
        assert_eq!(
            acting.order_for(&disk_reading, began),
            Some(ReactionOrder::Disk {
                volume,
                since: began,
                reactions: vec![Conditioned::always(DiskReaction::Command(line.clone()))]
            })
        );
        assert_eq!(acting.order_for(&Reading::SwapUsed(gib(1)), began), None);
        let memory = GaugeRule::memory(
            gib(2),
            gib(3),
            span,
            span,
            vec![Conditioned::always(line.clone())],
        )
        .unwrap();
        assert_eq!(
            memory.order_for(&Reading::MemoryAvailable(gib(1)), began),
            Some(ReactionOrder::Other {
                kind: GaugeKind::MemoryAvailable,
                since: began,
                commands: vec![Conditioned::always(line)]
            })
        );
    }
}
