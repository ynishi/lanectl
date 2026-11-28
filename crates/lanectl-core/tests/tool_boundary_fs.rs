//! What a tool is asked before it is given a place, answered by the file system
//! adapter, only inside directories these tests make themselves.
//!
//! A boundary lanectl knows (a keep, another workspace) is compared with the
//! place by path, whatever stands between them. One it does not know, a nested
//! work tree (a directory that directly holds a `.git`), is looked for in the
//! source of the place: not inside `.git`, `node_modules` or an output
//! directory of the recipes found, and not deeper than the search for places
//! goes. Every answer is turned into a passage by `Boundaries::allows`, the one
//! entry that does that.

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

use lanectl_core::app::ports::Cleaner;
use lanectl_core::domain::cleanup::{
    ArtifactDir, Boundaries, Keep, KeepAnswer, KeepPath, Passage, PlaceDir, WorkspaceGroup,
};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::infra::cleaner_fs::{FsCleaner, PLACE_SEARCH_DEPTH};
use tempfile::TempDir;

/// A temporary directory with a workspace `ws` in it, which holds its own
/// `.git` (a workspace is a work tree).
struct Area {
    _root: TempDir,
    workspace: PathBuf,
}

impl Area {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = fs::canonicalize(root.path()).unwrap().join("ws");
        fs::create_dir_all(workspace.join(".git")).unwrap();
        Self {
            _root: root,
            workspace,
        }
    }

    fn key(&self) -> WorkspaceKey {
        WorkspaceKey::new(self.workspace.to_str().unwrap()).unwrap()
    }

    fn dir(&self, below: &str) -> PathBuf {
        let path = self.workspace.join(below);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// The directory `below` holds a `.git`: it is a work tree of its own.
    fn work_tree(&self, below: &str) {
        fs::create_dir_all(self.dir(below).join(".git")).unwrap();
    }
}

fn outputs(names: &[&str]) -> Vec<ArtifactDir> {
    names
        .iter()
        .map(|name| ArtifactDir::new(*name).unwrap())
        .collect()
}

fn keep_at(path: &Path) -> Keep {
    Keep::Settings {
        path: KeepPath::new(path.to_str().unwrap()).unwrap(),
    }
}

/// Boundaries that are the keeps at `paths`, all inside the workspace.
fn kept(area: &Area, paths: &[&Path]) -> Boundaries {
    let keeps = paths.iter().map(|path| keep_at(path)).collect();
    Boundaries::of(
        &KeepAnswer::Inside(keeps),
        &WorkspaceGroup::alone(area.key()),
    )
}

/// What the tool is told of the place `below` (the workspace itself for `""`).
async fn passage(area: &Area, below: &str, boundaries: &Boundaries, output: &[&str]) -> Passage {
    let place = PlaceDir::new(below).unwrap();
    let answer = FsCleaner
        .holds_boundary(&area.key(), &place, boundaries, &outputs(output))
        .await;
    Boundaries::allows(answer)
}

#[tokio::test]
async fn a_workspace_with_nothing_nested_in_it_is_given_to_the_tool() {
    let area = Area::new();
    area.dir("src/deep");
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &[]).await,
        Passage::Allowed,
        "its own `.git` is not a boundary of it"
    );
}

#[tokio::test]
async fn a_work_tree_nested_in_the_source_is_a_boundary() {
    let area = Area::new();
    area.work_tree("vendor/lib");
    area.dir("src");
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &[]).await,
        Passage::HoldsBoundary
    );
    assert_eq!(
        passage(&area, "vendor/lib", &Boundaries::none(), &[]).await,
        Passage::Allowed,
        "asked of the nested work tree itself, its own `.git` is its own"
    );
    assert_eq!(
        passage(&area, "src", &Boundaries::none(), &[]).await,
        Passage::Allowed,
        "a place beside the nested work tree holds nothing"
    );
}

#[tokio::test]
async fn a_git_directory_deep_inside_node_modules_is_not_a_boundary() {
    let area = Area::new();
    area.work_tree("node_modules/package/vendored");
    area.work_tree("web/node_modules/package");
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &[]).await,
        Passage::Allowed,
        "a package manager's tree is not source, wherever it stands"
    );
}

