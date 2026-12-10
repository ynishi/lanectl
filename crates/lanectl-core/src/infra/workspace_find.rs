//! The workspace finder port over the file system: the git work trees under
//! the directories the user named (rule R-U1).
//!
//! ```text
//!   find(roots, skip, protection)    spawn_blocking; the home of the protection made canonical; for each root:
//!        entrance(protection.standing_of(root)), as written and canonical: not Open ──> the root is
//!                                                  unreadable and not walked (RootWalk::Unreadable)
//!        canonicalize; it must be a directory      else the root is unreadable (RootWalk::Unreadable)
//!        else RootWalk::Walked { written, canonical }
//!        a walk below it, DISCOVERY_DEPTH levels (the root is level 0):
//!             list the directory                       cannot be listed, or only partly ──> that directory is
//!                                                      unreadable: not a work tree found, not gone into
//!             an entry named `.git` is directly in it  ──> the directory is a work tree root: a key
//!             go into each subdirectory, unless it is a link, on another device than the root,
//!             `.git`, `node_modules`, (below a work tree only) a name in `skip`, or a place
//!             entrance does not open: Protected ──> passed over, not unreadable (out by rule);
//!             HomeUnknown ──> unreadable; nothing in it is looked at either way
//!   Discovery { found: the keys, once each, in order; unreadable: the directories, once each;
//!               roots: Walked(one RootWalk for each root asked, in order) }
//! ```
//!
//! # What the adapter decides
//!
//! - **A work tree root** is a directory that directly holds an entry called
//!   `.git`, a directory (a repository) or a file (a linked work tree, which is
//!   what `git worktree add` and a submodule make), or a link to one. Nothing
//!   else makes a workspace: a `Cargo.toml` does not. The name is the one the
//!   place search of [`cleaner_fs`](super::cleaner_fs) reads as well
//!   (`tree_names`), so both walks mean the same thing by a work tree.
//! - **How far it looks**: [`DISCOVERY_DEPTH`] levels below a root. A repository
//!   is usually at the level 1 or 2 of a root (`/work/project`,
//!   `/work/org/project`), and a work tree nested in it at 2 more
//!   (`<repo>/trees/<name>`), so `5` reaches those with room; a deeper one
//!   is not found. It keeps going below a work tree it found, to find work trees
//!   nested in it, with the same rules and the same limit.
//! - **Links and devices**: a link is never followed, so a link in a root cannot
//!   lead the walk out of it, and a directory on another device than the root
//!   (a mount inside it) is not entered. A mount that holds projects is named as
//!   a root of its own.
//! - **Never entered**: `.git` and `node_modules`, at any level. The names in
//!   `skip` (the output directories recipes name) are not entered below a work
//!   tree that was found, where they are build output on the way to a nested
//!   work tree, and not at a level above every work tree, where `build` or
//!   `bin` is an ordinary folder that a project may stand in
//!   (`<root>/bin/tool/.git`, `<root>/build/project/.git`).
//! - **Protected places**: a directory the domain's
//!   [`entrance`](crate::domain::protected::entrance) does not open (`Desktop`,
//!   `Documents` and the other places the operating system asks the user
//!   about, or any directory when the home is not known) is not entered, the
//!   root included, so the walk never makes the system ask for access. A
//!   protected place below a root is excluded by rule, as `node_modules` is:
//!   it is passed over and is not reported as unreadable, because unreadable
//!   says to the cleaning that the discovery is incomplete and stops every
//!   sweep, and a protected `Desktop` in a root would then stop them for good.
//!   Only what could not be told counts as incomplete: a directory when the
//!   home is not known is reported as unreadable. A root that is itself in a
//!   protected place is refused by the settings; one that leads there all the
//!   same (a link) is not walked and is reported as unreadable, with its
//!   [`RootWalk::Unreadable`], since what was asked for was not looked at.
//! - **Partly read**: a directory is not a work tree found, and is not gone
//!   into, unless every entry of its listing could be read; it is reported as
//!   unreadable, and so is a subdirectory whose name is not text (it cannot be
//!   a key). A listing that failed half way may have hidden the `.git`, or the
//!   subdirectories, that decide what the directory is.
//!
//! # Invariants
//!
//! - Each key is the canonical path of the directory, as
//!   [`WorkspaceInspector::locate`](crate::app::ports::WorkspaceInspector::locate)
//!   spells it, so the same directory is the same key whether a job was run in
//!   it or the walk found it, and one found twice (two roots, a root inside
//!   another) is found once.
//! - The walk never leaves a root: it starts at the canonical path of the root,
//!   follows no link, and every directory it lists is a child of one it
//!   listed. Each root asked is in [`Discovery::roots`] once, in order: walked
//!   (as written, and as that canonical path spelt as a key is) or not, so a
//!   workspace under a root that could not be walked is never taken for one
//!   outside the roots.
//! - It asks the domain before it enters any directory, and keeps no list of
//!   protected names of its own.
//! - What could not be read is in [`Discovery::unreadable`] (a root that is not
//!   there or is not a directory, a directory that could not be listed or only
//!   partly, or whose path is not valid UTF-8, and so cannot be a key), and is
//!   not taken for a directory with no work tree. A directory in it is not
//!   searched for work trees and is not itself found, so a work tree in or
//!   below it is not a workspace of the run through the walk; a workspace that
//!   a job was run in is known from the record and is not decided here.
//! - The file system is read on tokio's blocking pool, and nothing is written.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use super::tree_names::{NEVER_ENTERED, WORK_TREE_MARK};
use super::workspace_fs::{FsWorkspaces, canonical_protection, entrance_of};
use crate::app::ports::WorkspaceFinder;
use crate::domain::cleanup::{ArtifactDir, Discovery, RootWalk, ScanDir, WalkedRoots};
use crate::domain::ids::WorkspaceKey;
use crate::domain::protected::{Entrance, Protection};

