//! How a keep stands to a workspace, read by the file system adapter, only
//! inside directories these tests make themselves.
//!
//! Every test makes its own temporary directory, puts a workspace inside, and
//! names keeps by paths in it. The workspace's key is its canonical path, as
//! `locate` makes it. Nothing here names a path outside a temporary directory.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use lanectl_core::app::ports::{WorkspaceError, WorkspaceInspector};
use lanectl_core::domain::cleanup::{Keep, KeepPath, KeepRelation};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::infra::workspace_fs::FsWorkspaces;
use tempfile::TempDir;

/// A temporary directory with a workspace `ws` in it and a `stranger` next to
/// it, both made and canonical.
struct Area {
    _root: TempDir,
    base: PathBuf,
    workspace: PathBuf,
}

impl Area {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let workspace = base.join("ws");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(base.join("stranger")).unwrap();
        Self {
            _root: root,
            base,
            workspace,
        }
    }

    fn key(&self) -> WorkspaceKey {
        WorkspaceKey::new(self.workspace.to_str().unwrap()).unwrap()
    }
}

fn keep_at(path: &Path) -> Keep {
    Keep::Settings {
        path: KeepPath::new(path.to_str().unwrap()).unwrap(),
    }
}

/// What the adapter says of the keeps at `paths` for the workspace of `area`.
async fn relations(area: &Area, paths: &[&Path]) -> Vec<KeepRelation> {
    let keeps: Vec<Keep> = paths.iter().map(|path| keep_at(path)).collect();
    FsWorkspaces.keep_relation(&area.key(), &keeps).await
}

async fn relation(area: &Area, path: &Path) -> KeepRelation {
    relations(area, &[path]).await.remove(0)
}

#[tokio::test]
async fn a_keep_that_is_the_workspace_covers_it() {
    let area = Area::new();
    assert_eq!(relation(&area, &area.workspace).await, KeepRelation::Covers);
}

#[tokio::test]
async fn a_keep_that_contains_the_workspace_covers_it_at_any_depth() {
    let area = Area::new();
    assert_eq!(relation(&area, &area.base).await, KeepRelation::Covers);
    let deep = area.workspace.join("a").join("b").join("c");
    fs::create_dir_all(&deep).unwrap();
    let nested = WorkspaceKey::new(deep.to_str().unwrap()).unwrap();
    let keeps = [keep_at(&area.workspace)];
    let found = FsWorkspaces.keep_relation(&nested, &keeps).await;
    assert_eq!(found, [KeepRelation::Covers]);
}

#[tokio::test]
async fn a_keep_inside_the_workspace_is_inside() {
    let area = Area::new();
    let inner = area.workspace.join("target");
    fs::create_dir(&inner).unwrap();
    assert_eq!(relation(&area, &inner).await, KeepRelation::Inside);
    let nested = area.workspace.join("a").join("b");
    fs::create_dir_all(&nested).unwrap();
    assert_eq!(relation(&area, &nested).await, KeepRelation::Inside);
}

#[tokio::test]
async fn a_keep_beside_the_workspace_is_apart() {
    let area = Area::new();
    assert_eq!(
        relation(&area, &area.base.join("stranger")).await,
        KeepRelation::Apart
    );
}

#[tokio::test]
async fn a_path_that_only_begins_like_the_workspace_is_apart() {
    let area = Area::new();
    let lookalike = area.base.join("ws-copy");
    fs::create_dir(&lookalike).unwrap();
    assert_eq!(relation(&area, &lookalike).await, KeepRelation::Apart);
    let long = area.base.join("ws2");
    assert_eq!(relation(&area, &long).await, KeepRelation::Apart);
}

#[tokio::test]
async fn a_keep_path_that_does_not_exist_is_apart_and_not_unknown() {
    let area = Area::new();
    let missing = area.base.join("gone").join("deeper");
    assert_eq!(relation(&area, &missing).await, KeepRelation::Apart);
    assert_eq!(
        relation(&area, Path::new("/lanectl-no-such-root/dir")).await,
        KeepRelation::Apart
    );
}

#[tokio::test]
async fn a_keep_path_that_does_not_exist_is_compared_as_written_after_its_existing_part() {
    let area = Area::new();
    // Not there yet, but written under the workspace: it is inside it.
    let future = area.workspace.join("build").join("later");
    assert_eq!(relation(&area, &future).await, KeepRelation::Inside);
    // A `..` below what exists takes away the name before it.
    let back_out = area
        .workspace
        .join("nothing")
        .join("..")
        .join("..")
        .join("stranger");
    assert_eq!(relation(&area, &back_out).await, KeepRelation::Apart);
    let stays = area.workspace.join("nothing").join("..").join("kept");
    assert_eq!(relation(&area, &stays).await, KeepRelation::Inside);
}

#[tokio::test]
async fn a_keep_path_with_a_dot_dot_that_exists_is_resolved() {
    let area = Area::new();
    let inner = area.workspace.join("target");
    fs::create_dir(&inner).unwrap();
    let wandering = area.workspace.join("target").join("..");
    assert_eq!(relation(&area, &wandering).await, KeepRelation::Covers);
    let out = area.workspace.join("..").join("stranger");
    assert_eq!(relation(&area, &out).await, KeepRelation::Apart);
}

