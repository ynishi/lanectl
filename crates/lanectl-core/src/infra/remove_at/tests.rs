//! The removal by descriptor, on real directories made in a temporary one.
//!
//! Every test makes its own directory, canonical, with the directory the sweep
//! frees space on two levels down so that its path has the three parts the
//! adapter wants wherever the temporary directory is. Nothing here names a path
//! outside it, except `/`, which is refused before anything is looked at.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use super::*;

/// A temporary directory, canonical, and the directory a sweep frees space on
/// in it.
struct Area {
    _root: tempfile::TempDir,
    base: PathBuf,
    frees: PathBuf,
}

async fn area() -> Area {
    let root = tempfile::tempdir().unwrap();
    let base = tokio::fs::canonicalize(root.path()).await.unwrap();
    let frees = base.join("work").join("frees");
    tokio::fs::create_dir_all(&frees).await.unwrap();
    Area {
        _root: root,
        base,
        frees,
    }
}

fn dir_of(path: &Path) -> SweepDir {
    SweepDir::new(path.to_str().unwrap()).unwrap()
}

fn entry(raw: &str) -> SweepEntry {
    SweepEntry::parse(raw).unwrap()
}

/// What removing `raw` below `frees` says.
fn removed(frees: &Path, raw: &str) -> ItemOutcome {
    remove_entry(&dir_of(frees), &entry(raw))
}

async fn exists(path: &Path) -> bool {
    tokio::fs::symlink_metadata(path).await.is_ok()
}

async fn write(path: &Path) {
    tokio::fs::write(path, "x").await.unwrap();
}

/// Whether the tests run as root, which no permission stops.
fn is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

#[tokio::test]
async fn a_directory_is_removed_with_everything_in_it_and_nothing_beside_it() {
    let area = area().await;
    let tree = area.frees.join("a");
    tokio::fs::create_dir_all(tree.join("b").join("c"))
        .await
        .unwrap();
    write(&tree.join("top.txt")).await;
    write(&tree.join("b").join("c").join("deep.txt")).await;
    write(&area.frees.join("keep.txt")).await;
    tokio::fs::create_dir(area.frees.join("beside"))
        .await
        .unwrap();

    assert_eq!(
        removed(&area.frees, "a"),
        ItemOutcome::Removed { kept_mounts: 0 }
    );
    assert!(!exists(&tree).await);
    assert!(exists(&area.frees.join("keep.txt")).await);
    assert!(exists(&area.frees.join("beside")).await);
    assert!(exists(&area.frees).await, "the directory itself stays");
}

#[tokio::test]
async fn an_entry_of_several_parts_removes_only_its_last() {
    let area = area().await;
    let inner = area.frees.join("8.12").join("transforms");
    tokio::fs::create_dir_all(&inner).await.unwrap();
    write(&inner.join("x")).await;
    write(&area.frees.join("8.12").join("other")).await;

    assert_eq!(
        removed(&area.frees, "8.12/transforms"),
        ItemOutcome::Removed { kept_mounts: 0 }
    );
    assert!(!exists(&inner).await);
    assert!(exists(&area.frees.join("8.12").join("other")).await);
}

#[tokio::test]
async fn a_file_is_removed_by_its_name() {
    let area = area().await;
    write(&area.frees.join("one.log")).await;
    assert_eq!(
        removed(&area.frees, "one.log"),
        ItemOutcome::Removed { kept_mounts: 0 }
    );
    assert!(!exists(&area.frees.join("one.log")).await);
}

#[tokio::test]
async fn what_is_not_there_is_absent_and_nothing_is_made() {
    let area = area().await;
    assert_eq!(removed(&area.frees, "nope"), ItemOutcome::Absent);
    assert_eq!(removed(&area.frees, "no/such/path"), ItemOutcome::Absent);
    // A file where a directory was to be: nothing is below it.
    write(&area.frees.join("plain")).await;
    assert_eq!(removed(&area.frees, "plain/inner"), ItemOutcome::Absent);
    assert!(exists(&area.frees.join("plain")).await);
    // The directory the sweep frees space on is not there.
    assert_eq!(
        removed(&area.base.join("work").join("gone"), "a"),
        ItemOutcome::Absent
    );
    assert!(!exists(&area.base.join("work").join("gone")).await);
}

