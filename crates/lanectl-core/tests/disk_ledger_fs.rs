//! The adapter that reads the file system for the ledger, only inside
//! directories these tests make themselves.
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
use std::time::{Duration, UNIX_EPOCH};

use lanectl_core::app::ports::DiskLedgerProbe;
use lanectl_core::domain::census::{
    CensusRoot, DirPath, DirState, HomeDir, Placement, Protection, Snapshot, TopDir, Withheld,
    WithheldWhy,
};
use lanectl_core::domain::cleanup::{Keep, KeepPath, KeepRelation};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::holding::{GuardedDir, HoldingRoot, LastWritten, OverlapWith, RootPlace};
use lanectl_core::domain::ids::{HoldingName, WorkspaceKey};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::worktree::Read;
use lanectl_core::infra::disk_ledger_fs::{DiskLedgerFs, GuardedDirs};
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

fn root_at(path: &Path) -> HoldingRoot {
    HoldingRoot::new(path.to_str().unwrap()).unwrap()
}

fn dir_at(path: &Path) -> DirPath {
    DirPath::new(path.to_str().unwrap()).unwrap()
}

fn got_bytes(read: Read<Bytes>) -> u64 {
    match read {
        Read::Got(bytes) => bytes.get(),
        Read::Failed => panic!("the size could not be read"),
    }
}

// ---- measure ----

#[tokio::test]
async fn a_root_is_measured_by_the_blocks_it_takes() {
    let area = Area::new();
    area.file("held/a.bin", 100);
    area.file("held/sub/b.bin", 100);

    let size = got_bytes(DiskLedgerFs.measure(&root_at(&area.at("held"))).await);

    assert!(size >= 200 * 1024, "{size}");
    assert!(size < 400 * 1024, "{size}");
}

#[tokio::test]
async fn a_sparse_file_counts_what_it_takes_and_not_its_length() {
    let area = Area::new();
    let path = area.at("held/image.raw");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let image = fs::File::create(&path).unwrap();
    image.set_len(64 * 1024 * 1024).unwrap();
    drop(image);

    let size = got_bytes(DiskLedgerFs.measure(&root_at(&area.at("held"))).await);

    assert!(size < 1024 * 1024, "{size}");
}

#[tokio::test]
async fn a_link_is_not_followed() {
    let area = Area::new();
    area.file("elsewhere/big.bin", 400);
    area.dir("held");
    symlink(area.at("elsewhere"), area.at("held/link")).unwrap();

    let size = got_bytes(DiskLedgerFs.measure(&root_at(&area.at("held"))).await);

    assert!(size < 100 * 1024, "{size}");
}

#[tokio::test]
async fn a_file_with_two_links_is_counted_once() {
    let area = Area::new();
    let first = area.file("held/first.bin", 100);
    fs::hard_link(&first, area.at("held/second.bin")).unwrap();

    let size = got_bytes(DiskLedgerFs.measure(&root_at(&area.at("held"))).await);

    assert!((100 * 1024..190 * 1024).contains(&size), "{size}");
}

#[tokio::test]
async fn a_root_written_as_a_link_is_measured_where_the_link_leads() {
    let area = Area::new();
    area.file("elsewhere/big.bin", 400);
    symlink(area.at("elsewhere"), area.at("alias")).unwrap();

    let size = got_bytes(DiskLedgerFs.measure(&root_at(&area.at("alias"))).await);

    assert!(size >= 400 * 1024, "{size}");
}

#[tokio::test]
async fn a_root_that_is_not_there_takes_nothing() {
    let area = Area::new();
    assert_eq!(
        DiskLedgerFs.measure(&root_at(&area.at("never-made"))).await,
        Read::Got(Bytes::new(0))
    );
}

#[tokio::test]
async fn a_directory_that_cannot_be_read_makes_the_size_unknown_and_not_smaller() {
    if as_root() {
        return;
    }
    let area = Area::new();
    area.file("held/a.bin", 100);
    let inner = area.dir("held/locked");
    let _restore = locked(&inner);

    let size = DiskLedgerFs.measure(&root_at(&area.at("held"))).await;

    assert_eq!(size, Read::Failed);
}

