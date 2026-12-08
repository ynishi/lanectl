//! Where the root of a work copy stands, as the adapter found it after making
//! the paths canonical (requirement REQ-35, decision DEC-33).
//!
//! ```text
//!   DiskLedgerProbe::root_place(root, other roots) ──> RootPlace::{ Plain | Missing | NotPlainDir | Overlaps(OverlapWith) | Unknown }
//!        OverlapWith::{ Holding(name) | Guarded(GuardedDir::{ Home | Config | State }) }
//! ```
//!
//! # Invariants
//!
//! - The paths are compared by the adapter, by components, after it has made
//!   them canonical (a root written through a link is the place the link leads
//!   to); the domain gets the answer as a value and compares no path text.
//! - A place that could not be told is [`RootPlace::Unknown`], never
//!   [`RootPlace::Plain`]: not knowing keeps the copy.
//! - [`RootPlace::Plain`] says nothing of the key of the root. The key is
//!   spelt by one reader only, `WorkspaceInspector::resolve_dir`.
//!
//! # Errors
//!
//! None.

use crate::domain::ids::HoldingName;
use crate::domain::names::named;

named! {
    /// A directory that lanectl never removes, and that no work copy may be or
    /// contain: the user's home, lanectl's settings directory and the directory
    /// of its state.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum GuardedDir {
        /// The home directory of the user.
        Home => "home",
        /// The directory of the settings file.
        Config => "config",
        /// The directory the store lives in.
        State => "state",
    }
}

impl GuardedDir {
    /// Whether a root may lie inside this directory. The home is where the user
    /// keeps their work, so a copy inside it is not by that overlapping the
    /// home; what lanectl keeps for itself is not a place for a copy.
    pub const fn allows_inside(self) -> bool {
        match self {
            Self::Home => true,
            Self::Config | Self::State => false,
        }
    }
}

/// What the root of a work copy is overlapped by: another holding's root, or a
/// directory lanectl never removes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlapWith {
    /// The root of another holding: it is, contains or lies inside it.
    Holding(HoldingName),
    /// A directory lanectl never removes: the root is it, contains it, or (for
    /// the settings and the state of lanectl) lies inside it.
    Guarded(GuardedDir),
}

/// Where the root of a work copy stands, as the adapter found it after making
/// the paths canonical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootPlace {
    /// A directory, not a link, apart from every other root and every guarded
    /// directory.
    Plain,
    /// Nothing is there.
    Missing,
    /// A link, a file, or anything else that is not a directory.
    NotPlainDir,
    /// It overlaps one of them.
    Overlaps(OverlapWith),
    /// It could not be told.
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_home_has_room_for_a_copy_inside_it() {
        assert!(GuardedDir::Home.allows_inside());
        assert!(!GuardedDir::Config.allows_inside());
        assert!(!GuardedDir::State.allows_inside());
    }

    #[test]
    fn a_guarded_directory_reads_back_from_its_name() {
        for dir in GuardedDir::ALL {
            assert_eq!(GuardedDir::from_name(dir.name()), Some(dir));
        }
        assert_eq!(GuardedDir::from_name("cache"), None);
    }
}
