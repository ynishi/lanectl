//! The names that every walk of a source tree on the file system agrees on:
//! the one table of them (rule AR-001).
//!
//! Two walks read the same trees: the search of a workspace for places
//! ([`cleaner_fs`](super::cleaner_fs)) and the search of the roots for work
//! trees ([`workspace_find`](super::workspace_find)). What they never go into,
//! and which name makes a directory a work tree of its own, is stated here and
//! nowhere else, so the two cannot drift apart.
//!
//! - [`WORK_TREE_MARK`]: a directory that directly holds an entry of this name
//!   is a work tree root (rule R-U1), whatever the entry is: a directory (a
//!   repository), a file (a linked work tree or a submodule) or a link.
//! - [`NEVER_ENTERED`]: the directory names no walk goes into, at any level:
//!   the version-control directory itself and the dependencies a package
//!   manager installs, which are neither the workspace's own source nor its own
//!   output. The output directories that a recipe names are not in this table:
//!   they are given by the recipes, and each walk says where it skips them.

/// The name of the entry whose presence makes a directory a work tree root.
pub(super) const WORK_TREE_MARK: &str = ".git";

/// The directory holding what a package manager installed.
const INSTALLED_DEPENDENCIES: &str = "node_modules";

/// The directory names no walk of a source tree goes into, at any level.
pub(super) const NEVER_ENTERED: [&str; 2] = [WORK_TREE_MARK, INSTALLED_DEPENDENCIES];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_work_tree_mark_is_one_of_the_names_never_entered() {
        assert!(NEVER_ENTERED.contains(&WORK_TREE_MARK));
        assert_eq!(WORK_TREE_MARK, ".git");
        assert!(NEVER_ENTERED.contains(&"node_modules"));
    }
}
