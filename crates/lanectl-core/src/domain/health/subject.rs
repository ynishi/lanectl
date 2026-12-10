//! What a state was judged for: the thing that is watched, and for a disk the
//! path whose volume the rule watches.
//!
//! ```text
//!   Subject::Disk { slot, path }   free space of the volume that holds `path`; `slot` names the disk
//!   Subject::Memory                the memory available to programs
//!   Subject::Swap                  the swap in use
//!   Subject::Processes { name, selection }   the processes a group's patterns and filters pick out
//!   Subject::Pressure                      the memory pressure of the system
//!
//!   Subject::id()                         ──> GaugeId   (the name; the kind follows from it)
//!   Subject::stored()                     ──> Option<&str>   the text a store keeps: a disk's path, a group's mark
//!   Subject::from_stored(GaugeId, text?)  ──> Subject | InvalidSubject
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
//! - A group of processes is about what its selection picks out: its name and
//!   the [`SelectionMark`] of the patterns and the two filters. A group whose
//!   patterns or filters changed is another subject, so the shortage of the
//!   old selection is not carried over to the new one (as for a disk whose
//!   path changed). The limits, the holding time and the reactions are not
//!   part of it. The mark is only compared and never read.
//! - A stored text belongs to a disk (its path) and to a group (its mark) and
//!   to nothing else: [`Subject::from_stored`] is the one place that says so
//!   for a name and a text that were stored, and [`Subject::stored`] the one
//!   that says what text is stored.
//!
//! # Errors
//!
//! [`InvalidSubject`] for a stored name and text that do not fit together.

use thiserror::Error;

use super::gauge_id::{DiskSlot, GaugeId, GroupName};
use super::process_group::SelectionMark;

/// Why a stored name and text are no subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidSubject {
    /// A disk has no path.
    #[error("a disk needs a path")]
    DiskWithoutPath,
    /// A group of processes has no mark of what it picks out.
    #[error("a process group needs the mark of its selection")]
    GroupWithoutMark,
    /// A gauge that is neither a disk nor a group has a text.
    #[error("only a disk or a process group has a stored text")]
    TextWithoutHolder,
}

/// What one rule is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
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
    /// The resident memory of the processes a selection picks out.
    Processes {
        /// The group's name.
        name: GroupName,
        /// What its patterns and filters look for.
        selection: SelectionMark,
    },
    /// How hard the system says the memory is pressed.
    Pressure,
}

impl Subject {
    /// The name of what is watched.
    pub fn id(&self) -> GaugeId {
        match self {
            Self::Disk { slot, .. } => GaugeId::Disk(slot.clone()),
            Self::Memory => GaugeId::Memory,
            Self::Swap => GaugeId::Swap,
            Self::Processes { name, .. } => GaugeId::Processes(name.clone()),
            Self::Pressure => GaugeId::Pressure,
        }
    }

    /// The text a store keeps of the subject besides its name: a disk's path,
    /// a group's mark, and nothing for the rest.
    pub fn stored(&self) -> Option<&str> {
        match self {
            Self::Disk { path, .. } => Some(path),
            Self::Processes { selection, .. } => Some(selection.as_str()),
            Self::Memory | Self::Swap | Self::Pressure => None,
        }
    }

    /// The subject a stored name and text say: a disk needs its path, a group
    /// its mark, and no other gauge has a text.
    ///
    /// # Errors
    ///
    /// [`InvalidSubject`] when a disk has no path, a group has no mark, or
    /// another gauge has a text.
    pub fn from_stored(id: GaugeId, text: Option<String>) -> Result<Self, InvalidSubject> {
        match (id, text) {
            (GaugeId::Disk(slot), Some(path)) => Ok(Self::Disk { slot, path }),
            (GaugeId::Processes(name), Some(text)) => Ok(Self::Processes {
                name,
                selection: SelectionMark::from_stored(text),
            }),
            (GaugeId::Memory, None) => Ok(Self::Memory),
            (GaugeId::Swap, None) => Ok(Self::Swap),
            (GaugeId::Pressure, None) => Ok(Self::Pressure),
            (GaugeId::Disk(_), None) => Err(InvalidSubject::DiskWithoutPath),
            (GaugeId::Processes(_), None) => Err(InvalidSubject::GroupWithoutMark),
            (GaugeId::Memory | GaugeId::Swap | GaugeId::Pressure, Some(_)) => {
                Err(InvalidSubject::TextWithoutHolder)
            }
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

    fn group(name: &str, mark: &str) -> Subject {
        Subject::Processes {
            name: GroupName::new(name).unwrap(),
            selection: SelectionMark::from_stored(mark.into()),
        }
    }

    #[test]
    fn a_subject_names_what_is_watched_and_the_name_says_the_kind() {
        let cases = [
            (disk(DiskSlot::Main, "/"), "disk", GaugeKind::DiskFree),
            (disk(data(), "/vol/data"), "disk:data", GaugeKind::DiskFree),
            (Subject::Memory, "memory", GaugeKind::MemoryAvailable),
            (Subject::Swap, "swap", GaugeKind::SwapUsed),
            (Subject::Pressure, "pressure", GaugeKind::MemoryPressure),
            (
                group("java", "m"),
                "processes:java",
                GaugeKind::ProcessMemory,
            ),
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
    fn two_group_subjects_are_the_same_only_for_the_same_name_and_selection() {
        assert_eq!(group("java", "m"), group("java", "m"));
        assert_ne!(group("java", "m"), group("java", "n"));
        assert_ne!(group("java", "m"), group("other", "m"));
    }

    #[test]
    fn a_stored_name_and_text_fit_only_when_the_text_is_the_disks_or_the_groups() {
        for subject in [
            disk(DiskSlot::Main, "/"),
            disk(data(), "/vol/data"),
            Subject::Memory,
            Subject::Swap,
            Subject::Pressure,
            group("java", "/pattern/program=1/4:java"),
        ] {
            let text = subject.stored().map(str::to_owned);
            assert_eq!(Subject::from_stored(subject.id(), text), Ok(subject));
        }
        assert_eq!(
            Subject::from_stored(GaugeId::Disk(DiskSlot::Main), None),
            Err(InvalidSubject::DiskWithoutPath)
        );
        assert_eq!(
            Subject::from_stored(group("java", "m").id(), None),
            Err(InvalidSubject::GroupWithoutMark)
        );
        for id in [GaugeId::Memory, GaugeId::Swap, GaugeId::Pressure] {
            assert_eq!(
                Subject::from_stored(id, Some("/".into())),
                Err(InvalidSubject::TextWithoutHolder)
            );
        }
    }

    #[test]
    fn a_subject_says_the_text_a_store_keeps_of_it() {
        assert_eq!(disk(DiskSlot::Main, "/x").stored(), Some("/x"));
        assert_eq!(group("java", "mark").stored(), Some("mark"));
        assert_eq!(Subject::Memory.stored(), None);
        assert_eq!(Subject::Swap.stored(), None);
        assert_eq!(Subject::Pressure.stored(), None);
    }
}