/// How many levels below a root the walk goes: `0` is the root itself.
///
/// A repository sits one or two levels below a root and a work tree nested in it
/// (`<repo>/trees/<name>`) two levels below that; five reaches them with
/// a level to spare, and bounds the cost of a root that holds a deep tree that
/// is not a project. It is a limit of the adapter and not a setting.
pub const DISCOVERY_DEPTH: usize = 5;

/// What a walk has found so far.
#[derive(Default)]
struct Found {
    keys: BTreeSet<WorkspaceKey>,
    unreadable: Vec<ScanDir>,
    /// What became of each root, in the order they were asked.
    roots: Vec<RootWalk>,
}

impl Found {
    fn cannot_read(&mut self, dir: &Path) {
        // A path that is not text cannot be named in the report, so it is
        // named as far as it can be.
        let text = dir.to_string_lossy().into_owned();
        if let Ok(dir) = ScanDir::new(text)
            && !self.unreadable.contains(&dir)
        {
            self.unreadable.push(dir);
        }
    }
}

/// One entry of the listing of a directory, as far as it could be read.
struct Entry {
    name: OsString,
    path: PathBuf,
    is_dir: bool,
}

impl Entry {
    /// What a listing gave for one entry, links not followed. Blocks (no I/O
    /// on most platforms: the kind is in the listing).
    fn of(entry: &std::fs::DirEntry) -> io::Result<Self> {
        let kind = entry.file_type()?;
        Ok(Self {
            name: entry.file_name(),
            path: entry.path(),
            // arch-lint: allow(no-sync-io) reason="is_dir of a FileType already read; no I/O"
            is_dir: kind.is_dir(),
        })
    }
}

/// What the listing of one directory said.
struct Listing {
    /// An entry called [`WORK_TREE_MARK`] is directly in it.
    is_work_tree: bool,
    /// Its subdirectories whose names are text, with their paths.
    subdirs: Vec<(String, PathBuf)>,
    /// Its subdirectories whose names are not text: they cannot be a key.
    unnamed: Vec<PathBuf>,
    /// Every entry of the listing could be read.
    complete: bool,
}

impl Listing {
    /// Puts the entries together. An entry that could not be read makes the
    /// listing incomplete, whatever else it held.
    fn of(entries: impl IntoIterator<Item = io::Result<Entry>>) -> Self {
        let mut listing = Self {
            is_work_tree: false,
            subdirs: Vec::new(),
            unnamed: Vec::new(),
            complete: true,
        };
        for entry in entries {
            let Ok(entry) = entry else {
                listing.complete = false;
                continue;
            };
            if entry.name == WORK_TREE_MARK {
                listing.is_work_tree = true;
            }
            if entry.is_dir {
                match entry.name.to_str() {
                    Some(text) => listing.subdirs.push((text.to_owned(), entry.path)),
                    None => listing.unnamed.push(entry.path),
                }
            }
        }
        listing
    }
}

/// What does not change in a walk of one root.
struct Walk<'a> {
    /// The device of the root.
    device: u64,
    /// The output directory names that are not entered below a work tree.
    skip: &'a [ArtifactDir],
    /// The places that are not entered, with the home canonical.
    protection: &'a Protection,
}

