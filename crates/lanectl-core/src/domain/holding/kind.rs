//! The kinds of holding, the names of the fields a holding is written with, and
//! the paths of the keys those names make.

use crate::domain::names::named;

named! {
    lists(pub)
    /// What a holder of disk space is (`kind` of a `[[holdings]]` entry). The
    /// kind fixes which fields the entry may carry
    /// ([`Holding::from_parts`](super::Holding::from_parts)).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HoldingKind {
        /// The build output of a workspace, reclaimed by the cleanup.
        BuildOutput => "build_output",
        /// A copy of a work tree that a job or a session owns.
        WorkCopy => "work_copy",
        /// The transcripts of an agent: measured and warned about only.
        Transcript => "transcript",
        /// A cache, reclaimed by a sweep.
        Cache => "cache",
        /// The volumes of a container engine, reclaimed by a sweep for the
        /// volumes the ledger names.
        ContainerStore => "container_store",
        /// A log: measured and warned about only.
        Log => "log",
    }
}

named! {
    /// The fields of a `[[holdings]]` entry. Their names are spelled here and
    /// nowhere else.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HoldingPart {
        /// `name`.
        Name => "name",
        /// `kind`.
        Kind => "kind",
        /// `root`.
        Root => "root",
        /// `owner`.
        Owner => "owner",
        /// `grace`.
        Grace => "grace",
        /// `warn_above`.
        WarnAbove => "warn_above",
        /// `reclaim_when`.
        When => "reclaim_when",
        /// `sweep`.
        Sweep => "sweep",
        /// `engine`.
        Engine => "engine",
        /// `volumes`.
        Volumes => "volumes",
    }
}

named! {
    /// The fields of a size cap (`warn_above`, `reclaim_when.above`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SizeCapPart {
        /// `high`.
        High => "high",
        /// `low`.
        Low => "low",
    }
}

named! {
    /// The forms of `reclaim_when`, one of which is written.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ReclaimWhenPart {
        /// `above`: a size cap.
        Above => "above",
        /// `idle_for`: a length of time.
        IdleFor => "idle_for",
    }
}

/// Where in a `[[holdings]]` entry a value is written: the one value every
/// key of a holding is made from (`key::holding_key` of the settings), and what
/// every refusal of a holding names. Only these paths exist, so no key is
/// spelled by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldingKeyPath {
    /// `holdings[i].<part>`.
    Field(HoldingPart),
    /// `holdings[i].warn_above.<high|low>`.
    WarnAbove(SizeCapPart),
    /// `holdings[i].reclaim_when.<above|idle_for>`.
    ReclaimWhen(ReclaimWhenPart),
    /// `holdings[i].reclaim_when.above.<high|low>`.
    ReclaimAbove(SizeCapPart),
}

impl HoldingKeyPath {
    /// The names of the path below `holdings[i]`, in order, each from the
    /// declared set of its part.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        let names: [Option<&'static str>; 3] = match self {
            Self::Field(part) => [Some(part.name()), None, None],
            Self::WarnAbove(cap) => [Some(HoldingPart::WarnAbove.name()), Some(cap.name()), None],
            Self::ReclaimWhen(form) => [Some(HoldingPart::When.name()), Some(form.name()), None],
            Self::ReclaimAbove(cap) => [
                Some(HoldingPart::When.name()),
                Some(ReclaimWhenPart::Above.name()),
                Some(cap.name()),
            ],
        };
        names.into_iter().flatten()
    }
}

named! {
    lists(pub)
    /// A fact a reclaim may need about a holding.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FactKind {
        /// How much the holding takes.
        Size => "size",
        /// When something below its root was last written.
        LastWritten => "last_written",
        /// Whether a container uses the volumes it names.
        Busy => "busy",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_path_is_the_names_of_its_parts_in_order() {
        let path = |path: HoldingKeyPath| path.names().collect::<Vec<_>>().join(".");
        assert_eq!(path(HoldingKeyPath::Field(HoldingPart::Sweep)), "sweep");
        assert_eq!(
            path(HoldingKeyPath::WarnAbove(SizeCapPart::High)),
            "warn_above.high"
        );
        assert_eq!(
            path(HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::IdleFor)),
            "reclaim_when.idle_for"
        );
        assert_eq!(
            path(HoldingKeyPath::ReclaimAbove(SizeCapPart::Low)),
            "reclaim_when.above.low"
        );
    }

    #[test]
    fn every_kind_and_part_reads_back_from_its_name() {
        for kind in HoldingKind::ALL {
            assert_eq!(HoldingKind::from_name(kind.name()), Some(kind));
        }
        for part in HoldingPart::ALL {
            assert_eq!(HoldingPart::from_name(part.name()), Some(part));
        }
        assert_eq!(HoldingKind::from_name("diskimage"), None);
    }
}
