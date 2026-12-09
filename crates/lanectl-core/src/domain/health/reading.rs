//! What a probe read of a resource, what an event writes down of it, and the
//! volume a disk reading is about.
//!
//! ```text
//!   Probe::Read(Reading)    the probe took a reading
//!   Probe::Failed           the probe could not: nothing is known
//!
//!   Reading::DiskFree { volume, free }                         free space of one volume
//!   Reading::MemoryAvailable { available, total }              memory available to programs, and all of it
//!   Reading::SwapUsed(bytes)                                   swap in use
//!   Reading::ProcessMemory { group, resident, count, unread }  resident memory of a group of processes
//!
//!   Reading::measured_for(gauge, unit) ──> Measured   what the reading says in the unit of a limit
//!   Reading::note()                    ──> ReadingNote   what an event writes down
//! ```
//!
//! # Invariants
//!
//! - A reading that could not be taken is [`Probe::Failed`], never a
//!   [`Reading`] of zero: a zero would be judged as a shortage, and the rules
//!   leave the state of a resource alone when nothing is known of it.
//! - A reading of memory always carries the total, because a limit may be a
//!   share of it. A machine that reports no total gives no reading at all (the
//!   adapter fails the read), so the total is never zero in one.
//! - What a reading is judged by is [`Reading::measured_for`] and nothing else
//!   takes a number out of a reading to compare it. It answers for a gauge of
//!   the reading's own kind only (a group's reading only for the group of that
//!   name), so a reading of another resource is not "a reading of zero" for
//!   this one but no answer. Only `StepRef::judge` calls it.
//! - What an event keeps of a reading is a [`ReadingNote`], not the reading:
//!   a note holds what a person reads in the log (the memory that was
//!   available, not the total), and nothing is judged by it.
//! - [`VolumeName`] is an opaque name. The adapter that read the disk chose
//!   it (the mount point), and the domain only compares and shows it.

use core::fmt;

use super::amount::{Measured, Unit};
use super::bytes::Bytes;
use super::gauge_id::{GaugeId, GroupName};
use super::kind::GaugeKind;
use crate::domain::ids::InvalidName;

/// The name of a volume: the mount point the adapter found it under.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct VolumeName(String);

impl VolumeName {
    /// Wraps the name of a volume.
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "volume name",
            });
        }
        Ok(Self(raw))
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VolumeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One reading of one resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// The free space of a volume, available to the user lanectl runs as.
    DiskFree {
        /// The volume the space is on.
        volume: VolumeName,
        /// How much is free.
        free: Bytes,
    },
    /// The memory available to programs, and the memory there is.
    MemoryAvailable {
        /// How much is available.
        available: Bytes,
        /// How much there is in all. Never zero in a reading.
        total: Bytes,
    },
    /// The swap in use.
    SwapUsed(Bytes),
    /// The resident memory of the processes of a group.
    ProcessMemory {
        /// The group the reading is about.
        group: GroupName,
        /// The sum of the resident memory of the processes that belong to it.
        resident: Bytes,
        /// How many processes the sum is of.
        count: u32,
        /// How many processes that belong to it have no readable resident
        /// memory, and are not in the sum.
        unread: u32,
    },
}

/// What an event writes down of a reading: the same things a person reads in
/// the log, and not what is judged. It is not a [`Reading`] and cannot be
/// judged.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum ReadingNote {
    /// The free space of a volume.
    DiskFree {
        /// The volume the space is on.
        volume: VolumeName,
        /// How much was free.
        free: Bytes,
    },
    /// The memory that was available.
    MemoryAvailable(Bytes),
    /// The swap that was in use.
    SwapUsed(Bytes),
    /// The resident memory of a group of processes.
    ProcessMemory {
        /// The group.
        group: GroupName,
        /// The sum of the resident memory of the processes in it.
        resident: Bytes,
        /// How many processes the sum is of.
        count: u32,
        /// How many that belong to it could not be read.
        unread: u32,
    },
}

impl Reading {
    /// The resource this is a reading of.
    pub fn kind(&self) -> GaugeKind {
        match self {
            Self::DiskFree { .. } => GaugeKind::DiskFree,
            Self::MemoryAvailable { .. } => GaugeKind::MemoryAvailable,
            Self::SwapUsed(_) => GaugeKind::SwapUsed,
            Self::ProcessMemory { .. } => GaugeKind::ProcessMemory,
        }
    }

    /// What this reading says of `gauge`, in `unit`: `None` when the reading
    /// is of another kind of resource, of another group, or cannot be said in
    /// that unit. Only a memory reading has a share.
    pub(super) fn measured_for(&self, gauge: &GaugeId, unit: Unit) -> Option<Measured> {
        if self.kind() != gauge.kind() {
            return None;
        }
        match (self, unit) {
            (Self::DiskFree { free, .. }, Unit::Size) => Some(Measured::Size(*free)),
            (Self::MemoryAvailable { available, .. }, Unit::Size) => {
                Some(Measured::Size(*available))
            }
            (Self::MemoryAvailable { available, total }, Unit::Share) => Some(Measured::Ratio {
                part: *available,
                whole: *total,
            }),
            (Self::SwapUsed(used), Unit::Size) => Some(Measured::Size(*used)),
            (
                Self::ProcessMemory {
                    group, resident, ..
                },
                Unit::Size,
            ) => matches!(gauge, GaugeId::Processes(name) if name == group)
                .then_some(Measured::Size(*resident)),
            (
                Self::DiskFree { .. } | Self::SwapUsed(_) | Self::ProcessMemory { .. },
                Unit::Share,
            ) => None,
        }
    }