/// Where the walk is: a directory, its level, and whether a work tree that was
/// found is above it.
struct At<'a> {
    dir: &'a Path,
    level: usize,
    below_work_tree: bool,
}

/// A directory to list, its level, and whether it is below a work tree found.
type Pending = Vec<(PathBuf, usize, bool)>;

/// Walks below `root` (not yet canonical), unless it is, or leads to, a place
/// `protection` (its home canonical) keeps out of, and says in `found` what
/// became of it. Blocks.
fn walk_root(root: &ScanDir, skip: &[ArtifactDir], protection: &Protection, found: &mut Found) {
    let spelled = Path::new(root.as_str());
    let unreadable = |found: &mut Found, named: &Path, canonical: Option<WorkspaceKey>| {
        found.cannot_read(named);
        found.roots.push(RootWalk::Unreadable {
            written: root.clone(),
            canonical,
        });
    };
    // A root in a protected place is refused by the settings; one that is
    // there all the same (through a link, or with the home not known) is not
    // walked, and what is under it is not known.
    if entrance_of(protection, spelled) != Entrance::Open {
        unreadable(found, spelled, None);
        return;
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in find)"
    let Ok(canonical) = std::fs::canonicalize(spelled) else {
        unreadable(found, spelled, None);
        return;
    };
    let Some(Ok(key)) = canonical.to_str().map(WorkspaceKey::new) else {
        unreadable(found, &canonical, None);
        return;
    };
    if entrance_of(protection, &canonical) != Entrance::Open {
        unreadable(found, spelled, Some(key));
        return;
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in find)"
    let device = match std::fs::metadata(&canonical) {
        // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
        Ok(meta) if meta.is_dir() => meta.dev(),
        Ok(_) | Err(_) => {
            unreadable(found, &canonical, Some(key));
            return;
        }
    };
    found.roots.push(RootWalk::Walked {
        written: root.clone(),
        canonical: key,
    });
    let walk = Walk {
        device,
        skip,
        protection,
    };
    let mut pending: Pending = vec![(canonical, 0, false)];
    while let Some((dir, level, below_work_tree)) = pending.pop() {
        let at = At {
            dir: &dir,
            level,
            below_work_tree,
        };
        walk_one(&walk, &at, found, &mut pending);
    }
}

/// Lists the directory `at`: see [`visit`]. Blocks.
fn walk_one(walk: &Walk<'_>, at: &At<'_>, found: &mut Found, pending: &mut Pending) {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in find)"
    let Ok(read) = std::fs::read_dir(at.dir) else {
        found.cannot_read(at.dir);
        return;
    };
    let listing = Listing::of(read.map(|entry| entry.and_then(|entry| Entry::of(&entry))));
    visit(walk, at, listing, found, pending);
}

/// What a listing of the directory `at` means: it is a work tree root when it
/// holds `.git`, and its subdirectories that may be entered go to `pending`. A
/// directory that was only partly listed is neither: it is reported unreadable
/// and the walk goes no further there. Blocks.
fn visit(walk: &Walk<'_>, at: &At<'_>, listing: Listing, found: &mut Found, pending: &mut Pending) {
    if !listing.complete {
        found.cannot_read(at.dir);
        return;
    }
    for unnamed in &listing.unnamed {
        found.cannot_read(unnamed);
    }
    if listing.is_work_tree {
        match at.dir.to_str().map(WorkspaceKey::new) {
            Some(Ok(key)) => {
                found.keys.insert(key);
            }
            Some(Err(_)) | None => found.cannot_read(at.dir),
        }
    }
    if at.level >= DISCOVERY_DEPTH {
        return;
    }
    let below_work_tree = at.below_work_tree || listing.is_work_tree;
    let mut subdirs = listing.subdirs;
    subdirs.sort();
    for (name, path) in subdirs.into_iter().rev() {
        let skipped = NEVER_ENTERED.contains(&name.as_str())
            || (below_work_tree && walk.skip.iter().any(|dir| dir.as_str() == name));
        if skipped {
            continue;
        }
        // A place the operating system protects is not entered, nor looked
        // into: it is out of the walk by rule, not a failure, so it is passed
        // over and not called unreadable. Only a place whose standing cannot
        // be told (the home not known) is unreadable.
        match entrance_of(walk.protection, &path) {
            Entrance::Open => {}
            Entrance::Protected(_) => continue,
            Entrance::HomeUnknown => {
                found.cannot_read(&path);
                continue;
            }
        }
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in find)"
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.dev() == walk.device => {
                pending.push((path, at.level + 1, below_work_tree));
            }
            Ok(_) => {}
            Err(_) => found.cannot_read(&path),
        }
    }
}

