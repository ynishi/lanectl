//! What a probe read of a resource, and the volume a disk reading is about.
//!
//! ```text
//!   Probe::Read(Reading)    the probe took a reading
//!   Probe::Failed           the probe could not: nothing is known
//!
//!   Reading::DiskFree { volume, free }   free space of one volume
//!   Reading::MemoryAvailable(bytes)      memory available to programs
//!   Reading::SwapUsed(bytes)             swap in use
//! ```
//!
//! # Invariants
//!
//! - A reading that could not be taken is [`Probe::Failed`], never a
//!   [`Reading`] of zero: a zero would be judged as a shortage, and the rules
//!   leave the state of a resource alone when nothing is known of it.
//! - [`VolumeName`] is an opaque name. The adapter that read the disk chose
//!   it (the mount point), and the domain only compares and shows it.

use core::fmt;

use super::bytes::Bytes;
use super::kind::GaugeKind;
use crate::domain::ids::InvalidName;

/// The name of a volume: the mount point the adapter found it under.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    /// The memory available to programs.
    MemoryAvailable(Bytes),
    /// The swap in use.
    SwapUsed(Bytes),
}

impl Reading {
    /// The resource this is a reading of.
    pub fn kind(&self) -> GaugeKind {
        match self {
            Self::DiskFree { .. } => GaugeKind::DiskFree,
            Self::MemoryAvailable(_) => GaugeKind::MemoryAvailable,
            Self::SwapUsed(_) => GaugeKind::SwapUsed,
        }
    }

    /// The amount read: free, available or used, by the kind.
    pub fn amount(&self) -> Bytes {
        match self {
            Self::DiskFree { free, .. } => *free,
            Self::MemoryAvailable(bytes) | Self::SwapUsed(bytes) => *bytes,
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

    fn volume(name: &str) -> VolumeName {
        VolumeName::new(name).unwrap()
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
    fn a_reading_knows_its_kind_and_its_amount() {
        let disk = Reading::DiskFree {
            volume: volume("/"),
            free: Bytes::new(5),
        };
        assert_eq!(disk.kind(), GaugeKind::DiskFree);
        assert_eq!(disk.amount(), Bytes::new(5));
        let memory = Reading::MemoryAvailable(Bytes::new(6));
        assert_eq!(memory.kind(), GaugeKind::MemoryAvailable);
        assert_eq!(memory.amount(), Bytes::new(6));
        let swap = Reading::SwapUsed(Bytes::new(7));
        assert_eq!(swap.kind(), GaugeKind::SwapUsed);
        assert_eq!(swap.amount(), Bytes::new(7));
    }
}
