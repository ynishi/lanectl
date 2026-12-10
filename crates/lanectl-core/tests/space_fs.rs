//! The walk, the looks and the removal of the reclaim of space on a real
//! directory tree: a denied place is never entered, a link is never followed,
//! a resource is known by its name and the marker beside it and is never
//! entered, only resources are ever reported (never a work tree, a clone, a
//! source directory or a file, whatever the rules allow), the walk starts at
//! the fixed places of the allow rules, the age is read from markers, and a
//! removal takes the whole resource.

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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn at(path: &Path) -> Location {
    Location::new(path).unwrap()
}

/// A canonical temporary root.
fn root_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    (dir, root)
}

/// A tree under a canonical temporary root:
///
/// ```text
///   proj/Cargo.toml, proj/target/out.bin
///   keep_out/proj/Cargo.toml, keep_out/proj/target/out.bin   (closed: mode 000)
///   linked -> keep_out/proj
/// ```
fn tree() -> (tempfile::TempDir, PathBuf) {
    let (dir, root) = root_dir();
    write(&root.join("proj/Cargo.toml"), 10);
    write(&root.join("proj/target/out.bin"), 64 * 1024);
    write(&root.join("keep_out/proj/Cargo.toml"), 10);
    write(&root.join("keep_out/proj/target/out.bin"), 64 * 1024);
    symlink(root.join("keep_out/proj"), root.join("linked")).unwrap();
    (dir, root)
}

fn scope(root: &Path) -> Scope {
    Scope::new(
        at(root),
        vec![
            Rule::allow(Pattern::parse(&text(root)).unwrap()),
            Rule::deny(Pattern::parse(&text(&root.join("keep_out"))).unwrap()),
        ],
        Protection::NoPlaces,
    )
}

