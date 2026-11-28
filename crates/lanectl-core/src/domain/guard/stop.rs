//! How the guard asks a process to stop, and what comes of the asking.
//!
//! ```text
//!   StopKind::Graceful   a request the process may handle    (the settings call it the grace)
//!   StopKind::Forced     a stop it cannot refuse
//!
//!   StopOutcome::Asked      the request was sent to that process
//!   StopOutcome::NotThere   no such process any more
//!   StopOutcome::Replaced   the process id belongs to another process now
//!   StopOutcome::Denied     the process may not be asked (not allowed, or never a target)
//! ```
//!
//! # Invariants
//!
//! - Which signal a [`StopKind`] is lives in the adapter that sends it. The
//!   domain only knows that there is a gentle request and one that cannot be
//!   refused, and what each is called when it is written down.
//! - Each value has one name, in one table ([`StopKind::NAMES`]); the names
//!   the settings, the store and the output use are read from it.

/// How hard a process is asked to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StopKind {
    /// A request the process can handle, and so end in order.
    Graceful,
    /// A stop the process cannot refuse.
    Forced,
}

impl StopKind {
    /// Every kind with its name, the one table the names are read from.
    pub const NAMES: &'static [(Self, &'static str)] =
        &[(Self::Graceful, "graceful"), (Self::Forced, "forced")];

    /// The kind as it is written down: `graceful` or `forced`.
    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, name)| name)
    }

    /// The kind a written name stands for, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(kind, _)| *kind)
    }
}

/// What came of asking one process to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// The request was sent to the process.
    Asked,
    /// No process has that id any more.
    NotThere,
    /// The id belongs to another process now: the one that was meant is gone.
    Replaced,
    /// The process was not asked: the system refused, or it is not a process
    /// that may be a target.
    Denied,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_is_written_as_its_name_and_no_other_text_is_a_kind() {
        for (kind, name) in StopKind::NAMES {
            assert_eq!(kind.name(), *name);
            assert_eq!(StopKind::from_name(name), Some(*kind));
        }
        assert_eq!(StopKind::Graceful.name(), "graceful");
        assert_eq!(StopKind::Forced.name(), "forced");
        assert_eq!(StopKind::from_name("Forced"), None);
        assert_eq!(StopKind::from_name(""), None);
    }

    #[test]
    fn the_table_lists_each_kind_once() {
        let kinds: Vec<StopKind> = StopKind::NAMES.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, [StopKind::Graceful, StopKind::Forced]);
    }
}
