//! How much space is wanted, and how far a reclaim may go for it.
//!
//! ```text
//!   Need::of(recover_above, free, pressure)
//!        amount = recover_above - free      (zero when free is already above it)
//!        met_at(free now)                   free now >= recover_above: the reclaim stops
//!        short_after(free after)            recover_above - free after, none when met
//!   Pressure::Warning   reaches Stale and Idle
//!   Pressure::Critical  reaches every band, Kept and Claimed included
//! ```
//!
//! # Invariants
//!
//! - A need of zero selects nothing ([`Need::is_nothing`]).
//! - [`Pressure::reaches`] is the one place that says which bands a pressure
//!   may take from.

use super::band::Band;
use crate::domain::health::Bytes;

/// How hard the disk is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(
    feature = "infra",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Pressure {
    /// Short, but not badly: only what nobody needs soon is taken.
    Warning,
    /// Badly short: everything that can be had again may be taken.
    Critical,
}

impl Pressure {
    /// The name of the pressure, as the output writes it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    /// Whether this pressure may take from `band`.
    pub const fn reaches(self, band: Band) -> bool {
        match self {
            Self::Warning => matches!(band, Band::Stale | Band::Idle),
            Self::Critical => true,
        }
    }
}

/// How much space a reclaim is to free, and under which pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Need {
    recover_above: Bytes,
    free: Bytes,
    pressure: Pressure,
}

impl Need {
    /// The need when `free` is free and the disk is to have more than
    /// `recover_above` free.
    pub const fn of(recover_above: Bytes, free: Bytes, pressure: Pressure) -> Self {
        Self {
            recover_above,
            free,
            pressure,
        }
    }

    /// How much is to be freed: what is free short of `recover_above`, zero
    /// when nothing is.
    pub const fn amount(&self) -> Bytes {
        Bytes::new(self.recover_above.get().saturating_sub(self.free.get()))
    }

    /// Whether nothing is to be freed.
    pub const fn is_nothing(&self) -> bool {
        self.amount().get() == 0
    }

    /// The pressure.
    pub const fn pressure(&self) -> Pressure {
        self.pressure
    }

    /// The free space the need was made from.
    pub const fn free(&self) -> Bytes {
        self.free
    }

    /// The free space the disk is to have.
    pub const fn recover_above(&self) -> Bytes {
        self.recover_above
    }

    /// Whether the disk meets the need when `free` is free: the one place a
    /// reclaim asks, after each removal, whether to stop.
    pub const fn met_at(&self, free: Bytes) -> bool {
        free.get() >= self.recover_above.get()
    }

    /// How much is still short after a reclaim, when `free_after` is free;
    /// `None` when the need is met. The one place that decides whether a
    /// reclaim ends with
    /// [`NeedUnmet`](crate::domain::watch::WatchEvent::NeedUnmet).
    pub const fn short_after(&self, free_after: Bytes) -> Option<Bytes> {
        if self.is_nothing() {
            return None;
        }
        let short = self.recover_above.get().saturating_sub(free_after.get());
        if short == 0 {
            None
        } else {
            Some(Bytes::new(short))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_need_is_what_is_short_of_the_mark() {
        let need = Need::of(Bytes::new(100), Bytes::new(30), Pressure::Warning);
        assert_eq!(need.amount(), Bytes::new(70));
        assert!(!need.is_nothing());
        let met = Need::of(Bytes::new(100), Bytes::new(130), Pressure::Critical);
        assert_eq!(met.amount(), Bytes::new(0));
        assert!(met.is_nothing());
    }

    #[test]
    fn what_is_short_after_a_reclaim_and_whether_it_is_met_are_read_from_the_disk() {
        let need = Need::of(Bytes::new(100), Bytes::new(30), Pressure::Warning);
        assert_eq!(need.short_after(Bytes::new(80)), Some(Bytes::new(20)));
        assert_eq!(need.short_after(Bytes::new(100)), None);
        assert!(!need.met_at(Bytes::new(99)));
        assert!(need.met_at(Bytes::new(100)));
        let met = Need::of(Bytes::new(100), Bytes::new(130), Pressure::Warning);
        assert_eq!(met.short_after(Bytes::new(10)), None);
    }

    #[test]
    fn a_warning_reaches_stale_and_idle_and_a_critical_everything() {
        for band in Band::ALL {
            assert!(Pressure::Critical.reaches(band));
        }
        assert!(Pressure::Warning.reaches(Band::Stale));
        assert!(Pressure::Warning.reaches(Band::Idle));
        assert!(!Pressure::Warning.reaches(Band::Recent));
        assert!(!Pressure::Warning.reaches(Band::Kept));
        assert!(!Pressure::Warning.reaches(Band::Claimed));
    }
}
