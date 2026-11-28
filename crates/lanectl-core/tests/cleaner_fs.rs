//! The file system cleaner, on a real file system, only inside directories
//! these tests make themselves.
//!
//! Every test makes its own temporary directory, puts a workspace (and, where
//! it matters, a "stranger" next to it that must survive) inside, and works on
//! that. Nothing here names a path outside a temporary directory.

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

use lanectl_core::app::ports::{Cleaner, CleanerError};
use lanectl_core::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Boundaries, Form, MarkerState, PlaceDir,
    Selection, SkipReason, TagState,
};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::infra::cleaner_fs::FsCleaner;
use tempfile::TempDir;

/// What the adapter reported of a directory, asked the way the tests ask it:
/// what it is, and for a plain directory its marker and tag. A candidate is a
/// sum now, so only a plain directory has a marker or a tag to ask for.
trait Seen {
    fn form(&self) -> Form;
    fn marker(&self) -> MarkerState;
    fn tag(&self) -> TagState;
}

impl Seen for ArtifactCandidate {
    fn form(&self) -> Form {
        self.state.form()
    }

    fn marker(&self) -> MarkerState {
        self.state.plain().expect("a plain directory").marker
    }

    fn tag(&self) -> TagState {
        self.state.plain().expect("a plain directory").tag
    }
}

const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// A temporary directory, and the workspace inside it that a cleaning is
/// pointed at. Whatever is in `outside` is not the workspace's.
struct Area {
    _root: TempDir,
    workspace: PathBuf,
    outside: PathBuf,
}

impl Area {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let workspace = base.join("ws");
        let outside = base.join("outside");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&outside).unwrap();
        Self {
            _root: root,
            workspace,
            outside,
        }
    }

    fn key(&self) -> WorkspaceKey {
        WorkspaceKey::new(self.workspace.to_str().unwrap()).unwrap()
    }

    /// A `target` directory with a build output in it, and a valid tag when
    /// asked.
    fn make_target(&self, tagged: bool) -> PathBuf {
        let target = self.workspace.join("target");
        fs::create_dir_all(target.join("debug").join("deps")).unwrap();
        fs::write(
            target.join("debug").join("deps").join("a.rlib"),
            vec![1_u8; 100],
        )
        .unwrap();
        fs::write(target.join("top.bin"), vec![2_u8; 50]).unwrap();
        if tagged {
            fs::write(
                target.join("CACHEDIR.TAG"),
                format!("{SIGNATURE}\n# a cache\n"),
            )
            .unwrap();
        }
        target
    }

    fn marker(&self) {
        fs::write(self.workspace.join("Cargo.toml"), "[package]\n").unwrap();
    }
}

fn recipe() -> RecipeName {
    RecipeName::new("cargo").unwrap()
}

fn dir(name: &str) -> ArtifactDir {
    ArtifactDir::new(name).unwrap()
}

fn cargo_rule(tag: bool) -> (RecipeName, ArtifactRule) {
    let rule = ArtifactRule::new("target", vec!["Cargo.toml".to_owned()], tag).unwrap();
    (recipe(), rule)
}

async fn inspect(area: &Area, rules: &[(RecipeName, ArtifactRule)]) -> Vec<ArtifactCandidate> {
    FsCleaner
        .inspect(&area.key(), &PlaceDir::root(), rules, &Boundaries::none())
        .await
}

async fn inspect_one(area: &Area, tag: bool) -> ArtifactCandidate {
    let mut found = inspect(area, &[cargo_rule(tag)]).await;
    assert_eq!(found.len(), 1);
    found.remove(0)
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

#[tokio::test]
async fn a_plain_target_beside_its_marker_with_a_valid_tag_is_selected_and_removed_and_only_it() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(true);
    fs::write(area.workspace.join("src.rs"), "fn main() {}").unwrap();
    fs::create_dir(area.workspace.join("src")).unwrap();
    fs::write(area.outside.join("other.txt"), "keep").unwrap();

    let candidate = inspect_one(&area, true).await;
    assert_eq!(
        (candidate.marker(), candidate.form(), candidate.tag()),
        (MarkerState::Found, Form::Plain, TagState::Valid)
    );
    assert_eq!(ArtifactRule::select(&candidate), Selection::Remove);
    FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("target"))
        .await
        .unwrap();

    assert!(!exists(&target));
    assert!(exists(&area.workspace), "the workspace itself stays");
    assert!(
        exists(&area.workspace.join("Cargo.toml")),
        "the marker stays"
    );
    assert!(
        exists(&area.workspace.join("src.rs")),
        "a sibling file stays"
    );
    assert!(
        exists(&area.workspace.join("src")),
        "a sibling directory stays"
    );
    assert!(exists(&area.outside.join("other.txt")));
}

