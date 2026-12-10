//! The removal of an occupant of the disk, by file descriptor: what the
//! adapter of the reclaim of space ([`SpaceFs`](super::space_fs::SpaceFs))
//! removes with.
//!
//! It lives in the `infra` module, so it is built with the `infra` feature that
//! pulls in `nix` (the calls are `openat`, `fstatat`, `unlinkat` and `Dir`), and
//! it is for Unix only, like the rest of the file system adapters.
//!
//! ```text
//!   remove_parts(frees, parts)  (frees: the directory the occupant lies in; parts: its name)
//!        open_frees_at(frees) canonicalize: not the text ─> Moved, fewer than three parts ─> TooShallow,
//!                             not a directory ─> NotADirectory; not there ─> Absent
//!                             stat(canonical) ─ open(O_DIRECTORY | O_NOFOLLOW) ─ fstat: (dev, ino) differ ─> Moved
//!        each part but the last, openat(dirfd, part, O_DIRECTORY | O_NOFOLLOW):
//!                             not there ─> Absent; a link (ELOOP, or a link when ENOTDIR) ─> Refused(Link { part })
//!                             fstat: another device than frees ─> Refused(OtherVolume { part })
//!        the last part, fstatat(dirfd, name, AT_SYMLINK_NOFOLLOW):
//!                             not there ─> Absent; a link ─> Refused(Link); another device ─> Refused(OtherVolume)
//!                             a file (or anything that is not a directory) ─> unlinkat(.., 0)
//!                             a directory ─> remove_tree, then unlinkat(.., AT_REMOVEDIR)
//!   remove_tree(parent, name)  an explicit stack of directories (no recursion), each opened with
//!                              openat(O_DIRECTORY | O_NOFOLLOW): the names are read first, in full, and
//!                              then looked at one by one with fstatat(AT_SYMLINK_NOFOLLOW):
//!                              a file or a link ─> unlinkat(.., 0)     (a link is removed, never followed)
//!                              a directory on the same device ─> goes on the stack
//!                              a directory on another device ─> left, and its parents with it (KeptMount)
//!                              when a directory has no directory left in it: unlinkat(.., AT_REMOVEDIR);
//!                              ENOTEMPTY is allowed only for a directory that holds a kept mount
//! ```
//!
//! # Invariants
//!
//! - Nothing is ever followed. Every directory is opened relative to the
//!   descriptor of the one above it with `O_NOFOLLOW`, every name is looked at
//!   with `AT_SYMLINK_NOFOLLOW`, and every removal is an `unlinkat` relative to
//!   that descriptor, so a part of the path that is replaced by a link while the
//!   walk goes on is not followed: the open fails, or the link itself is
//!   removed. Only the directory the removal starts from is opened by path.
//! - Nothing is removed on another device than the one the removal starts from
//!   (a mount point is left and counted; the directories that hold it are left
//!   too, since they cannot be empty), and nothing is removed above or beside
//!   the entry.
//! - A directory is read before anything in it is unlinked: its names are
//!   collected in full, then removed, so a directory is not changed under the
//!   reading of it (some systems skip entries when a directory is changed while
//!   it is read).
//! - `ENOTEMPTY` is not an answer to ignore: it is allowed for a directory that
//!   holds a mount that was kept, and for no other. For any other directory it
//!   is [`RemovalFailure::NotEmptied`] (someone wrote into it meanwhile).
//! - A walk stops at [`MAX_DEPTH`] levels: a deeper tree is
//!   [`RemovalFailure::TooDeep`] (what was removed stays removed). The
//!   descriptors of one removal are the chain of directories from the entry down
//!   to the one that is being worked on, one for each level, plus the one that
//!   reads it, plus the sweep's directory and the part it is looked at from.
//!
//! # Limits
//!
//! - **TOCTOU on the directory the sweep frees space on.** Only that directory
//!   is opened by a path. The path is made canonical and compared with its text
//!   (a parent that became a link is [`EntryRefusal::Moved`]), looked at with
//!   `stat`, opened with `O_NOFOLLOW`, and the `(device, inode)` of what was
//!   opened is compared with the `stat` made before it. A parent that is
//!   replaced by a link between the canonical path and the open is seen by that
//!   comparison, but not one that is replaced and put back; that is the best
//!   that opening by path can do. Everything inside the directory is by
//!   descriptor, so the window is closed for what is below it. Every item opens
//!   it again, so a change between two items is seen by the next.
//! - **Descriptors.** `MAX_DEPTH` is 64: macOS has a soft limit of 256 open
//!   files (`ulimit -n`; a daemon started by launchd has the same), and the
//!   daemon itself holds a database, sockets and the pipes of its children, so a
//!   removal that holds one descriptor for each level and a few more must stay a
//!   fraction of that. A real cache is a few dozen levels deep at the most
//!   (`node_modules` nests deeper, but a sweep names the directory above it, and
//!   64 levels of it is far beyond what npm writes). Running out of descriptors
//!   anyway (`EMFILE`, `ENFILE`) is [`RemovalFailure::NoDescriptors`], not a
//!   crash.
//! - **A directory the process may not write into** (a Go module cache is
//!   read-only on purpose) is [`RemovalFailure::PermissionDenied`]. The adapter
//!   does not change a mode to remove it.
//! - **A race** that turns a directory into a file or a link between the
//!   reading of its parent and the opening of it is [`RemovalFailure::Other`]:
//!   what was removed stays removed and the item ends there.
//!
//! # Note on `nix::dir::Dir`
//!
//! `Dir::from_fd` takes the descriptor and closes it when the `Dir` is dropped,
//! and its iterator includes `.` and `..`. A directory is therefore read through
//! a handle of its own, opened with `openat(dirfd, ".")` (an open file
//! description of its own, not a `dup`, so the read position is not shared),
//! `.` and `..` are skipped, and the handle is dropped as soon as the names are
//! collected. What stays open is the chain of the parent descriptors, which
//! `unlinkat` needs for the children.
//!
//! # Errors
//!
//! None are returned: what the file system said is an [`ItemOutcome`], which
//! the adapter of the reclaim turns into the domain's
//! [`RemovalOutcome`](crate::domain::space::RemovalOutcome).

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use nix::dir::Dir;
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, open, openat};
use nix::sys::stat::{FileStat, Mode, SFlag, fstat, fstatat, stat};
use nix::unistd::{UnlinkatFlags, unlinkat};