#[tokio::test]
async fn a_link_at_the_top_is_refused_and_neither_it_nor_what_it_points_to_is_touched() {
    let area = area().await;
    let target = area.base.join("outside");
    tokio::fs::create_dir(&target).await.unwrap();
    write(&target.join("victim")).await;
    tokio::fs::symlink(&target, area.frees.join("lnk"))
        .await
        .unwrap();

    assert_eq!(
        removed(&area.frees, "lnk"),
        ItemOutcome::Refused(EntryRefusal::Link {
            part: "lnk".to_owned()
        })
    );
    assert!(exists(&area.frees.join("lnk")).await);
    assert!(exists(&target.join("victim")).await);
}

#[tokio::test]
async fn a_link_midway_is_refused_and_not_followed() {
    let area = area().await;
    let real = area.frees.join("real");
    tokio::fs::create_dir_all(real.join("inner")).await.unwrap();
    tokio::fs::symlink(&real, area.frees.join("mid"))
        .await
        .unwrap();

    assert_eq!(
        removed(&area.frees, "mid/inner"),
        ItemOutcome::Refused(EntryRefusal::Link {
            part: "mid".to_owned()
        })
    );
    assert!(exists(&real.join("inner")).await);
}

#[tokio::test]
async fn a_path_out_of_the_directory_through_a_link_is_refused_and_the_outside_is_left() {
    let area = area().await;
    let outside = area.base.join("outside");
    tokio::fs::create_dir(&outside).await.unwrap();
    write(&outside.join("victim")).await;
    tokio::fs::symlink(&outside, area.frees.join("up"))
        .await
        .unwrap();

    assert_eq!(
        removed(&area.frees, "up/victim"),
        ItemOutcome::Refused(EntryRefusal::Link {
            part: "up".to_owned()
        })
    );
    assert!(exists(&outside.join("victim")).await);
}

#[tokio::test]
async fn a_directory_that_is_reached_through_a_link_is_not_where_it_was_written() {
    let area = area().await;
    write(&area.frees.join("a")).await;
    let alias = area.base.join("alias");
    tokio::fs::symlink(&area.frees, &alias).await.unwrap();

    assert_eq!(
        removed(&alias, "a"),
        ItemOutcome::Refused(EntryRefusal::Moved)
    );
    assert!(exists(&area.frees.join("a")).await);
}

#[tokio::test]
async fn a_directory_that_is_a_file_is_not_a_directory() {
    let area = area().await;
    let file = area.base.join("work").join("file");
    write(&file).await;
    assert_eq!(
        removed(&file, "a"),
        ItemOutcome::Refused(EntryRefusal::NotADirectory)
    );
    assert!(exists(&file).await);
}

#[test]
fn the_top_of_the_file_system_is_too_shallow_and_nothing_is_looked_at() {
    assert_eq!(
        remove_entry(&SweepDir::new("/").unwrap(), &entry("anything")),
        ItemOutcome::Refused(EntryRefusal::TooShallow)
    );
    assert_eq!(
        list_contents_blocking(&SweepDir::new("/").unwrap()),
        Err(EntryRefusal::TooShallow)
    );
}

#[tokio::test]
async fn a_link_inside_a_tree_is_removed_and_not_followed() {
    let area = area().await;
    let outside = area.base.join("outside");
    tokio::fs::create_dir(&outside).await.unwrap();
    write(&outside.join("victim")).await;
    let tree = area.frees.join("tree");
    tokio::fs::create_dir(&tree).await.unwrap();
    tokio::fs::symlink(&outside, tree.join("to_dir"))
        .await
        .unwrap();
    tokio::fs::symlink(outside.join("victim"), tree.join("to_file"))
        .await
        .unwrap();

    assert_eq!(
        removed(&area.frees, "tree"),
        ItemOutcome::Removed { kept_mounts: 0 }
    );
    assert!(!exists(&tree).await);
    assert!(exists(&outside.join("victim")).await);
}