/// Everything `find` does. Blocks.
fn find_blocking(roots: &[ScanDir], skip: &[ArtifactDir], protection: &Protection) -> Discovery {
    let protection = canonical_protection(protection);
    let mut found = Found::default();
    for root in roots {
        walk_root(root, skip, &protection, &mut found);
    }
    Discovery {
        found: found.keys.into_iter().collect(),
        unreadable: found.unreadable,
        roots: WalkedRoots::Walked(found.roots),
    }
}

impl WorkspaceFinder for FsWorkspaces {
    async fn find(
        &self,
        roots: &[ScanDir],
        skip: &[ArtifactDir],
        protection: &Protection,
    ) -> Discovery {
        let (roots_owned, skip_owned) = (roots.to_vec(), skip.to_vec());
        let guarded = protection.clone();
        let walked =
            tokio::task::spawn_blocking(move || find_blocking(&roots_owned, &skip_owned, &guarded))
                .await;
        match walked {
            Ok(discovery) => discovery,
            Err(error) => {
                tracing::warn!(%error, "looking for work trees did not finish");
                Discovery {
                    found: Vec::new(),
                    unreadable: roots.to_vec(),
                    roots: WalkedRoots::Walked(
                        roots
                            .iter()
                            .map(|root| RootWalk::Unreadable {
                                written: root.clone(),
                                canonical: None,
                            })
                            .collect(),
                    ),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt as _;

    use super::*;

    fn entry(name: &str, is_dir: bool) -> io::Result<Entry> {
        Ok(Entry {
            name: OsString::from(name),
            path: Path::new("/r/d").join(name),
            is_dir,
        })
    }

    fn failed() -> io::Result<Entry> {
        Err(io::Error::other("an entry that could not be read"))
    }

    fn walked(listing: Listing) -> (Found, Pending) {
        let walk = Walk {
            device: 0,
            skip: &[],
            protection: &Protection::NoPlaces,
        };
        let at = At {
            dir: Path::new("/r/d"),
            level: 1,
            below_work_tree: false,
        };
        let (mut found, mut pending) = (Found::default(), Vec::new());
        visit(&walk, &at, listing, &mut found, &mut pending);
        (found, pending)
    }

    fn unreadable(found: &Found) -> Vec<&str> {
        found.unreadable.iter().map(ScanDir::as_str).collect()
    }

    /// The listing of a directory that failed half way is deterministic here
    /// only through the entries: a real directory is not made to fail on
    /// demand.
    #[test]
    fn a_directory_that_was_only_partly_listed_is_unreadable_and_neither_found_nor_entered() {
        let listing = Listing::of([entry(".git", true), entry("src", true), failed()]);
        assert!(listing.is_work_tree, "the mark was seen");
        assert!(!listing.complete);

        let (found, pending) = walked(listing);

        assert!(found.keys.is_empty(), "not a work tree that was found");
        assert!(pending.is_empty(), "not gone into");
        assert_eq!(unreadable(&found), ["/r/d"]);
    }

    #[test]
    fn a_directory_listed_whole_is_a_work_tree_when_it_holds_the_mark_whatever_the_mark_is() {
        for mark_is_dir in [true, false] {
            let listing = Listing::of([entry(".git", mark_is_dir)]);
            assert!(listing.complete);

            let (found, _) = walked(listing);

            let keys: Vec<_> = found.keys.iter().map(WorkspaceKey::as_str).collect();
            assert_eq!(keys, ["/r/d"], "a mark that is a directory: {mark_is_dir}");
            assert!(found.unreadable.is_empty());
        }
    }

    #[test]
    fn a_subdirectory_whose_name_is_not_text_is_unreadable_and_the_directory_is_still_found() {
        let odd = OsString::from_vec(vec![b'x', 0xff]);
        let listing = Listing::of([
            entry(".git", true),
            Ok(Entry {
                path: Path::new("/r/d").join(&odd),
                name: odd,
                is_dir: true,
            }),
        ]);
        assert!(listing.complete, "every entry was read");

        let (found, pending) = walked(listing);

        assert_eq!(found.keys.len(), 1, "the directory itself is a work tree");
        assert!(pending.is_empty(), "nothing with a name to go into");
        assert_eq!(
            found.unreadable.len(),
            1,
            "the odd one is named as far as it can be"
        );
    }
}