#[tokio::test]
async fn a_git_directory_inside_an_output_directory_of_the_recipes_found_is_not_a_boundary() {
    let area = Area::new();
    area.work_tree("target/debug/build/checkout");
    area.work_tree("crates/a/target/leftover");
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &["target"]).await,
        Passage::Allowed,
        "`target` is output of a recipe found, at any level"
    );
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &[]).await,
        Passage::HoldsBoundary,
        "the same directories are source when no recipe found names them"
    );
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &["build"]).await,
        Passage::HoldsBoundary,
        "only the names of the recipes found are left out"
    );
}

#[tokio::test]
async fn a_keep_inside_an_output_directory_or_node_modules_still_holds_the_place_by_its_path() {
    let area = Area::new();
    let in_target = area.dir("target/debug").join("keepsake");
    let in_modules = area.dir("node_modules/package").join("keepsake");
    for keep in [&in_target, &in_modules] {
        assert_eq!(
            passage(&area, "", &kept(&area, &[keep.as_path()]), &["target"]).await,
            Passage::HoldsBoundary,
            "{}",
            keep.display()
        );
    }
    let other = area.dir("src");
    area.dir("web");
    assert_eq!(
        passage(&area, "", &kept(&area, &[other.as_path()]), &["target"]).await,
        Passage::HoldsBoundary,
        "a keep anywhere in the workspace holds the workspace"
    );
    assert_eq!(
        passage(&area, "web", &kept(&area, &[other.as_path()]), &["target"]).await,
        Passage::Allowed,
        "a place the keep is not in is not held"
    );
}

#[tokio::test]
async fn another_workspace_below_the_place_holds_it_by_its_path_even_inside_node_modules() {
    let area = Area::new();
    let nested = area.dir("node_modules/package/trees/x");
    let group = WorkspaceGroup::new(
        area.key(),
        [WorkspaceKey::new(nested.to_str().unwrap()).unwrap()],
    );
    let boundaries = Boundaries::of(&KeepAnswer::NotCovered, &group);
    assert_eq!(
        passage(&area, "", &boundaries, &[]).await,
        Passage::HoldsBoundary
    );
}

#[tokio::test]
async fn a_nested_work_tree_is_looked_for_only_as_deep_as_the_search_for_places_goes() {
    let area = Area::new();
    let levels = |count: usize| {
        (0..count)
            .map(|index| format!("l{index}"))
            .collect::<Vec<_>>()
            .join("/")
    };
    // A directory `count` levels below the workspace holds the `.git`.
    area.work_tree(&levels(PLACE_SEARCH_DEPTH));
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &[]).await,
        Passage::HoldsBoundary,
        "the last level that is read"
    );

    let beyond = Area::new();
    beyond.work_tree(&levels(PLACE_SEARCH_DEPTH + 1));
    assert_eq!(
        passage(&beyond, "", &Boundaries::none(), &[]).await,
        Passage::Allowed,
        "one level further is not looked at, as a place there is not found"
    );
}

#[tokio::test]
async fn the_depth_counts_from_the_place_the_tool_is_given() {
    let area = Area::new();
    area.dir("web");
    area.work_tree(&format!(
        "web/{}",
        (0..PLACE_SEARCH_DEPTH)
            .map(|index| format!("l{index}"))
            .collect::<Vec<_>>()
            .join("/")
    ));
    assert_eq!(
        passage(&area, "web", &Boundaries::none(), &[]).await,
        Passage::HoldsBoundary
    );
}

#[tokio::test]
async fn a_place_that_is_not_there_holds_nothing() {
    let area = Area::new();
    assert_eq!(
        passage(&area, "gone", &Boundaries::none(), &[]).await,
        Passage::Allowed
    );
}

/// Gives a directory its permissions back, so that the temporary directory can
/// be removed.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[tokio::test]
async fn a_directory_that_cannot_be_read_holds_the_place_unless_the_walk_never_goes_into_it() {
    if nix::unistd::geteuid().is_root() {
        // A directory that cannot be read cannot be made for root.
        return;
    }
    let area = Area::new();
    let source = area.dir("src");
    let modules = area.dir("node_modules");
    let output = area.dir("target");
    let _restore = (
        Restore(source.clone()),
        Restore(modules.clone()),
        Restore(output.clone()),
    );
    for locked in [&modules, &output] {
        fs::set_permissions(locked, fs::Permissions::from_mode(0o000)).unwrap();
    }
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &["target"]).await,
        Passage::Allowed,
        "what the walk never goes into is not read, so it cannot fail it"
    );

    fs::set_permissions(&source, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        passage(&area, "", &Boundaries::none(), &["target"]).await,
        Passage::HoldsBoundary,
        "source that cannot be read may hold a work tree"
    );
}
