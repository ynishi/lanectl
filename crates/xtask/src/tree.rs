//! The id of a work tree: what a verdict says it was made for.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

/// The id of the whole work tree: the tree git writes for every file the
/// `.gitignore` does not hide, tracked or not, with its content. `target/` is
/// ignored, so building does not change it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TreeId(String);

impl TreeId {
    /// The id of the work tree at `root`.
    ///
    /// A throwaway index (`GIT_INDEX_FILE`) takes everything with `git add -A`
    /// and `git write-tree` names it, so the real index, the branch and the
    /// objects of other trees are not touched.
    pub fn of(root: &Path) -> Result<TreeId, String> {
        let scratch = root.join("target").join("verify");
        fs::create_dir_all(&scratch)
            .map_err(|error| format!("cannot make {}: {error}", scratch.display()))?;
        let index = scratch.join(format!("index-{}.tmp", std::process::id()));
        // A leftover of an earlier run of the same pid must not seed the tree.
        let _ = fs::remove_file(&index);
        let written =
            git(root, &index, &["add", "-A"]).and_then(|_| git(root, &index, &["write-tree"]));
        let _ = fs::remove_file(&index);
        let id = written?;
        let id = id.trim();
        if id.is_empty() {
            return Err("git write-tree gave no id".to_owned());
        }
        Ok(TreeId(id.to_owned()))
    }

    /// The id of a tree that could not be taken. It equals no real id.
    pub fn unknown() -> TreeId {
        TreeId(String::new())
    }
}

/// Runs git at `root` over the index file `index` and gives its output.
fn git(root: &Path, index: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        // A hook that runs this (a push, a commit) points git at its own tree.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_INDEX_FILE", index)
        .output()
        .map_err(|error| format!("git could not be started: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with one tracked file, `.gitignore` hiding `target/`.
    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let init = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap();
        assert!(init.success());
        fs::write(root.join(".gitignore"), "target\n").unwrap();
        fs::write(root.join("tracked.txt"), "one\n").unwrap();
        dir
    }

    #[test]
    fn the_same_tree_has_the_same_id() {
        let dir = repository();
        assert_eq!(TreeId::of(dir.path()), TreeId::of(dir.path()));
    }

    #[test]
    fn the_content_of_an_untracked_file_changes_the_id() {
        let dir = repository();
        fs::write(dir.path().join("new.txt"), "before\n").unwrap();
        let before = TreeId::of(dir.path()).unwrap();
        fs::write(dir.path().join("new.txt"), "after\n").unwrap();
        let after = TreeId::of(dir.path()).unwrap();
        assert_ne!(before, after);
    }

    #[test]
    fn a_file_under_target_does_not_change_the_id() {
        let dir = repository();
        let before = TreeId::of(dir.path()).unwrap();
        fs::create_dir_all(dir.path().join("target").join("debug")).unwrap();
        fs::write(dir.path().join("target").join("debug").join("out"), "x").unwrap();
        let after = TreeId::of(dir.path()).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn the_real_index_is_not_touched() {
        let dir = repository();
        TreeId::of(dir.path()).unwrap();
        let staged = Command::new("git")
            .args(["ls-files", "--cached"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(staged.stdout.is_empty(), "{staged:?}");
    }

    #[test]
    fn the_unknown_id_is_no_real_id() {
        let dir = repository();
        assert_ne!(TreeId::of(dir.path()).unwrap(), TreeId::unknown());
    }
}
