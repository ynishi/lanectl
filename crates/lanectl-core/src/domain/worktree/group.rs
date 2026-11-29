//! The group a worktree is held as (rule R-W9).
//!
//! ```text
//!   worktree key ┐
//!   keys of the workspaces lanectl knows that are inside it (WorkspaceInspector::inside) ┘
//!        ──> WorktreeGroup::of ──> WorkspaceGroup { target: the worktree, overlapping: those inside }
//! ```
//!
//! # Invariants
//!
//! - A group holds the worktree and the known workspaces inside it, and nothing
//!   above it: a worktree that lies under the repository does not hold the main
//!   checkout, which is not its to hold. Which keys are inside is the adapter's
//!   answer; no path text is compared here.
//!
//! # Errors
//!
//! None.

use crate::domain::cleanup::WorkspaceGroup;
use crate::domain::ids::WorkspaceKey;

/// How the group a worktree is held as is made.
#[derive(Debug, Clone, Copy)]
pub struct WorktreeGroup;

impl WorktreeGroup {
    /// The group of `worktree` and the workspaces `inside` it.
    pub fn of(worktree: &WorkspaceKey, inside: &[WorkspaceKey]) -> WorkspaceGroup {
        WorkspaceGroup::new(worktree.clone(), inside.iter().cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    #[test]
    fn the_group_is_the_worktree_and_the_workspaces_inside_it() {
        let group = WorktreeGroup::of(
            &key("/r/trees/a"),
            &[key("/r/trees/a/pkg"), key("/r/trees/a/x")],
        );
        assert_eq!(group.target(), &key("/r/trees/a"));
        assert_eq!(
            group.overlapping(),
            [key("/r/trees/a/pkg"), key("/r/trees/a/x")]
        );
    }

    #[test]
    fn nothing_above_the_worktree_is_in_the_group() {
        // The repository's main checkout is above a worktree that lies under
        // it; only what the adapter says is inside is passed, so it is not here.
        let group = WorktreeGroup::of(&key("/r/trees/a"), &[]);
        assert!(!group.contains(&key("/r")));
        assert_eq!(group.members().count(), 1);
    }
}