    /// What an event writes down of this reading.
    pub fn note(&self) -> ReadingNote {
        match self {
            Self::DiskFree { volume, free } => ReadingNote::DiskFree {
                volume: volume.clone(),
                free: *free,
            },
            Self::MemoryAvailable { available, .. } => ReadingNote::MemoryAvailable(*available),
            Self::SwapUsed(used) => ReadingNote::SwapUsed(*used),
            Self::ProcessMemory {
                group,
                resident,
                count,
                unread,
            } => ReadingNote::ProcessMemory {
                group: group.clone(),
                resident: *resident,
                count: *count,
                unread: *unread,
            },
        }
    }
}

/// What a probe gave for one resource: a reading, or the fact that it could
/// not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// The probe took a reading.
    Read(Reading),
    /// The probe could not read the resource.
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::health::gauge_id::{DiskSlot, GaugeId};

    fn volume(name: &str) -> VolumeName {
        VolumeName::new(name).unwrap()
    }

    fn group(name: &str) -> GroupName {
        GroupName::new(name).unwrap()
    }

    fn disk() -> Reading {
        Reading::DiskFree {
            volume: volume("/"),
            free: Bytes::new(5),
        }
    }

    fn memory() -> Reading {
        Reading::MemoryAvailable {
            available: Bytes::new(6),
            total: Bytes::new(60),
        }
    }

    fn swap() -> Reading {
        Reading::SwapUsed(Bytes::new(7))
    }

    fn processes(name: &str) -> Reading {
        Reading::ProcessMemory {
            group: group(name),
            resident: Bytes::new(8),
            count: 2,
            unread: 1,
        }
    }

    #[test]
    fn a_volume_name_is_not_empty_and_is_kept_as_written() {
        assert_eq!(
            VolumeName::new("").unwrap_err(),
            InvalidName::Empty {
                kind: "volume name"
            }
        );
        assert_eq!(
            volume("/System/Volumes/Data").as_str(),
            "/System/Volumes/Data"
        );
        assert_eq!(volume("/").to_string(), "/");
    }

    #[test]
    fn a_reading_knows_its_kind() {
        assert_eq!(disk().kind(), GaugeKind::DiskFree);
        assert_eq!(memory().kind(), GaugeKind::MemoryAvailable);
        assert_eq!(swap().kind(), GaugeKind::SwapUsed);
        assert_eq!(processes("java").kind(), GaugeKind::ProcessMemory);
    }

    fn gauges() -> Vec<(&'static str, GaugeId)> {
        vec![
            ("disk", GaugeId::Disk(DiskSlot::Main)),
            ("memory", GaugeId::Memory),
            ("swap", GaugeId::Swap),
            ("java", GaugeId::Processes(group("java"))),
            ("other", GaugeId::Processes(group("other"))),
        ]
    }

    /// Each reading, the gauge it is of, and what it says in each unit.
    #[test]
    fn a_reading_says_a_size_or_a_ratio_only_of_its_own_gauge() {
        let size = |n| Some(Measured::Size(Bytes::new(n)));
        let cases = [
            (disk(), "disk", size(5), None),
            (
                memory(),
                "memory",
                size(6),
                Some(Measured::Ratio {
                    part: Bytes::new(6),
                    whole: Bytes::new(60),
                }),
            ),
            (swap(), "swap", size(7), None),
            (processes("java"), "java", size(8), None),
            (processes("other"), "other", size(8), None),
        ];
        for (reading, own, as_size, as_share) in cases {
            for (name, gauge) in gauges() {
                let (want_size, want_share) = if name == own {
                    (as_size, as_share)
                } else {
                    (None, None)
                };
                assert_eq!(
                    reading.measured_for(&gauge, Unit::Size),
                    want_size,
                    "{reading:?} for {name}"
                );
                assert_eq!(
                    reading.measured_for(&gauge, Unit::Share),
                    want_share,
                    "{reading:?} for {name} as a share"
                );
            }
        }
    }

    #[test]
    fn a_note_keeps_what_a_person_reads_and_leaves_the_total_out() {
        assert_eq!(
            disk().note(),
            ReadingNote::DiskFree {
                volume: volume("/"),
                free: Bytes::new(5)
            }
        );
        assert_eq!(memory().note(), ReadingNote::MemoryAvailable(Bytes::new(6)));
        assert_eq!(swap().note(), ReadingNote::SwapUsed(Bytes::new(7)));
        assert_eq!(
            processes("java").note(),
            ReadingNote::ProcessMemory {
                group: group("java"),
                resident: Bytes::new(8),
                count: 2,
                unread: 1,
            }
        );
    }
}
