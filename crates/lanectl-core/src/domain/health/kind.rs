//! The resources lanectl can watch, and which way is short.
//!
//! ```text
//!   DiskFree          short when BELOW the entering limit   recovered when ABOVE the leaving limit
//!   MemoryAvailable   short when BELOW the entering limit   recovered when ABOVE the leaving limit
//!   SwapUsed          short when ABOVE the entering limit   recovered when BELOW the leaving limit
//!   ProcessMemory     short when ABOVE the entering limit   recovered when BELOW the leaving limit
//!   MemoryPressure    short when the stage is AT or ABOVE the level's stage   recovered below it
//! ```
//!
//! # Invariants
//!
//! - The set is closed: a resource that is added is a new variant, and the
//!   compiler lists every place that has to learn it.
//! - Each kind has one stable name (`disk`, `memory`, `swap`, `processes`, `pressure`),
//!   spelt here and nowhere else. Settings, the store and the output all take it from
//!   [`GaugeKind::name`].
//! - Which way is short is a property of the kind ([`GaugeKind::direction`]),
//!   not of a rule, so no rule can call a full disk healthy.

use crate::domain::names::named;

named! {
    /// A resource lanectl watches. [`ALL`](Self::ALL) lists the kinds in the
    /// order status lists them, and the name of a kind is how the settings and
    /// the output spell it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum GaugeKind {
        /// The free space on one volume.
        DiskFree => "disk",
        /// The memory available to programs.
        MemoryAvailable => "memory",
        /// The swap in use.
        SwapUsed => "swap",
        /// The resident memory of a group of processes.
        ProcessMemory => "processes",
        /// How hard the system says the memory is pressed: the load, as the
        /// memory and the swap in use are capacity.
        MemoryPressure => "pressure",
    }
}

/// Which side of its entering limit a reading is short on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Short when the reading is below the entering limit; the resource
    /// recovers above the leaving limit.
    Below,
    /// Short when the reading is above the entering limit; the resource
    /// recovers below the leaving limit.
    Above,
}

impl GaugeKind {
    /// Which side of its entering limit this resource is short on.
    pub const fn direction(self) -> Direction {
        match self {
            Self::DiskFree | Self::MemoryAvailable => Direction::Below,
            Self::SwapUsed | Self::ProcessMemory | Self::MemoryPressure => Direction::Above,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_one_name_and_the_name_finds_the_kind() {
        let names: Vec<&str> = GaugeKind::ALL.iter().map(|kind| kind.name()).collect();
        assert_eq!(names, ["disk", "memory", "swap", "processes", "pressure"]);
        for kind in GaugeKind::ALL {
            assert_eq!(GaugeKind::from_name(kind.name()), Some(kind));
        }
        assert_eq!(GaugeKind::from_name("cpu"), None);
        assert_eq!(GaugeKind::from_name("Disk"), None);
    }

    #[test]
    fn disk_and_memory_are_short_below_and_swap_processes_and_pressure_are_short_above() {
        assert_eq!(GaugeKind::DiskFree.direction(), Direction::Below);
        assert_eq!(GaugeKind::MemoryAvailable.direction(), Direction::Below);
        assert_eq!(GaugeKind::SwapUsed.direction(), Direction::Above);
        assert_eq!(GaugeKind::ProcessMemory.direction(), Direction::Above);
        assert_eq!(GaugeKind::MemoryPressure.direction(), Direction::Above);
    }
}
