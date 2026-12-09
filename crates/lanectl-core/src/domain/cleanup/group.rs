//! The workspaces a cleaning holds together: the one it cleans and the known
//! ones that overlap it.
//!
//! ```text
//!   WorkspaceGroup { target, overlapping }
//!        target       the workspace to clean
//!        overlapping  the workspaces lanectl knows that contain it or lie inside it
//! ```
//!
//! # Invariants
//!
//! - The domain treats a group as a set of keys: it asks whether a key is in it
//!   and whether it shares a key with another group. Which workspaces overlap
//!   is found out from the paths by the file system adapter
//!   ([`WorkspaceInspector::overlapping`](crate::app::ports::WorkspaceInspector::overlapping));
//!   the domain compares no path.
//! - `overlapping` never holds the target and holds no key twice, whatever the
//!   adapter gave, and is in key order, so two groups of the same keys are equal.
//! - A group always holds its target, so a group is never empty.

use crate::domain::ids::WorkspaceKey;

/// A workspace and the workspaces that overlap it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct WorkspaceGroup {
    target: WorkspaceKey,
    overlapping: Vec<WorkspaceKey>,
}

impl WorkspaceGroup {
    /// The group of `target` and the workspaces `overlapping` it.
    pub fn new(target: WorkspaceKey, overlapping: impl IntoIterator<Item = WorkspaceKey>) -> Self {
        let mut overlapping: Vec<WorkspaceKey> = overlapping
            .into_iter()
            .filter(|key| *key != target)
            .collect();
        overlapping.sort();
        overlapping.dedup();
        Self {
            target,
            overlapping,
        }
    }

    /// The group of a workspace that nothing overlaps.
    pub fn alone(target: WorkspaceKey) -> Self {
        Self::new(target, Vec::new())
    }

    /// The workspace to clean.
    pub fn target(&self) -> &WorkspaceKey {
        &self.target
    }

    /// The workspaces that overlap it, in key order.
    pub fn overlapping(&self) -> &[WorkspaceKey] {
        &self.overlapping
    }

    /// Every workspace of the group: the target first, then the others.
    pub fn members(&self) -> impl Iterator<Item = &WorkspaceKey> {
        std::iter::once(&self.target).chain(&self.overlapping)
    }

    /// Whether `key` is the target or one of the workspaces that overlap it.
    pub fn contains(&self, key: &WorkspaceKey) -> bool {
        self.target == *key || self.overlapping.contains(key)
    }

    /// Whether the two groups have a workspace in common.
    pub fn shares_a_workspace_with(&self, other: &Self) -> bool {
        self.members().any(|key| other.contains(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(raw: &str) -> WorkspaceKey {
        WorkspaceKey::new(raw).unwrap()
    }

    #[test]
    fn the_target_is_in_its_group_once_and_the_rest_are_sorted_and_without_repeats() {
        let group = WorkspaceGroup::new(
            key("/w/a"),
            [key("/w/a/z"), key("/w/a"), key("/w/a/b"), key("/w/a/z")],
        );
        assert_eq!(group.target(), &key("/w/a"));
        assert_eq!(group.overlapping(), [key("/w/a/b"), key("/w/a/z")]);
        let members: Vec<_> = group.members().cloned().collect();
        assert_eq!(members, [key("/w/a"), key("/w/a/b"), key("/w/a/z")]);
    }

    #[test]
    fn a_group_contains_its_target_and_its_overlapping_workspaces_and_nothing_else() {
        let group = WorkspaceGroup::new(key("/w/a"), [key("/w/a/b")]);
        assert!(group.contains(&key("/w/a")));
        assert!(group.contains(&key("/w/a/b")));
        assert!(!group.contains(&key("/w/c")));
        assert!(!WorkspaceGroup::alone(key("/w/a")).contains(&key("/w/a/b")));
    }

    #[test]
    fn two_groups_share_a_workspace_when_any_key_is_in_both() {
        let outer = WorkspaceGroup::new(key("/w"), [key("/w/a")]);
        let inner = WorkspaceGroup::new(key("/w/a"), [key("/w")]);
        let apart = WorkspaceGroup::alone(key("/x"));
        assert!(outer.shares_a_workspace_with(&inner));
        assert!(inner.shares_a_workspace_with(&outer));
        assert!(!outer.shares_a_workspace_with(&apart));
    }
}