/// Why the directory a removal starts from, or a part below it, was not gone
/// into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EntryRefusal {
    /// The path is not where it was written: a part of it is a link.
    Moved,
    /// It is not a directory.
    NotADirectory,
    /// It has fewer than [`MIN_PARTS`] parts.
    TooShallow,
    /// A part is a link, and is not followed.
    Link {
        /// The part.
        part: String,
    },
    /// A part is on another device.
    OtherVolume {
        /// The part.
        part: String,
    },
    /// It could not be looked at.
    Unreadable,
}

/// Why the removal of something that was allowed failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum RemovalFailure {
    /// The file system refused a removal.
    PermissionDenied,
    /// Something was in use.
    Busy,
    /// The tree is deeper than [`MAX_DEPTH`].
    TooDeep,
    /// The process ran out of descriptors.
    NoDescriptors,
    /// A directory was not empty when it was to be removed.
    NotEmptied,
    /// Any other failure.
    Other,
}

/// What one removal came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ItemOutcome {
    /// It is gone, but for the mounts that were left in it.
    Removed {
        /// How many mounts were left.
        kept_mounts: u32,
    },
    /// There was nothing to remove.
    Absent,
    /// It was not gone into.
    Refused(EntryRefusal),
    /// It was gone into and failed part way.
    Failed(RemovalFailure),
}

/// How many parts the directory a removal starts from has at least
/// (`/Users/me/work` has three, `/Users/me` has two): nothing is removed
/// directly in a directory so near the top.
const MIN_PARTS: usize = 3;

/// Whether `path` has at least [`MIN_PARTS`] parts (the root `/` is not a
/// part).
fn deep_enough(path: &Path) -> bool {
    path.components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .count()
        >= MIN_PARTS
}

/// The directory a removal starts from, canonical.
struct Root {
    path: PathBuf,
}

/// How many levels of directories one removal goes down: the directory of the
/// entry is the first. See the module doc for why it is 64.
pub(super) const MAX_DEPTH: usize = 64;

/// How a directory is opened: never a link, never anything but a directory.
fn dir_flags() -> OFlag {
    OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC
}

/// What a name is, from `fstatat` of it without following a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    Dir,
    File,
    Link,
    Other,
}

fn node_of(found: &FileStat) -> Node {
    let kind = SFlag::from_bits_truncate(found.st_mode) & SFlag::S_IFMT;
    if kind == SFlag::S_IFDIR {
        Node::Dir
    } else if kind == SFlag::S_IFLNK {
        Node::Link
    } else if kind == SFlag::S_IFREG {
        Node::File
    } else {
        Node::Other
    }
}

