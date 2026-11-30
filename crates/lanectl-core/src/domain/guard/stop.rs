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
//! - Each value has one name, declared with the value ([`StopKind::name`]); the
//!   names the settings, the store and the output use are read from it.

use crate::domain::names::named;

named! {
    /// How hard a process is asked to stop. The name is how the kind is written
    /// down: `graceful` or `forced`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum StopKind {
        /// A request the process can handle, and so end in order.
        Graceful => "graceful",
        /// A stop the process cannot refuse.
        Forced => "forced",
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
        for kind in StopKind::ALL {
            assert_eq!(StopKind::from_name(kind.name()), Some(kind));
        }
        assert_eq!(StopKind::Graceful.name(), "graceful");
        assert_eq!(StopKind::Forced.name(), "forced");
        assert_eq!(StopKind::from_name("Forced"), None);
        assert_eq!(StopKind::from_name(""), None);
    }

    #[test]
    fn the_table_lists_each_kind_once() {
        assert_eq!(StopKind::ALL, [StopKind::Graceful, StopKind::Forced]);
    }
}
