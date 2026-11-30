//! Where a process was found, and what a record of it keeps.
//!
//! ```text
//!   port locate ──> Whereabouts
//!                     At { cwd, workspace: Some(key) | None }   the directory was read
//!                     Unknown(CwdUnreadable | NotResolved | Gone | NotRead)
//!                       │ location()                    the one derivation of the
//!                       ▼                               judging value
//!                   Location  Within(key) | Outside | Unreadable | Gone
//!
//!   a sighting, and the events it makes ──> Place
//!                     Recorded(Whereabouts)   as found when the process was first seen
//!                     NotRecorded             written before places were kept
//! ```
//!
//! # Invariants
//!
//! - [`Whereabouts::location`] is the only place a [`Location`] is derived from
//!   what was found, so the working directory is read once and the judging and
//!   the record cannot disagree: `At` with a workspace is
//!   [`Location::Within`], `At` without one is [`Location::Outside`],
//!   [`NoPlace::Gone`] is [`Location::Gone`], and every other [`NoPlace`] and a
//!   [`Whereabouts::Lost`] are [`Location::Unreadable`].
//! - The reasons a place is unknown are kept apart, because they are
//!   fixed differently: the directory could not be read ([`NoPlace::CwdUnreadable`]),
//!   it was read but no path came of it ([`NoPlace::NotResolved`]), the
//!   process was gone or replaced before it was read ([`NoPlace::Gone`]), or
//!   it was never asked for because the process is below a stray
//!   ([`NoPlace::NotRead`]).
//! - A [`Cwd`] is an absolute path, as the adapter resolved it; the domain
//!   never opens it.
//! - [`Place::NotRecorded`] is not [`Whereabouts::Unknown`]: the first says no
//!   one asked, the second says that it was asked and could not be told.
//! - A [`Place`] is copied, not looked up: a sighting keeps the place of the
//!   moment it was first seen and does not change it, and an event copies the
//!   sighting's place when it is made.
//!
//! # Errors
//!
//! [`InvalidCwd`] means a path was not absolute: the adapter resolves a
//! directory before it hands it over, so this is a fault in the adapter.

use thiserror::Error;

use super::judge::Location;
use crate::domain::ids::WorkspaceKey;

/// Why a text was refused as a working directory.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a working directory must be an absolute path, got {0:?}")]
pub struct InvalidCwd(pub String);

/// The working directory of a process, an absolute path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Cwd(String);

impl Cwd {
    /// A working directory.
    ///
    /// # Errors
    ///
    /// [`InvalidCwd`] when `path` is not absolute.
    pub fn new(path: impl Into<String>) -> Result<Self, InvalidCwd> {
        let path = path.into();
        if std::path::Path::new(&path).is_absolute() {
            Ok(Self(path))
        } else {
            Err(InvalidCwd(path))
        }
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Cwd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a process could not be placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPlace {
    /// The working directory could not be read.
    CwdUnreadable,
    /// The working directory was read, and no path could be made of it.
    NotResolved,
    /// The process was gone, or another process had its id, before the
    /// directory was read.
    Gone,
    /// The guard did not read it: the process is below a stray, and the
    /// directory of a process below one is not asked for. This is not
    /// [`NoPlace::CwdUnreadable`], which says that it was asked and could not
    /// be read.
    NotRead,
}

/// Whether a process that could not be placed is known to be nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absence {
    /// The process had ended before its place was read, so it is nowhere. A
    /// process that ended writes nothing.
    Ended,
    /// The process may still be there: where it is could not be told.
    NotKnown,
}

impl NoPlace {
    /// Whether the process is known to be nowhere, the one place that decides
    /// it. Only [`NoPlace::Gone`] is [`Absence::Ended`]: the pair of the
    /// process id and the start time is not alive, so the process that was
    /// asked about has ended, also when another process has taken its id.
    pub fn absence(self) -> Absence {
        match self {
            Self::Gone => Absence::Ended,
            Self::CwdUnreadable | Self::NotResolved | Self::NotRead => Absence::NotKnown,
        }
    }
}

/// Where a process was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whereabouts {
    /// The working directory, and the innermost known workspace around it, if
    /// there is one.
    At {
        /// The directory, resolved.
        cwd: Cwd,
        /// The workspace that contains it, or `None` when it is in none.
        workspace: Option<WorkspaceKey>,
    },
    /// The working directory was read and is gone (the process sits in a
    /// directory that was removed). Only the removal worktrees asks about is
    /// told apart from [`NoPlace::NotResolved`]; for everything else it is
    /// that: [`Whereabouts::location`] gives what it gives, and a stored place
    /// is written under the name of `not_resolved`.
    Lost {
        /// The nearest ancestor of the vanished directory that still exists,
        /// resolved.
        nearest: Cwd,
        /// The innermost known workspace around `nearest`, or `None`.
        workspace: Option<WorkspaceKey>,
    },
    /// It could not be placed, for this reason.
    Unknown(NoPlace),
}

