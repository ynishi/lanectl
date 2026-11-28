//! Which target rule holds a workspace, read by the file system adapter, only
//! inside directories these tests make themselves.
//!
//! "No rule holds it" and "it could not be told" are different answers: a
//! rule whose directory does not exist holds nothing, and one whose directory
//! cannot be read is [`TargetMatch::Unknown`], never `None`, so that what the
//! domain makes of it (the workspace is cleaned by no means in this run) is not
//! decided by a failed read.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use lanectl_core::app::ports::WorkspaceInspector;
use lanectl_core::domain::cleanup::{
    CleanTool, TargetDir, TargetMatch, TargetRule, ToolProgram, ToolScope,
};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::infra::workspace_fs::FsWorkspaces;
use tempfile::TempDir;

/// A temporary directory with a workspace `ws` in it, made and canonical.
struct Area {
    _root: TempDir,
    base: PathBuf,
    workspace: PathBuf,
}

impl Area {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let workspace = base.join("trees").join("ws");
        fs::create_dir_all(&workspace).unwrap();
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

/// A rule for the work trees under `under`, whose tool is told apart by the
/// program's name.
fn rule(under: &Path, program: &str) -> TargetRule {
    TargetRule {
        under: TargetDir::new(under.to_str().unwrap()).unwrap(),
        tool: CleanTool::new(
            ToolProgram::new(format!("/opt/tools/bin/{program}")).unwrap(),
            vec!["{workspace}".to_owned()],
            ToolScope::Workspace,
        )
        .unwrap(),
    }
}

async fn matched(area: &Area, rules: &[TargetRule]) -> TargetMatch {
    FsWorkspaces.target_match(&area.key(), rules).await
}

fn program_of(answer: &TargetMatch) -> String {
    match answer {
        TargetMatch::Rule(rule) => rule.tool.program().to_string(),
        other => panic!("not a rule: {other:?}"),
    }
}

#[tokio::test]
async fn the_deepest_rule_that_holds_the_workspace_wins_and_none_is_none() {
    let area = Area::new();
    let outer = rule(&area.base, "outer");
    let inner = rule(&area.base.join("trees"), "inner");
    let apart = rule(&area.base.join("elsewhere"), "apart");

    assert_eq!(matched(&area, &[]).await, TargetMatch::None);
    assert_eq!(
        program_of(&matched(&area, &[outer.clone(), inner, apart.clone()]).await),
        "/opt/tools/bin/inner"
    );
    assert_eq!(matched(&area, &[apart]).await, TargetMatch::None);
    assert_eq!(
        program_of(&matched(&area, &[outer]).await),
        "/opt/tools/bin/outer"
    );
}

#[tokio::test]
async fn a_rule_through_a_link_holds_what_the_link_leads_to() {
    let area = Area::new();
    let link = area.base.join("link-to-trees");
    symlink(area.base.join("trees"), &link).unwrap();
    assert_eq!(
        program_of(&matched(&area, &[rule(&link, "linked")]).await),
        "/opt/tools/bin/linked"
    );
}

#[tokio::test]
async fn a_rule_whose_directory_does_not_exist_holds_nothing_and_is_not_unknown() {
    let area = Area::new();
    let ghost = area.base.join("not-made").join("trees");
    assert_eq!(
        matched(&area, &[rule(&ghost, "ghost")]).await,
        TargetMatch::None,
        "a directory that is not there is absent, not unreadable"
    );
    // The same for one written below a file: nothing is there to hold anything.
    let file = area.base.join("a-file");
    fs::write(&file, "x").unwrap();
    assert_eq!(
        matched(&area, &[rule(&file.join("below"), "below-a-file")]).await,
        TargetMatch::None
    );
    // And a rule that does hold the workspace is found beside such a rule.
    let holds = rule(&area.base, "holds");
    assert_eq!(
        program_of(&matched(&area, &[rule(&ghost, "ghost"), holds]).await),
        "/opt/tools/bin/holds"
    );
}

#[tokio::test]
async fn a_rule_whose_directory_cannot_be_read_makes_the_answer_unknown_not_none() {
    let area = Area::new();
    // A loop of links cannot be resolved, as a directory without permission
    // cannot be read: neither is absent.
    let loop_a = area.base.join("loop-a");
    let loop_b = area.base.join("loop-b");
    symlink(&loop_b, &loop_a).unwrap();
    symlink(&loop_a, &loop_b).unwrap();

    assert_eq!(
        matched(&area, &[rule(&loop_a.join("trees"), "looped")]).await,
        TargetMatch::Unknown
    );
    assert_eq!(
        matched(&area, &[rule(&area.base, "holds"), rule(&loop_a, "looped")]).await,
        TargetMatch::Unknown,
        "the rule that holds it is not taken on the word of a look that was partial: the unreadable one may be the deeper"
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
async fn a_rule_below_a_directory_without_permission_makes_the_answer_unknown() {
    if nix::unistd::geteuid().is_root() {
        // A directory without permission cannot be made for root.
        return;
    }
    let area = Area::new();
    let locked = area.base.join("locked");
    fs::create_dir_all(locked.join("trees")).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = Restore(locked.clone());

    assert_eq!(
        matched(&area, &[rule(&locked.join("trees").join("x"), "locked")]).await,
        TargetMatch::Unknown
    );
}
