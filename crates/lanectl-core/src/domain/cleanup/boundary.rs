//! Boundaries: the places inside a workspace that a cleaning must go around
//! (rules R-U3 and R-U5).
//!
//! A workspace may hold places that are not its own to clean: a directory a
//! keep names, another workspace lanectl knows (a work tree under
//! `<repo>/trees/`), and a work tree of its own that lanectl does not know
//! (a directory that directly holds a `.git`, rule R-U1: a linked work tree, a
//! submodule, a nested clone). The cleaning of the outer workspace removes what
//! is its own and goes around those.
//!
//! ```text
//!   KeepAnswer::Inside(keeps) + WorkspaceGroup ──Boundaries::of──> Boundaries
//!        the keeps' paths, and every other workspace of the group
//!
//!   Cleaner adapter, for one directory and Boundaries:
//!        search for places:  is the directory a boundary (one of the paths, or a work tree root)?
//!        output directory:   is the directory a boundary, or does one lie anywhere below it?
//!                                                                  ──> BoundaryAnswer
//!                                                                      Holds | Free | Unreadable
//!   Boundaries::allows(BoundaryAnswer) ──> Passage { Allowed | HoldsBoundary }
//!
//!   the search for places          stops AT a boundary
//!   ArtifactCandidate { boundary } ──ArtifactRule::select──> Skip(HoldsBoundary)
//! ```
//!
//! # Two questions, and why their answers differ
//!
//! The boundaries are asked about in two ways, and a literal reading of rule
//! R-U5 ("a directory that holds a boundary is not searched") would make them
//! one. They are not, on purpose:
//!
//! - **The search for places stops at a boundary.** It does not go into a
//!   directory that is one, so nothing inside it is found. It does not refuse a
//!   directory merely because a boundary lies somewhere below it: that
//!   directory is searched, and the places beside the boundary are found. A
//!   keep deep in a workspace hides what is inside the kept directory and
//!   nothing else.
//! - **Removing an output directory, and handing a directory to a tool, ask
//!   whether the directory holds a boundary**: it is one, or one lies anywhere
//!   below it. Such a directory is left whole, because taking it would take
//!   the boundary with it.
//!
//! How the file system adapter answers each is in the module doc of
//! `infra::cleaner_fs`; [`Boundaries::allows`] turns either answer into a
//! [`Passage`].
//!
//! # Invariants
//!
//! - [`Boundaries::allows`] is the one place that decides whether a directory
//!   may be gone into, looked in or removed as far as boundaries go. The
//!   domain compares no path: whether a boundary is inside a directory is a
//!   question about paths, which the file system adapter answers as a
//!   [`BoundaryAnswer`], and `allows` turns the answer into a [`Passage`].
//!   A search, a candidate for removal and (in a later step) a tool all ask it,
//!   so they cannot disagree.
//! - What cannot be read is not allowed: [`BoundaryAnswer::Unreadable`] is
//!   [`Passage::HoldsBoundary`], because a directory that could not be looked
//!   into may hold one.
//! - [`Boundaries::of`] takes every other workspace of the group, those that
//!   contain the target as well as those inside it. One that contains the
//!   target is never inside a directory of the target, so the adapter answers
//!   that it holds nothing and it does no harm; that keeps the question to the
//!   port as it was.
//! - A work tree that lanectl does not know is a boundary all the same: the
//!   adapter answers `Holds` for a directory that directly holds a `.git`
//!   (other than the workspace itself), whether or not its path is among the
//!   boundaries given. `allows` stays the one entry that turns an answer into a
//!   passage; the extra `Holds` is the adapter's answer and not a second rule.
//! - A keep inside a workspace is a boundary, and a keep that covers it is not
//!   (it keeps the whole workspace before any boundary is asked about, see
//!   [`plan`](super::plan)).

use super::{Keep, KeepAnswer, WorkspaceGroup};

/// What the adapter says of one directory and the boundaries: whether one is in
/// its way. Which way that is depends on what the directory is for (see the
/// module doc): for an output directory, whether it is a boundary or one lies
/// anywhere below it; for a directory the search for places would go into,
/// whether it is a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryAnswer {
    /// One is in the way: the directory must not be removed, or gone into.
    Holds,
    /// None is.
    Free,
    /// The directory (or a link on the way) could not be read, so it is not
    /// known.
    Unreadable,
}