/// Whether two looks are at the same file.
fn same_file(first: &FileStat, second: &FileStat) -> bool {
    first.st_dev == second.st_dev && first.st_ino == second.st_ino
}

/// What an item came to before it is an outcome: the directory refused it, or
/// the file system failed it.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Refused(EntryRefusal),
    Failed(RemovalFailure),
    /// There is nothing (any more) to remove.
    Absent,
}

/// What the file system said, as a failure of an item once it was allowed.
fn failure_of(errno: Errno) -> RemovalFailure {
    match errno {
        Errno::EACCES | Errno::EPERM => RemovalFailure::PermissionDenied,
        Errno::EBUSY | Errno::ETXTBSY => RemovalFailure::Busy,
        Errno::EMFILE | Errno::ENFILE => RemovalFailure::NoDescriptors,
        Errno::ENOTEMPTY => RemovalFailure::NotEmptied,
        _ => RemovalFailure::Other,
    }
}

/// The directory a sweep frees space on, opened and checked.
struct Frees {
    fd: OwnedFd,
    found: FileStat,
}

/// Opens the directory the removal starts from, once the path is what it was
/// written as (canonical), deep enough and a directory, and what was opened is
/// what `stat` saw. `Ok(None)` when it is not there. Blocks.
fn open_frees_at(frees: &str) -> Result<Option<Frees>, EntryRefusal> {
    let path = PathBuf::from(frees);
    if !path.is_absolute() {
        return Err(EntryRefusal::Unreadable);
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    let resolved = match std::fs::canonicalize(&path) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(EntryRefusal::Unreadable),
    };
    if resolved != path {
        return Err(EntryRefusal::Moved);
    }
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in the port methods)"
    match std::fs::metadata(&resolved) {
        // arch-lint: allow(no-sync-io) reason="is_dir of Metadata already read; no I/O"
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(EntryRefusal::NotADirectory),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(EntryRefusal::Unreadable),
    }
    if !deep_enough(&resolved) {
        return Err(EntryRefusal::TooShallow);
    }
    let root = Root { path: resolved };
    let before = match stat(root.path.as_path()) {
        Ok(before) => before,
        Err(Errno::ENOENT) => return Ok(None),
        Err(_) => return Err(EntryRefusal::Unreadable),
    };
    let fd = match open(root.path.as_path(), dir_flags(), Mode::empty()) {
        Ok(fd) => fd,
        // A part of the path became a link, or the directory something else,
        // between the check and the open.
        Err(Errno::ELOOP | Errno::ENOENT) => return Err(EntryRefusal::Moved),
        Err(Errno::ENOTDIR) => return Err(EntryRefusal::NotADirectory),
        Err(_) => return Err(EntryRefusal::Unreadable),
    };
    let found = fstat(&fd).map_err(|_| EntryRefusal::Unreadable)?;
    if !same_file(&before, &found) {
        return Err(EntryRefusal::Moved);
    }
    Ok(Some(Frees { fd, found }))
}

/// The path of plain names `parts` below the directory `frees` (an absolute
/// path, written as its canonical form) removed, by the same walk as a sweep's
/// entry: the reclaim of space removes an occupant this way, as the one name
/// below the directory it lies in. A part that is not one plain name is
/// refused. Blocks.
pub(super) fn remove_parts(frees: &str, parts: &[&str]) -> ItemOutcome {
    let plain =
        |part: &&str| !part.is_empty() && *part != "." && *part != ".." && !part.contains('/');
    if !parts.iter().all(plain) {
        return ItemOutcome::Refused(EntryRefusal::Unreadable);
    }
    let frees = match open_frees_at(frees) {
        Ok(Some(frees)) => frees,
        Ok(None) => return ItemOutcome::Absent,
        Err(refusal) => return ItemOutcome::Refused(refusal),
    };
    match remove_below(&frees, parts) {
        Ok(mounts) => ItemOutcome::Removed {
            kept_mounts: mounts,
        },
        Err(Stop::Absent) => ItemOutcome::Absent,
        Err(Stop::Refused(refusal)) => ItemOutcome::Refused(refusal),
        Err(Stop::Failed(failure)) => ItemOutcome::Failed(failure),
    }
}

