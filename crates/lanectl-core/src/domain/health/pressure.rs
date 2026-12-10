//! How hard the operating system says the memory is pressed: the stage of
//! memory pressure, the one measure of load that the health check judges.
//!
//! ```text
//!   Normal < Elevated < Critical        "normal" "elevated" "critical"
//!
//!   Reading::MemoryPressure(PressureLevel)    what a probe read
//!   Bounds::Stage(at)                         a level that is short from stage `at` up
//! ```
//!
//! The stage is not a size and not a share. It is what the operating system
//! itself calls pressure, already smoothed by the system: how much memory is
//! free, or how much swap is used, are measures of capacity, and a machine can
//! use all of both without any program waiting for memory. Which number of the
//! system makes which stage is the adapter's (`infra::probe_pressure`); the
//! domain only sees the stage.
//!
//! # Invariants
//!
//! - The stages are ordered, and the order is the order of the declaration:
//!   a stage is "at least" another by `>=`, which is the one comparison a level
//!   of a rule makes ([`StepRef::judge`](super::StepRef::judge)).
//! - A stage the system did not give, or one that is none of these three, is
//!   not a stage: the adapter fails the read, and the check records that the
//!   resource cannot be read, which is [`Probe::Failed`](super::Probe::Failed)
//!   and not [`PressureLevel::Normal`].
//! - Each stage has one name, spelt in the declaration and nowhere else; the
//!   store and the output take it from [`PressureLevel::name`].

use crate::domain::names::named;

named! {
    /// A stage of memory pressure, from the one that needs nothing to the one
    /// at which programs are stopped to free memory. Ordered: a later stage is
    /// the greater.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum PressureLevel {
        /// Memory is not under pressure.
        Normal => "normal",
        /// Memory is under pressure: the system has begun to reclaim it.
        Elevated => "elevated",
        /// Memory is under heavy pressure: programs wait for memory or are
        /// stopped to free it.
        Critical => "critical",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stages_are_ordered_and_have_one_name_each() {
        assert!(PressureLevel::Normal < PressureLevel::Elevated);
        assert!(PressureLevel::Elevated < PressureLevel::Critical);
        let names: Vec<&str> = PressureLevel::ALL
            .iter()
            .map(|level| level.name())
            .collect();
        assert_eq!(names, ["normal", "elevated", "critical"]);
        for level in PressureLevel::ALL {
            assert_eq!(PressureLevel::from_name(level.name()), Some(level));
        }
        assert_eq!(PressureLevel::from_name("Critical"), None);
        assert_eq!(PressureLevel::from_name(""), None);
    }
}