#[tokio::test]
async fn a_target_without_a_marker_beside_it_is_kept() {
    let area = Area::new();
    let target = area.make_target(true);

    let candidate = inspect_one(&area, true).await;
    assert_eq!(candidate.marker(), MarkerState::Missing);
    assert_eq!(
        ArtifactRule::select(&candidate),
        Selection::Skip(SkipReason::MarkerMissing)
    );
    assert!(exists(&target));
}

#[tokio::test]
async fn a_marker_in_a_subdirectory_is_not_a_marker_beside_the_directory() {
    let area = Area::new();
    area.make_target(false);
    fs::create_dir(area.workspace.join("sub")).unwrap();
    fs::write(area.workspace.join("sub").join("Cargo.toml"), "").unwrap();

    let candidate = inspect_one(&area, false).await;
    assert_eq!(candidate.marker(), MarkerState::Missing);
}

#[tokio::test]
async fn a_pattern_marker_matches_a_file_name_and_a_directory_of_that_name_is_no_marker() {
    let area = Area::new();
    let dotnet = ArtifactRule::new("bin", vec!["*.csproj".to_owned()], false).unwrap();
    let rules = [(RecipeName::new("dotnet").unwrap(), dotnet)];
    fs::create_dir(area.workspace.join("bin")).unwrap();
    fs::create_dir(area.workspace.join("App.csproj")).unwrap();
    assert_eq!(
        inspect(&area, &rules).await[0].marker(),
        MarkerState::Missing
    );
    fs::remove_dir(area.workspace.join("App.csproj")).unwrap();
    fs::write(area.workspace.join("App.csproj"), "").unwrap();
    assert_eq!(inspect(&area, &rules).await[0].marker(), MarkerState::Found);
}

#[tokio::test]
async fn a_target_without_a_valid_tag_is_kept_when_the_rule_asks_for_one() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(false);

    let missing = inspect_one(&area, true).await;
    assert_eq!(missing.tag(), TagState::Missing);
    assert_eq!(
        ArtifactRule::select(&missing),
        Selection::Skip(SkipReason::TagMissing)
    );

    // A file that does not start with the signature is no tag.
    fs::write(target.join("CACHEDIR.TAG"), "Signature: something else\n").unwrap();
    assert_eq!(inspect_one(&area, true).await.tag(), TagState::Missing);
    // Neither is a short one, nor one with the signature not at the start.
    fs::write(target.join("CACHEDIR.TAG"), "Signature: 8a477f").unwrap();
    assert_eq!(inspect_one(&area, true).await.tag(), TagState::Missing);
    fs::write(target.join("CACHEDIR.TAG"), format!("\n{SIGNATURE}")).unwrap();
    assert_eq!(inspect_one(&area, true).await.tag(), TagState::Missing);
    // A directory named like the tag is no tag.
    fs::remove_file(target.join("CACHEDIR.TAG")).unwrap();
    fs::create_dir(target.join("CACHEDIR.TAG")).unwrap();
    assert_eq!(inspect_one(&area, true).await.tag(), TagState::Missing);
    assert!(exists(&target));
}

#[tokio::test]
async fn a_tag_that_is_a_link_to_a_good_tag_is_not_a_valid_tag() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(false);
    let real = area.outside.join("real.tag");
    fs::write(&real, SIGNATURE).unwrap();
    symlink(&real, target.join("CACHEDIR.TAG")).unwrap();
    assert_eq!(inspect_one(&area, true).await.tag(), TagState::Missing);
}

#[tokio::test]
async fn a_tag_that_could_not_be_read_is_unreadable_and_not_missing() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(true);
    let tag = target.join("CACHEDIR.TAG");
    fs::set_permissions(&tag, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::File::open(&tag).is_ok();

    let candidate = inspect_one(&area, true).await;

    fs::set_permissions(&tag, fs::Permissions::from_mode(0o644)).unwrap();
    if readable_anyway {
        // Running as a user who reads everything: nothing to say here.
        return;
    }
    assert_eq!(candidate.form(), Form::Plain);
    assert_eq!(candidate.tag(), TagState::Unreadable);
    assert_eq!(
        ArtifactRule::select(&candidate),
        Selection::Skip(SkipReason::Unreadable)
    );
    assert!(exists(&target), "nothing was removed");
    // Readable again, it is a valid tag: the difference was only the permission.
    assert_eq!(inspect_one(&area, true).await.tag(), TagState::Valid);
}