// ---- last_written ----

fn set_time(path: &Path, seconds: u64) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
        .unwrap();
}

#[tokio::test]
async fn the_newest_time_below_a_root_is_the_time_of_the_last_write() {
    let area = Area::new();
    let old = area.file("held/old.bin", 1);
    let new = area.file("held/new.bin", 1);
    set_time(&old, 1_000);
    set_time(&new, 2_000);

    let seen = DiskLedgerFs.last_written(&root_at(&area.at("held"))).await;

    assert_eq!(
        seen,
        Read::Got(LastWritten::At(Timestamp::from_micros(2_000_000_000)))
    );
}

#[tokio::test]
async fn a_root_that_is_a_file_has_its_own_time() {
    let area = Area::new();
    let image = area.file("vm/disk.raw", 1);
    set_time(&image, 3_000);

    assert_eq!(
        DiskLedgerFs.last_written(&root_at(&image)).await,
        Read::Got(LastWritten::At(Timestamp::from_micros(3_000_000_000)))
    );
}

#[tokio::test]
async fn a_directory_with_nothing_in_it_has_no_time() {
    let area = Area::new();
    area.dir("held");
    assert_eq!(
        DiskLedgerFs.last_written(&root_at(&area.at("held"))).await,
        Read::Got(LastWritten::Empty)
    );
}

#[tokio::test]
async fn a_root_that_is_not_there_has_no_time() {
    let area = Area::new();
    assert_eq!(
        DiskLedgerFs
            .last_written(&root_at(&area.at("never-made")))
            .await,
        Read::Got(LastWritten::Empty)
    );
}

#[tokio::test]
async fn a_root_that_cannot_be_listed_has_a_time_that_is_not_known() {
    if as_root() {
        return;
    }
    let area = Area::new();
    let held = area.dir("held");
    area.file("held/a.bin", 1);
    let _restore = locked(&held);

    assert_eq!(
        DiskLedgerFs.last_written(&root_at(&held)).await,
        Read::Failed
    );
}

// ---- keep_relation ----

fn keep_at(path: &Path) -> Keep {
    Keep::Settings {
        path: KeepPath::new(path.to_str().unwrap()).unwrap(),
    }
}

async fn relations(root: &Path, paths: &[&Path]) -> Vec<KeepRelation> {
    let keeps: Vec<Keep> = paths.iter().map(|path| keep_at(path)).collect();
    DiskLedgerFs.keep_relation(&root_at(root), &keeps).await
}

async fn relation(root: &Path, path: &Path) -> KeepRelation {
    relations(root, &[path]).await.remove(0)
}

#[tokio::test]
async fn a_keep_that_is_the_root_or_contains_it_covers_it() {
    let area = Area::new();
    let held = area.dir("ws");
    area.dir("ws/a/b");
    assert_eq!(relation(&held, &held).await, KeepRelation::Covers);
    assert_eq!(relation(&held, &area.base).await, KeepRelation::Covers);
    assert_eq!(
        relation(&area.at("ws/a/b"), &held).await,
        KeepRelation::Covers
    );
}

#[tokio::test]
async fn a_keep_inside_the_root_is_inside() {
    let area = Area::new();
    let held = area.dir("ws");
    let inner = area.dir("ws/target");
    assert_eq!(relation(&held, &inner).await, KeepRelation::Inside);
    // Not there yet, but written under the root.
    assert_eq!(
        relation(&held, &area.at("ws/build/later")).await,
        KeepRelation::Inside
    );
}

#[tokio::test]
async fn a_keep_beside_the_root_or_that_only_begins_like_it_is_apart() {
    let area = Area::new();
    let held = area.dir("ws");
    area.dir("stranger");
    area.dir("ws-copy");
    assert_eq!(
        relation(&held, &area.at("stranger")).await,
        KeepRelation::Apart
    );
    assert_eq!(
        relation(&held, &area.at("ws-copy")).await,
        KeepRelation::Apart
    );
    assert_eq!(
        relation(&held, &area.at("never").join("made")).await,
        KeepRelation::Apart
    );
}

