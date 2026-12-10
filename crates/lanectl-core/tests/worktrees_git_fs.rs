//! The git adapter of the worktrees port, on real repositories made in
//! temporary directories: the listing and its keys, each fact git or a file
//! gives, what a failed or late read says, and the removal.
//!
//! Every repository is made by the test inside its own temporary directory,
//! and every git command of the test runs with that directory as its
//! repository. The adapter is given a wrapper of git that fixes the
//! configuration, so a test does not depend on the user's git settings.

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
use std::process::Command;

use lanectl_core::app::ports::{RemoveError, Worktrees};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::worktree::{
    BranchName, BranchRef, Changes, IgnoredEntry, Listed, Marker, Merged, OperationKind, Read,
    RepoPath, Shield, WorktreeSeen,
};
use lanectl_core::infra::worktrees_git::GitWorktrees;
use lanectl_test_support::busy;

const GIT: &str = "/usr/bin/git";

/// The configuration every git of a test runs with: none of the user's.
const FIXED: &str = "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null\n\
    export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.com\n\
    export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.com\n";

struct Fixture {
    _tmp: tempfile::TempDir,
    /// The temporary directory, made canonical.
    root: PathBuf,
    /// A wrapper of git that fixes the configuration.
    wrapper: PathBuf,
}

impl Fixture {
    /// A repository `main` with one commit, on the branch `main`.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let wrapper = root.join("git-wrapper");
        fs::write(&wrapper, format!("#!/bin/sh\n{FIXED}exec {GIT} \"$@\"\n")).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        let fixture = Self {
            _tmp: tmp,
            root,
            wrapper,
        };
        fs::create_dir(fixture.main()).unwrap();
        fixture.git(&fixture.main(), &["init", "-q", "-b", "main"]);
        fs::write(fixture.main().join("file.txt"), "one\n").unwrap();
        fixture.git(&fixture.main(), &["add", "file.txt"]);
        fixture.git(&fixture.main(), &["commit", "-q", "-m", "first"]);
        fixture
    }

    fn main(&self) -> PathBuf {
        self.root.join("main")
    }

    fn trees(&self, name: &str) -> PathBuf {
        self.root.join("trees").join(name)
    }

    /// Runs git in `dir`, as the wrapper does, and says what it printed. The
    /// variables that start with `GIT_` are not inherited.
    fn run(&self, dir: &Path, args: &[&str]) -> (bool, String) {
        assert!(
            dir.starts_with(&self.root),
            "a command of a test runs inside its own temporary directory"
        );
        let mut command = Command::new(&self.wrapper);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        let output = busy::output(command.args(args).current_dir(dir)).unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.success(), text)
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let (ok, text) = self.run(dir, args);
        assert!(ok, "git {args:?} in {dir:?}: {text}");
        text
    }

    /// A worktree on a new branch.
    fn add(&self, name: &str, branch: &str) -> PathBuf {
        let path = self.trees(name);
        self.git(
            &self.main(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ],
        );
        path
    }

    /// A commit in `dir` that changes `file.txt`.
    fn commit(&self, dir: &Path, text: &str) {
        fs::write(dir.join("file.txt"), text).unwrap();
        self.git(dir, &["commit", "-q", "-a", "-m", text]);
    }

    fn adapter(&self) -> GitWorktrees {
        GitWorktrees::new(self.wrapper.clone(), Span::from_secs(30))
    }

    fn repo(&self) -> RepoPath {
        RepoPath::new(self.main().to_str().unwrap()).unwrap()
    }

    /// The worktree at `path`, as the listing shows it.
    async fn seen(&self, path: &Path) -> WorktreeSeen {
        let listing = self.adapter().list(&self.repo()).await.unwrap();
        listing
            .entries
            .into_iter()
            .find_map(|listed| match listed {
                Listed::Keyed(seen) if seen.key.as_str() == path.to_str().unwrap() => Some(seen),
                Listed::Keyed(_) | Listed::Unkeyed { .. } => None,
            })
            .unwrap_or_else(|| panic!("{path:?} is not listed"))
    }

    async fn facts(
        &self,
        path: &Path,
        main: Option<&str>,
    ) -> lanectl_core::domain::worktree::WorktreeFacts {
        let seen = self.seen(path).await;
        let main = main.map(|name| BranchName::new(name).unwrap());
        self.adapter()
            .facts(&self.repo(), &seen, main.as_ref())
            .await
    }
}