impl Whereabouts {
    /// What the judging reads: the workspace the process works in, outside
    /// every workspace, or not known.
    pub fn location(&self) -> Location {
        match self {
            Self::At {
                workspace: Some(key),
                ..
            } => Location::Within(key.clone()),
            Self::At {
                workspace: None, ..
            } => Location::Outside,
            Self::Unknown(why) => match why.absence() {
                Absence::Ended => Location::Gone,
                Absence::NotKnown => Location::Unreadable,
            },
            // As `Unknown(NotResolved)` gave: the guard and the cleanup do not
            // learn that the directory is gone.
            Self::Lost { .. } => Location::Unreadable,
        }
    }
}

/// What a record keeps of where its process was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Where it was found when the process was first seen.
    Recorded(Whereabouts),
    /// The record is older than the places: nothing was kept.
    NotRecorded,
}

/// Which of the kinds of [`Place`] a place is, the one table of the names it is
/// written under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceKind {
    /// A directory was read.
    At,
    /// The directory could not be read.
    CwdUnreadable,
    /// The directory was read and no path came of it.
    NotResolved,
    /// The process was gone or replaced before it was read.
    Gone,
    /// The directory of a process below a stray is not read.
    NotRead,
    /// The record is older than the places.
    NotRecorded,
}

impl PlaceKind {
    /// Every kind with its name, the one table the names are read from.
    pub const NAMES: &'static [(Self, &'static str)] = &[
        (Self::At, "at"),
        (Self::CwdUnreadable, "cwd_unreadable"),
        (Self::NotResolved, "not_resolved"),
        (Self::Gone, "gone"),
        (Self::NotRead, "not_read"),
        (Self::NotRecorded, "not_recorded"),
    ];

    /// The name the kind is written under.
    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, name)| name)
    }

    /// The kind a written name stands for, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(kind, _)| *kind)
    }
}

/// The column of a written place that does not fit its kind: `cwd` or
/// `workspace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MisfitColumn(pub &'static str);

impl Place {
    /// Which kind of place this is.
    pub fn kind(&self) -> PlaceKind {
        match self {
            Self::Recorded(Whereabouts::At { .. }) => PlaceKind::At,
            Self::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable)) => {
                PlaceKind::CwdUnreadable
            }
            // A lost directory is stored under the name `not_resolved`, as it
            // always was: no new shape, no migration.
            Self::Recorded(
                Whereabouts::Lost { .. } | Whereabouts::Unknown(NoPlace::NotResolved),
            ) => PlaceKind::NotResolved,
            Self::Recorded(Whereabouts::Unknown(NoPlace::Gone)) => PlaceKind::Gone,
            Self::Recorded(Whereabouts::Unknown(NoPlace::NotRead)) => PlaceKind::NotRead,
            Self::NotRecorded => PlaceKind::NotRecorded,
        }
    }

    /// The name the place is written under: `at`, `cwd_unreadable`,
    /// `not_resolved`, `gone` or `not_recorded` ([`PlaceKind::NAMES`]).
    pub fn name(&self) -> &'static str {
        self.kind().name()
    }

    /// The directory, when the place was found.
    pub fn cwd(&self) -> Option<&Cwd> {
        match self {
            Self::Recorded(Whereabouts::At { cwd, .. }) => Some(cwd),
            // Nothing of a lost place is stored: the nearest directory is
            // not the directory of the process.
            Self::Recorded(Whereabouts::Lost { .. } | Whereabouts::Unknown(_))
            | Self::NotRecorded => None,
        }
    }

    /// The workspace, when the place was found inside one.
    pub fn workspace(&self) -> Option<&WorkspaceKey> {
        match self {
            Self::Recorded(Whereabouts::At { workspace, .. }) => workspace.as_ref(),
            Self::Recorded(Whereabouts::Lost { .. } | Whereabouts::Unknown(_))
            | Self::NotRecorded => None,
        }
    }

    /// The place a kind, a directory and a workspace stand for. A directory and
    /// a workspace belong to [`PlaceKind::At`] alone, and `At` needs a
    /// directory, which must be absolute.
    ///
    /// # Errors
    ///
    /// [`MisfitColumn`] naming the column that does not fit the kind.
    pub fn from_parts(
        kind: PlaceKind,
        cwd: Option<String>,
        workspace: Option<WorkspaceKey>,
    ) -> Result<Self, MisfitColumn> {
        if kind != PlaceKind::At {
            if cwd.is_some() {
                return Err(MisfitColumn("cwd"));
            }
            if workspace.is_some() {
                return Err(MisfitColumn("workspace"));
            }
        }
        let unknown = |why| Ok(Self::Recorded(Whereabouts::Unknown(why)));
        match kind {
            PlaceKind::At => {
                let cwd = cwd
                    .and_then(|path| Cwd::new(path).ok())
                    .ok_or(MisfitColumn("cwd"))?;
                Ok(Self::Recorded(Whereabouts::At { cwd, workspace }))
            }
            PlaceKind::CwdUnreadable => unknown(NoPlace::CwdUnreadable),
            PlaceKind::NotResolved => unknown(NoPlace::NotResolved),
            PlaceKind::Gone => unknown(NoPlace::Gone),
            PlaceKind::NotRead => unknown(NoPlace::NotRead),
            PlaceKind::NotRecorded => Ok(Self::NotRecorded),
        }
    }
}

