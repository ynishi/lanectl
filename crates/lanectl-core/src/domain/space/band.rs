//! The order of deletion: which occupants go first.
//!
//! ```text
//!   Band  Stale < Idle < Recent < Kept < Claimed        the earlier band goes first
//!
//!   Band::of(touched, now, ages, marks)
//!        claimed by a lane's run                 ──> Claimed
//!        a keep in force touches it              ──> Kept
//!        a copy of a resource beyond its count   ──> Stale
//!        otherwise by age:  >= stale_after ──> Stale,  >= idle_after ──> Idle,  else Recent
//!
//!   Staleness { default Ages, Ages by Kind } ──ages_of(kind)──> Ages
//! ```
//!
//! # Invariants
//!
//! - A keep and a claim only put an occupant later in the order ("keep it as
//!   long as possible"); they never make it impossible to take. Whether a
//!   pressure may reach a band is the need's ([`Pressure::reaches`]).
//! - [`Band::of`] is the one place a band is given.
//! - `idle_after` is longer than zero and `stale_after` is not shorter than
//!   it.
//!
//! [`Pressure::reaches`]: super::need::Pressure::reaches

use super::kind::Kind;
use crate::domain::time::{Span, Timestamp};

/// A band of the order of deletion. Earlier bands go first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Band {
    /// Untouched for long, or a copy of a resource beyond its count.
    Stale,
    /// Untouched for a while.
    Idle,
    /// Touched lately.
    Recent,
    /// A keep in force touches it.
    Kept,
    /// A lane's run claims it.
    Claimed,
}

impl Band {
    /// Every band, first to go first.
    pub const ALL: [Self; 5] = [
        Self::Stale,
        Self::Idle,
        Self::Recent,
        Self::Kept,
        Self::Claimed,
    ];

    /// The name of the band, as the output writes it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stale => "stale",
            Self::Idle => "idle",
            Self::Recent => "recent",
            Self::Kept => "kept",
            Self::Claimed => "claimed",
        }
    }

    /// The band of an occupant last touched at `touched`, at `now`, with the
    /// ages of its kind and the marks on it: the one place a band is given.
    pub fn of(touched: Timestamp, now: Timestamp, ages: &Ages, marks: Marks) -> Self {
        if marks.claimed {
            return Self::Claimed;
        }
        if marks.kept {
            return Self::Kept;
        }
        if marks.surplus {
            return Self::Stale;
        }
        let age = now.since(touched);
        if age >= ages.stale_after {
            Self::Stale
        } else if age >= ages.idle_after {
            Self::Idle
        } else {
            Self::Recent
        }
    }
}

impl core::fmt::Display for Band {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

/// What lies on one occupant besides its age.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Marks {
    /// A lane's run claims it.
    pub claimed: bool,
    /// A keep in force touches it.
    pub kept: bool,
    /// It is a copy of a resource beyond the resource's count.
    pub surplus: bool,
}

/// Why ages were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidAges {
    /// `idle_after` is zero.
    #[error("idle_after must be longer than zero")]
    IdleIsZero,
    /// `stale_after` is shorter than `idle_after`.
    #[error("stale_after must not be shorter than idle_after")]
    StaleBeforeIdle,
}

/// How long an occupant goes untouched before it is idle, and before it is
/// stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ages {
    idle_after: Span,
    stale_after: Span,
}

/// A day, in seconds.
const DAY_SECS: u64 = 24 * 60 * 60;

impl Ages {
    /// The ages of a kind no setting names: idle after 3 days, stale after 14.
    pub const DEFAULT: Self = Self {
        idle_after: Span::from_secs(3 * DAY_SECS),
        stale_after: Span::from_secs(14 * DAY_SECS),
    };