fn key(path: &Path) -> WorkspaceKey {
    WorkspaceKey::new(path.to_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_listing_has_the_main_checkout_first_and_a_key_for_each_worktree() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    let b = f.add("b", "feat/b");
    let listing = f.adapter().list(&f.repo()).await.unwrap();

    assert_eq!(listing.repo, key(&f.main().join(".git")));
    let seen: Vec<&WorktreeSeen> = listing
        .entries
        .iter()
        .map(|listed| match listed {
            Listed::Keyed(seen) => seen,
            Listed::Unkeyed { shown, .. } => panic!("{shown} has no key"),
        })
        .collect();
    assert_eq!(seen.len(), 3);
    assert!(seen[0].main);
    assert_eq!(seen[0].key, key(&f.main()));
    assert_eq!(
        seen[0].branch,
        BranchRef::Branch(BranchName::new("main").unwrap())
    );
    for (entry, path, branch) in [(seen[1], &a, "feat/a"), (seen[2], &b, "feat/b")] {
        assert!(!entry.main && !entry.locked && !entry.prunable);
        assert_eq!(entry.key, key(path), "the key is the canonical path");
        assert_eq!(
            entry.branch,
            BranchRef::Branch(BranchName::new(branch).unwrap())
        );
    }
}

#[tokio::test]
async fn two_spellings_of_one_repository_give_one_key_and_a_link_to_a_worktree_is_one_key() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    let link = f.root.join("link-to-main");
    std::os::unix::fs::symlink(f.main(), &link).unwrap();
    let by_link = RepoPath::new(link.to_str().unwrap()).unwrap();
    let first = f.adapter().list(&f.repo()).await.unwrap();
    let second = f.adapter().list(&by_link).await.unwrap();
    assert_eq!(first.repo, second.repo);
    // The listing through the link gives the worktree the same key.
    let through_link = second.entries.iter().any(|listed| match listed {
        Listed::Keyed(seen) => seen.key == key(&a),
        Listed::Unkeyed { .. } => false,
    });
    assert!(through_link);
}

#[tokio::test]
async fn a_locked_worktree_is_said_to_be_and_a_worktree_whose_directory_is_gone_has_no_key() {
    let f = Fixture::new();
    let locked = f.add("locked", "feat/locked");
    let gone = f.add("gone", "feat/gone");
    f.git(&f.main(), &["worktree", "lock", locked.to_str().unwrap()]);
    fs::remove_dir_all(&gone).unwrap();
    let listing = f.adapter().list(&f.repo()).await.unwrap();

    let locked_entry = listing
        .entries
        .iter()
        .find_map(|listed| match listed {
            Listed::Keyed(seen) if seen.key == key(&locked) => Some(seen),
            Listed::Keyed(_) | Listed::Unkeyed { .. } => None,
        })
        .unwrap();
    assert!(locked_entry.locked);
    assert!(
        listing.entries.iter().any(|listed| matches!(
            listed,
            Listed::Unkeyed { shown, prunable: true, locked: false }
                if shown == gone.to_str().unwrap()
        )),
        "a worktree whose directory was removed by hand is listed as prunable: {listing:?}"
    );
}