/// A scope of `root` that allows all of it.
fn everything(root: &Path) -> Scope {
    Scope::new(
        at(root),
        vec![Rule::allow(Pattern::parse(&text(root)).unwrap())],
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

/// The order in which a reclaim at a critical pressure would take what the
/// walk found, sorted by place.
fn order_at_critical(found: Vec<Found>) -> Vec<PathBuf> {
    let occupants = found
        .into_iter()
        .map(|found| {
            let recoverable =
                Recoverable::as_found(found.kind, found.holds_denied, found.holds_work_tree);
            Occupant::new(found.location, found.kind, found.touched, recoverable)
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
    let mut order: Vec<PathBuf> = selection
        .order()
        .iter()
        .map(|candidate| candidate.location().as_path().to_path_buf())
        .collect();
    order.sort();
    order
}

/// Removes the build output at `place` as a reclaim would.
async fn remove_target(place: &Path) -> RemovalOutcome {
    let occupant = Occupant::new(
        at(place),
        Kind::CargoTarget,
        Timestamp::from_micros(0),
        Recoverable::Regenerable,
    );
    let Classified::Deletable(deletable) = occupant.classify() else {
        panic!("build output is deletable");
    };
    SpaceFs.remove(&deletable).await
}

/// Sets the modification time of the directory or file at `path`.
fn set_modified(path: &Path, time: SystemTime) {
    fs::File::open(path).unwrap().set_modified(time).unwrap();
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
}

#[tokio::test]
async fn an_allow_rule_on_an_arbitrary_directory_selects_nothing_in_it_but_resources() {
    let (_dir, root) = root_dir();
    write(&root.join("scratch/notes.txt"), 4096);
    write(&root.join("scratch/data/big.bin"), 64 * 1024);
    write(&root.join("scratch/proj/Cargo.toml"), 10);
    write(&root.join("scratch/proj/src/main.rs"), 10);
    write(&root.join("scratch/proj/target/out.bin"), 64 * 1024);
    // `target` beside no Cargo.toml is no resource.
    write(&root.join("scratch/loose/target/out.bin"), 64 * 1024);
    let scope = Scope::new(
        at(&root),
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
        order_at_critical(walked.found),
        [root.join("scratch/proj/target")]
    );
}

#[tokio::test]
async fn a_worktree_or_a_clone_is_never_selected_even_at_critical() {
    let (_dir, root) = root_dir();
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
        at(&root),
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
    // The clone in `other/target` lies deeper than the walk looks: it is seen
    // by the look made right before a removal.
    let order = order_at_critical(walked.found);
    let mut removed = Vec::new();
    for place in &order {
        match SpaceFs.work_tree_below(&at(place)).await {
            Read::Got(false) => {}
            Read::Got(true) => continue,
            Read::Failed => panic!("{} could not be listed", place.display()),
        }
        assert_eq!(remove_target(place).await, RemovalOutcome::Removed);
        removed.push(place.clone());
    }
    assert_eq!(
        removed,
        [
            root.join("repo/.worktrees/wt/target"),
            root.join("repo/target")
        ]
    );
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
async fn a_git_entry_directly_in_a_resource_is_seen_by_the_walk() {
    let (_dir, root) = root_dir();
    write(&root.join("p/pyproject.toml"), 10);
    write(&root.join("p/.venv/.git/HEAD"), 10);

    let walked = SpaceFs.walk(&everything(&root)).await;

    assert_eq!(places(&walked.found), [root.join("p/.venv")]);
    assert!(walked.found[0].holds_work_tree);
}

#[tokio::test]
async fn each_kind_is_known_by_its_markers() {
    let (_dir, root) = root_dir();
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

    let walked = SpaceFs.walk(&everything(&root)).await;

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
async fn node_modules_without_a_package_json_beside_it_is_not_found() {
    let (_dir, root) = root_dir();
    write(&root.join("lone/node_modules/m/index.js"), 10);
    write(&root.join("lone/index.js"), 10);

    let walked = SpaceFs.walk(&everything(&root)).await;

    assert!(walked.found.is_empty(), "{:?}", walked.found);
}

#[tokio::test]
async fn a_resource_found_is_not_entered() {
    let (_dir, root) = root_dir();
    write(&root.join("n/package.json"), 10);
    write(&root.join("n/node_modules/m/package.json"), 10);
    write(&root.join("n/node_modules/m/node_modules/x/index.js"), 10);
    write(&root.join("c/Cargo.toml"), 10);
    write(&root.join("c/target/package/x/Cargo.toml"), 10);
    write(&root.join("c/target/package/x/target/out.bin"), 10);

    let walked = SpaceFs.walk(&everything(&root)).await;

    assert_eq!(
        places(&walked.found),
        [root.join("c/target"), root.join("n/node_modules")],
        "what lies in a resource goes with it"
    );
}

#[tokio::test]
async fn a_cache_at_the_fixed_place_of_an_allow_rule_is_found_without_a_walk_below_it_or_beside_it()
{
    let (_dir, root) = root_dir();
    write(&root.join(".cargo/registry/cache/x.crate"), 10);
    // A closed directory in the cache: a walk into the cache would list it
    // and find it unreadable.
    write(&root.join(".cargo/registry/closed/x"), 10);
    // A resource beside the start, which only a walk from the root finds.
    write(&root.join("proj/Cargo.toml"), 10);
    write(&root.join("proj/target/out.bin"), 10);
    let closed = root.join(".cargo/registry/closed");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let scope = Scope::new(
        at(&root),
        vec![Rule::allow(
            Pattern::parse(&text(&root.join(".cargo/registry"))).unwrap(),
        )],
        Protection::NoPlaces,
    );

    let walked = SpaceFs.walk(&scope).await;

    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(walked.unreadable.is_empty(), "{:?}", walked.unreadable);
    assert_eq!(places(&walked.found), [root.join(".cargo/registry")]);
    assert_eq!(walked.found[0].kind, Kind::Cache);
}

#[tokio::test]
async fn the_age_of_a_target_is_read_from_its_markers_not_from_every_file() {
    let (_dir, root) = root_dir();
    write(&root.join("proj/Cargo.toml"), 10);
    write(&root.join("proj/target/debug/deps/deep.rlib"), 10);
    let target = root.join("proj/target");
    let older = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let marker = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    set_modified(&target.join("debug"), marker);
    set_modified(&target, older);

    let walked = SpaceFs.walk(&everything(&root)).await;

    assert_eq!(places(&walked.found), [target]);
    assert_eq!(
        walked.found[0].touched,
        Timestamp::from_micros(1_500_000_000 * 1_000_000),
        "the newest of the target and its markers; `deps` was written now and is not looked at"
    );
}

#[tokio::test]
async fn present_says_which_places_are_still_directories() {
    let (_dir, root) = tree();
    write(&root.join("a_file"), 10);

    let there = SpaceFs
        .present(vec![
            at(&root.join("proj/target")),
            at(&root.join("gone/target")),
            at(&root.join("a_file")),
            at(&root.join("linked")),
        ])
        .await;

    assert_eq!(there, [true, false, false, false]);
}

#[tokio::test]
async fn a_measure_reads_every_file_and_a_place_gone_is_unread() {
    let (_dir, root) = tree();

    let sizes = SpaceFs
        .measure(
            &scope(&root),
            vec![at(&root.join("proj/target")), at(&root.join("gone"))],
        )
        .await;

    let Read::Got(size) = sizes[0] else {
        panic!("the target was not measured: {sizes:?}");
    };
    assert!(size.get() >= 64 * 1024, "{size:?}");
    assert_eq!(sizes[1], Read::Failed);
}

#[tokio::test]
async fn a_deletable_occupant_is_removed_whole() {
    let (_dir, root) = tree();
    let target = root.join("proj/target");

    let outcome = remove_target(&target).await;

    assert_eq!(outcome, RemovalOutcome::Removed);
    assert!(!target.exists());
    assert!(root.join("proj/Cargo.toml").exists());
}