#[tokio::test]
async fn a_fifo_is_removed_like_a_file_and_listed_as_another_kind() {
    let area = area().await;
    nix::unistd::mkfifo(&area.frees.join("pipe"), Mode::S_IRWXU).unwrap();
    assert_eq!(
        list_contents_blocking(&dir_of(&area.frees)),
        Ok(vec![ListedName::Utf8 {
            name: "pipe".to_owned(),
            kind: ListedKind::Other
        }])
    );
    assert_eq!(
        removed(&area.frees, "pipe"),
        ItemOutcome::Removed { kept_mounts: 0 }
    );
    assert!(!exists(&area.frees.join("pipe")).await);
}

// ── depth ────────────────────────────────────────────────────────────────────

/// `levels` directories one inside the other, the first at `top`.
async fn chain(top: &Path, levels: usize) {
    let mut path = top.to_path_buf();
    for _ in 1..levels {
        path.push("d");
    }
    tokio::fs::create_dir_all(&path).await.unwrap();
}

#[tokio::test]
async fn a_tree_as_deep_as_the_walk_goes_is_removed() {
    let area = area().await;
    chain(&area.frees.join("deep"), MAX_DEPTH).await;
    assert_eq!(
        removed(&area.frees, "deep"),
        ItemOutcome::Removed { kept_mounts: 0 }
    );
    assert!(!exists(&area.frees.join("deep")).await);
}

#[tokio::test]
async fn a_tree_deeper_than_the_walk_goes_fails_as_too_deep_and_the_rest_stays() {
    let area = area().await;
    chain(&area.frees.join("deep"), MAX_DEPTH + 6).await;
    assert_eq!(
        removed(&area.frees, "deep"),
        ItemOutcome::Failed(RemovalFailure::TooDeep)
    );
    assert!(exists(&area.frees.join("deep")).await);
}

// ── permissions ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_directory_that_cannot_be_written_into_is_permission_denied() {
    if is_root() {
        return; // No permission stops root, so there is nothing to see.
    }
    let area = area().await;
    let tree = area.frees.join("ro");
    tokio::fs::create_dir(&tree).await.unwrap();
    write(&tree.join("file")).await;
    tokio::fs::set_permissions(&tree, std::fs::Permissions::from_mode(0o555))
        .await
        .unwrap();

    let outcome = removed(&area.frees, "ro");
    // Put the mode back so the temporary directory can be cleaned up.
    tokio::fs::set_permissions(&tree, std::fs::Permissions::from_mode(0o755))
        .await
        .unwrap();
    assert_eq!(
        outcome,
        ItemOutcome::Failed(RemovalFailure::PermissionDenied)
    );
    assert!(exists(&tree.join("file")).await);
}

// ── another volume ───────────────────────────────────────────────────────────

// A mount point inside the tree (`KeptMount`, `ENOTEMPTY` allowed only for the
// directories that hold it) and a part of the path on another device
// (`OtherVolume`) cannot be made without privileges: a mount needs root, and
// the temporary directory is on one device. They are covered here by what can
// be tested without one: the table of what the file system says
// (`failure_of`), and by the walk comparing devices through the same
// `FileStat`, which the tests above go through on every directory.

#[test]
fn what_the_file_system_says_is_a_failure_of_the_domain() {
    let cases = [
        (Errno::EACCES, RemovalFailure::PermissionDenied),
        (Errno::EPERM, RemovalFailure::PermissionDenied),
        (Errno::EBUSY, RemovalFailure::Busy),
        (Errno::ETXTBSY, RemovalFailure::Busy),
        (Errno::EMFILE, RemovalFailure::NoDescriptors),
        (Errno::ENFILE, RemovalFailure::NoDescriptors),
        (Errno::ENOTEMPTY, RemovalFailure::NotEmptied),
        (Errno::EIO, RemovalFailure::Other),
    ];
    for (errno, failure) in cases {
        assert_eq!(failure_of(errno), failure, "{errno}");
    }
}