#[tokio::test]
async fn a_keep_given_through_a_link_is_the_place_the_link_leads_to() {
    let area = Area::new();
    let held = area.dir("ws");
    symlink(&held, area.at("alias")).unwrap();
    assert_eq!(
        relation(&held, &area.at("alias")).await,
        KeepRelation::Covers
    );
}

#[tokio::test]
async fn a_path_that_cannot_be_read_is_unknown_and_so_is_every_keep_of_a_root_that_cannot_be_read()
{
    let area = Area::new();
    let held = area.dir("ws");
    symlink(area.at("loop-b"), area.at("loop-a")).unwrap();
    symlink(area.at("loop-a"), area.at("loop-b")).unwrap();
    assert_eq!(
        relation(&held, &area.at("loop-a")).await,
        KeepRelation::Unknown
    );
    let strangers = [area.at("stranger"), area.at("ws")];
    let paths: Vec<&Path> = strangers.iter().map(PathBuf::as_path).collect();
    assert_eq!(
        relations(&area.at("loop-a"), &paths).await,
        [KeepRelation::Unknown, KeepRelation::Unknown]
    );
}

#[tokio::test]
async fn there_is_one_relation_for_each_keep_in_the_order_given_and_none_for_no_keep() {
    let area = Area::new();
    let held = area.dir("ws");
    let inner = area.dir("ws/target");
    area.dir("stranger");
    let stranger = area.at("stranger");
    assert_eq!(
        relations(
            &held,
            &[inner.as_path(), stranger.as_path(), held.as_path()]
        )
        .await,
        [
            KeepRelation::Inside,
            KeepRelation::Apart,
            KeepRelation::Covers
        ]
    );
    assert!(relations(&held, &[]).await.is_empty());
}

// ---- survey ----

fn top_n(count: u16) -> NonZeroU16 {
    NonZeroU16::new(count).unwrap()
}

fn scan_of(path: &Path) -> Vec<CensusRoot> {
    vec![CensusRoot::new(path.to_str().unwrap()).unwrap()]
}

fn name(raw: &str) -> HoldingName {
    HoldingName::new(raw).unwrap()
}

