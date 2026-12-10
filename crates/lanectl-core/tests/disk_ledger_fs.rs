//! The census walk of the file system, only inside directories these tests
//! make themselves.
//!
//! Every test makes its own temporary directory and keeps its files to a few
//! hundred kibibytes at most. Nothing here names a path outside a temporary
//! directory. A directory that cannot be read is made with the mode 0, which
//! root can read anyway, so those tests return when run as root.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use core::num::NonZeroU16;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use lanectl_core::app::ports::DiskLedgerProbe;
use lanectl_core::domain::census::{
    CensusRoot, DirPath, DirState, HomeDir, Protection, Snapshot, TopDir, Withheld, WithheldWhy,
};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::infra::disk_ledger_fs::DiskLedgerFs;
use tempfile::TempDir;

/// A temporary directory, canonical.
struct Area {
    _root: TempDir,
    base: PathBuf,
}

impl Area {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        Self { _root: root, base }
    }

    fn at(&self, relative: &str) -> PathBuf {
        self.base.join(relative)
    }

    /// A directory, and the ones above it.
    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.at(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// A file of `kib` kibibytes that are not zero, so that blocks are
    /// allocated for all of it.
    fn file(&self, relative: &str, kib: usize) -> PathBuf {
        let path = self.at(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![b'x'; kib * 1024]).unwrap();
        path
    }
}

/// Gives a directory its permissions back, so that the temporary directory can
/// be removed.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

fn locked(path: &Path) -> Restore {
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    Restore(path.to_path_buf())
}

fn as_root() -> bool {
    nix::unistd::geteuid().is_root()
}

fn dir_at(path: &Path) -> DirPath {
    DirPath::new(path.to_str().unwrap()).unwrap()
}

fn top_n(count: u16) -> NonZeroU16 {
    NonZeroU16::new(count).unwrap()
}

fn scan_of(path: &Path) -> Vec<CensusRoot> {
    vec![CensusRoot::new(path.to_str().unwrap()).unwrap()]
}

async fn survey(scan: &Path, top: u16, reported: &[&Path]) -> Snapshot {
    let reported: Vec<DirPath> = reported.iter().map(|path| dir_at(path)).collect();
    DiskLedgerFs
        .survey(
            &scan_of(scan),
            &Protection::NoPlaces,
            top_n(top),
            &reported,
            Timestamp::from_micros(7),
        )
        .await
}

fn listed<'a>(snapshot: &'a Snapshot, path: &Path) -> &'a TopDir {
    snapshot
        .top
        .iter()
        .find(|top| top.dir == dir_at(path))
        .unwrap_or_else(|| panic!("{} is not listed: {:?}", path.display(), snapshot.top))
}

/// `scan` with a big directory (and a bigger one inside it), a small one, and
/// one more.
fn tree(area: &Area) -> PathBuf {
    let scan = area.dir("scan");
    area.file("scan/big/a.bin", 400);
    area.file("scan/big/inner/b.bin", 200);
    area.file("scan/small/c.bin", 4);
    area.file("scan/docs/d.bin", 100);
    scan
}

// ---- the walk ----

#[tokio::test]
async fn the_snapshot_says_when_it_was_made_and_lists_the_largest_directories_first() {
    let area = Area::new();
    let scan = tree(&area);

    let snapshot = survey(&scan, 2, &[]).await;

    assert_eq!(snapshot.at, Timestamp::from_micros(7));
    let dirs: Vec<&DirPath> = snapshot.top.iter().map(|top| &top.dir).collect();
    assert_eq!(dirs, [&dir_at(&scan), &dir_at(&area.at("scan/big"))]);
    assert!(snapshot.top[0].size >= snapshot.top[1].size);
    assert!(snapshot.top[1].size.get() >= 600 * 1024);
}

#[tokio::test]
async fn a_listed_directory_says_the_nearest_listed_directory_it_lies_in() {
    let area = Area::new();
    let scan = tree(&area);

    let snapshot = survey(&scan, 100, &[]).await;

    assert_eq!(listed(&snapshot, &scan).parent, None);
    assert_eq!(
        listed(&snapshot, &area.at("scan/big")).parent,
        Some(dir_at(&scan))
    );
    assert_eq!(
        listed(&snapshot, &area.at("scan/big/inner")).parent,
        Some(dir_at(&area.at("scan/big")))
    );
}

