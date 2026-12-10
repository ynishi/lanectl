//! The walk and the removal of the reclaim of space on a real directory tree:
//! a denied place is never entered, a link is never followed, build output is
//! known by the markers beside it, and a removal takes the whole occupant.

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

use lanectl_core::app::space::{Remove as _, Walker as _};
use lanectl_core::domain::protected::Protection;
use lanectl_core::domain::space::{
    Allowance, Classified, Kind, Location, Occupant, Pattern, Recoverable, RemovalOutcome, Rule,
    Scope,
};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::infra::space_fs::SpaceFs;

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![7_u8; bytes]).unwrap();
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
    let text = |path: PathBuf| path.to_str().unwrap().to_owned();
    Scope::new(
        Location::new(root).unwrap(),
        vec![
            Rule::allow(Pattern::parse(&text(root.to_path_buf())).unwrap()),
            Rule::deny(Pattern::parse(&text(root.join("keep_out"))).unwrap()),
        ],
        Protection::NoPlaces,
    )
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
    let places: Vec<&Path> = walked
        .found
        .iter()
        .map(|found| found.location.as_path())
        .collect();
    assert_eq!(places, [root.join("proj/target").as_path()]);
    let target = &walked.found[0];
    assert_eq!(target.kind, Kind::CargoTarget);
    assert_eq!(target.allowance, Allowance::Within);
    assert!(!target.holds_denied);
    assert!(target.size.get() >= 64 * 1024);
}

#[tokio::test]
async fn a_deletable_occupant_is_removed_whole() {
    let (_dir, root) = tree();
    let target = root.join("proj/target");
    let occupant = Occupant::new(
        Location::new(&target).unwrap(),
        Kind::CargoTarget,
        lanectl_core::domain::health::Bytes::new(0),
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
