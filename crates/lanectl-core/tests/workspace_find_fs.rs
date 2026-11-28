//! The workspace finder on a real file system, only inside directories these
//! tests make themselves.
//!
//! Every test makes its own temporary directory and puts the roots (and, where
//! it matters, a stranger next to them that must not be found) inside. Nothing
//! here names a path outside a temporary directory.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::Instant;

use lanectl_core::app::ports::WorkspaceFinder;
use lanectl_core::domain::cleanup::{ArtifactDir, Discovery, ScanDir};
use lanectl_core::infra::workspace_find::DISCOVERY_DEPTH;
use lanectl_core::infra::workspace_fs::FsWorkspaces;

/// A canonical temporary directory.
struct Area {
    _guard: tempfile::TempDir,
    base: PathBuf,
}

impl Area {
    fn new() -> Self {
        let guard = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(guard.path()).unwrap();
        Self {
            _guard: guard,
            base,
        }
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.base.join(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// A directory with a `.git` directory in it, as a repository has.
    fn repo(&self, relative: &str) -> PathBuf {
        let path = self.dir(relative);
        fs::create_dir_all(path.join(".git")).unwrap();
        path
    }

    /// A directory with a `.git` file in it, as a linked work tree has.
    fn linked(&self, relative: &str) -> PathBuf {
        let path = self.dir(relative);
        fs::write(path.join(".git"), "gitdir: /elsewhere/.git/worktrees/x\n").unwrap();
        path
    }
}

fn scan(path: &Path) -> ScanDir {
    ScanDir::new(path.to_str().unwrap()).unwrap()
}

fn skipping(names: &[&str]) -> Vec<ArtifactDir> {
    names
        .iter()
        .map(|name| ArtifactDir::new(*name).unwrap())
        .collect()
}

async fn find(roots: &[&Path], skip: &[&str]) -> Discovery {
    let roots: Vec<ScanDir> = roots.iter().map(|root| scan(root)).collect();
    FsWorkspaces.find(&roots, &skipping(skip)).await
}

fn found(discovery: &Discovery, area: &Area) -> Vec<String> {
    discovery
        .found
        .iter()
        .map(|key| {
            Path::new(key.as_str())
                .strip_prefix(&area.base)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn unreadable(discovery: &Discovery, area: &Area) -> Vec<String> {
    discovery
        .unreadable
        .iter()
        .map(|dir| {
            Path::new(dir.as_str())
                .strip_prefix(&area.base)
                .map_or_else(
                    |_| dir.to_string(),
                    |rest| rest.to_str().unwrap().to_owned(),
                )
        })
        .collect()
}

#[tokio::test]
async fn a_directory_that_holds_a_git_directory_or_a_git_file_is_a_work_tree_and_nothing_else_is() {
    let area = Area::new();
    area.repo("projects/repo");
    area.linked("projects/linked");
    // A recipe's marker file does not make a workspace.
    let cargo = area.dir("projects/cargo-only");
    fs::write(cargo.join("Cargo.toml"), "[package]\n").unwrap();
    area.dir("projects/plain/src");

    let discovery = find(&[&area.base.join("projects")], &[]).await;

    assert_eq!(
        found(&discovery, &area),
        ["projects/linked", "projects/repo"]
    );
    assert!(discovery.unreadable.is_empty(), "{discovery:?}");
}

#[tokio::test]
async fn the_root_itself_is_a_work_tree_when_it_holds_a_git_entry() {
    let area = Area::new();
    let root = area.repo("repo");

    let discovery = find(&[&root], &[]).await;

    assert_eq!(found(&discovery, &area), ["repo"]);
}

#[tokio::test]
async fn a_work_tree_nested_in_a_work_tree_is_found_too_and_so_is_one_in_a_directory_that_is_not() {
    let area = Area::new();
    area.repo("projects/outer");
    area.linked("projects/outer/trees/x");
    area.linked("projects/outer/trees/y");
    area.repo("projects/org/deep");

    let discovery = find(&[&area.base.join("projects")], &[]).await;

    assert_eq!(
        found(&discovery, &area),
        [
            "projects/org/deep",
            "projects/outer",
            "projects/outer/trees/x",
            "projects/outer/trees/y",
        ]
    );
}

#[tokio::test]
async fn a_link_is_never_followed_so_a_work_tree_behind_one_is_not_found_and_the_walk_stays_in_the_root()
 {
    let area = Area::new();
    let outside = area.repo("outside/repo");
    area.dir("projects");
    symlink(&outside, area.base.join("projects/link-to-repo")).unwrap();
    symlink(
        area.base.join("outside"),
        area.base.join("projects/link-to-dir"),
    )
    .unwrap();
    // A loop of links does not hold the walk either.
    symlink(area.base.join("projects"), area.base.join("projects/loop")).unwrap();
    area.repo("projects/real");

    let discovery = find(&[&area.base.join("projects")], &[]).await;

    assert_eq!(found(&discovery, &area), ["projects/real"]);
    assert!(discovery.unreadable.is_empty(), "{discovery:?}");
}

#[tokio::test]
async fn a_root_given_through_a_link_is_walked_and_its_work_trees_are_keyed_by_their_canonical_path()
 {
    let area = Area::new();
    area.repo("real/projects/repo");
    symlink(area.base.join("real"), area.base.join("alias")).unwrap();

    let discovery = find(&[&area.base.join("alias/projects")], &[]).await;

    assert_eq!(found(&discovery, &area), ["real/projects/repo"]);
}

#[tokio::test]
async fn git_node_modules_and_the_skipped_names_are_not_entered_at_any_level() {
    let area = Area::new();
    area.repo("projects/repo");
    // Work trees that are inside what is not entered.
    area.repo("projects/repo/node_modules/dep");
    area.repo("projects/repo/target/debug/build/something");
    area.repo("projects/repo/crates/x/target/inner");
    area.repo("projects/repo/.git/modules/inner");
    area.repo("projects/repo/crates/x");

    let discovery = find(&[&area.base.join("projects")], &["target"]).await;

    assert_eq!(
        found(&discovery, &area),
        ["projects/repo", "projects/repo/crates/x"]
    );
}

#[tokio::test]
async fn a_folder_named_like_an_output_directory_above_every_work_tree_is_walked_into() {
    let area = Area::new();
    area.repo("projects/bin/tool");
    area.repo("projects/build/proj");
    area.repo("projects/target/other");
    area.repo("projects/plain/real");

    let discovery = find(
        &[&area.base.join("projects")],
        &["bin", "build", "obj", "target", ".gradle"],
    )
    .await;

    assert_eq!(
        found(&discovery, &area),
        [
            "projects/bin/tool",
            "projects/build/proj",
            "projects/plain/real",
            "projects/target/other",
        ]
    );
    assert!(discovery.unreadable.is_empty(), "{discovery:?}");
}

#[tokio::test]
async fn an_output_name_is_skipped_below_a_work_tree_and_only_there() {
    let area = Area::new();
    // `tool` is a work tree inside a folder named like an output directory.
    area.repo("projects/bin/tool");
    area.repo("projects/bin/tool/build/inner");
    area.repo("projects/bin/tool/crates/target/deeper");
    area.repo("projects/bin/tool/crates/x");
    // The root itself is a work tree.
    let root = area.repo("another");
    area.repo("another/target/inner");
    area.repo("another/crates/y");

    let discovery = find(
        &[&area.base.join("projects"), &root],
        &["bin", "build", "target"],
    )
    .await;

    assert_eq!(
        found(&discovery, &area),
        [
            "another",
            "another/crates/y",
            "projects/bin/tool",
            "projects/bin/tool/crates/x",
        ]
    );
}

#[tokio::test]
async fn the_walk_goes_down_to_the_depth_limit_and_no_further() {
    let area = Area::new();
    let within = (0..DISCOVERY_DEPTH)
        .map(|n| format!("l{n}"))
        .collect::<Vec<_>>()
        .join("/");
    let beyond = format!("{within}/one-more");
    let root = area.dir("root");
    area.repo(&format!("root/{within}"));
    area.repo(&format!("root/{beyond}"));

    let discovery = find(&[&root], &[]).await;

    // `root` is the level 0, so a work tree DISCOVERY_DEPTH levels below it is
    // the last that is found.
    assert_eq!(found(&discovery, &area), [format!("root/{within}")]);
}

#[tokio::test]
async fn a_work_tree_found_twice_through_two_roots_is_one() {
    let area = Area::new();
    area.repo("projects/repo");
    area.repo("projects/other");
    let projects = area.base.join("projects");

    let discovery = find(&[&projects, &projects.join("repo"), &projects], &[]).await;

    assert_eq!(
        found(&discovery, &area),
        ["projects/other", "projects/repo"]
    );
}

#[tokio::test]
async fn a_root_that_is_not_there_or_not_a_directory_is_unreadable_and_not_an_error() {
    let area = Area::new();
    area.repo("projects/repo");
    let file = area.base.join("a-file");
    fs::write(&file, "text").unwrap();

    let discovery = find(
        &[
            &area.base.join("projects"),
            &area.base.join("missing"),
            &file,
        ],
        &[],
    )
    .await;

    assert_eq!(found(&discovery, &area), ["projects/repo"]);
    assert_eq!(unreadable(&discovery, &area), ["missing", "a-file"]);
}

#[tokio::test]
async fn a_directory_that_cannot_be_listed_is_unreadable_and_what_is_beside_it_is_still_found() {
    let area = Area::new();
    area.repo("projects/repo");
    let locked = area.dir("projects/locked");
    area.repo("projects/locked/hidden");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(&locked).is_ok();

    let discovery = find(&[&area.base.join("projects")], &[]).await;

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        // Running as a user who reads everything: nothing to say here.
        return;
    }
    assert_eq!(found(&discovery, &area), ["projects/repo"]);
    assert_eq!(unreadable(&discovery, &area), ["projects/locked"]);
}

#[tokio::test]
async fn nothing_is_asked_of_the_file_system_for_no_roots() {
    let discovery = FsWorkspaces.find(&[], &[]).await;
    assert!(discovery.found.is_empty() && discovery.unreadable.is_empty());
}

/// How long the walk takes on a tree of a realistic size: it is printed, and
/// only what was found is asserted, because a time depends on the machine.
#[tokio::test]
async fn a_tree_of_many_repositories_with_many_directories_is_walked() {
    let area = Area::new();
    let repos = 40;
    for repo in 0..repos {
        let top = area.repo(&format!("projects/group{}/repo{repo}", repo % 4));
        // About 150 directories of source in each, down to the depth limit.
        for a in 0..5 {
            for b in 0..5 {
                for c in 0..5 {
                    fs::create_dir_all(top.join(format!("src/m{a}/p{b}/q{c}"))).unwrap();
                }
            }
        }
        fs::create_dir_all(top.join("target/debug/deps")).unwrap();
        fs::create_dir_all(top.join("node_modules/dep/lib")).unwrap();
    }

    let started = Instant::now();
    let discovery = find(&[&area.base.join("projects")], &["target"]).await;
    let took = started.elapsed();

    eprintln!(
        "walked {} repositories of about 150 directories each in {took:?}",
        discovery.found.len()
    );
    assert_eq!(discovery.found.len(), repos);
    assert!(discovery.unreadable.is_empty());
}
