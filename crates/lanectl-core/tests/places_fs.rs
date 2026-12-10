//! The cleaner's search for places, and its look at a directory of a place, on a
//! real file system, only inside directories these tests make themselves.
//!
//! Every test makes its own temporary directory and works on a workspace
//! inside it. Nothing here names a path outside a temporary directory.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;

use lanectl_core::app::ports::{Cleaner, CleanerError};
use lanectl_core::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Boundaries, BoundaryAnswer, CleanMeans, Form,
    Keep, KeepAnswer, KeepPath, MarkerState, OutputClock, PlaceDir, PlaceRecipe, Places, Selection,
    SkipReason, WorkspaceGroup,
};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::domain::protected::{HomeDir, Protection};
use lanectl_core::infra::cleaner_fs::{FsCleaner, PLACE_SEARCH_DEPTH};
use tempfile::TempDir;

/// A temporary directory with the workspace `ws` in it.
struct Area {
    _root: TempDir,
    workspace: PathBuf,
}

impl Area {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = fs::canonicalize(root.path()).unwrap().join("ws");
        fs::create_dir(&workspace).unwrap();
        Self {
            _root: root,
            workspace,
        }
    }

    fn key(&self) -> WorkspaceKey {
        WorkspaceKey::new(self.workspace.to_str().unwrap()).unwrap()
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.workspace.join(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// A file in the workspace, its directories made.
    fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.workspace.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

fn recipe(name: &str, detect: &[&str], dir: &str, clock: OutputClock) -> PlaceRecipe {
    let detect: Vec<String> = detect.iter().map(|d| (*d).to_owned()).collect();
    let rules = vec![ArtifactRule::new(dir, detect.clone(), false).unwrap()];
    PlaceRecipe::new(
        RecipeName::new(name).unwrap(),
        detect,
        CleanMeans::dirs(rules, clock),
    )
}

/// What the adapter reported of a directory, asked the way the tests ask it. A
/// candidate is a sum now, so only a plain directory has a marker or a
/// boundary to ask for.
trait Seen {
    fn form(&self) -> Form;
    fn marker(&self) -> MarkerState;
    fn boundary(&self) -> BoundaryAnswer;
}

impl Seen for ArtifactCandidate {
    fn form(&self) -> Form {
        self.state.form()
    }

    fn marker(&self) -> MarkerState {
        self.state.plain().expect("a plain directory").marker
    }

    fn boundary(&self) -> BoundaryAnswer {
        self.state.plain().expect("a plain directory").boundary
    }
}

fn cargo() -> PlaceRecipe {
    recipe("cargo", &["Cargo.toml"], "target", OutputClock::Trusted)
}

fn gradle() -> PlaceRecipe {
    recipe(
        "gradle",
        &["build.gradle", "build.gradle.kts"],
        "build",
        OutputClock::Untrusted,
    )
}

fn dotnet() -> PlaceRecipe {
    recipe("dotnet", &["*.csproj"], "obj", OutputClock::Untrusted)
}

fn at(raw: &str) -> PlaceDir {
    PlaceDir::new(raw).unwrap()
}

fn dir(name: &str) -> ArtifactDir {
    ArtifactDir::new(name).unwrap()
}

/// Boundaries that are a keep inside `area` at each of `inside`, and the
/// workspaces `others`.
fn boundaries(area: &Area, inside: &[&str], others: &[&str]) -> Boundaries {
    let keeps = inside
        .iter()
        .map(|relative| Keep::Settings {
            path: KeepPath::new(area.workspace.join(relative).to_str().unwrap()).unwrap(),
        })
        .collect();
    let group = WorkspaceGroup::new(
        area.key(),
        others.iter().map(|relative| {
            WorkspaceKey::new(area.workspace.join(relative).to_str().unwrap()).unwrap()
        }),
    );
    Boundaries::of(&KeepAnswer::Inside(keeps), &group)
}

/// No place of the disk is protected.
const OPEN: Protection = Protection::NoPlaces;

async fn search(area: &Area, recipes: &[PlaceRecipe], boundaries: &Boundaries) -> Places {
    FsCleaner
        .places(&area.key(), recipes, boundaries, &OPEN)
        .await
}

/// `(place, recipe)` of what was found, in the order found.
fn found(places: &Places) -> Vec<(String, String)> {
    places
        .found
        .iter()
        .map(|found| (found.dir.as_str().to_owned(), found.recipe.name.to_string()))
        .collect()
}

fn unreadable(places: &Places) -> Vec<String> {
    places
        .unreadable
        .iter()
        .map(|place| place.as_str().to_owned())
        .collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(place, name)| ((*place).to_owned(), (*name).to_owned()))
        .collect()
}

// ── the search for places ──────────────────────────────────────────────────

#[tokio::test]
async fn a_place_is_where_a_marker_file_of_a_recipe_stands_and_the_workspace_is_the_empty_one() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("crates/a/Cargo.toml", "");
    area.file("web/build.gradle", "");
    area.file("web/app/App.csproj", "");
    area.file("docs/readme.md", "");

    let places = search(&area, &[cargo(), gradle(), dotnet()], &Boundaries::none()).await;

    assert_eq!(
        found(&places),
        pairs(&[
            ("", "cargo"),
            ("crates/a", "cargo"),
            ("web", "gradle"),
            ("web/app", "dotnet"),
        ])
    );
    assert!(places.unreadable.is_empty());
}