/// Whether a directory may be gone into, looked in or removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passage {
    /// No boundary is in it.
    Allowed,
    /// A boundary is, or none can be ruled out: leave it alone.
    HoldsBoundary,
}

/// The paths inside one workspace that a cleaning goes around, each written the
/// way a workspace key or a keep is written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Boundaries(Vec<String>);

impl Boundaries {
    /// No boundary at all.
    pub fn none() -> Self {
        Self::default()
    }

    /// The boundaries of the workspace `group` is about: the paths of the keeps
    /// that `keep` says are inside it, and every other workspace of the group.
    /// Each once, in order.
    pub fn of(keep: &KeepAnswer, group: &WorkspaceGroup) -> Self {
        let keeps: &[Keep] = match keep {
            KeepAnswer::Inside(keeps) => keeps.as_slice(),
            KeepAnswer::Covers(_) | KeepAnswer::NotCovered | KeepAnswer::Unknown(_) => &[],
        };
        let mut paths: Vec<String> = keeps
            .iter()
            .map(|keep| keep.path().as_str().to_owned())
            .collect();
        paths.extend(
            group
                .overlapping()
                .iter()
                .map(|other| other.as_str().to_owned()),
        );
        let mut seen: Vec<String> = Vec::with_capacity(paths.len());
        for path in paths {
            if !seen.contains(&path) {
                seen.push(path);
            }
        }
        Self(seen)
    }

    /// The boundary paths, as text, in order.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// Whether there is no boundary.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether a directory may be gone into, given what the adapter said of
    /// it. This is the one place that decides it.
    pub fn allows(answer: BoundaryAnswer) -> Passage {
        match answer {
            BoundaryAnswer::Free => Passage::Allowed,
            BoundaryAnswer::Holds | BoundaryAnswer::Unreadable => Passage::HoldsBoundary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DeclaredKeep, Keep, KeepEnd, KeepPath};
    use super::*;
    use crate::domain::ids::{KeepId, WorkspaceKey};
    use crate::domain::testkit::{at, name};

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    fn settings_keep(raw: &str) -> Keep {
        Keep::Settings {
            path: KeepPath::new(raw).unwrap(),
        }
    }

    fn declared_keep(raw: &str) -> Keep {
        Keep::Declared(DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(1)),
            path: KeepPath::new(raw).unwrap(),
            owner: name("alpha"),
            at: at(1),
            end: KeepEnd::Never,
        })
    }

    fn paths(boundaries: &Boundaries) -> Vec<&str> {
        boundaries.paths().collect()
    }

    #[test]
    fn the_boundaries_are_the_keeps_inside_and_every_other_workspace_of_the_group() {
        let group = WorkspaceGroup::new(key("/w/a"), [key("/w"), key("/w/a/trees/x")]);
        let keep = KeepAnswer::Inside(vec![settings_keep("/w/a/docs"), declared_keep("/w/a/web")]);
        let boundaries = Boundaries::of(&keep, &group);
        assert_eq!(
            paths(&boundaries),
            ["/w/a/docs", "/w/a/web", "/w", "/w/a/trees/x"]
        );
        assert!(!boundaries.is_empty());
    }

    #[test]
    fn a_path_named_twice_is_one_boundary() {
        let group = WorkspaceGroup::new(key("/w/a"), [key("/w/a/x")]);
        let keep = KeepAnswer::Inside(vec![settings_keep("/w/a/x")]);
        assert_eq!(paths(&Boundaries::of(&keep, &group)), ["/w/a/x"]);
    }

    #[test]
    fn a_keep_that_does_not_stand_inside_is_no_boundary() {
        let group = WorkspaceGroup::alone(key("/w/a"));
        let reference = settings_keep("/w").reference();
        for keep in [
            KeepAnswer::NotCovered,
            KeepAnswer::Covers(reference.clone()),
            KeepAnswer::Unknown(reference),
        ] {
            assert!(Boundaries::of(&keep, &group).is_empty(), "{keep:?}");
        }
        assert!(Boundaries::none().is_empty());
    }

    #[test]
    fn a_directory_is_allowed_only_when_the_adapter_found_no_boundary_in_it() {
        assert_eq!(Boundaries::allows(BoundaryAnswer::Free), Passage::Allowed);
        assert_eq!(
            Boundaries::allows(BoundaryAnswer::Holds),
            Passage::HoldsBoundary
        );
        assert_eq!(
            Boundaries::allows(BoundaryAnswer::Unreadable),
            Passage::HoldsBoundary
        );
    }
}
