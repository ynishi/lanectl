//! The git adapter of the reclaim of space on real repositories made in
//! temporary directories: how many files git tracks in a resource directory,
//! the one guard git keeps over a resource (a committed `dist/` or a vendored
//! directory is source, not output).
//!
//! The adapter is given a wrapper of git that fixes the configuration, so a
//! test does not depend on the user's git settings.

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

use lanectl_core::app::space::GitFacts as _;
use lanectl_core::domain::space::{Irreplaceable, Kind, Location, Recoverable};
use lanectl_core::domain::time::Span;
use lanectl_core::domain::worktree::Read;
use lanectl_core::infra::space_git::SpaceGit;
use lanectl_core::infra::worktrees_git::GitWorktrees;

const GIT: &str = "/usr/bin/git";

/// The configuration every git of a test runs with: none of the user's.
const FIXED: &str = "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null\n\
    export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.com\n\
    export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.com\n";

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    wrapper: PathBuf,
}

impl Fixture {
    /// A repository `repo` with a committed `vendor/node_modules` beside its
    /// `package.json`, and an untracked `target` beside its `Cargo.toml`.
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
        let repo = fixture.repo();
        fs::create_dir(&repo).unwrap();
        fixture.git(&repo, &["init", "-q", "-b", "main"]);
        write(&repo.join("Cargo.toml"));
        write(&repo.join("vendor/package.json"));
        write(&repo.join("vendor/node_modules/left-pad/index.js"));
        write(&repo.join("vendor/node_modules/left-pad/package.json"));
        fixture.git(&repo, &["add", "."]);
        fixture.git(&repo, &["commit", "-q", "-m", "first"]);
        write(&repo.join("target/debug/out.bin"));
        fixture
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        assert!(dir.starts_with(&self.root), "git ran outside the test");
        let status = Command::new(&self.wrapper)
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn adapter(&self) -> SpaceGit {
        SpaceGit::new(GitWorktrees::new(self.wrapper.clone(), Span::from_secs(10)))
    }
}

fn write(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x\n").unwrap();
}

fn at(path: &Path) -> Location {
    Location::new(path).unwrap()
}

#[tokio::test]
async fn a_vendored_directory_git_tracks_is_never_regenerable() {
    let f = Fixture::new();
    let vendored = f.repo().join("vendor/node_modules");

    let tracked = f.adapter().tracked(&at(&vendored)).await;

    assert_eq!(tracked, Read::Got(2));
    assert_eq!(
        Recoverable::of(Kind::NodeModules, false, false, tracked),
        Recoverable::Irreplaceable(Irreplaceable::Tracked { files: 2 })
    );
}

#[tokio::test]
async fn build_output_git_does_not_track_is_regenerable() {
    let f = Fixture::new();

    let tracked = f.adapter().tracked(&at(&f.repo().join("target"))).await;

    assert_eq!(tracked, Read::Got(0));
    assert_eq!(
        Recoverable::of(Kind::CargoTarget, false, false, tracked),
        Recoverable::Regenerable
    );
}

#[tokio::test]
async fn a_place_no_repository_holds_or_that_is_gone_has_no_tracked_file() {
    let f = Fixture::new();
    let outside = f.root.join("elsewhere/.cache/tool");
    write(&outside.join("blob"));

    assert_eq!(f.adapter().tracked(&at(&outside)).await, Read::Got(0));
    assert_eq!(
        f.adapter().tracked(&at(&f.repo().join("gone"))).await,
        Read::Got(0)
    );
}

#[tokio::test]
async fn a_repository_git_cannot_read_is_a_doubt() {
    let f = Fixture::new();
    let stale = f.root.join("stale");
    // A `.git` file that points at a repository that is not there.
    fs::create_dir_all(stale.join("target")).unwrap();
    fs::write(stale.join(".git"), "gitdir: /nonexistent/worktrees/stale\n").unwrap();

    let tracked = f.adapter().tracked(&at(&stale.join("target"))).await;

    assert_eq!(tracked, Read::Failed);
    assert_eq!(
        Recoverable::of(Kind::CargoTarget, false, false, tracked),
        Recoverable::Irreplaceable(Irreplaceable::TrackedUnread)
    );
}
