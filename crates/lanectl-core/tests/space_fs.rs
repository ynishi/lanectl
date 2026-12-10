//! The walk and the removal of the reclaim of space on a real directory tree:
//! a denied place is never entered, a link is never followed, a resource is
//! known by the markers beside it, only resources are ever reported (never a
//! work tree, a clone, a source directory or a file, whatever the rules
//! allow), and a removal takes the whole resource.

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

use lanectl_core::app::space::{Found, Remove as _, Walker as _};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::protected::Protection;
use lanectl_core::domain::space::{
    Assessment, Classified, Kind, Location, Need, Occupant, Pattern, Pressure, Recoverable,
    RemovalOutcome, Rule, Scope, SelectionId, Staleness, Standing, select,
};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::worktree::Read;
use lanectl_core::infra::space_fs::SpaceFs;
use uuid::Uuid;

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![7_u8; bytes]).unwrap();
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// A tree under a canonical temporary root:
///
/// ```text
///   proj/Cargo.toml, proj/target/out.bin
///   keep_out/proj/Cargo.toml, keep_out/proj/target/out.bin   (closed: mode 000)
///   linked -> keep_out/proj
/// ```
fn tree() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    write(&root.join("proj/Cargo.toml"), 10);
    write(&root.join("proj/target/out.bin"), 64 * 1024);
    write(&root.join("keep_out/proj/Cargo.toml"), 10);
    write(&root.join("keep_out/proj/target/out.bin"), 64 * 1024);
    symlink(root.join("keep_out/proj"), root.join("linked")).unwrap();
    (dir, root)
}

fn scope(root: &Path) -> Scope {
    Scope::new(
        Location::new(root).unwrap(),
        vec![
            Rule::allow(Pattern::parse(&text(root)).unwrap()),
            Rule::deny(Pattern::parse(&text(&root.join("keep_out"))).unwrap()),
        ],
        Protection::NoPlaces,
    )
}

/// The places a walk found, sorted.
fn places(found: &[Found]) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = found
        .iter()
        .map(|found| found.location.as_path().to_path_buf())
        .collect();
    places.sort();
    places
}

/// What a reclaim at a critical pressure with a need larger than the disk
/// would pick of what the walk found, git tracking nothing in any of it.
fn picked_at_critical(found: Vec<Found>) -> Vec<PathBuf> {
    let occupants = found
        .into_iter()
        .map(|found| {
            let recoverable = Recoverable::of(
                found.kind,
                found.holds_denied,
                found.holds_work_tree,
                Read::Got(0),
            );
            Occupant::new(
                found.location,
                found.kind,
                found.size,
                found.touched,
                recoverable,
            )
        })
        .collect();
    let (candidates, _guarded) = Assessment::of(
        occupants,
        &Standing::default(),
        &[],
        &Staleness::default(),
        Timestamp::from_micros(0),
    )
    .into_parts();
    let need = Need::of(Bytes::new(u64::MAX), Bytes::new(0), Pressure::Critical);
    let selection = select(SelectionId::new(Uuid::from_u128(1)), need, candidates);
    let mut picked: Vec<PathBuf> = selection
        .picked()
        .iter()
        .map(|candidate| candidate.location().as_path().to_path_buf())
        .collect();
    picked.sort();
    picked
}

#[tokio::test]
async fn a_denied_place_is_never_entered_and_a_link_is_never_followed() {
    let (_dir, root) = tree();
    let closed = root.join("keep_out");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();

    let walked = SpaceFs.walk(&scope(&root)).await;

    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    // A closed directory that was entered would have been unreadable.
    assert!(walked.unreadable.is_empty(), "{:?}", walked.unreadable);
    assert_eq!(places(&walked.found), [root.join("proj/target")]);
    let target = &walked.found[0];
    assert_eq!(target.kind, Kind::CargoTarget);
    assert!(!target.holds_denied);
    assert!(!target.holds_work_tree);
    assert!(target.size.get() >= 64 * 1024);
}

#[tokio::test]
async fn an_allow_rule_on_an_arbitrary_directory_selects_nothing_in_it_but_resources() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    write(&root.join("scratch/notes.txt"), 4096);
    write(&root.join("scratch/data/big.bin"), 64 * 1024);
    write(&root.join("scratch/proj/Cargo.toml"), 10);
    write(&root.join("scratch/proj/src/main.rs"), 10);
    write(&root.join("scratch/proj/target/out.bin"), 64 * 1024);
    // `target` beside no Cargo.toml is no resource.
    write(&root.join("scratch/loose/target/out.bin"), 64 * 1024);
    let scope = Scope::new(
        Location::new(&root).unwrap(),
        vec![
            Rule::allow(Pattern::parse(&format!("glob:{}", text(&root.join("scratch")))).unwrap()),
            Rule::allow(Pattern::parse("name:data").unwrap()),
            Rule::allow(Pattern::parse(&text(&root.join("scratch/notes.txt"))).unwrap()),
        ],
        Protection::NoPlaces,
    );

    let walked = SpaceFs.walk(&scope).await;

    assert!(walked.unreadable.is_empty(), "{:?}", walked.unreadable);
    assert_eq!(places(&walked.found), [root.join("scratch/proj/target")]);
    assert_eq!(
        picked_at_critical(walked.found),
        [root.join("scratch/proj/target")]
    );
}