#[tokio::test]
async fn a_scan_root_inside_another_gives_each_listed_directory_its_nearest_listed_parent() {
    let area = Area::new();
    let scan = area.dir("scan");
    // `deep` is four levels below `scan` and so is listed only by the walk of
    // the inner scan root, while `scan/big/x/y` is listed by both.
    area.file("scan/big/x/y/deep/a.bin", 400);
    let inner = area.at("scan/big");
    let scans = vec![
        CensusRoot::new(scan.to_str().unwrap()).unwrap(),
        CensusRoot::new(inner.to_str().unwrap()).unwrap(),
    ];

    let snapshot = DiskLedgerFs
        .survey(
            &scans,
            &Protection::NoPlaces,
            top_n(100),
            &[],
            Timestamp::from_micros(7),
        )
        .await;

    assert_eq!(
        listed(&snapshot, &area.at("scan/big/x/y/deep")).parent,
        Some(dir_at(&area.at("scan/big/x/y")))
    );
    assert_eq!(listed(&snapshot, &inner).parent, Some(dir_at(&scan)));
    let paths: Vec<&DirPath> = snapshot.top.iter().map(|top| &top.dir).collect();
    let mut unique = paths.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), paths.len(), "{paths:?}");
}

#[tokio::test]
async fn a_file_with_two_links_is_counted_once_in_the_walk() {
    let area = Area::new();
    let scan = area.dir("scan");
    let first = area.file("scan/held/first.bin", 100);
    fs::hard_link(&first, area.at("scan/held/second.bin")).unwrap();
    let held = area.at("scan/held");

    let snapshot = survey(&scan, 100, &[]).await;

    let walked = listed(&snapshot, &held).size.get();
    assert!((100 * 1024..190 * 1024).contains(&walked), "{walked}");
}

#[tokio::test]
async fn a_sparse_file_counts_what_it_takes_and_not_its_length() {
    let area = Area::new();
    let scan = area.dir("scan");
    let path = area.at("scan/image.raw");
    let image = fs::File::create(&path).unwrap();
    image.set_len(64 * 1024 * 1024).unwrap();
    drop(image);

    let snapshot = survey(&scan, 10, &[]).await;

    let size = listed(&snapshot, &scan).size.get();
    assert!(size < 1024 * 1024, "{size}");
}

#[tokio::test]
async fn a_directory_that_is_not_among_the_largest_is_not_a_parent() {
    let area = Area::new();
    let scan = tree(&area);

    // The scan root and `big` are the largest two; `inner` is the third.
    let snapshot = survey(&scan, 2, &[]).await;

    assert!(
        snapshot
            .top
            .iter()
            .all(|top| top.dir != dir_at(&area.at("scan/big/inner")))
    );
}

#[tokio::test]
async fn what_lies_deeper_than_the_listed_levels_is_counted_in_the_listed_directory_it_lies_in() {
    let area = Area::new();
    let scan = tree(&area);
    area.file("scan/x/y/z/w/f.bin", 100);
    let deep = area.at("scan/x/y/z/w");

    let snapshot = survey(&scan, 100, &[]).await;

    assert!(
        snapshot.top.iter().all(|top| top.dir != dir_at(&deep)),
        "too deep to be listed"
    );
    let size = listed(&snapshot, &area.at("scan/x/y/z")).size.get();
    assert!(size >= 100 * 1024, "{size}");
}

#[tokio::test]
async fn a_directory_that_cannot_be_read_is_collected_with_the_ones_above_it_and_the_walk_goes_on()
{
    if as_root() {
        return;
    }
    let area = Area::new();
    let scan = tree(&area);
    let closed = area.dir("scan/closed");
    area.file("scan/closed/hidden.bin", 4);
    let _restore = locked(&closed);

    let snapshot = survey(&scan, 100, &[]).await;

    assert!(snapshot.unreadable.contains(&dir_at(&closed)));
    assert!(snapshot.unreadable.contains(&dir_at(&scan)));
    assert!(
        !snapshot.unreadable.contains(&dir_at(&area.at("scan/big"))),
        "what could be read is not unreadable"
    );
    assert!(
        listed(&snapshot, &area.at("scan/big")).size.get() >= 600 * 1024,
        "the walk went on"
    );
}

#[tokio::test]
async fn a_scan_root_that_cannot_be_looked_at_is_unreadable() {
    let area = Area::new();
    let missing = area.at("never-made");

    let snapshot = survey(&missing, 10, &[]).await;

    assert!(snapshot.top.is_empty());
    assert_eq!(snapshot.unreadable, [dir_at(&missing)]);
}

