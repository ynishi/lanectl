//! Whether the place the store lives in can be read by its owner only, and
//! making it so.
//!
//! ```text
//!   look(state dir, database)      the directory, the database, its -wal and -shm (the ones that are there)
//!        owner, me, mode ──Placement::of──> Private | Loose | NotOwner        (a pure function of three numbers)
//!        Placement::together(each)  NotOwner if any is, else Loose if any is, else Private
//!   settle(items, chmod)
//!        Private  ──> Placed::Private
//!        NotOwner ──> Placed::Withheld(NotOwner)             nothing is changed
//!        Loose    ──> tighten(items, chmod) ──┬─ Done ──────> Placed::Private        (a line in the log says so)
//!                                             └─ Failed ────> Placed::Withheld(CouldNotTighten)
//!                                                              (a line in the log says which path and why)
//! ```
//!
//! # Invariants
//!
//! - It is for a daemon that is about to record the settings it runs with, and
//!   is never done for another command: `status`, `run` and the rest leave the
//!   mode of a place that is there as it is. A place made new is made private
//!   when it is made (the state directory by [`assemble`](super::assemble()),
//!   the database by the store), so this has only places that were there before.
//! - A place is private when it is owned by the user that runs this process and
//!   no bit of the group or others is set. A directory is made 0700 and a file
//!   0600. What belongs to another user is never changed.
//! - The decision for the whole is [`Placement::together`] and nowhere else:
//!   one place that is not the user's makes the whole [`Placement::NotOwner`],
//!   else one that is loose makes it [`Placement::Loose`].
//! - What the operating system does is given as a function ([`tighten`] and
//!   [`settle`] take the one that changes a mode), so a test makes it fail.
//! - It does not follow a failure into silence: a path that cannot be looked at
//!   or changed is [`Tightened::Failed`] with the path and the error as they were.
//!
//! # Errors
//!
//! [`Tightened::Failed`] carries the path and the [`io::Error`] of the step that
//! failed. Nothing here fails the command: the daemon starts either way.

use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use crate::domain::watch::Withheld;

/// The mode of a directory that only its owner may use.
pub const DIR_MODE: u32 = 0o700;

/// The mode of a file that only its owner may read and write.
pub const FILE_MODE: u32 = 0o600;

/// The bits of a mode that give the group or others any access.
const OTHERS: u32 = 0o077;

/// Whether a place can be read by its owner only, and is the owner's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// It is the user's, and nobody else has any access to it.
    Private,
    /// It is the user's, and the group or others have some access to it.
    Loose,
    /// It belongs to another user.
    NotOwner,
}

impl Placement {
    /// The placement of a place owned by `owner` (a user id), with `mode`, for
    /// the user `me`. Another owner is [`Placement::NotOwner`] whatever the mode
    /// is; the user's own place is [`Placement::Loose`] when any bit of the group
    /// or of others is set.
    pub fn of(owner: u32, me: u32, mode: u32) -> Self {
        if owner != me {
            Self::NotOwner
        } else if mode & OTHERS != 0 {
            Self::Loose
        } else {
            Self::Private
        }
    }

    /// The placement of several places taken as one: [`Placement::NotOwner`] if
    /// any is, else [`Placement::Loose`] if any is, else [`Placement::Private`]
    /// (also for none).
    pub fn together(parts: impl IntoIterator<Item = Self>) -> Self {
        parts
            .into_iter()
            .fold(Self::Private, |whole, part| match (whole, part) {
                (Self::NotOwner, _) | (_, Self::NotOwner) => Self::NotOwner,
                (Self::Loose, _) | (_, Self::Loose) => Self::Loose,
                (Self::Private, Self::Private) => Self::Private,
            })
    }
}

/// A directory or a file; which mode is the private one for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A directory.
    Dir,
    /// A file.
    File,
}