#[tokio::test]
async fn two_recipes_at_one_place_are_two_entries_of_one_place() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("build.gradle", "");

    let places = search(&area, &[cargo(), gradle()], &Boundaries::none()).await;

    assert_eq!(found(&places), pairs(&[("", "cargo"), ("", "gradle")]));
    assert_eq!(places.dirs(), [PlaceDir::root()]);
}

#[tokio::test]
async fn nothing_is_found_where_no_marker_stands_and_a_marker_that_is_a_directory_is_not_one() {
    let area = Area::new();
    area.dir("Cargo.toml");
    area.file("src/main.rs", "");

    let places = search(&area, &[cargo()], &Boundaries::none()).await;

    assert!(places.found.is_empty());
    assert!(places.unreadable.is_empty());
}

#[tokio::test]
async fn git_node_modules_and_the_output_directories_of_the_recipes_are_not_entered() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file(".git/inside/Cargo.toml", "");
    area.file("node_modules/dep/Cargo.toml", "");
    area.file("target/debug/Cargo.toml", "");
    area.file("crates/x/target/inner/Cargo.toml", "");
    area.file("crates/x/build/inner/build.gradle", "");
    area.file("crates/x/Cargo.toml", "");

    let places = search(&area, &[cargo(), gradle()], &Boundaries::none()).await;

    assert_eq!(
        found(&places),
        pairs(&[("", "cargo"), ("crates/x", "cargo")])
    );
}

#[tokio::test]
async fn a_link_is_not_followed_so_a_place_behind_one_is_not_found() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("Cargo.toml"), "").unwrap();
    symlink(outside.path(), area.workspace.join("link-out")).unwrap();
    area.file("real/Cargo.toml", "");
    symlink(area.workspace.join("real"), area.workspace.join("link-in")).unwrap();
    symlink(&area.workspace, area.workspace.join("loop")).unwrap();

    let places = search(&area, &[cargo()], &Boundaries::none()).await;

    assert_eq!(found(&places), pairs(&[("", "cargo"), ("real", "cargo")]));
    assert!(places.unreadable.is_empty(), "{places:?}");
}

#[tokio::test]
async fn the_search_goes_down_to_the_depth_limit_and_no_further() {
    let area = Area::new();
    let within = (0..PLACE_SEARCH_DEPTH)
        .map(|n| format!("d{n}"))
        .collect::<Vec<_>>()
        .join("/");
    area.file(&format!("{within}/Cargo.toml"), "");
    area.file(&format!("{within}/one-more/Cargo.toml"), "");

    let places = search(&area, &[cargo()], &Boundaries::none()).await;

    assert_eq!(found(&places), pairs(&[(&within, "cargo")]));
    assert!(places.unreadable.is_empty());
}

