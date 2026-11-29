//! The resources lanectl can watch, and which way is short.
//!
//! ```text
//!   DiskFree          short when BELOW the entering limit   recovered when ABOVE the leaving limit
//!   MemoryAvailable   short when BELOW the entering limit   recovered when ABOVE the leaving limit
//!   SwapUsed          short when ABOVE the entering limit   recovered when BELOW the leaving limit
//!   ProcessMemory     short when ABOVE the entering limit   recovered when BELOW the leaving limit
//! ```
//!
//! # Invariants
//!
//! - The set is closed: a resource that is added is a new variant, and the
//!   compiler lists every place that has to learn it.
//! - Each kind has one stable name (`disk`, `memory`, `swap`, `processes`),
//!   spelt here and nowhere else. Settings, the store and the output all take it from
//!   [`GaugeKind::name`].
//! - Which way is short is a property of the kind ([`GaugeKind::direction`]),
//!   not of a rule, so no rule can call a full disk healthy.

/// A resource lanectl watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GaugeKind {
    /// The free space on one volume.
    DiskFree,
    /// The memory available to programs.
    MemoryAvailable,
    /// The swap in use.
    SwapUsed,
    /// The resident memory of a group of processes.
    ProcessMemory,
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
    /// Every kind, in the order status lists them.
    pub const ALL: [Self; 4] = [
        Self::DiskFree,
        Self::MemoryAvailable,
        Self::SwapUsed,
        Self::ProcessMemory,
    ];

    /// The name of the kind as the settings and the output spell it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::DiskFree => "disk",
            Self::MemoryAvailable => "memory",
            Self::SwapUsed => "swap",
            Self::ProcessMemory => "processes",
        }
    }

    /// The kind a name stands for, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Which side of its entering limit this resource is short on.
    pub const fn direction(self) -> Direction {
        match self {
            Self::DiskFree | Self::MemoryAvailable => Direction::Below,
            Self::SwapUsed | Self::ProcessMemory => Direction::Above,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_one_name_and_the_name_finds_the_kind() {
        let names: Vec<&str> = GaugeKind::ALL.iter().map(|kind| kind.name()).collect();
        assert_eq!(names, ["disk", "memory", "swap", "processes"]);
        for kind in GaugeKind::ALL {
            assert_eq!(GaugeKind::from_name(kind.name()), Some(kind));
        }
        assert_eq!(GaugeKind::from_name("cpu"), None);
        assert_eq!(GaugeKind::from_name("Disk"), None);
    }

    #[test]
    fn disk_and_memory_are_short_below_and_swap_and_processes_are_short_above() {
        assert_eq!(GaugeKind::DiskFree.direction(), Direction::Below);
        assert_eq!(GaugeKind::MemoryAvailable.direction(), Direction::Below);
        assert_eq!(GaugeKind::SwapUsed.direction(), Direction::Above);
        assert_eq!(GaugeKind::ProcessMemory.direction(), Direction::Above);
    }
}