#[tokio::test]
async fn changes_are_clean_modified_or_untracked() {
    let f = Fixture::new();
    let clean = f.add("clean", "feat/clean");
    let modified = f.add("modified", "feat/modified");
    let untracked = f.add("untracked", "feat/untracked");
    let ignored = f.add("ignored", "feat/ignored");
    fs::write(modified.join("file.txt"), "changed\n").unwrap();
    fs::write(untracked.join("new.txt"), "new\n").unwrap();
    // An ignored file is not a change.
    fs::write(ignored.join(".gitignore"), "build/\n").unwrap();
    f.git(&ignored, &["add", ".gitignore"]);
    f.git(&ignored, &["commit", "-q", "-m", "ignore"]);
    fs::create_dir(ignored.join("build")).unwrap();
    fs::write(ignored.join("build").join("out"), "x").unwrap();

    assert_eq!(
        f.facts(&clean, None).await.changes,
        Read::Got(Changes::Clean)
    );
    assert_eq!(
        f.facts(&modified, None).await.changes,
        Read::Got(Changes::Dirty)
    );
    assert_eq!(
        f.facts(&untracked, None).await.changes,
        Read::Got(Changes::Dirty)
    );
    assert_eq!(
        f.facts(&ignored, None).await.changes,
        Read::Got(Changes::Clean)
    );
}

#[tokio::test]
async fn commits_on_no_remote_are_counted_with_a_remote_and_without_one() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    // No remote: every commit reachable from HEAD is on none.
    assert_eq!(f.facts(&a, None).await.unpushed, Read::Got(1));

    // A remote, made as a second bare repository in the temporary directory.
    let bare = f.root.join("remote.git");
    fs::create_dir(&bare).unwrap();
    f.git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    f.git(
        &f.main(),
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    f.git(&a, &["push", "-q", "origin", "feat/a"]);
    assert_eq!(f.facts(&a, None).await.unpushed, Read::Got(0));

    f.commit(&a, "second\n");
    assert_eq!(f.facts(&a, None).await.unpushed, Read::Got(1));
}

#[tokio::test]
async fn a_detached_head_with_a_commit_no_ref_reaches_is_counted_as_unreferenced() {
    let f = Fixture::new();
    let on_branch = f.add("branch", "feat/branch");
    let detached = f.trees("detached");
    f.git(
        &f.main(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            detached.to_str().unwrap(),
        ],
    );
    assert_eq!(f.facts(&on_branch, None).await.unreferenced, Read::Got(0));
    assert_eq!(f.facts(&detached, None).await.unreferenced, Read::Got(0));

    f.commit(&detached, "only here\n");
    assert_eq!(f.facts(&detached, None).await.unreferenced, Read::Got(1));
    let seen = f.seen(&detached).await;
    assert_eq!(seen.branch, BranchRef::Detached);
    // A commit on a branch is reached by it.
    f.commit(&on_branch, "on a branch\n");
    assert_eq!(f.facts(&on_branch, None).await.unreferenced, Read::Got(0));
}

#[tokio::test]
async fn merged_is_yes_no_or_unread_when_the_target_is_missing_or_not_named() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    assert_eq!(
        f.facts(&a, Some("main")).await.merged,
        Read::Got(Merged::Yes)
    );
    f.commit(&a, "ahead\n");
    assert_eq!(
        f.facts(&a, Some("main")).await.merged,
        Read::Got(Merged::No)
    );
    assert_eq!(
        f.facts(&a, Some("no-such-branch")).await.merged,
        Read::Failed,
        "a target that is not there is not a No"
    );
    assert_eq!(f.facts(&a, None).await.merged, Read::Failed);
    // The target is a branch: a tag of the same name is not taken for it.
    f.git(&f.main(), &["tag", "release", "main"]);
    assert_eq!(f.facts(&a, Some("release")).await.merged, Read::Failed);
}