#[tokio::test]
async fn a_directory_that_holds_a_boundary_is_not_entered_and_what_is_beside_it_is() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("crates/a/Cargo.toml", "");
    area.file("crates/b/Cargo.toml", "");
    area.file("crates/b/deep/inside/x.txt", "");
    area.file("trees/x/Cargo.toml", "");
    area.file("trees/y/Cargo.toml", "");

    // A keep at crates/b/deep/inside, and the workspace trees/x.
    let bounded = boundaries(&area, &["crates/b/deep/inside"], &["trees/x"]);
    let places = search(&area, &[cargo()], &bounded).await;

    // The workspace `trees/x` is not entered, and nothing in the kept
    // directory is; the directories that only hold them are, and what is beside
    // them is.
    assert_eq!(
        found(&places),
        pairs(&[
            ("", "cargo"),
            ("crates/a", "cargo"),
            ("crates/b", "cargo"),
            ("trees/y", "cargo"),
        ])
    );
}

#[tokio::test]
async fn nothing_inside_a_kept_directory_is_found_and_the_directory_itself_is_not_entered() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("keep/Cargo.toml", "");
    area.file("keep/inner/Cargo.toml", "");
    area.file("keepsake/Cargo.toml", "");

    let bounded = boundaries(&area, &["keep"], &[]);
    let places = search(&area, &[cargo()], &bounded).await;

    assert_eq!(
        found(&places),
        pairs(&[("", "cargo"), ("keepsake", "cargo")]),
        "a name that only starts like the kept one is not it"
    );
}

#[tokio::test]
async fn a_keep_written_through_a_link_or_with_a_dot_dot_is_a_boundary_where_it_resolves() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("keep/Cargo.toml", "");
    area.file("other/Cargo.toml", "");
    let target = plain_target(&area, "keep");
    fs::write(area.workspace.join("keep/Cargo.toml"), "").unwrap();
    // `alias` is a link to the workspace beside it: a keep written through it,
    // and one written with a `..`, name `<ws>/keep` once resolved.
    let alias = area.workspace.parent().unwrap().join("alias");
    symlink(&area.workspace, &alias).unwrap();
    for written in [alias.join("keep"), area.workspace.join("other/../keep")] {
        let keeps = vec![Keep::Settings {
            path: KeepPath::new(written.to_str().unwrap()).unwrap(),
        }];
        let bounded = Boundaries::of(
            &KeepAnswer::Inside(keeps),
            &WorkspaceGroup::alone(area.key()),
        );
        let places = search(&area, &[cargo()], &bounded).await;
        assert_eq!(
            found(&places),
            pairs(&[("", "cargo"), ("other", "cargo")]),
            "{written:?}"
        );
        let root_rule = vec![(
            RecipeName::new("cargo").unwrap(),
            ArtifactRule::new("keep", vec!["Cargo.toml".to_owned()], false).unwrap(),
        )];
        let seen = FsCleaner
            .inspect(&area.key(), &PlaceDir::root(), &root_rule, &bounded)
            .await;
        assert_eq!(seen[0].boundary(), BoundaryAnswer::Holds, "{written:?}");
    }
    assert!(target.exists());
}

#[tokio::test]
async fn the_workspace_that_contains_this_one_is_a_boundary_that_changes_nothing() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("crates/a/Cargo.toml", "");
    let parent = area
        .workspace
        .parent()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let group = WorkspaceGroup::new(area.key(), [WorkspaceKey::new(parent).unwrap()]);
    let bounded = Boundaries::of(&KeepAnswer::NotCovered, &group);

    let places = search(&area, &[cargo()], &bounded).await;

    assert_eq!(
        found(&places),
        pairs(&[("", "cargo"), ("crates/a", "cargo")])
    );
}

#[tokio::test]
async fn a_work_tree_of_its_own_is_a_boundary_known_to_lanectl_or_not_and_nothing_in_it_is_found() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    // The workspace holds its own `.git` and is searched all the same.
    area.dir(".git");
    area.file("crates/a/Cargo.toml", "");
    // A linked work tree (a `.git` file), a nested clone (a `.git` directory),
    // a submodule below a folder that is not one, and what is inside them.
    area.file("trees/feat/.git", "gitdir: /elsewhere\n");
    area.file("trees/feat/Cargo.toml", "");
    area.file("trees/feat/crates/b/Cargo.toml", "");
    area.file("vendor/clone/Cargo.toml", "");
    area.dir("vendor/clone/.git");
    area.file("vendor/plain/Cargo.toml", "");
    area.file("modules/sub/.git", "gitdir: ../../.git/modules/sub\n");
    area.file("modules/sub/deep/Cargo.toml", "");

    let alone = search(&area, &[cargo()], &Boundaries::none()).await;
    // Told about one of them, it is the same: the answer does not depend on it.
    let told = boundaries(&area, &[], &["trees/feat"]);
    let known = search(&area, &[cargo()], &told).await;

    let expected = pairs(&[
        ("", "cargo"),
        ("crates/a", "cargo"),
        ("vendor/plain", "cargo"),
    ]);
    assert_eq!(found(&alone), expected);
    assert_eq!(found(&known), expected);
    assert!(alone.unreadable.is_empty(), "{alone:?}");
    assert!(known.unreadable.is_empty(), "{known:?}");
}