#[tokio::test]
async fn a_keep_given_through_a_link_is_the_place_the_link_leads_to() {
    let area = Area::new();
    let alias = area.base.join("alias");
    symlink(&area.workspace, &alias).unwrap();
    assert_eq!(relation(&area, &alias).await, KeepRelation::Covers);
    let inner = area.workspace.join("target");
    fs::create_dir(&inner).unwrap();
    let to_inner = area.base.join("to-inner");
    symlink(&inner, &to_inner).unwrap();
    assert_eq!(relation(&area, &to_inner).await, KeepRelation::Inside);
}

#[tokio::test]
async fn a_link_inside_the_workspace_is_judged_by_where_it_leads_not_by_where_it_stands() {
    let area = Area::new();
    let out = area.workspace.join("link-out");
    symlink(area.base.join("stranger"), &out).unwrap();
    assert_eq!(relation(&area, &out).await, KeepRelation::Apart);
}

#[tokio::test]
async fn a_link_that_leads_nowhere_is_compared_as_it_is_written_and_so_keeps_the_workspace_it_stands_in()
 {
    let area = Area::new();
    let dangling = area.workspace.join("dangling");
    symlink(area.base.join("never-made"), &dangling).unwrap();
    assert_eq!(relation(&area, &dangling).await, KeepRelation::Inside);
}

#[tokio::test]
async fn a_path_that_cannot_be_read_is_unknown() {
    let area = Area::new();
    let loop_a = area.base.join("loop-a");
    let loop_b = area.base.join("loop-b");
    symlink(&loop_b, &loop_a).unwrap();
    symlink(&loop_a, &loop_b).unwrap();
    assert_eq!(relation(&area, &loop_a).await, KeepRelation::Unknown);
}

#[tokio::test]
async fn there_is_one_relation_for_each_keep_in_the_order_given() {
    let area = Area::new();
    let inner = area.workspace.join("target");
    fs::create_dir(&inner).unwrap();
    let stranger = area.base.join("stranger");
    let found = relations(
        &area,
        &[&stranger, &area.base, &inner, &area.workspace, &stranger],
    )
    .await;
    assert_eq!(
        found,
        [
            KeepRelation::Apart,
            KeepRelation::Covers,
            KeepRelation::Inside,
            KeepRelation::Covers,
            KeepRelation::Apart,
        ]
    );
    assert!(relations(&area, &[]).await.is_empty());
}

// ── the spelling of a place given to `keep` and `unkeep` ───────────────────

async fn spelled(path: &Path) -> Result<PathBuf, WorkspaceError> {
    FsWorkspaces.resolve_dir(path).await
}

#[tokio::test]
async fn a_place_given_through_a_link_is_spelled_as_the_place_it_leads_to() {
    let area = Area::new();
    let alias = area.base.join("alias");
    symlink(&area.workspace, &alias).unwrap();
    let inner = area.workspace.join("target");
    fs::create_dir(&inner).unwrap();

    assert_eq!(spelled(&alias).await.unwrap(), area.workspace);
    assert_eq!(spelled(&area.workspace).await.unwrap(), area.workspace);
    assert_eq!(spelled(&alias.join("target")).await.unwrap(), inner);
    // A `..` of a place that exists is resolved.
    let wandering = alias.join("target").join("..");
    assert_eq!(spelled(&wandering).await.unwrap(), area.workspace);
}

#[tokio::test]
async fn a_place_that_does_not_exist_is_spelled_canonical_as_far_as_it_exists_and_as_written_after()
{
    let area = Area::new();
    let alias = area.base.join("alias");
    symlink(&area.workspace, &alias).unwrap();

    let later = alias.join("build").join("later");
    assert_eq!(
        spelled(&later).await.unwrap(),
        area.workspace.join("build").join("later")
    );
    let back_out = alias.join("nothing").join("..").join("..").join("stranger");
    assert_eq!(
        spelled(&back_out).await.unwrap(),
        area.base.join("stranger")
    );
    assert_eq!(
        spelled(Path::new("/lanectl-no-such-root/dir"))
            .await
            .unwrap(),
        Path::new("/lanectl-no-such-root/dir")
    );
}

#[tokio::test]
async fn a_place_that_cannot_be_read_is_an_error_and_not_a_guess() {
    let area = Area::new();
    let loop_a = area.base.join("loop-a");
    let loop_b = area.base.join("loop-b");
    symlink(&loop_b, &loop_a).unwrap();
    symlink(&loop_a, &loop_b).unwrap();

    let refused = spelled(&loop_a).await;
    assert!(
        matches!(refused, Err(WorkspaceError::Locate(_))),
        "{refused:?}"
    );
    let below = spelled(&loop_a.join("deeper")).await;
    assert!(matches!(below, Err(WorkspaceError::Locate(_))), "{below:?}");
}

#[tokio::test]
async fn a_place_is_spelled_the_way_a_keep_is_compared() {
    let area = Area::new();
    let alias = area.base.join("alias");
    symlink(&area.workspace, &alias).unwrap();
    let spelling = spelled(&alias).await.unwrap();
    // Given as the link or as the place, the keep stored is the same text, and
    // it covers the workspace.
    assert_eq!(spelling, spelled(&area.workspace).await.unwrap());
    assert_eq!(relation(&area, &spelling).await, KeepRelation::Covers);
    assert_eq!(relation(&area, &alias).await, KeepRelation::Covers);
}