impl Kind {
    fn private_mode(self) -> u32 {
        match self {
            Self::Dir => DIR_MODE,
            Self::File => FILE_MODE,
        }
    }
}

/// One place that was looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Where it is.
    pub path: PathBuf,
    /// A directory or a file.
    pub kind: Kind,
    /// Whether it is private to the user.
    pub placement: Placement,
}

/// How an attempt to make the loose places private ended.
#[derive(Debug)]
pub enum Tightened {
    /// Every place that was loose is private now.
    Done,
    /// A place could not be looked at or changed; the ones after it were not
    /// tried.
    Failed {
        /// The place.
        path: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
}

/// What a daemon may do about recording its settings, as the places say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    /// The places are private to the user (they were, or they were made so).
    Private,
    /// They are not, and could not be made so: nothing is recorded, for this
    /// reason.
    Withheld(Withheld),
    /// The places were not looked at: the command is not the daemon and
    /// opens no store.
    NotChecked,
}

/// The state of the place `path`, or `None` when there is nothing there.
///
/// # Errors
///
/// The error of the operating system when the place exists and cannot be looked
/// at.
pub fn look(path: &Path, kind: Kind, me: u32) -> io::Result<Option<Item>> {
    // arch-lint: allow(no-sync-io) reason="called on the blocking pool by assemble"
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(Some(Item {
            path: path.to_path_buf(),
            kind,
            placement: Placement::of(metadata.uid(), me, metadata.permissions().mode()),
        })),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Makes every loose place of `items` private with `chmod` (its arguments are
/// the path and the mode to set), stopping at the first that fails. A place
/// that is not loose is not touched.
pub fn tighten(items: &[Item], chmod: impl Fn(&Path, u32) -> io::Result<()>) -> Tightened {
    for item in items
        .iter()
        .filter(|item| item.placement == Placement::Loose)
    {
        if let Err(source) = chmod(&item.path, item.kind.private_mode()) {
            return Tightened::Failed {
                path: item.path.clone(),
                source,
            };
        }
    }
    Tightened::Done
}

/// Decides what may be recorded for `items`, and makes the loose places private
/// when that is the way to it. Says in the log what it did; the answer is the
/// value.
pub fn settle(items: &[Item], chmod: impl Fn(&Path, u32) -> io::Result<()>) -> Placed {
    match Placement::together(items.iter().map(|item| item.placement)) {
        Placement::Private => Placed::Private,
        Placement::NotOwner => {
            tracing::warn!(
                "the state directory or the store belongs to another user: the daemon does not \
                 record its settings"
            );
            Placed::Withheld(Withheld::NotOwner)
        }
        Placement::Loose => match tighten(items, chmod) {
            Tightened::Done => {
                let paths: Vec<String> = items
                    .iter()
                    .filter(|item| item.placement == Placement::Loose)
                    .map(|item| item.path.display().to_string())
                    .collect();
                tracing::info!(
                    paths = paths.join(", "),
                    "made private: they could be read by others"
                );
                Placed::Private
            }
            Tightened::Failed { path, source } => {
                tracing::warn!(
                    path = %path.display(),
                    error = %source,
                    "could not make the state directory or the store private: the daemon does not \
                     record its settings"
                );
                Placed::Withheld(Withheld::CouldNotTighten)
            }
        },
    }
}

/// Sets the mode of `path`.
///
/// # Errors
///
/// The error of the operating system.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    // arch-lint: allow(no-sync-io) reason="called on the blocking pool by assemble"
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const ME: u32 = 501;

    fn item(name: &str, kind: Kind, placement: Placement) -> Item {
        Item {
            path: PathBuf::from(format!("/abs/path/{name}")),
            kind,
            placement,
        }
    }

    #[test]
    fn a_place_of_the_user_that_nobody_else_can_use_is_private() {
        assert_eq!(Placement::of(ME, ME, 0o700), Placement::Private);
        assert_eq!(Placement::of(ME, ME, 0o600), Placement::Private);
        assert_eq!(Placement::of(ME, ME, 0o100_600), Placement::Private);
    }

    #[test]
    fn a_place_of_the_user_that_the_group_or_others_can_use_is_loose() {
        for mode in [0o755, 0o644, 0o640, 0o710, 0o701, 0o602] {
            assert_eq!(Placement::of(ME, ME, mode), Placement::Loose, "{mode:o}");
        }
    }

    #[test]
    fn a_place_of_another_user_is_not_the_users_whatever_its_mode() {
        assert_eq!(Placement::of(0, ME, 0o700), Placement::NotOwner);
        assert_eq!(Placement::of(0, ME, 0o777), Placement::NotOwner);
    }

    #[test]
    fn places_together_are_not_owner_if_any_is_and_else_loose_if_any_is() {
        use Placement::{Loose, NotOwner, Private};
        assert_eq!(Placement::together([]), Private);
        assert_eq!(Placement::together([Private, Private]), Private);
        assert_eq!(Placement::together([Private, Loose, Private]), Loose);
        assert_eq!(Placement::together([Loose, NotOwner, Private]), NotOwner);
        assert_eq!(Placement::together([NotOwner, Loose]), NotOwner);
        assert_eq!(Placement::together([Loose, Loose]), Loose);
    }

    #[test]
    fn tightening_changes_only_the_loose_places_to_the_mode_of_their_kind() {
        let items = [
            item("state", Kind::Dir, Placement::Loose),
            item("lanectl.db", Kind::File, Placement::Private),
            item("lanectl.db-wal", Kind::File, Placement::Loose),
        ];
        let changed = RefCell::new(Vec::new());
        let result = tighten(&items, |path, mode| {
            changed.borrow_mut().push((path.to_path_buf(), mode));
            Ok(())
        });
        assert!(matches!(result, Tightened::Done));
        assert_eq!(
            changed.into_inner(),
            [
                (PathBuf::from("/abs/path/state"), 0o700),
                (PathBuf::from("/abs/path/lanectl.db-wal"), 0o600),
            ]
        );
    }

    #[test]
    fn a_failed_change_stops_the_tightening_and_names_the_path_and_the_error() {
        let items = [
            item("state", Kind::Dir, Placement::Loose),
            item("lanectl.db", Kind::File, Placement::Loose),
        ];
        let tried = RefCell::new(0);
        let result = tighten(&items, |_, _| {
            *tried.borrow_mut() += 1;
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        let Tightened::Failed { path, source } = result else {
            panic!("expected a failure");
        };
        assert_eq!(path, PathBuf::from("/abs/path/state"));
        assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(tried.into_inner(), 1);
    }

    #[test]
    fn settling_private_places_changes_nothing() {
        let items = [item("state", Kind::Dir, Placement::Private)];
        let placed = settle(&items, |_, _| panic!("nothing is to be changed"));
        assert_eq!(placed, Placed::Private);
    }

    #[test]
    fn settling_places_of_another_user_withholds_and_changes_nothing() {
        let items = [
            item("state", Kind::Dir, Placement::Loose),
            item("lanectl.db", Kind::File, Placement::NotOwner),
        ];
        let placed = settle(&items, |_, _| panic!("nothing is to be changed"));
        assert_eq!(placed, Placed::Withheld(Withheld::NotOwner));
    }

    #[test]
    fn settling_loose_places_makes_them_private() {
        let items = [item("state", Kind::Dir, Placement::Loose)];
        assert_eq!(settle(&items, |_, _| Ok(())), Placed::Private);
    }

    #[test]
    fn settling_loose_places_that_cannot_be_tightened_withholds_for_that_reason() {
        let items = [item("state", Kind::Dir, Placement::Loose)];
        let placed = settle(&items, |_, _| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert_eq!(placed, Placed::Withheld(Withheld::CouldNotTighten));
    }
}