#[tokio::test]
async fn a_directory_that_holds_a_link_called_git_is_a_work_tree_of_its_own_too() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("linked/Cargo.toml", "");
    symlink(
        area.workspace.join("nowhere"),
        area.workspace.join("linked/.git"),
    )
    .unwrap();

    let places = search(&area, &[cargo()], &Boundaries::none()).await;

    assert_eq!(found(&places), pairs(&[("", "cargo")]));
}

#[tokio::test]
async fn a_boundary_that_cannot_be_compared_is_not_searched_and_is_said_to_be_unreadable() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("crates/a/Cargo.toml", "");
    area.file("docs/readme.md", "");
    // A keep written without an absolute path cannot be compared with any
    // directory: whether it is one is not known.
    let keeps = vec![Keep::Settings {
        path: KeepPath::new("not/absolute").unwrap(),
    }];
    let bounded = Boundaries::of(
        &KeepAnswer::Inside(keeps),
        &WorkspaceGroup::alone(area.key()),
    );

    let places = search(&area, &[cargo()], &bounded).await;

    assert_eq!(found(&places), pairs(&[("", "cargo")]));
    assert_eq!(
        unreadable(&places),
        ["crates", "docs"],
        "each directory that could not be compared is said, and none is taken for nothing found"
    );
}

#[tokio::test]
async fn a_boundary_that_is_found_is_not_said_to_be_unreadable() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("keep/Cargo.toml", "");
    area.file("trees/x/.git", "gitdir: /elsewhere\n");

    let places = search(&area, &[cargo()], &boundaries(&area, &["keep"], &[])).await;

    assert_eq!(found(&places), pairs(&[("", "cargo")]));
    assert!(places.unreadable.is_empty(), "{places:?}");
}

#[tokio::test]
async fn a_link_by_the_name_of_a_marker_is_no_marker_in_the_search_for_places() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    // A dangling link, and a link that leads to a real file: neither is followed.
    area.dir("dangling");
    symlink(
        area.workspace.join("missing.toml"),
        area.workspace.join("dangling/Cargo.toml"),
    )
    .unwrap();
    area.file("real.toml", "");
    area.dir("leading");
    symlink(
        area.workspace.join("real.toml"),
        area.workspace.join("leading/Cargo.toml"),
    )
    .unwrap();
    area.file("regular/Cargo.toml", "");

    let places = search(&area, &[cargo()], &Boundaries::none()).await;

    assert_eq!(
        found(&places),
        pairs(&[("", "cargo"), ("regular", "cargo")])
    );
    assert!(places.unreadable.is_empty(), "{places:?}");
}

#[tokio::test]
async fn a_link_by_the_name_of_the_marker_beside_an_output_is_no_marker_either() {
    let area = Area::new();
    plain_target(&area, "");
    area.file("real.toml", "");
    symlink(
        area.workspace.join("real.toml"),
        area.workspace.join("Cargo.toml"),
    )
    .unwrap();

    let linked = FsCleaner
        .inspect(
            &area.key(),
            &PlaceDir::root(),
            &[target_rule()],
            &Boundaries::none(),
        )
        .await;
    assert_eq!(linked[0].marker(), MarkerState::Missing);
    assert_eq!(
        ArtifactRule::select(&linked[0]),
        Selection::Skip(SkipReason::MarkerMissing)
    );

    fs::remove_file(area.workspace.join("Cargo.toml")).unwrap();
    area.file("Cargo.toml", "");
    let regular = FsCleaner
        .inspect(
            &area.key(),
            &PlaceDir::root(),
            &[target_rule()],
            &Boundaries::none(),
        )
        .await;
    assert_eq!(regular[0].marker(), MarkerState::Found);
}