#[tokio::test]
async fn a_reported_directory_is_present_gone_or_unreadable() {
    let area = Area::new();
    let scan = tree(&area);
    let present = area.at("scan/small");
    let gone = area.at("scan/was-removed");
    let mut reported = vec![present.clone(), gone.clone()];
    let _restore;
    let closed = area.dir("scan/closed");
    let behind = closed.join("inside");
    if !as_root() {
        fs::create_dir(&behind).unwrap();
        _restore = locked(&closed);
        reported.push(behind.clone());
    }
    let paths: Vec<&Path> = reported.iter().map(PathBuf::as_path).collect();

    let snapshot = survey(&scan, 10, &paths).await;

    let state = |path: &Path| {
        snapshot
            .reported
            .iter()
            .find(|(dir, _)| *dir == dir_at(path))
            .map(|(_, state)| *state)
    };
    assert_eq!(state(&present), Some(DirState::Present));
    assert_eq!(state(&gone), Some(DirState::Gone));
    if !as_root() {
        assert_eq!(state(&behind), Some(DirState::Unreadable));
    }
}

#[tokio::test]
async fn a_link_in_the_tree_is_counted_as_a_link_and_not_entered() {
    let area = Area::new();
    let scan = area.dir("scan");
    area.file("elsewhere/big.bin", 400);
    symlink(area.at("elsewhere"), area.at("scan/link")).unwrap();

    let snapshot = survey(&scan, 10, &[]).await;

    assert!(listed(&snapshot, &scan).size.get() < 100 * 1024);
    assert_eq!(snapshot.top.len(), 1, "the link is not a directory");
}

#[tokio::test]
async fn a_scan_root_written_as_a_link_is_walked_where_the_link_leads() {
    let area = Area::new();
    area.file("elsewhere/big.bin", 400);
    let alias = area.at("alias");
    symlink(area.at("elsewhere"), &alias).unwrap();

    let snapshot = survey(&alias, 10, &[]).await;

    let size = listed(&snapshot, &area.at("elsewhere")).size.get();
    assert!(size >= 400 * 1024, "{size}");
}

// ---- the places the census keeps out of ----

/// What the census is told to keep out of when `home` is the home directory.
fn home_of(home: &Path) -> Protection {
    Protection::InHome(HomeDir::new(home.to_str().unwrap()).unwrap())
}

async fn survey_keeping_out(scan: &Path, protection: &Protection) -> Snapshot {
    DiskLedgerFs
        .survey(
            &scan_of(scan),
            protection,
            top_n(100),
            &[],
            Timestamp::from_micros(7),
        )
        .await
}

fn withheld_of(path: &Path, why: WithheldWhy) -> Withheld {
    Withheld {
        dir: dir_at(path),
        why,
    }
}

#[tokio::test]
async fn the_places_the_system_protects_are_not_entered_and_what_is_in_them_is_not_counted() {
    let area = Area::new();
    let home = area.dir("home");
    area.file("home/work/a.bin", 100);
    area.file("home/Documents/secret.bin", 400);
    area.file("home/Downloads/big.bin", 400);
    area.file("home/Library/Mail/mbox.bin", 400);
    area.file("home/Library/Application Support/AddressBook/a.bin", 400);
    area.file("home/Library/Caches/cache.bin", 100);

    let snapshot = survey_keeping_out(&home, &home_of(&home)).await;

    let dirs: Vec<&DirPath> = snapshot.top.iter().map(|top| &top.dir).collect();
    for place in [
        "home/Documents",
        "home/Downloads",
        "home/Library/Mail",
        "home/Library/Application Support/AddressBook",
    ] {
        let protected = withheld_of(&area.at(place), WithheldWhy::Protected);
        assert!(snapshot.withheld.contains(&protected), "{place}");
        let place_dir = dir_at(&area.at(place));
        assert!(!dirs.contains(&&place_dir), "{place} is listed");
    }
    let walked = listed(&snapshot, &home).size.get();
    assert!(walked < 400 * 1024, "{walked} counts a place");
    assert!(snapshot.unreadable.is_empty(), "{:?}", snapshot.unreadable);
}

