//! How pressing a reclaim of space is, and how far it may reach for it.
//!
//! ```text
//!   OrderRank::urgency() ──> Urgency { Routine | Critical }     (an order of the health check)
//!   a schedule, a warning ──> Urgency::Routine
//!   Urgency::pressure()  ──> Pressure::Warning | Pressure::Critical   (the bands a reclaim may take from)
//! ```
//!
//! # Invariants
//!
//! - Whether an order is critical is [`OrderRank`](crate::domain::health::OrderRank)'s
//!   to say ([`OrderRank::urgency`](crate::domain::health::OrderRank::urgency)),
//!   and which bands a pressure reaches is
//!   [`Pressure::reaches`](crate::domain::space::Pressure::reaches)'s: this
//!   module only names the two values and maps one to the other, once.
//! - A reclaim that nobody made urgent is [`Urgency::Routine`].

use crate::domain::space::Pressure;

/// How pressing a reclaim is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Urgency {
    /// An ordinary reclaim: a person's, a schedule's, or the reaction to a
    /// warning.
    #[default]
    Routine,
    /// The reaction to a critical shortage of disk: the space is needed more
    /// than what is kept or claimed.
    Critical,
}

impl Urgency {
    /// The pressure a reclaim of this urgency runs under: the one place the
    /// two are matched.
    pub const fn pressure(self) -> Pressure {
        match self {
            Self::Routine => Pressure::Warning,
            Self::Critical => Pressure::Critical,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_routine_reclaim_is_a_warning_and_a_critical_one_is_critical() {
        assert_eq!(Urgency::Routine.pressure(), Pressure::Warning);
        assert_eq!(Urgency::Critical.pressure(), Pressure::Critical);
    }
}