#[tokio::test]
async fn a_directory_that_cannot_be_listed_is_unreadable_and_the_rest_is_still_found() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    area.file("crates/a/Cargo.toml", "");
    let locked = area.dir("locked");
    area.file("locked/inner/Cargo.toml", "");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(&locked).is_ok();

    let places = search(&area, &[cargo()], &Boundaries::none()).await;

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        return;
    }
    assert_eq!(
        found(&places),
        pairs(&[("", "cargo"), ("crates/a", "cargo")])
    );
    assert_eq!(unreadable(&places), ["locked"]);
}

#[tokio::test]
async fn a_workspace_that_is_not_there_has_no_place_and_one_that_is_not_what_its_key_says_is_unreadable()
 {
    let area = Area::new();
    area.file("Cargo.toml", "");
    let gone = WorkspaceKey::new(
        area.workspace
            .parent()
            .unwrap()
            .join("gone")
            .to_str()
            .unwrap(),
    )
    .unwrap();
    let nothing = FsCleaner
        .places(&gone, &[cargo()], &Boundaries::none(), &OPEN)
        .await;
    assert_eq!(nothing, Places::default());

    // The key names a link: the workspace is not where its key says.
    let alias = area.workspace.parent().unwrap().join("alias");
    symlink(&area.workspace, &alias).unwrap();
    let key = WorkspaceKey::new(alias.to_str().unwrap()).unwrap();
    let moved = FsCleaner
        .places(&key, &[cargo()], &Boundaries::none(), &OPEN)
        .await;
    assert!(moved.found.is_empty());
    assert_eq!(unreadable(&moved), [""]);
}

/// The places of a home at the workspace of `area` are protected: the
/// workspace stands for a home a job was run in.
fn home_is_workspace(area: &Area) -> Protection {
    Protection::InHome(HomeDir::new(area.workspace.to_str().unwrap()).unwrap())
}

#[tokio::test]
async fn a_protected_place_in_a_workspace_is_passed_over_not_unreadable_and_a_place_beside_it_is_found()
 {
    let area = Area::new();
    area.dir("Desktop/proj/.git");
    area.file("Desktop/x/Cargo.toml", "");
    area.file("app/Cargo.toml", "");
    let home = home_is_workspace(&area);

    let places = FsCleaner
        .places(&area.key(), &[cargo()], &Boundaries::none(), &home)
        .await;

    assert_eq!(found(&places), pairs(&[("app", "cargo")]));
    assert!(
        places.unreadable.is_empty(),
        "a protected place is out by rule, not a failure: {:?}",
        places.unreadable
    );
}

#[tokio::test]
async fn with_the_home_unknown_a_workspace_is_not_searched_and_is_unreadable() {
    let area = Area::new();
    area.file("app/Cargo.toml", "");

    let places = FsCleaner
        .places(
            &area.key(),
            &[cargo()],
            &Boundaries::none(),
            &Protection::HomeUnknown,
        )
        .await;

    assert!(places.found.is_empty());
    assert_eq!(unreadable(&places), [""]);
}

#[tokio::test]
async fn a_workspace_in_a_protected_place_is_not_searched_at_all() {
    let area = Area::new();
    let inside = area.dir("Documents/proj");
    area.file("Documents/proj/Cargo.toml", "");
    let key = WorkspaceKey::new(inside.to_str().unwrap()).unwrap();
    let home = home_is_workspace(&area);

    let places = FsCleaner
        .places(&key, &[cargo()], &Boundaries::none(), &home)
        .await;

    assert!(places.found.is_empty());
    assert_eq!(unreadable(&places), [""]);
}

/// How long the search takes on a workspace of a realistic size: it is
/// printed, and only what was found is asserted, because a time depends on the
/// machine.
#[tokio::test]
async fn a_workspace_with_many_directories_is_searched_and_every_place_is_found() {
    let area = Area::new();
    let mut expected = 0;
    for a in 0..6 {
        for b in 0..6 {
            for c in 0..6 {
                area.dir(&format!("src/m{a}/p{b}/q{c}"));
            }
            area.file(&format!("src/m{a}/p{b}/Cargo.toml"), "");
            expected += 1;
        }
    }
    area.file("Cargo.toml", "");
    area.dir("target/debug/deps");
    area.dir("node_modules/dep/lib");
    expected += 1;

    let started = std::time::Instant::now();
    let places = search(&area, &[cargo(), gradle()], &Boundaries::none()).await;
    let took = started.elapsed();

    eprintln!(
        "searched about 270 directories for places, found {}, in {took:?}",
        places.found.len()
    );
    assert_eq!(places.found.len(), expected);
    assert!(places.unreadable.is_empty());
}