    /// Ages of `idle_after` and `stale_after`.
    ///
    /// # Errors
    ///
    /// [`InvalidAges`] when `idle_after` is zero or `stale_after` is shorter.
    pub fn new(idle_after: Span, stale_after: Span) -> Result<Self, InvalidAges> {
        if idle_after.as_micros() == 0 {
            return Err(InvalidAges::IdleIsZero);
        }
        if stale_after < idle_after {
            return Err(InvalidAges::StaleBeforeIdle);
        }
        Ok(Self {
            idle_after,
            stale_after,
        })
    }

    /// How long untouched before idle.
    pub const fn idle_after(&self) -> Span {
        self.idle_after
    }

    /// How long untouched before stale.
    pub const fn stale_after(&self) -> Span {
        self.stale_after
    }
}

/// The ages of each kind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Staleness {
    by_kind: Vec<(Kind, Ages)>,
}

impl Staleness {
    /// The ages the settings give for some kinds; every other kind has
    /// [`Ages::DEFAULT`]. A kind given twice takes the last.
    pub fn new(by_kind: impl IntoIterator<Item = (Kind, Ages)>) -> Self {
        let mut list: Vec<(Kind, Ages)> = Vec::new();
        for (kind, ages) in by_kind {
            list.retain(|(known, _)| *known != kind);
            list.push((kind, ages));
        }
        list.sort_by_key(|(kind, _)| *kind);
        Self { by_kind: list }
    }

    /// The ages of `kind`.
    pub fn ages_of(&self, kind: Kind) -> Ages {
        self.by_kind
            .iter()
            .find(|(known, _)| *known == kind)
            .map_or(Ages::DEFAULT, |(_, ages)| *ages)
    }

    /// The ages the settings gave, by kind.
    pub fn written(&self) -> &[(Kind, Ages)] {
        &self.by_kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::from_micros(1_000_000_000_000_000);

    fn ago(days: u64) -> Timestamp {
        NOW.saturating_sub(Span::from_secs(days * DAY_SECS))
    }

    #[test]
    fn the_bands_go_in_their_order() {
        assert!(Band::Stale < Band::Idle);
        assert!(Band::Idle < Band::Recent);
        assert!(Band::Recent < Band::Kept);
        assert!(Band::Kept < Band::Claimed);
    }

    #[test]
    fn age_gives_stale_idle_or_recent() {
        let ages = Ages::DEFAULT;
        let none = Marks::default();
        assert_eq!(Band::of(ago(20), NOW, &ages, none), Band::Stale);
        assert_eq!(Band::of(ago(14), NOW, &ages, none), Band::Stale);
        assert_eq!(Band::of(ago(5), NOW, &ages, none), Band::Idle);
        assert_eq!(Band::of(ago(1), NOW, &ages, none), Band::Recent);
    }

    #[test]
    fn a_claim_over_a_keep_over_a_surplus_over_age() {
        let ages = Ages::DEFAULT;
        let all = Marks {
            claimed: true,
            kept: true,
            surplus: true,
        };
        assert_eq!(Band::of(ago(90), NOW, &ages, all), Band::Claimed);
        let kept = Marks {
            claimed: false,
            ..all
        };
        assert_eq!(Band::of(ago(90), NOW, &ages, kept), Band::Kept);
        let surplus = Marks {
            surplus: true,
            ..Marks::default()
        };
        assert_eq!(Band::of(ago(0), NOW, &ages, surplus), Band::Stale);
    }

    #[test]
    fn ages_are_in_order() {
        assert_eq!(
            Ages::new(Span::from_secs(0), Span::from_secs(1)),
            Err(InvalidAges::IdleIsZero)
        );
        assert_eq!(
            Ages::new(Span::from_secs(2), Span::from_secs(1)),
            Err(InvalidAges::StaleBeforeIdle)
        );
        let ages = Ages::new(Span::from_secs(1), Span::from_secs(2)).unwrap();
        let staleness = Staleness::new([(Kind::Cache, ages)]);
        assert_eq!(staleness.ages_of(Kind::Cache), ages);
        assert_eq!(staleness.ages_of(Kind::CargoTarget), Ages::DEFAULT);
    }
}