async fn survey(scan: &Path, holdings: &[(&str, &Path)], top: u16, reported: &[&Path]) -> Snapshot {
    let holdings: Vec<(HoldingName, HoldingRoot)> = holdings
        .iter()
        .map(|(held, path)| (name(held), root_at(path)))
        .collect();
    let reported: Vec<DirPath> = reported.iter().map(|path| dir_at(path)).collect();
    DiskLedgerFs
        .survey(
            &scan_of(scan),
            &Protection::NoPlaces,
            &holdings,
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
/// the one directory `docs` that a holding will take.
fn tree(area: &Area) -> PathBuf {
    let scan = area.dir("scan");
    area.file("scan/big/a.bin", 400);
    area.file("scan/big/inner/b.bin", 200);
    area.file("scan/small/c.bin", 4);
    area.file("scan/docs/d.bin", 100);
    scan
}

#[tokio::test]
async fn the_snapshot_says_when_it_was_made_and_lists_the_largest_directories_first() {
    let area = Area::new();
    let scan = tree(&area);

    let snapshot = survey(&scan, &[], 2, &[]).await;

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

    let snapshot = survey(&scan, &[], 100, &[]).await;

    assert_eq!(listed(&snapshot, &scan).parent, None);
    assert_eq!(listed(&snapshot, &scan).placement, Placement::Outside);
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
            &[],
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
async fn a_file_with_two_links_is_counted_once_in_the_walk_as_in_a_root() {
    let area = Area::new();
    let scan = area.dir("scan");
    let first = area.file("scan/held/first.bin", 100);
    fs::hard_link(&first, area.at("scan/held/second.bin")).unwrap();
    let held = area.at("scan/held");

    let snapshot = survey(&scan, &[("held", &held)], 100, &[]).await;

    let walked = listed(&snapshot, &held).size.get();
    assert!(walked < 190 * 1024, "{walked}");
    let measured = match snapshot.held[0].size {
        Read::Got(size) => size.get(),
        Read::Failed => panic!("the root could not be measured"),
    };
    assert_eq!(walked, measured);
}

#[tokio::test]
async fn a_directory_that_is_not_among_the_largest_is_not_a_parent() {
    let area = Area::new();
    let scan = tree(&area);

    // The scan root and `big` are the largest two; `inner` is the third.
    let snapshot = survey(&scan, &[], 2, &[]).await;

    assert!(
        snapshot
            .top
            .iter()
            .all(|top| top.dir != dir_at(&area.at("scan/big/inner")))
    );
}

#[tokio::test]
async fn a_directory_is_placed_under_the_deepest_root_that_holds_it() {
    let area = Area::new();
    let scan = tree(&area);
    area.file("scan/outer/x.bin", 50);
    area.file("scan/outer/inner/y.bin", 50);
    let outer = area.at("scan/outer");
    let inner = area.at("scan/outer/inner");

    let snapshot = survey(
        &scan,
        &[("outer", outer.as_path()), ("inner", inner.as_path())],
        100,
        &[],
    )
    .await;

    assert_eq!(
        listed(&snapshot, &outer).placement,
        Placement::Held(name("outer"))
    );
    assert_eq!(
        listed(&snapshot, &inner).placement,
        Placement::Held(name("inner"))
    );
    assert_eq!(listed(&snapshot, &scan).placement, Placement::Outside);
    // A root that is itself listed is counted through its listing.
    assert_eq!(listed(&snapshot, &outer).parent, Some(dir_at(&scan)));
    assert_eq!(listed(&snapshot, &inner).parent, Some(dir_at(&outer)));
    let held_outer = snapshot
        .held
        .iter()
        .find(|held| held.holding == name("outer"))
        .unwrap();
    assert_eq!(held_outer.within, None);
    let held_inner = snapshot
        .held
        .iter()
        .find(|held| held.holding == name("inner"))
        .unwrap();
    assert_eq!(held_inner.within, None, "a root inside another root");
}

#[tokio::test]
async fn a_root_is_compared_by_components_and_not_by_text() {
    let area = Area::new();
    let scan = tree(&area);
    let docs = area.at("scan/docs");
    area.file("scan/docs-copy/e.bin", 50);

    let snapshot = survey(&scan, &[("docs", docs.as_path())], 100, &[]).await;

    assert_eq!(
        listed(&snapshot, &area.at("scan/docs-copy")).placement,
        Placement::Outside
    );
    assert_eq!(
        listed(&snapshot, &docs).placement,
        Placement::Held(name("docs"))
    );
}

#[tokio::test]
async fn a_root_says_what_it_takes_and_the_listed_directory_it_lies_in() {
    let area = Area::new();
    let scan = tree(&area);
    // Deeper than the levels that are listed: not a listed directory itself.
    area.file("scan/x/y/z/w/f.bin", 100);
    let deep = area.at("scan/x/y/z/w");

    let docs = area.at("scan/docs");
    let snapshot = survey(
        &scan,
        &[("deep", deep.as_path()), ("docs", docs.as_path())],
        100,
        &[],
    )
    .await;

    let held = snapshot
        .held
        .iter()
        .find(|held| held.holding == name("deep"))
        .unwrap();
    assert!(got_bytes(held.size) >= 100 * 1024);
    assert_eq!(held.within, Some(dir_at(&area.at("scan/x/y/z"))));
    assert!(
        snapshot.top.iter().all(|top| top.dir != dir_at(&deep)),
        "too deep to be listed"
    );
    // The one that is listed has no `within`: its listing counts it.
    let docs = snapshot
        .held
        .iter()
        .find(|held| held.holding == name("docs"))
        .unwrap();
    assert_eq!(docs.within, None);
}

#[tokio::test]
async fn a_root_that_is_listed_is_the_parent_of_what_is_listed_below_it() {
    let area = Area::new();
    let scan = tree(&area);
    area.file("scan/x/y/z/f.bin", 100);
    let root = area.at("scan/x/y");

    let snapshot = survey(&scan, &[("deep", root.as_path())], 100, &[]).await;

    assert_eq!(
        listed(&snapshot, &root).parent,
        Some(dir_at(&area.at("scan/x")))
    );
    assert_eq!(
        listed(&snapshot, &area.at("scan/x/y/z")).placement,
        Placement::Held(name("deep"))
    );
    assert_eq!(
        listed(&snapshot, &area.at("scan/x/y/z")).parent,
        Some(dir_at(&root))
    );
}

#[tokio::test]
async fn when_the_scan_root_is_inside_a_root_everything_listed_is_held_and_counted_in_it() {
    let area = Area::new();
    let scan = tree(&area);

    let snapshot = survey(&scan, &[("all", area.base.as_path())], 100, &[]).await;

    assert_eq!(
        listed(&snapshot, &scan).placement,
        Placement::Held(name("all"))
    );
    assert_eq!(listed(&snapshot, &scan).parent, None);
    assert_eq!(
        listed(&snapshot, &area.at("scan/big")).parent,
        Some(dir_at(&scan))
    );
    let all = &snapshot.held[0];
    assert_eq!(all.within, None, "no listed directory holds the root");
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

    let snapshot = survey(&scan, &[], 100, &[]).await;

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

    let snapshot = survey(&missing, &[], 10, &[]).await;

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

    let snapshot = survey(&scan, &[], 10, &paths).await;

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

    let snapshot = survey(&scan, &[], 10, &[]).await;

    assert!(listed(&snapshot, &scan).size.get() < 100 * 1024);
    assert_eq!(snapshot.top.len(), 1, "the link is not a directory");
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
            &[],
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

// ---- where the root of a work copy stands ----

fn holding_roots(list: &[(&str, &Path)]) -> Vec<(HoldingName, HoldingRoot)> {
    list.iter()
        .map(|(held, path)| (name(held), root_at(path)))
        .collect()
}

/// Where `root` stands among the other holdings, with no guarded directory.
async fn place(root: &Path, others: &[(&str, &Path)]) -> RootPlace {
    DiskLedgerFs
        .root_place(&root_at(root), &holding_roots(others), &[])
        .await
}

/// Where `root` stands among these known workspaces, with no other holding and
/// no guarded directory.
async fn place_among(root: &Path, workspaces: &[&Path]) -> RootPlace {
    let keys: Vec<WorkspaceKey> = workspaces
        .iter()
        .map(|at| WorkspaceKey::new(at.to_str().unwrap()).unwrap())
        .collect();
    DiskLedgerFs.root_place(&root_at(root), &[], &keys).await
}

/// Where `root` stands among the other holdings and these guarded directories.
async fn place_guarded(root: &Path, guarded: &GuardedDirs) -> RootPlace {
    DiskLedgerFs
        .root_place_with(&root_at(root), &[], &[], guarded)
        .await
}

fn overlaps_workspace(at: &Path) -> RootPlace {
    RootPlace::Overlaps(OverlapWith::Workspace(
        WorkspaceKey::new(at.to_str().unwrap()).unwrap(),
    ))
}

fn overlaps_holding(held: &str) -> RootPlace {
    RootPlace::Overlaps(OverlapWith::Holding(name(held)))
}

fn overlaps_guarded(which: GuardedDir) -> RootPlace {
    RootPlace::Overlaps(OverlapWith::Guarded(which))
}

#[tokio::test]
async fn a_directory_apart_from_every_other_root_is_plain() {
    let area = Area::new();
    let copy = area.dir("copies/agent-1");
    area.dir("copies/agent-2");
    area.dir("copies/agent-1-old");
    let others = [
        ("second", area.at("copies/agent-2")),
        ("old", area.at("copies/agent-1-old")),
    ];
    let others: Vec<(&str, &Path)> = others
        .iter()
        .map(|(held, at)| (*held, at.as_path()))
        .collect();

    assert_eq!(place(&copy, &others).await, RootPlace::Plain);
    assert_eq!(place(&copy, &[]).await, RootPlace::Plain);
}

#[tokio::test]
async fn a_root_that_is_not_there_is_missing_and_one_that_is_not_a_directory_is_not_plain() {
    let area = Area::new();
    area.dir("real");
    let file = area.file("copies/file.bin", 1);
    symlink(area.at("real"), area.at("alias")).unwrap();
    symlink(area.at("nowhere"), area.at("dangling")).unwrap();

    assert_eq!(place(&area.at("never-made"), &[]).await, RootPlace::Missing);
    assert_eq!(
        place(&area.at("copies/not/yet"), &[]).await,
        RootPlace::Missing
    );
    assert_eq!(place(&file, &[]).await, RootPlace::NotPlainDir);
    // A link is not a plain directory, whatever it leads to.
    assert_eq!(place(&area.at("alias"), &[]).await, RootPlace::NotPlainDir);
    assert_eq!(
        place(&area.at("dangling"), &[]).await,
        RootPlace::NotPlainDir
    );
}

#[tokio::test]
async fn a_root_that_is_contains_or_lies_inside_another_root_overlaps_it() {
    let area = Area::new();
    let outer = area.dir("copies");
    let inner = area.dir("copies/agent-1");
    let same = area.dir("same");

    assert_eq!(
        place(&outer, &[("inner", &inner)]).await,
        overlaps_holding("inner"),
        "it contains the other"
    );
    assert_eq!(
        place(&inner, &[("outer", &outer)]).await,
        overlaps_holding("outer"),
        "it lies inside the other"
    );
    assert_eq!(
        place(&same, &[("twin", &same)]).await,
        overlaps_holding("twin"),
        "it is the other"
    );
}

#[tokio::test]
async fn a_root_that_holds_is_or_lies_inside_a_known_workspace_overlaps_it() {
    let area = Area::new();
    let caches = area.dir("caches");
    let held = area.dir("caches/agent-1");
    let inside = area.dir("caches/agent-1/target/debug");
    let same = area.dir("same");

    assert_eq!(
        place_among(&caches, &[&held]).await,
        overlaps_workspace(&held),
        "it holds the workspace"
    );
    assert_eq!(
        place_among(&inside, &[&held]).await,
        overlaps_workspace(&held),
        "it lies inside the workspace"
    );
    assert_eq!(
        place_among(&same, &[&same]).await,
        overlaps_workspace(&same),
        "it is the workspace"
    );
}

#[tokio::test]
async fn a_root_apart_from_every_known_workspace_is_plain() {
    let area = Area::new();
    let caches = area.dir("caches");
    let longer = area.dir("caches-old");
    let elsewhere = area.dir("work/agent-1");
    // A path that only begins alike is another place.
    assert_eq!(
        place_among(&caches, &[&longer, &elsewhere]).await,
        RootPlace::Plain
    );
    assert_eq!(place_among(&caches, &[]).await, RootPlace::Plain);
}

#[tokio::test]
async fn a_known_workspace_that_is_gone_is_passed_over_and_one_that_cannot_be_read_is_not_plain() {
    let area = Area::new();
    let caches = area.dir("caches");
    // Gone: nothing of it is there, and it would not lie in the caches.
    assert_eq!(
        place_among(&caches, &[&area.at("work/gone")]).await,
        RootPlace::Plain
    );
    symlink(area.at("loop-b"), area.at("loop-a")).unwrap();
    symlink(area.at("loop-a"), area.at("loop-b")).unwrap();
    assert_eq!(
        place_among(&caches, &[&area.at("loop-a")]).await,
        RootPlace::Unknown
    );
}

#[tokio::test]
async fn a_root_written_through_a_link_is_compared_as_the_place_the_link_leads_to() {
    let area = Area::new();
    let held = area.dir("held/agent-1");
    // A link to the directory above the copy, written in the other direction
    // too: `through` reaches the same copy as `held`.
    symlink(area.at("held"), area.at("through")).unwrap();
    let through = area.at("through/agent-1");
    let other_through = area.at("through");

    assert_eq!(
        place(&through, &[("held", &held)]).await,
        overlaps_holding("held")
    );
    assert_eq!(
        place(&held, &[("through", &other_through)]).await,
        overlaps_holding("through"),
        "the other root is written through a link"
    );
}

#[tokio::test]
async fn a_root_that_only_begins_like_another_is_apart_from_it() {
    let area = Area::new();
    let copy = area.dir("agent-1");
    let longer = area.dir("agent-10");
    assert_eq!(place(&copy, &[("longer", &longer)]).await, RootPlace::Plain);
}

#[tokio::test]
async fn a_root_that_is_or_contains_the_home_overlaps_it_and_one_inside_the_home_does_not() {
    let area = Area::new();
    let home = area.dir("people/me");
    let copy = area.dir("people/me/work/agent-1");
    let guarded = GuardedDirs::default().with(GuardedDir::Home, home.clone());

    assert_eq!(
        place_guarded(&home, &guarded).await,
        overlaps_guarded(GuardedDir::Home)
    );
    assert_eq!(
        place_guarded(&area.at("people"), &guarded).await,
        overlaps_guarded(GuardedDir::Home),
        "it contains the home"
    );
    assert_eq!(
        place_guarded(&area.base, &guarded).await,
        overlaps_guarded(GuardedDir::Home)
    );
    assert_eq!(place_guarded(&copy, &guarded).await, RootPlace::Plain);
}

#[tokio::test]
async fn a_settings_directory_that_is_the_home_does_not_keep_the_copies_inside_the_home() {
    let area = Area::new();
    let home = area.dir("people/me");
    let copy = area.dir("people/me/work/agent-1");
    // The settings file kept directly in the home: its directory is the home.
    let guarded = GuardedDirs::default()
        .with(GuardedDir::Home, home.clone())
        .with(GuardedDir::Config, home.clone());

    assert_eq!(place_guarded(&copy, &guarded).await, RootPlace::Plain);
    assert_eq!(
        place_guarded(&home, &guarded).await,
        overlaps_guarded(GuardedDir::Home)
    );
}

#[tokio::test]
async fn a_root_that_is_contains_or_lies_inside_the_settings_or_the_state_of_lanectl_overlaps_it() {
    let area = Area::new();
    let config = area.dir("home/.config/lanectl");
    let state = area.dir("home/.local/state/lanectl");
    let guarded = GuardedDirs::default()
        .with(GuardedDir::Config, config.clone())
        .with(GuardedDir::State, state.clone());
    let inside_config = area.dir("home/.config/lanectl/copies/a");
    let inside_state = area.dir("home/.local/state/lanectl/copies/a");

    for (root, which) in [
        (&config, GuardedDir::Config),
        (&state, GuardedDir::State),
        (&inside_config, GuardedDir::Config),
        (&inside_state, GuardedDir::State),
        (&area.at("home/.config"), GuardedDir::Config),
        (&area.at("home/.local"), GuardedDir::State),
    ] {
        assert_eq!(
            place_guarded(root, &guarded).await,
            overlaps_guarded(which),
            "{}",
            root.display()
        );
    }
    assert_eq!(
        place_guarded(&area.dir("home/work/a"), &guarded).await,
        RootPlace::Plain
    );
}

#[tokio::test]
async fn a_path_that_cannot_be_read_is_not_plain() {
    let area = Area::new();
    let copy = area.dir("copies/agent-1");
    symlink(area.at("loop-b"), area.at("loop-a")).unwrap();
    symlink(area.at("loop-a"), area.at("loop-b")).unwrap();
    let guarded = GuardedDirs::default().with(GuardedDir::State, area.at("loop-a"));

    assert_eq!(
        place(&copy, &[("looped", &area.at("loop-a"))]).await,
        RootPlace::Unknown
    );
    assert_eq!(place_guarded(&copy, &guarded).await, RootPlace::Unknown);
}

#[tokio::test]
async fn without_a_guarded_directory_only_the_other_roots_are_told_apart() {
    let area = Area::new();
    let home = area.dir("people/me");
    // A bare adapter has no guarded directory, so it cannot say that this is one.
    assert_eq!(place(&home, &[]).await, RootPlace::Plain);
}