// ── a look at the output of a place ────────────────────────────────────────

fn plain_target(area: &Area, place: &str) -> PathBuf {
    let target = area.dir(&PlaceDir::new(place).unwrap().path_to(&dir("target")));
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(target.join("debug/x.rlib"), vec![0_u8; 40]).unwrap();
    target
}

fn target_rule() -> (RecipeName, ArtifactRule) {
    (
        RecipeName::new("cargo").unwrap(),
        ArtifactRule::new("target", vec!["Cargo.toml".to_owned()], false).unwrap(),
    )
}

#[tokio::test]
async fn the_marker_must_stand_beside_the_output_in_the_place_and_not_in_the_workspace() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    plain_target(&area, "crates/a");
    plain_target(&area, "crates/b");
    area.file("crates/a/Cargo.toml", "");

    let first = FsCleaner
        .inspect(
            &area.key(),
            &at("crates/a"),
            &[target_rule()],
            &Boundaries::none(),
        )
        .await;
    let second = FsCleaner
        .inspect(
            &area.key(),
            &at("crates/b"),
            &[target_rule()],
            &Boundaries::none(),
        )
        .await;

    assert_eq!(first[0].marker(), MarkerState::Found);
    assert_eq!(first[0].form(), Form::Plain);
    assert_eq!(
        second[0].marker(),
        MarkerState::Missing,
        "the root's marker is not beside it"
    );
    assert_eq!(
        ArtifactRule::select(&second[0]),
        Selection::Skip(SkipReason::MarkerMissing)
    );
}

#[tokio::test]
async fn a_directory_that_holds_a_boundary_is_reported_with_it_and_so_is_one_that_does_not() {
    let area = Area::new();
    area.file("crates/a/Cargo.toml", "");
    plain_target(&area, "crates/a");
    area.dir("crates/a/target/release");

    let free = FsCleaner
        .inspect(
            &area.key(),
            &at("crates/a"),
            &[target_rule()],
            &boundaries(&area, &["docs"], &[]),
        )
        .await;
    let holding = FsCleaner
        .inspect(
            &area.key(),
            &at("crates/a"),
            &[target_rule()],
            &boundaries(&area, &["crates/a/target/release"], &[]),
        )
        .await;
    let nested = FsCleaner
        .inspect(
            &area.key(),
            &at("crates/a"),
            &[target_rule()],
            &boundaries(&area, &[], &["crates/a/target/inner/work-tree"]),
        )
        .await;
    let sibling_with_the_same_prefix = FsCleaner
        .inspect(
            &area.key(),
            &at("crates/a"),
            &[target_rule()],
            &boundaries(&area, &["crates/a/target2"], &[]),
        )
        .await;

    assert_eq!(free[0].boundary(), BoundaryAnswer::Free);
    assert_eq!(holding[0].boundary(), BoundaryAnswer::Holds);
    assert_eq!(nested[0].boundary(), BoundaryAnswer::Holds);
    assert_eq!(
        sibling_with_the_same_prefix[0].boundary(),
        BoundaryAnswer::Free,
        "compared by path components, not by text"
    );
    assert_eq!(
        ArtifactRule::select(&holding[0]),
        Selection::Skip(SkipReason::HoldsBoundary)
    );
}

