//! `WorkspaceInspector::holds_work_tree` on real directories: whether another
//! work tree (a directory with an entry named `.git`) lies inside a worktree,
//! at any depth, in any directory whatever its name, without following links,
//! and without taking "could not look" for "nothing there".

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use lanectl_core::app::CleanCancel;
use lanectl_core::app::ports::WorkspaceInspector;
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::worktree::Inner;
use lanectl_core::infra::workspace_fs::FsWorkspaces;

/// A worktree in a temporary directory: its root has a `.git` file, as a
/// worktree of git does.
fn tree() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap().join("wt");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".git"), "gitdir: /elsewhere\n").unwrap();
    fs::write(root.join("file.txt"), "x\n").unwrap();
    (tmp, root)
}

async fn answer(root: &Path) -> Inner {
    let key = WorkspaceKey::new(root.to_str().unwrap()).unwrap();
    FsWorkspaces
        .holds_work_tree(&key, Span::from_secs(600), &CleanCancel::never())
        .await
}

fn deep(root: &Path, parts: &[&str]) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in parts {
        path.push(part);
    }
    fs::create_dir_all(&path).unwrap();
    path
}

#[tokio::test]
async fn a_worktree_with_nothing_inside_says_none_and_its_own_git_is_not_counted() {
    let (_tmp, root) = tree();
    deep(&root, &["src", "nested"]);
    assert_eq!(answer(&root).await, Inner::None);

    // The same with a `.git` directory, as the main checkout of a repository
    // has, with something that looks like a work tree inside it.
    let (_tmp, root) = tree();
    fs::remove_file(root.join(".git")).unwrap();
    let git = deep(&root, &[".git", "modules", "x"]);
    fs::write(git.join(".git"), "").unwrap();
    assert_eq!(answer(&root).await, Inner::None, "`.git` is not entered");
}

#[tokio::test]
async fn a_work_tree_at_any_depth_is_found() {
    let (_tmp, root) = tree();
    let nested = deep(&root, &["a", "b", "c", "d", "e", "f", "g", "h"]);
    fs::create_dir(nested.join(".git")).unwrap();
    assert_eq!(answer(&root).await, Inner::Some { count: 1 });
}

#[tokio::test]
async fn a_work_tree_in_a_directory_git_would_ignore_or_a_build_or_dependency_directory_is_found() {
    for hidden in [
        vec!["node_modules", "pkg"],
        vec!["target", "debug", "deps"],
        vec!["build", "tmp"],
        vec![".cache", "x"],
        vec!["ignored-by-gitignore"],
    ] {
        let (_tmp, root) = tree();
        fs::write(root.join(".gitignore"), "*\n").unwrap();
        let nested = deep(&root, &hidden);
        fs::write(nested.join(".git"), "gitdir: /x\n").unwrap();
        assert_eq!(
            answer(&root).await,
            Inner::Some { count: 1 },
            "{hidden:?}: a `.git` file counts as well as a directory"
        );
    }
}

#[tokio::test]
async fn work_trees_are_counted_once_each_and_a_found_one_is_not_entered() {
    let (_tmp, root) = tree();
    let one = deep(&root, &["one"]);
    fs::create_dir(one.join(".git")).unwrap();
    // A work tree inside a work tree is not looked for: the outer is the one.
    let inside_one = deep(&one, &["deeper"]);
    fs::create_dir(inside_one.join(".git")).unwrap();
    let two = deep(&root, &["x", "two"]);
    fs::write(two.join(".git"), "gitdir: /y\n").unwrap();
    assert_eq!(answer(&root).await, Inner::Some { count: 2 });
}

#[tokio::test]
async fn a_link_is_not_followed() {
    let (tmp, root) = tree();
    // A directory outside the worktree that holds a work tree, and a link to
    // it from inside.
    let outside = tmp.path().join("outside");
    let other = deep(&outside, &["repo"]);
    fs::create_dir(other.join(".git")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    assert_eq!(answer(&root).await, Inner::None);

    // A link named `.git` is an entry named `.git`: the name is what counts,
    // and git removes the link itself.
    let linked = deep(&root, &["linked"]);
    std::os::unix::fs::symlink(&outside, linked.join(".git")).unwrap();
    assert_eq!(answer(&root).await, Inner::Some { count: 1 });
}

#[tokio::test]
async fn a_directory_that_cannot_be_looked_into_is_not_known_and_is_not_none() {
    if nix::unistd::Uid::effective().is_root() {
        // A directory with no permission can be read by root.
        return;
    }
    let (_tmp, root) = tree();
    let locked = deep(&root, &["locked"]);
    fs::create_dir(locked.join("inner")).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = answer(&root).await;
    // A work tree that was found is the answer even when another directory
    // could not be looked into: either keeps the worktree.
    let found = deep(&root, &["found"]);
    fs::create_dir(found.join(".git")).unwrap();
    let both = answer(&root).await;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(unreadable, Inner::Unknown);
    assert_eq!(both, Inner::Some { count: 1 });
}

#[tokio::test]
async fn a_walk_that_runs_out_of_time_or_is_cancelled_is_not_none() {
    let (_tmp, root) = tree();
    for n in 0..50 {
        deep(&root, &["d", &n.to_string(), "x"]);
    }
    let key = WorkspaceKey::new(root.to_str().unwrap()).unwrap();
    // A limit of nothing: the walk is out of time before its first directory.
    let timed_out = FsWorkspaces
        .holds_work_tree(&key, Span::from_micros(0), &CleanCancel::never())
        .await;
    assert_eq!(timed_out, Inner::TimedOut);

    let (switch, cancel) = CleanCancel::new();
    switch.raise();
    let cancelled = FsWorkspaces
        .holds_work_tree(&key, Span::from_secs(600), &cancel)
        .await;
    assert_eq!(cancelled, Inner::Cancelled);
    // With time and no cancel the same tree is walked through: none inside.
    assert_eq!(answer(&root).await, Inner::None);
}

#[tokio::test]
async fn a_root_that_is_not_there_is_not_known() {
    let (_tmp, root) = tree();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(answer(&root).await, Inner::Unknown);
}