/// Walks the parts of `entry` down from `frees`, and removes the last. The
/// number of mounts that were left.
fn remove_below(frees: &Frees, parts: &[&str]) -> Result<u32, Stop> {
    let Some((last, ways)) = parts.split_last() else {
        return Err(Stop::Absent);
    };
    let mut held: Option<OwnedFd> = None;
    for part in ways {
        let current = held.as_ref().map_or_else(|| frees.fd.as_fd(), AsFd::as_fd);
        let next = open_part(current, part, frees)?;
        held = Some(next);
    }
    let parent = held.as_ref().map_or_else(|| frees.fd.as_fd(), AsFd::as_fd);
    let found = match fstatat(parent, *last, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(found) => found,
        Err(Errno::ENOENT | Errno::ENOTDIR) => return Err(Stop::Absent),
        Err(Errno::EMFILE | Errno::ENFILE) => {
            return Err(Stop::Failed(RemovalFailure::NoDescriptors));
        }
        Err(_) => return Err(Stop::Refused(EntryRefusal::Unreadable)),
    };
    match node_of(&found) {
        Node::Link => Err(Stop::Refused(EntryRefusal::Link {
            part: (*last).to_owned(),
        })),
        _ if found.st_dev != frees.found.st_dev => Err(Stop::Refused(EntryRefusal::OtherVolume {
            part: (*last).to_owned(),
        })),
        Node::File | Node::Other => match unlinkat(parent, *last, UnlinkatFlags::NoRemoveDir) {
            Ok(()) => Ok(0),
            Err(Errno::ENOENT) => Err(Stop::Absent),
            Err(errno) => Err(Stop::Failed(failure_of(errno))),
        },
        Node::Dir => {
            let name = CString::new(*last).map_err(|_| Stop::Refused(EntryRefusal::Unreadable))?;
            let subtree = remove_tree(parent, &name, &frees.found)?;
            Ok(match subtree {
                Subtree::Emptied => 0,
                Subtree::KeptMount { mounts } => mounts,
            })
        }
    }
}

/// Opens one part on the way to an entry, as a directory of the same device.
fn open_part(parent: BorrowedFd<'_>, part: &str, frees: &Frees) -> Result<OwnedFd, Stop> {
    let fd = match openat(parent, part, dir_flags(), Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Err(Stop::Absent),
        Err(Errno::ELOOP) => {
            return Err(Stop::Refused(EntryRefusal::Link {
                part: part.to_owned(),
            }));
        }
        // Some systems answer `ENOTDIR` for a link opened as a directory
        // without following it: look at what it is.
        Err(Errno::ENOTDIR) => {
            return match fstatat(parent, part, AtFlags::AT_SYMLINK_NOFOLLOW) {
                Ok(found) if node_of(&found) == Node::Link => {
                    Err(Stop::Refused(EntryRefusal::Link {
                        part: part.to_owned(),
                    }))
                }
                // A file where a directory was to be: nothing below it.
                Ok(_) | Err(Errno::ENOENT) => Err(Stop::Absent),
                Err(_) => Err(Stop::Refused(EntryRefusal::Unreadable)),
            };
        }
        Err(Errno::EMFILE | Errno::ENFILE) => {
            return Err(Stop::Failed(RemovalFailure::NoDescriptors));
        }
        Err(_) => return Err(Stop::Refused(EntryRefusal::Unreadable)),
    };
    let found = fstat(&fd).map_err(|_| Stop::Refused(EntryRefusal::Unreadable))?;
    if found.st_dev != frees.found.st_dev {
        return Err(Stop::Refused(EntryRefusal::OtherVolume {
            part: part.to_owned(),
        }));
    }
    Ok(fd)
}

/// What became of a directory that was removed with what is below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subtree {
    /// It is gone.
    Emptied,
    /// It, or one below it, holds a mount that was left, so the directories
    /// above that stay.
    KeptMount {
        /// How many mounts were left in it.
        mounts: u32,
    },
}

/// A directory of the walk: opened, its names read, the files in it removed.
struct Frame {
    /// The directory, open: the parent of what is removed in it.
    fd: OwnedFd,
    /// Its name in the directory above (for the `unlinkat` that removes it).
    name: CString,
    /// The directories in it that are still to be gone into.
    dirs: Vec<CString>,
    /// How many mounts were left in it.
    mounts: u32,
    /// Whether one was: it cannot be empty.
    kept: bool,
}

/// What opening a directory of the walk came to.
enum Opened {
    Frame(Frame),
    /// It is on another device: left alone.
    OtherDevice,
    /// It was gone by the time it was opened.
    Gone,
}