#[tokio::test]
async fn an_output_directory_with_a_work_tree_of_its_own_in_it_holds_a_boundary_known_or_not() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    plain_target(&area, "");
    area.file("crates/a/Cargo.toml", "");
    plain_target(&area, "crates/a");
    area.file("crates/b/Cargo.toml", "");
    plain_target(&area, "crates/b");
    area.file("crates/c/Cargo.toml", "");
    plain_target(&area, "crates/c");
    // A nested clone deep in one output, a `.git` directly in another, and a
    // `.git` file (a linked work tree) in a third; the root's holds none.
    area.dir("target/debug/build/out/clone/.git");
    area.dir("crates/a/target/.git");
    area.file("crates/b/target/debug/linked/.git", "gitdir: /elsewhere\n");

    let mut answers = Vec::new();
    for place in ["", "crates/a", "crates/b", "crates/c"] {
        let seen = FsCleaner
            .inspect(
                &area.key(),
                &at(place),
                &[target_rule()],
                &Boundaries::none(),
            )
            .await;
        answers.push((place, seen[0].boundary(), ArtifactRule::select(&seen[0])));
    }

    let holds = Selection::Skip(SkipReason::HoldsBoundary);
    assert_eq!(
        answers,
        [
            ("", BoundaryAnswer::Holds, holds),
            ("crates/a", BoundaryAnswer::Holds, holds),
            ("crates/b", BoundaryAnswer::Holds, holds),
            ("crates/c", BoundaryAnswer::Free, Selection::Remove),
        ]
    );
    assert!(
        area.workspace
            .join("target/debug/build/out/clone/.git")
            .exists(),
        "looking removes nothing"
    );
}

#[tokio::test]
async fn an_output_directory_that_could_not_be_searched_for_a_work_tree_is_not_free() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    let target = plain_target(&area, "");
    let locked = area.dir("target/debug/locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(&locked).is_ok();

    let seen = FsCleaner
        .inspect(
            &area.key(),
            &PlaceDir::root(),
            &[target_rule()],
            &Boundaries::none(),
        )
        .await;

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        // Running as a user who reads everything: nothing to say here.
        return;
    }
    assert_eq!(seen[0].boundary(), BoundaryAnswer::Unreadable);
    assert_eq!(
        ArtifactRule::select(&seen[0]),
        Selection::Skip(SkipReason::HoldsBoundary)
    );
    assert!(target.exists());
}

#[tokio::test]
async fn a_place_below_a_link_is_refused_and_every_rule_is_unreadable() {
    let area = Area::new();
    let real = area.dir("real");
    fs::write(real.join("Cargo.toml"), "").unwrap();
    plain_target(&area, "real");
    symlink(&real, area.workspace.join("alias")).unwrap();

    let candidates = FsCleaner
        .inspect(
            &area.key(),
            &at("alias"),
            &[target_rule()],
            &Boundaries::none(),
        )
        .await;

    assert_eq!(candidates[0].form(), Form::Unreadable);
    assert!(real.join("target").exists());
}

#[tokio::test]
async fn a_place_that_is_not_there_has_no_output_to_look_at() {
    let area = Area::new();
    let candidates = FsCleaner
        .inspect(
            &area.key(),
            &at("crates/gone"),
            &[target_rule()],
            &Boundaries::none(),
        )
        .await;
    assert_eq!(candidates[0].form(), Form::Absent);
}

#[tokio::test]
async fn measure_and_remove_work_on_the_output_of_the_place_and_nothing_else() {
    let area = Area::new();
    area.file("Cargo.toml", "");
    let root_target = plain_target(&area, "");
    let nested_target = plain_target(&area, "crates/a");
    area.file("crates/a/src/lib.rs", "");

    let bytes = FsCleaner
        .measure(&area.key(), &at("crates/a"), &dir("target"))
        .await
        .unwrap();
    assert_eq!(bytes, 40);
    FsCleaner
        .remove(&area.key(), &at("crates/a"), &dir("target"))
        .await
        .unwrap();

    assert!(!nested_target.exists());
    assert!(root_target.exists(), "the target of the workspace stays");
    assert!(area.workspace.join("crates/a/src/lib.rs").exists());
}

#[tokio::test]
async fn remove_refuses_a_place_below_a_link_and_a_target_that_became_a_link() {
    let area = Area::new();
    let real = area.dir("real");
    plain_target(&area, "real");
    symlink(&real, area.workspace.join("alias")).unwrap();

    let through_a_link = FsCleaner
        .remove(&area.key(), &at("alias"), &dir("target"))
        .await;
    assert!(
        matches!(through_a_link, Err(CleanerError::Changed(_))),
        "{through_a_link:?}"
    );
    assert!(real.join("target").exists());

    let other = area.dir("other");
    let elsewhere = area.dir("elsewhere");
    symlink(&elsewhere, other.join("target")).unwrap();
    let swapped = FsCleaner
        .remove(&area.key(), &at("other"), &dir("target"))
        .await;
    assert!(
        matches!(swapped, Err(CleanerError::Changed(_))),
        "{swapped:?}"
    );
    assert!(elsewhere.exists());
}