impl From<Whereabouts> for Place {
    fn from(found: Whereabouts) -> Self {
        Self::Recorded(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> WorkspaceKey {
        WorkspaceKey::new(path).unwrap()
    }

    fn at(cwd: &str, workspace: Option<&str>) -> Whereabouts {
        Whereabouts::At {
            cwd: Cwd::new(cwd).unwrap(),
            workspace: workspace.map(key),
        }
    }

    #[test]
    fn a_working_directory_is_an_absolute_path() {
        assert_eq!(Cwd::new("/opt/u").unwrap().as_str(), "/opt/u");
        assert_eq!(Cwd::new("opt/u"), Err(InvalidCwd("opt/u".to_owned())));
        assert_eq!(Cwd::new("").unwrap_err(), InvalidCwd(String::new()));
    }

    #[test]
    fn the_judging_location_is_derived_from_what_was_found() {
        assert_eq!(
            at("/opt/u/ws/crates", Some("/opt/u/ws")).location(),
            Location::Within(key("/opt/u/ws"))
        );
        assert_eq!(at("/srv/u", None).location(), Location::Outside);
    }

    #[test]
    fn only_a_process_that_was_gone_before_it_was_placed_has_ended() {
        for (why, absence) in [
            (NoPlace::CwdUnreadable, Absence::NotKnown),
            (NoPlace::NotResolved, Absence::NotKnown),
            (NoPlace::Gone, Absence::Ended),
            (NoPlace::NotRead, Absence::NotKnown),
        ] {
            assert_eq!(why.absence(), absence, "{why:?}");
        }
    }

    #[test]
    fn a_process_that_ended_is_gone_and_every_other_reason_is_unreadable() {
        for (why, location) in [
            (NoPlace::CwdUnreadable, Location::Unreadable),
            (NoPlace::NotResolved, Location::Unreadable),
            (NoPlace::Gone, Location::Gone),
            (NoPlace::NotRead, Location::Unreadable),
        ] {
            assert_eq!(Whereabouts::Unknown(why).location(), location, "{why:?}");
        }
        let lost = Whereabouts::Lost {
            nearest: Cwd::new("/opt/u").unwrap(),
            workspace: None,
        };
        assert_eq!(lost.location(), Location::Unreadable);
    }

    #[test]
    fn a_place_is_written_and_read_back_as_the_same_place() {
        let places = [
            Place::Recorded(at("/opt/u/ws", Some("/opt/u/ws"))),
            Place::Recorded(at("/srv/u", None)),
            Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable)),
            Place::Recorded(Whereabouts::Unknown(NoPlace::NotResolved)),
            Place::Recorded(Whereabouts::Unknown(NoPlace::Gone)),
            Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
            Place::NotRecorded,
        ];
        for place in places {
            let kind = PlaceKind::from_name(place.name()).unwrap();
            assert_eq!(kind, place.kind());
            let back = Place::from_parts(
                kind,
                place.cwd().map(|cwd| cwd.as_str().to_owned()),
                place.workspace().cloned(),
            );
            assert_eq!(back, Ok(place));
        }
    }

    #[test]
    fn the_names_are_one_table_and_a_name_that_is_not_in_it_is_no_kind() {
        assert_eq!(PlaceKind::from_name("elsewhere"), None);
        for (kind, name) in PlaceKind::NAMES {
            assert_eq!(PlaceKind::from_name(name), Some(*kind));
            assert_eq!(kind.name(), *name);
        }
    }

    #[test]
    fn a_column_that_does_not_fit_the_kind_is_named() {
        let ws = Some(key("/opt/u/ws"));
        let cwd = |path: &str| Some(path.to_owned());
        let misfit = |column| Err(MisfitColumn(column));
        assert_eq!(Place::from_parts(PlaceKind::At, None, None), misfit("cwd"));
        assert_eq!(
            Place::from_parts(PlaceKind::At, cwd("relative"), None),
            misfit("cwd")
        );
        for kind in [
            PlaceKind::CwdUnreadable,
            PlaceKind::NotResolved,
            PlaceKind::Gone,
            PlaceKind::NotRead,
            PlaceKind::NotRecorded,
        ] {
            assert_eq!(Place::from_parts(kind, cwd("/srv/u"), None), misfit("cwd"));
            assert_eq!(
                Place::from_parts(kind, None, ws.clone()),
                misfit("workspace")
            );
        }
    }

    #[test]
    fn not_recorded_is_not_a_place_that_could_not_be_told() {
        assert_ne!(
            Place::NotRecorded,
            Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable))
        );
        assert_eq!(Place::NotRecorded.cwd(), None);
    }
}