#[tokio::test]
async fn a_worktree_or_a_clone_is_never_selected_even_at_critical() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    // A clone: `.git` is a directory.
    write(&root.join("repo/.git/HEAD"), 10);
    write(&root.join("repo/Cargo.toml"), 10);
    write(&root.join("repo/src/main.rs"), 4096);
    write(&root.join("repo/target/out.bin"), 64 * 1024);
    // A linked worktree: `.git` is a file.
    write(&root.join("repo/.worktrees/wt/.git"), 10);
    write(&root.join("repo/.worktrees/wt/Cargo.toml"), 10);
    write(&root.join("repo/.worktrees/wt/target/out.bin"), 64 * 1024);
    // Build output that holds a clone of its own is kept whole.
    write(&root.join("other/Cargo.toml"), 10);
    write(&root.join("other/target/dep/.git/HEAD"), 10);
    let scope = Scope::new(
        Location::new(&root).unwrap(),
        vec![
            Rule::allow(Pattern::parse(&text(&root)).unwrap()),
            Rule::allow(Pattern::parse(&format!("glob:{}", text(&root.join("repo")))).unwrap()),
            Rule::allow(Pattern::parse("name:wt").unwrap()),
        ],
        Protection::NoPlaces,
    );

    let walked = SpaceFs.walk(&scope).await;

    assert_eq!(
        places(&walked.found),
        [
            root.join("other/target"),
            root.join("repo/.worktrees/wt/target"),
            root.join("repo/target"),
        ]
    );
    let other = walked
        .found
        .iter()
        .find(|found| found.location.as_path() == root.join("other/target"))
        .unwrap();
    assert!(other.holds_work_tree);
    let picked = picked_at_critical(walked.found);
    assert_eq!(
        picked,
        [
            root.join("repo/.worktrees/wt/target"),
            root.join("repo/target")
        ]
    );

    for place in &picked {
        let occupant = Occupant::new(
            Location::new(place).unwrap(),
            Kind::CargoTarget,
            Bytes::new(0),
            Timestamp::from_micros(0),
            Recoverable::Regenerable,
        );
        let Classified::Deletable(deletable) = occupant.classify() else {
            panic!("build output is deletable");
        };
        assert_eq!(SpaceFs.remove(&deletable).await, RemovalOutcome::Removed);
    }
    for kept in [
        "repo/.git/HEAD",
        "repo/src/main.rs",
        "repo/.worktrees/wt/.git",
        "repo/.worktrees/wt/Cargo.toml",
        "other/target/dep/.git/HEAD",
    ] {
        assert!(root.join(kept).exists(), "{kept} was removed");
    }
    assert!(!root.join("repo/target").exists());
    assert!(!root.join("repo/.worktrees/wt/target").exists());
}

#[tokio::test]
async fn each_kind_is_known_by_its_markers() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    write(&root.join("g/build.gradle.kts"), 10);
    write(&root.join("g/build/out.bin"), 10);
    write(&root.join("g/.gradle/x.bin"), 10);
    write(&root.join("n/package.json"), 10);
    write(&root.join("n/node_modules/m/index.js"), 10);
    write(&root.join("p/pyproject.toml"), 10);
    write(&root.join("p/.venv/bin/python"), 10);
    write(&root.join("q/.venv/bin/python"), 10);
    write(&root.join(".cargo/registry/cache/x.crate"), 10);
    write(&root.join(".cache/tool/blob"), 10);
    let scope = Scope::new(
        Location::new(&root).unwrap(),
        vec![Rule::allow(Pattern::parse(&text(&root)).unwrap())],
        Protection::NoPlaces,
    );

    let walked = SpaceFs.walk(&scope).await;

    let mut kinds: Vec<(PathBuf, Kind)> = walked
        .found
        .iter()
        .map(|found| (found.location.as_path().to_path_buf(), found.kind))
        .collect();
    kinds.sort();
    assert_eq!(
        kinds,
        [
            (root.join(".cache/tool"), Kind::Cache),
            (root.join(".cargo/registry"), Kind::Cache),
            (root.join("g/.gradle"), Kind::GradleProject),
            (root.join("g/build"), Kind::GradleBuild),
            (root.join("n/node_modules"), Kind::NodeModules),
            (root.join("p/.venv"), Kind::PythonVenv),
        ]
    );
}

#[tokio::test]
async fn a_deletable_occupant_is_removed_whole() {
    let (_dir, root) = tree();
    let target = root.join("proj/target");
    let occupant = Occupant::new(
        Location::new(&target).unwrap(),
        Kind::CargoTarget,
        Bytes::new(0),
        Timestamp::from_micros(0),
        Recoverable::Regenerable,
    );
    let Classified::Deletable(deletable) = occupant.classify() else {
        panic!("build output is deletable");
    };

    let outcome = SpaceFs.remove(&deletable).await;

    assert_eq!(outcome, RemovalOutcome::Removed);
    assert!(!target.exists());
    assert!(root.join("proj/Cargo.toml").exists());
}
