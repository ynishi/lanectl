//! The git adapter ignores the `GIT_` variables it inherits: a `GIT_DIR` or
//! `GIT_WORK_TREE` that points at another repository must not decide which
//! repository is read.
//!
//! This is the one test of its file because it sets a variable of the process
//! it runs in, which a test running beside it would see.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    unsafe_code,
    reason = "a failing assertion is how a test reports; the variable is set while no other thread runs"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use lanectl_core::app::ports::Worktrees;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::worktree::{Changes, Listed, Read, RepoPath};
use lanectl_core::infra::worktrees_git::GitWorktrees;
use lanectl_test_support::busy;

fn git(wrapper: &Path, dir: &Path, args: &[&str]) {
    let mut command = Command::new(wrapper);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = busy::output(command.args(args).current_dir(dir)).unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_git_dir_the_process_inherits_does_not_aim_the_adapter_at_another_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    let wrapper = root.join("git-wrapper");
    fs::write(
        &wrapper,
        "#!/bin/sh\nexport GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null\n\
         export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com\n\
         export GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com\n\
         exec /usr/bin/git \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    // The repository that is asked about, with a clean worktree.
    let real = root.join("real");
    fs::create_dir(&real).unwrap();
    git(&wrapper, &real, &["init", "-q", "-b", "main"]);
    fs::write(real.join("f"), "one\n").unwrap();
    git(&wrapper, &real, &["add", "f"]);
    git(&wrapper, &real, &["commit", "-q", "-m", "one"]);
    let tree = root.join("trees").join("a");
    git(
        &wrapper,
        &real,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/a",
            tree.to_str().unwrap(),
        ],
    );

    // Another repository, with an untracked file, that the variable names.
    let decoy = root.join("decoy");
    fs::create_dir(&decoy).unwrap();
    git(&wrapper, &decoy, &["init", "-q", "-b", "main"]);
    fs::write(decoy.join("untracked"), "x\n").unwrap();

    // SAFETY: this is the only test of this binary and its runtime has no
    // other thread that reads the environment while it is set.
    unsafe {
        std::env::set_var("GIT_DIR", decoy.join(".git"));
        std::env::set_var("GIT_WORK_TREE", &decoy);
    }
    let adapter = GitWorktrees::new(wrapper, Span::from_secs(30));
    let repo = RepoPath::new(real.to_str().unwrap()).unwrap();
    let listing = adapter.list(&repo).await.unwrap();
    let seen = listing
        .entries
        .iter()
        .find_map(|listed| match listed {
            Listed::Keyed(seen) if !seen.main => Some(seen.clone()),
            Listed::Keyed(_) | Listed::Unkeyed { .. } => None,
        })
        .expect("the worktree is listed from the real repository");
    let facts = adapter.facts(&repo, &seen, None).await;
    // SAFETY: as above.
    unsafe {
        std::env::remove_var("GIT_DIR");
        std::env::remove_var("GIT_WORK_TREE");
    }

    assert_eq!(listing.repo.as_str(), real.join(".git").to_str().unwrap());
    assert_eq!(
        facts.changes,
        Read::Got(Changes::Clean),
        "the decoy's untracked file was not seen"
    );
}