#[tokio::test]
async fn a_directory_with_a_protected_place_in_it_is_told_it_is_short_and_one_without_is_not() {
    let area = Area::new();
    let home = area.dir("home");
    area.file("home/Library/Mail/mbox.bin", 400);
    area.file("home/Library/Caches/cache.bin", 100);
    let caches = area.at("home/Library/Caches");
    let library = area.at("home/Library");

    let snapshot = survey_keeping_out(&home, &home_of(&home)).await;

    for short in [&home, &library] {
        let told = withheld_of(short, WithheldWhy::ShortOfProtected);
        assert!(snapshot.withheld.contains(&told), "{}", short.display());
    }
    let open = withheld_of(&caches, WithheldWhy::ShortOfProtected);
    assert!(!snapshot.withheld.contains(&open));
    assert!(snapshot.unreadable.is_empty());
}

#[tokio::test]
async fn a_protected_place_is_not_opened_at_all() {
    if as_root() {
        return;
    }
    let area = Area::new();
    let home = area.dir("home");
    area.file("home/work/a.bin", 100);
    let documents = area.dir("home/Documents");
    area.file("home/Documents/secret.bin", 4);
    let _restore = locked(&documents);

    let kept_out = survey_keeping_out(&home, &home_of(&home)).await;
    let entered = survey_keeping_out(&home, &Protection::NoPlaces).await;

    assert!(kept_out.unreadable.is_empty(), "{:?}", kept_out.unreadable);
    let protected = withheld_of(&documents, WithheldWhy::Protected);
    assert!(kept_out.withheld.contains(&protected));
    assert!(
        entered.unreadable.contains(&dir_at(&documents)),
        "with no place to keep out of, the same directory is opened"
    );
    assert!(entered.withheld.is_empty());
}

#[tokio::test]
async fn a_scan_root_that_is_or_lies_in_a_protected_place_is_not_walked_and_says_so() {
    let area = Area::new();
    let home = area.dir("home");
    area.file("home/Documents/project/a.bin", 100);
    let documents = area.at("home/Documents");
    let inside = area.at("home/Documents/project");

    for root in [&documents, &inside] {
        let snapshot = survey_keeping_out(root, &home_of(&home)).await;

        assert!(snapshot.top.is_empty(), "{}", root.display());
        let expected = vec![withheld_of(root, WithheldWhy::Protected)];
        assert_eq!(snapshot.withheld, expected);
        assert!(snapshot.unreadable.is_empty());
    }
}

#[tokio::test]
async fn a_scan_root_that_is_a_link_into_a_protected_place_is_not_followed() {
    let area = Area::new();
    let home = area.dir("home");
    area.file("home/Documents/a.bin", 100);
    area.dir("home/work");
    let link = area.at("home/work/docs");
    symlink(area.at("home/Documents"), &link).unwrap();

    let snapshot = survey_keeping_out(&link, &home_of(&home)).await;

    assert!(snapshot.top.is_empty());
    let expected = vec![withheld_of(&link, WithheldWhy::Protected)];
    assert_eq!(snapshot.withheld, expected);
}

#[tokio::test]
async fn a_place_with_a_protected_name_outside_the_home_is_walked_as_any_directory() {
    let area = Area::new();
    let home = area.dir("home");
    let scan = area.dir("elsewhere");
    area.file("elsewhere/Documents/a.bin", 100);
    let documents = area.at("elsewhere/Documents");

    let snapshot = survey_keeping_out(&scan, &home_of(&home)).await;

    let size = listed(&snapshot, &documents).size.get();
    assert!(size >= 100 * 1024, "{size}");
    assert!(snapshot.withheld.is_empty(), "{:?}", snapshot.withheld);
}

#[tokio::test]
async fn a_scan_root_is_not_walked_when_the_home_is_not_known_and_the_snapshot_says_why() {
    let area = Area::new();
    let scan = tree(&area);

    let snapshot = survey_keeping_out(&scan, &Protection::HomeUnknown).await;

    assert!(snapshot.top.is_empty());
    let expected = vec![withheld_of(&scan, WithheldWhy::HomeUnknown)];
    assert_eq!(snapshot.withheld, expected);
    assert!(snapshot.unreadable.is_empty());
}

#[tokio::test]
async fn a_platform_with_no_protected_place_walks_every_directory() {
    let area = Area::new();
    let home = area.dir("home");
    area.file("home/Documents/a.bin", 100);
    let documents = area.at("home/Documents");

    let snapshot = survey_keeping_out(&home, &Protection::NoPlaces).await;

    let size = listed(&snapshot, &documents).size.get();
    assert!(size >= 100 * 1024, "{size}");
    assert!(snapshot.withheld.is_empty());
}