#[tokio::test]
async fn an_operation_in_progress_is_told_from_the_markers_of_git() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    assert_eq!(f.facts(&a, None).await.operation, Read::Got(None));

    // A merge that conflicts: both sides change the same line.
    f.commit(&f.main(), "main side\n");
    f.commit(&a, "other side\n");
    let (merged, _) = f.run(&a, &["merge", "main"]);
    assert!(!merged, "the merge was meant to conflict");
    assert_eq!(
        f.facts(&a, None).await.operation,
        Read::Got(Some(OperationKind::Merge))
    );
    f.git(&a, &["merge", "--abort"]);
    assert_eq!(f.facts(&a, None).await.operation, Read::Got(None));
}

#[tokio::test]
async fn submodules_are_told_from_the_gitmodules_file() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    assert_eq!(f.facts(&a, None).await.submodules, Read::Got(false));
    fs::write(a.join(".gitmodules"), "[submodule \"x\"]\n").unwrap();
    assert_eq!(f.facts(&a, None).await.submodules, Read::Got(true));
}

#[tokio::test]
async fn the_times_come_from_the_commit_the_directory_and_the_records_of_git() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    let facts = f.facts(&a, None).await;
    let Read::Got(born) = facts.born else {
        panic!("born was not read")
    };
    let Read::Got(head) = facts.head_at else {
        panic!("head_at was not read")
    };
    assert!(matches!(facts.commit_at, Read::Got(_)));
    assert!(matches!(facts.reflog_at, Read::Got(Some(_))));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64;
    for at in [born, head] {
        assert!(
            (now - at.as_micros()).abs() < 120_000_000,
            "{at:?} is recent"
        );
    }

    // A repository that keeps no reflog: it is not there, and that is not a
    // failure.
    let git_dir = f.git(&a, &["rev-parse", "--path-format=absolute", "--git-dir"]);
    let reflog = PathBuf::from(git_dir.trim()).join("logs").join("HEAD");
    fs::remove_file(&reflog).unwrap();
    assert_eq!(f.facts(&a, None).await.reflog_at, Read::Got(None));
}

#[tokio::test]
async fn reading_the_facts_does_not_change_the_index() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    let git_dir = f.git(&a, &["rev-parse", "--path-format=absolute", "--git-dir"]);
    let index = PathBuf::from(git_dir.trim()).join("index");
    // Touch a tracked file without changing it: a plain `git status` would
    // refresh the index, and that is what `--no-optional-locks` keeps from.
    let touch = |at: u64| {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(a.join("file.txt"))
            .unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(at))
            .unwrap();
    };
    let before = fs::metadata(&index).unwrap().modified().unwrap();
    touch(1_700_000_000);
    let facts = f.facts(&a, None).await;
    assert_eq!(facts.changes, Read::Got(Changes::Clean));
    assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), before);

    // A plain `git status` does rewrite it, so the check above would see it.
    touch(1_700_000_100);
    f.git(&a, &["status", "--porcelain"]);
    assert_ne!(fs::metadata(&index).unwrap().modified().unwrap(), before);
}

#[tokio::test]
async fn a_program_that_cannot_be_started_or_is_late_fails_each_fact_and_never_guesses() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    let seen = f.seen(&a).await;

    // Not there: every read fails.
    let missing = GitWorktrees::new(f.root.join("no-such-git"), Span::from_secs(5));
    assert!(missing.list(&f.repo()).await.is_err());
    let facts = missing.facts(&f.repo(), &seen, None).await;
    assert_eq!(facts.changes, Read::Failed);
    assert_eq!(facts.unpushed, Read::Failed);
    assert_eq!(facts.unreferenced, Read::Failed);
    assert_eq!(facts.merged, Read::Failed);
    assert_eq!(facts.commit_at, Read::Failed);
    assert_eq!(facts.head_at, Read::Failed);
    assert_eq!(facts.reflog_at, Read::Failed);
    assert_eq!(facts.operation, Read::Failed);

    // Late: a program that sleeps is over its time limit.
    let slow = f.root.join("slow-git");
    fs::write(&slow, "#!/bin/sh\nexec sleep 20\n").unwrap();
    fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
    let late = GitWorktrees::new(slow, Span::from_micros(300_000));
    let started = std::time::Instant::now();
    let facts = late.facts(&f.repo(), &seen, None).await;
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(facts.changes, Read::Failed);
    assert_eq!(facts.unpushed, Read::Failed);
    assert_eq!(facts.commit_at, Read::Failed);
    assert!(late.list(&f.repo()).await.is_err());
    // What does not need git is still read.
    assert_eq!(facts.submodules, Read::Got(false));
    // The ignored entries are never an empty list for a failure.
    assert_eq!(missing.ignored(&f.repo(), &seen).await, Read::Failed);
    assert_eq!(late.ignored(&f.repo(), &seen).await, Read::Failed);
}