#[tokio::test]
async fn the_same_device_is_what_every_directory_of_a_tree_is_compared_with() {
    let area = area().await;
    let tree = area.frees.join("tree").join("sub");
    tokio::fs::create_dir_all(&tree).await.unwrap();
    let frees = open_frees(&dir_of(&area.frees)).unwrap().unwrap();
    let below = stat(tree.as_path()).unwrap();
    assert_eq!(below.st_dev, frees.found.st_dev);
    assert!(same_file(
        &frees.found,
        &stat(area.frees.as_path()).unwrap()
    ));
    assert!(!same_file(&frees.found, &below));
}

// ── listing ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_names_in_a_directory_are_listed_with_what_they_are_and_a_link_is_not_followed() {
    let area = area().await;
    write(&area.frees.join("a.txt")).await;
    tokio::fs::create_dir(area.frees.join("d")).await.unwrap();
    tokio::fs::symlink(area.frees.join("a.txt"), area.frees.join("l"))
        .await
        .unwrap();
    // A name that is not UTF-8 cannot be made on every file system (APFS and
    // HFS+ refuse it): then the test goes on without it.
    let bad = area.frees.join(OsStr::from_bytes(b"bad\xff"));
    let made = tokio::fs::write(&bad, "x").await.is_ok();

    let mut expected = vec![ListedName::Utf8 {
        name: "a.txt".to_owned(),
        kind: ListedKind::File,
    }];
    if made {
        expected.push(ListedName::NotUtf8 {
            shown: "bad\u{fffd}".to_owned(),
        });
    }
    expected.push(ListedName::Utf8 {
        name: "d".to_owned(),
        kind: ListedKind::Dir,
    });
    expected.push(ListedName::Utf8 {
        name: "l".to_owned(),
        kind: ListedKind::Link,
    });
    assert_eq!(list_contents_blocking(&dir_of(&area.frees)), Ok(expected));
    // Listing removes nothing.
    assert!(exists(&area.frees.join("a.txt")).await);
    assert!(exists(&area.frees.join("l")).await);
}

#[tokio::test]
async fn an_empty_directory_lists_nothing_and_one_that_is_not_there_is_not_a_directory() {
    let area = area().await;
    assert_eq!(list_contents_blocking(&dir_of(&area.frees)), Ok(Vec::new()));
    assert_eq!(
        list_contents_blocking(&dir_of(&area.base.join("work").join("gone"))),
        Err(EntryRefusal::NotADirectory)
    );
}

#[tokio::test]
async fn a_directory_reached_through_a_link_is_not_listed() {
    let area = area().await;
    write(&area.frees.join("a")).await;
    let alias = area.base.join("alias");
    tokio::fs::symlink(&area.frees, &alias).await.unwrap();
    assert_eq!(
        list_contents_blocking(&dir_of(&alias)),
        Err(EntryRefusal::Moved)
    );
}

#[tokio::test]
async fn the_names_that_a_listing_gives_are_entries_that_remove_what_they_name() {
    let area = area().await;
    write(&area.frees.join("one")).await;
    tokio::fs::create_dir_all(area.frees.join("two").join("x"))
        .await
        .unwrap();
    let listed = list_contents_blocking(&dir_of(&area.frees)).unwrap();
    for name in listed {
        let ListedName::Utf8 { name, .. } = name else {
            panic!("a name that is not text");
        };
        assert_eq!(
            removed(&area.frees, &name),
            ItemOutcome::Removed { kept_mounts: 0 },
            "{name}"
        );
    }
    assert_eq!(list_contents_blocking(&dir_of(&area.frees)), Ok(Vec::new()));
}