/// Opens `name` in `parent`, reads its names, removes the files and links in
/// it, and says which directories are left to go into.
fn open_frame(parent: BorrowedFd<'_>, name: &CStr, device: &FileStat) -> Result<Opened, Stop> {
    let fd = match openat(parent, name, dir_flags(), Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Ok(Opened::Gone),
        // It was replaced by a file or a link since it was read.
        Err(Errno::ELOOP | Errno::ENOTDIR) => return Err(Stop::Failed(RemovalFailure::Other)),
        Err(errno) => return Err(Stop::Failed(failure_of(errno))),
    };
    let found = fstat(&fd).map_err(|errno| Stop::Failed(failure_of(errno)))?;
    if found.st_dev != device.st_dev {
        return Ok(Opened::OtherDevice);
    }
    let names = read_names(&fd).map_err(|errno| Stop::Failed(failure_of(errno)))?;
    let mut dirs = Vec::new();
    for child in names {
        let seen = match fstatat(&fd, child.as_c_str(), AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(seen) => seen,
            Err(Errno::ENOENT) => continue,
            Err(errno) => return Err(Stop::Failed(failure_of(errno))),
        };
        if node_of(&seen) == Node::Dir {
            dirs.push(child);
            continue;
        }
        match unlinkat(&fd, child.as_c_str(), UnlinkatFlags::NoRemoveDir) {
            Ok(()) | Err(Errno::ENOENT) => {}
            Err(errno) => return Err(Stop::Failed(failure_of(errno))),
        }
    }
    // The first to be gone into is the first read.
    dirs.reverse();
    Ok(Opened::Frame(Frame {
        fd,
        name: name.to_owned(),
        dirs,
        mounts: 0,
        kept: false,
    }))
}

/// The names in a directory, all of them, read through a handle of its own and
/// closed (see the module doc). `.` and `..` are not in it.
fn read_names(dir: &OwnedFd) -> Result<Vec<CString>, Errno> {
    let mut reader = Dir::openat(dir, ".", dir_flags(), Mode::empty())?;
    let mut names = Vec::new();
    for entry in reader.iter() {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

/// Removes the directory `name` in `parent` with everything below it, going
/// down with an explicit stack of at most [`MAX_DEPTH`] directories, and not
/// across a device.
fn remove_tree(parent: BorrowedFd<'_>, name: &CStr, device: &FileStat) -> Result<Subtree, Stop> {
    let mut stack: Vec<Frame> = Vec::new();
    match open_frame(parent, name, device)? {
        Opened::Frame(frame) => stack.push(frame),
        Opened::OtherDevice => {
            return Err(Stop::Refused(EntryRefusal::OtherVolume {
                part: name.to_string_lossy().into_owned(),
            }));
        }
        Opened::Gone => return Err(Stop::Absent),
    }
    loop {
        let depth = stack.len();
        let Some(top) = stack.last_mut() else {
            // Not reached: the last frame returns below.
            return Ok(Subtree::Emptied);
        };
        if let Some(child) = top.dirs.pop() {
            if depth >= MAX_DEPTH {
                return Err(Stop::Failed(RemovalFailure::TooDeep));
            }
            let opened = open_frame(top.fd.as_fd(), child.as_c_str(), device)?;
            match opened {
                Opened::Frame(frame) => stack.push(frame),
                Opened::OtherDevice => {
                    top.mounts = top.mounts.saturating_add(1);
                    top.kept = true;
                }
                Opened::Gone => {}
            }
            continue;
        }
        // Nothing below it is left to go into: it is removed from the one above.
        let Some(done) = stack.pop() else {
            return Ok(Subtree::Emptied);
        };
        let above = stack.last().map(|frame| frame.fd.as_fd());
        let removed = unlinkat(
            above.unwrap_or(parent),
            done.name.as_c_str(),
            UnlinkatFlags::RemoveDir,
        );
        let kept = match removed {
            Ok(()) | Err(Errno::ENOENT) => false,
            Err(Errno::ENOTEMPTY) if done.kept => true,
            Err(errno) => return Err(Stop::Failed(failure_of(errno))),
        };
        match stack.last_mut() {
            Some(above) => {
                above.mounts = above.mounts.saturating_add(done.mounts);
                above.kept |= kept;
            }
            None if kept => {
                return Ok(Subtree::KeptMount {
                    mounts: done.mounts,
                });
            }
            None => return Ok(Subtree::Emptied),
        }
    }
}

#[cfg(test)]
mod tests;