#[tokio::test]
async fn a_directory_that_could_not_be_looked_at_has_a_tag_that_is_not_known_either() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(true);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(&target).is_ok();

    let candidate = inspect_one(&area, true).await;

    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        return;
    }
    // The directory itself can be looked at (its parent can be searched), but
    // what is in it cannot: the tag is unreadable, and so is the boundary check.
    assert_eq!(candidate.form(), Form::Plain);
    assert_eq!(candidate.tag(), TagState::Unreadable);
    assert_eq!(
        ArtifactRule::select(&candidate),
        Selection::Skip(SkipReason::HoldsBoundary),
        "a boundary that could not be ruled out comes first"
    );
}

#[tokio::test]
async fn a_rule_that_does_not_ask_for_a_tag_selects_a_directory_without_one() {
    let area = Area::new();
    area.marker();
    area.make_target(false);

    let candidate = inspect_one(&area, false).await;
    assert_eq!(candidate.tag(), TagState::NotAsked);
    assert_eq!(ArtifactRule::select(&candidate), Selection::Remove);
}

#[tokio::test]
async fn a_symbolic_link_is_not_removed_and_what_it_points_to_survives() {
    let area = Area::new();
    area.marker();
    let precious = area.outside.join("precious");
    fs::create_dir(&precious).unwrap();
    fs::write(precious.join("data.txt"), "do not delete").unwrap();
    fs::write(precious.join("CACHEDIR.TAG"), SIGNATURE).unwrap();
    let link = area.workspace.join("target");
    symlink(&precious, &link).unwrap();

    let candidate = inspect_one(&area, true).await;
    assert_eq!(candidate.form(), Form::Redirected);
    assert_eq!(
        ArtifactRule::select(&candidate),
        Selection::Skip(SkipReason::Redirected)
    );
    let refused = FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("target"))
        .await;
    assert!(
        matches!(refused, Err(CleanerError::Changed(_))),
        "{refused:?}"
    );
    let measured = FsCleaner
        .measure(&area.key(), &PlaceDir::root(), &dir("target"))
        .await;
    assert!(
        matches!(measured, Err(CleanerError::Changed(_))),
        "{measured:?}"
    );

    assert!(exists(&link), "the link is still there");
    assert_eq!(
        fs::read_to_string(precious.join("data.txt")).unwrap(),
        "do not delete"
    );
}

#[tokio::test]
async fn a_dangling_link_and_a_file_in_place_of_the_directory_are_redirected_too() {
    let area = Area::new();
    area.marker();
    let target = area.workspace.join("target");
    symlink(area.outside.join("not-there"), &target).unwrap();
    assert_eq!(inspect_one(&area, false).await.form(), Form::Redirected);
    fs::remove_file(&target).unwrap();
    fs::write(&target, "a file").unwrap();
    let candidate = inspect_one(&area, false).await;
    assert_eq!(candidate.form(), Form::Redirected);
    let refused = FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("target"))
        .await;
    assert!(refused.is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "a file");
}

#[tokio::test]
async fn a_directory_that_is_not_there_is_absent_and_removing_it_is_refused() {
    let area = Area::new();
    area.marker();
    let candidate = inspect_one(&area, true).await;
    assert_eq!(candidate.form(), Form::Absent);
    assert_eq!(
        ArtifactRule::select(&candidate),
        Selection::Skip(SkipReason::Absent)
    );
    let refused = FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("target"))
        .await;
    assert!(
        matches!(refused, Err(CleanerError::Changed(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_workspace_that_is_gone_has_every_directory_absent() {
    let area = Area::new();
    let key = area.key();
    fs::remove_dir(&area.workspace).unwrap();
    let found = FsCleaner
        .inspect(
            &key,
            &PlaceDir::root(),
            &[cargo_rule(true)],
            &Boundaries::none(),
        )
        .await;
    assert_eq!(found[0].form(), Form::Absent);
}

#[tokio::test]
async fn a_workspace_reached_through_a_link_is_not_looked_into_nor_removed_from() {
    let area = Area::new();
    area.marker();
    let real_target = area.make_target(true);
    let way_in = area.outside.join("way-in");
    symlink(&area.workspace, &way_in).unwrap();
    let key = WorkspaceKey::new(way_in.to_str().unwrap()).unwrap();

    let found = FsCleaner
        .inspect(
            &key,
            &PlaceDir::root(),
            &[cargo_rule(true)],
            &Boundaries::none(),
        )
        .await;
    assert_eq!(found[0].form(), Form::Unreadable);
    let refused = FsCleaner
        .remove(&key, &PlaceDir::root(), &dir("target"))
        .await;
    assert!(
        matches!(refused, Err(CleanerError::Changed(_))),
        "{refused:?}"
    );
    assert!(exists(&real_target));
}

#[tokio::test]
async fn a_directory_replaced_by_a_link_after_it_was_inspected_is_refused_at_removal() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(true);
    let candidate = inspect_one(&area, true).await;
    assert_eq!(ArtifactRule::select(&candidate), Selection::Remove);

    // Between looking and removing, the directory becomes a link to a place
    // with files that are not build output.
    let precious = area.outside.join("precious");
    fs::create_dir(&precious).unwrap();
    fs::write(precious.join("data.txt"), "keep").unwrap();
    fs::remove_dir_all(&target).unwrap();
    symlink(&precious, &target).unwrap();

    let refused = FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("target"))
        .await;
    assert!(
        matches!(refused, Err(CleanerError::Changed(_))),
        "{refused:?}"
    );
    assert_eq!(
        fs::read_to_string(precious.join("data.txt")).unwrap(),
        "keep"
    );
}

#[tokio::test]
async fn a_link_inside_the_directory_is_unlinked_and_what_it_points_to_survives() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(true);
    let precious = area.outside.join("precious");
    fs::create_dir(&precious).unwrap();
    fs::write(precious.join("data.txt"), "keep").unwrap();
    symlink(&precious, target.join("cache-link")).unwrap();
    symlink(precious.join("data.txt"), target.join("file-link")).unwrap();

    FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("target"))
        .await
        .unwrap();

    assert!(!exists(&target));
    assert_eq!(
        fs::read_to_string(precious.join("data.txt")).unwrap(),
        "keep"
    );
}

