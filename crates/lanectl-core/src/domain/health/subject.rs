//! What a state was judged for: the resource, and for the disk the path whose
//! volume the rule watches.
//!
//! ```text
//!   Subject::Disk { path }   free space of the volume that holds `path`
//!   Subject::Memory          the memory available to programs
//!   Subject::Swap            the swap in use
//! ```
//!
//! # Invariants
//!
//! - A state belongs to the rule it was judged under. The subject is what the
//!   rule is about, so two rules for the same resource have the same subject
//!   exactly when a state of one may be taken over by the other: a disk rule
//!   for another path watches another volume, and the shortage of the old one
//!   says nothing about the new one.
//! - The kind follows from the subject, so no record can name a resource and
//!   a subject that do not fit.
//! - The disk path is text, as the settings file wrote it, and is compared as
//!   such; it is not resolved, so the same volume reached by two spellings of
//!   a path is two subjects.

use super::kind::GaugeKind;

/// What one rule is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    /// The free space of the volume that holds `path`.
    Disk {
        /// A path on the volume, as the settings file wrote it.
        path: String,
    },
    /// The memory available to programs.
    Memory,
    /// The swap in use.
    Swap,
}

impl Subject {
    /// The resource.
    pub const fn kind(&self) -> GaugeKind {
        match self {
            Self::Disk { .. } => GaugeKind::DiskFree,
            Self::Memory => GaugeKind::MemoryAvailable,
            Self::Swap => GaugeKind::SwapUsed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_names_its_resource() {
        let disk = Subject::Disk {
            path: "/data".into(),
        };
        assert_eq!(disk.kind(), GaugeKind::DiskFree);
        assert_eq!(Subject::Memory.kind(), GaugeKind::MemoryAvailable);
        assert_eq!(Subject::Swap.kind(), GaugeKind::SwapUsed);
    }

    #[test]
    fn two_disk_subjects_are_the_same_only_for_the_same_path() {
        let at = |path: &str| Subject::Disk { path: path.into() };
        assert_eq!(at("/data"), at("/data"));
        assert_ne!(at("/data"), at("/data/"));
        assert_ne!(at("/data"), at("/"));
    }
}