/// Writes `text` to `dir/relative`, making the directories it needs.
fn plant(dir: &Path, relative: &str, text: &str) {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn entry(path: &str, beside: &[Marker]) -> IgnoredEntry {
    IgnoredEntry {
        path: path.to_owned(),
        beside: beside.to_vec(),
    }
}

#[tokio::test]
async fn the_ignored_entries_are_listed_anywhere_in_the_tree_with_the_markers_beside_them() {
    let f = Fixture::new();
    let a = f.add("a", "feat/a");
    plant(&a, ".gitignore", "target/\n.env\ndata/\nnode_modules/\n");
    plant(&a, "Cargo.toml", "[package]\n");
    plant(&a, "web/README", "web\n");
    f.git(&a, &["add", ".gitignore", "Cargo.toml", "web/README"]);
    f.git(&a, &["commit", "-q", "-m", "ignore"]);
    plant(&a, "target/debug/out", "x");
    plant(&a, ".env", "TOKEN=1\n");
    plant(&a, "data/rows.csv", "1\n");
    // node_modules with no package.json beside it is not told as Node's.
    plant(&a, "web/node_modules/x/index.js", "");

    let seen = f.seen(&a).await;
    let Read::Got(mut entries) = f.adapter().ignored(&f.repo(), &seen).await else {
        panic!("the ignored entries were not read");
    };
    entries.sort_by(|x, y| x.path.cmp(&y.path));
    assert_eq!(
        entries,
        vec![
            entry(".env", &[]),
            entry("data/", &[]),
            entry("target/", &[Marker::Cargo]),
            entry("web/node_modules/", &[]),
        ]
    );
    // Clean and untouched by git, the worktree is still kept for them.
    assert_eq!(f.facts(&a, None).await.changes, Read::Got(Changes::Clean));
    assert_eq!(
        Shield::of_ignored(&Read::Got(entries)),
        Some(Shield::IgnoredNotCache {
            count: 3,
            first: ".env".to_owned(),
        })
    );
}

#[tokio::test]
async fn a_worktree_that_ignores_only_caches_or_nothing_lets_them_go() {
    let f = Fixture::new();
    let caches = f.add("caches", "feat/caches");
    let nothing = f.add("nothing", "feat/nothing");
    plant(&caches, ".gitignore", "target/\n.DS_Store\n__pycache__/\n");
    plant(&caches, "crates/x/Cargo.toml", "[package]\n");
    f.git(&caches, &["add", ".gitignore", "crates/x/Cargo.toml"]);
    f.git(&caches, &["commit", "-q", "-m", "ignore"]);
    plant(&caches, "crates/x/target/out", "x");
    plant(&caches, ".DS_Store", "x");
    plant(&caches, "crates/x/__pycache__/m.pyc", "x");

    let adapter = f.adapter();
    let seen = f.seen(&caches).await;
    let Read::Got(mut entries) = adapter.ignored(&f.repo(), &seen).await else {
        panic!("the ignored entries were not read");
    };
    entries.sort_by(|x, y| x.path.cmp(&y.path));
    assert_eq!(
        entries,
        vec![
            entry(".DS_Store", &[]),
            entry("crates/x/__pycache__/", &[]),
            entry("crates/x/target/", &[Marker::Cargo]),
        ]
    );
    assert_eq!(Shield::of_ignored(&Read::Got(entries)), None);

    let seen = f.seen(&nothing).await;
    assert_eq!(
        adapter.ignored(&f.repo(), &seen).await,
        Read::Got(Vec::new())
    );
}

#[tokio::test]
async fn remove_refuses_a_worktree_with_changes_and_removes_a_clean_one_with_its_ignored_files() {
    let f = Fixture::new();
    let dirty = f.add("dirty", "feat/dirty");
    let untracked = f.add("untracked", "feat/untracked");
    let clean = f.add("clean", "feat/clean");
    fs::write(dirty.join("file.txt"), "changed\n").unwrap();
    fs::write(untracked.join("new.txt"), "new\n").unwrap();
    // Build output that git ignores goes with the worktree.
    fs::write(clean.join(".gitignore"), "build/\n").unwrap();
    f.git(&clean, &["add", ".gitignore"]);
    f.git(&clean, &["commit", "-q", "-m", "ignore"]);
    fs::create_dir(clean.join("build")).unwrap();
    fs::write(clean.join("build").join("out"), "x").unwrap();

    let adapter = f.adapter();
    for path in [&dirty, &untracked] {
        let seen = f.seen(path).await;
        match adapter.remove(&f.repo(), &seen).await {
            Err(RemoveError::Refused { said, .. }) => assert!(!said.is_empty()),
            other => panic!("not refused: {other:?}"),
        }
        assert!(path.exists(), "a refused worktree is still there");
    }
    let seen = f.seen(&clean).await;
    adapter.remove(&f.repo(), &seen).await.unwrap();
    assert!(!clean.exists());
    let branches = f.git(&f.main(), &["branch", "--list", "feat/clean"]);
    assert!(branches.contains("feat/clean"), "the branch is not removed");
    let listing = adapter.list(&f.repo()).await.unwrap();
    assert!(listing.entries.iter().all(|listed| match listed {
        Listed::Keyed(seen) => seen.key != key(&clean),
        Listed::Unkeyed { shown, .. } => shown != clean.to_str().unwrap(),
    }));
}

#[tokio::test]
async fn a_removal_goes_on_to_its_end_when_the_caller_drops_it_right_after_it_started() {
    let f = Fixture::new();
    let clean = f.add("clean", "feat/clean");
    // Ignored files in numbers, so the removal takes a moment.
    fs::write(clean.join(".gitignore"), "build/\n").unwrap();
    f.git(&clean, &["add", ".gitignore"]);
    f.git(&clean, &["commit", "-q", "-m", "ignore"]);
    fs::create_dir(clean.join("build")).unwrap();
    for n in 0..300 {
        fs::write(clean.join("build").join(format!("f{n}")), "x").unwrap();
    }
    let seen = f.seen(&clean).await;
    let adapter = f.adapter();
    let repo = f.repo();
    // The caller gives up at once: the future is dropped after one poll.
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(1),
        adapter.remove(&repo, &seen),
    )
    .await;
    drop(waited);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while tokio::fs::try_exists(&clean).await.unwrap() && std::time::Instant::now() < until {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        !tokio::fs::try_exists(&clean).await.unwrap(),
        "git was not cut off: the worktree was removed to its end"
    );
}

#[tokio::test]
async fn remove_refuses_a_locked_worktree_and_does_not_force_it() {
    let f = Fixture::new();
    let locked = f.add("locked", "feat/locked");
    f.git(&f.main(), &["worktree", "lock", locked.to_str().unwrap()]);
    let seen = f.seen(&locked).await;
    assert!(matches!(
        f.adapter().remove(&f.repo(), &seen).await,
        Err(RemoveError::Refused { .. })
    ));
    assert!(locked.exists());
}