#[tokio::test]
async fn measuring_adds_the_regular_files_and_follows_no_link() {
    let area = Area::new();
    area.marker();
    let target = area.make_target(false);
    // 100 + 50 bytes of files so far. A big file and a big directory outside
    // are reached by links, which add nothing.
    let big = area.outside.join("big.bin");
    fs::write(&big, vec![0_u8; 1_000_000]).unwrap();
    let bigdir = area.outside.join("bigdir");
    fs::create_dir(&bigdir).unwrap();
    fs::write(bigdir.join("x.bin"), vec![0_u8; 500_000]).unwrap();
    symlink(&big, target.join("link-to-file")).unwrap();
    symlink(&bigdir, target.join("link-to-dir")).unwrap();

    let bytes = FsCleaner
        .measure(&area.key(), &PlaceDir::root(), &dir("target"))
        .await
        .unwrap();

    assert_eq!(bytes, 150);
}

#[tokio::test]
async fn an_empty_directory_measures_zero_and_is_removed() {
    let area = Area::new();
    area.marker();
    let target = area.workspace.join("target");
    fs::create_dir(&target).unwrap();
    assert_eq!(
        FsCleaner
            .measure(&area.key(), &PlaceDir::root(), &dir("target"))
            .await
            .unwrap(),
        0
    );
    FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("target"))
        .await
        .unwrap();
    assert!(!exists(&target));
}

#[tokio::test]
async fn only_the_named_directory_goes_when_several_rules_are_inspected_and_removed_one_by_one() {
    let area = Area::new();
    area.marker();
    area.make_target(true);
    fs::create_dir_all(area.workspace.join("build")).unwrap();
    fs::write(area.workspace.join("build").join("o.class"), "x").unwrap();
    fs::write(area.workspace.join("build.gradle"), "").unwrap();
    let gradle = ArtifactRule::new("build", vec!["build.gradle".to_owned()], false).unwrap();
    let rules = [
        cargo_rule(true),
        (RecipeName::new("gradle").unwrap(), gradle),
    ];

    let found = inspect(&area, &rules).await;
    assert_eq!(found.len(), 2);
    assert!(
        found
            .iter()
            .all(|candidate| ArtifactRule::select(candidate) == Selection::Remove)
    );
    FsCleaner
        .remove(&area.key(), &PlaceDir::root(), &dir("build"))
        .await
        .unwrap();

    assert!(!exists(&area.workspace.join("build")));
    assert!(
        exists(&area.workspace.join("target")),
        "target was not asked for"
    );
    assert!(exists(&area.workspace.join("build.gradle")));
    assert!(exists(&area.workspace.join("Cargo.toml")));
}

#[tokio::test]
async fn the_answers_come_back_in_the_order_of_the_rules() {
    let area = Area::new();
    area.marker();
    let rules = [
        cargo_rule(false),
        (
            RecipeName::new("gradle").unwrap(),
            ArtifactRule::new(".gradle", vec!["build.gradle".to_owned()], false).unwrap(),
        ),
    ];
    let found = inspect(&area, &rules).await;
    let names: Vec<_> = found.iter().map(|c| c.rule.1.to_string()).collect();
    assert_eq!(names, ["target", ".gradle"]);
}
