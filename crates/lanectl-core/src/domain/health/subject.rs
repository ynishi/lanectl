//! What a state was judged for: the thing that is watched, and for a disk the
//! path whose volume the rule watches.
//!
//! ```text
//!   Subject::Disk { slot, path }   free space of the volume that holds `path`; `slot` names the disk
//!   Subject::Memory                the memory available to programs
//!   Subject::Swap                  the swap in use
//!
//!   Subject::id()                         ──> GaugeId   (the name; the kind follows from it)
//!   Subject::from_stored(GaugeId, path?)  ──> Subject | InvalidSubject
//! ```
//!
//! # Invariants
//!
//! - A state belongs to the rule it was judged under. The subject is what the
//!   rule is about, so two rules for the same gauge have the same subject
//!   exactly when a state of one may be taken over by the other: a disk rule
//!   for another path watches another volume, and the shortage of the old one
//!   says nothing about the new one.
//! - The name follows from the subject ([`Subject::id`]), and a name and a
//!   subject are never carried apart, so no record can name a gauge and a
//!   subject that do not fit. What kind of resource it is, is asked of
//!   [`GaugeId::kind`], not of the subject.
//! - The disk path is text, as the settings file wrote it, and is compared as
//!   such; it is not resolved, so the same volume reached by two spellings of
//!   a path is two subjects.
//! - A path belongs to a disk and to nothing else: [`Subject::from_stored`]
//!   is the one place that says so for a name and a path that were stored.
//!
//! # Errors
//!
//! [`InvalidSubject`] for a stored name and path that do not fit together.

use thiserror::Error;

use super::gauge_id::{DiskSlot, GaugeId};

/// Why a stored name and path are no subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidSubject {
    /// A disk has no path.
    #[error("a disk needs a path")]
    DiskWithoutPath,
    /// A gauge that is not a disk has a path.
    #[error("only a disk has a path")]
    PathWithoutDisk,
}

/// What one rule is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    /// The free space of the volume that holds `path`.
    Disk {
        /// Which disk of the settings.
        slot: DiskSlot,
        /// A path on the volume, as the settings file wrote it.
        path: String,
    },
    /// The memory available to programs.
    Memory,
    /// The swap in use.
    Swap,
}

impl Subject {
    /// The name of what is watched.
    pub fn id(&self) -> GaugeId {
        match self {
            Self::Disk { slot, .. } => GaugeId::Disk(slot.clone()),
            Self::Memory => GaugeId::Memory,
            Self::Swap => GaugeId::Swap,
        }
    }

    /// The subject a stored name and path say: a disk needs its path, and no
    /// other gauge has one.
    ///
    /// # Errors
    ///
    /// [`InvalidSubject`] when a disk has no path or another gauge has one.
    pub fn from_stored(id: GaugeId, path: Option<String>) -> Result<Self, InvalidSubject> {
        match (id, path) {
            (GaugeId::Disk(slot), Some(path)) => Ok(Self::Disk { slot, path }),
            (GaugeId::Memory, None) => Ok(Self::Memory),
            (GaugeId::Swap, None) => Ok(Self::Swap),
            (GaugeId::Disk(_), None) => Err(InvalidSubject::DiskWithoutPath),
            (GaugeId::Memory | GaugeId::Swap, Some(_)) => Err(InvalidSubject::PathWithoutDisk),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::gauge_id::DiskName;
    use super::super::kind::GaugeKind;
    use super::*;

    fn disk(slot: DiskSlot, path: &str) -> Subject {
        Subject::Disk {
            slot,
            path: path.into(),
        }
    }

    fn data() -> DiskSlot {
        DiskSlot::Named(DiskName::new("data").unwrap())
    }

    #[test]
    fn a_subject_names_what_is_watched_and_the_name_says_the_kind() {
        let cases = [
            (disk(DiskSlot::Main, "/"), "disk", GaugeKind::DiskFree),
            (disk(data(), "/vol/data"), "disk:data", GaugeKind::DiskFree),
            (Subject::Memory, "memory", GaugeKind::MemoryAvailable),
            (Subject::Swap, "swap", GaugeKind::SwapUsed),
        ];
        for (subject, name, kind) in cases {
            assert_eq!(subject.id().name(), name);
            assert_eq!(subject.id().kind(), kind);
        }
    }

    #[test]
    fn two_disk_subjects_are_the_same_only_for_the_same_slot_and_path() {
        let at = |path: &str| disk(DiskSlot::Main, path);
        assert_eq!(at("/data"), at("/data"));
        assert_ne!(at("/data"), at("/data/"));
        assert_ne!(at("/data"), at("/"));
        assert_ne!(at("/vol/data"), disk(data(), "/vol/data"));
    }

    #[test]
    fn a_stored_name_and_path_fit_only_when_the_path_is_the_disks() {
        for subject in [
            disk(DiskSlot::Main, "/"),
            disk(data(), "/vol/data"),
            Subject::Memory,
            Subject::Swap,
        ] {
            let path = match &subject {
                Subject::Disk { path, .. } => Some(path.clone()),
                Subject::Memory | Subject::Swap => None,
            };
            assert_eq!(Subject::from_stored(subject.id(), path), Ok(subject));
        }
        assert_eq!(
            Subject::from_stored(GaugeId::Disk(DiskSlot::Main), None),
            Err(InvalidSubject::DiskWithoutPath)
        );
        for id in [GaugeId::Memory, GaugeId::Swap] {
            assert_eq!(
                Subject::from_stored(id, Some("/".into())),
                Err(InvalidSubject::PathWithoutDisk)
            );
        }
    }
}
