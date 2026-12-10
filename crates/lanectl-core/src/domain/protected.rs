//! The places a walk of the disk does not enter, and the one judgement that
//! says which directory is one.
//!
//! ```text
//!   the caller ──Protection::standing_of(path)──> Standing     by components, no file is touched
//!        Unguarded            this platform has no such place
//!        HomeUnknown          the home is not known, so no path can be placed against it
//!        Apart                not at or under the home
//!        Below(names)         at or under the home: the names below it, in order (none: the home itself)
//!
//!   entrance(&Standing) ──> Entrance
//!        Open                 a walk may look in it
//!        Protected(place)     a place the operating system keeps for the user's own files
//!        HomeUnknown          it cannot be told: a walk does not look in it
//! ```
//!
//! # Invariants
//!
//! - [`entrance`] is the one place that says a directory is not to be entered.
//!   Every walk of the disk (the reclaim of space, the search of a workspace
//!   for the places of its recipes, the search of the roots for work trees) and the
//!   check of the settings ask it with a [`Standing`] before they enter a
//!   directory, the one they start at included, and keep no list of names of
//!   their own. Entering one of these places makes the operating system ask
//!   the user for access, which a background cleaning must never do.
//! - A directory is protected when it is a protected place or lies inside one,
//!   so a scan root inside `Documents` is protected as `Documents` is. A name
//!   is compared without regard to the case of ASCII letters, because the
//!   volumes the places are on are case-insensitive by default, and a root
//!   spelt `documents` is the same place.
//! - What cannot be told is not open: with the home unknown, [`entrance`] says
//!   so ([`Entrance::HomeUnknown`]) and never [`Entrance::Open`].
//! - This module touches no file and reads no variable: the home is a value
//!   the adapter gives ([`Protection`]), and whether the platform has such
//!   places at all is the adapter's choice of that value
//!   ([`Protection::NoPlaces`]). The settings carry the value to each use case,
//!   and a use case hands it to the port that walks.

use core::fmt;
use std::path::{Component, Path};

use crate::domain::ids::InvalidName;

/// The home directory of the user, as the adapter learned it: absolute, and
/// spelt the way the paths of a walk are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeDir(String);

impl HomeDir {
    /// Wraps the home directory as the adapter spelt it.
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "home directory",
            });
        }
        Ok(Self(raw))
    }

    /// The home directory as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HomeDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a walk of the disk must keep out of on this machine, as the adapter
/// found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protection {
    /// This platform has no place a walk must keep out of.
    NoPlaces,
    /// The places are below this home directory.
    InHome(HomeDir),
    /// The platform has such places, but where the home directory is could not
    /// be learned, so none of them can be placed.
    HomeUnknown,
}

/// Where a path stands against the home directory, as the caller compared them
/// by components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// The platform has no protected place.
    Unguarded,
    /// The home is not known.
    HomeUnknown,
    /// Not at or under the home.
    Apart,
    /// At or under the home: the names below it, in order. None is the home
    /// itself.
    Below(Vec<String>),
}

impl Protection {
    /// Where `path` stands. It compares by components and touches no file, so
    /// `/home/me2` is not under `/home/me`. A component that is not text cannot
    /// be the name of a protected place and is kept as it reads lossily.
    pub fn standing_of(&self, path: &Path) -> Standing {
        match self {
            Self::NoPlaces => Standing::Unguarded,
            Self::HomeUnknown => Standing::HomeUnknown,
            Self::InHome(home) => match path.strip_prefix(home.as_str()) {
                Ok(below) => Standing::Below(below.components().filter_map(name_of).collect()),
                Err(_) => Standing::Apart,
            },
        }
    }

    /// Whether a protected place lies strictly below `path`, so that taking
    /// `path` whole would take it: compared by components, as
    /// [`Protection::standing_of`] does, with no file touched. With the home
    /// not known it cannot be told, and that is a yes.
    pub fn holds_place_below(&self, path: &Path) -> bool {
        match self.standing_of(path) {
            Standing::Unguarded | Standing::Apart => false,
            Standing::HomeUnknown => true,
            Standing::Below(names) => ProtectedPlace::ALL.into_iter().any(|place| {
                let wanted = place.path();
                wanted.len() > names.len()
                    && names
                        .iter()
                        .zip(wanted)
                        .all(|(name, wanted)| name.eq_ignore_ascii_case(wanted))
            }),
        }
    }
}

/// The name a component adds below the home. A `..` is kept, so that a path
/// that goes through a protected place and out of it again is still taken to go
/// through it.
fn name_of(component: Component<'_>) -> Option<String> {
    match component {
        Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
        Component::ParentDir => Some("..".to_owned()),
        Component::Prefix(_) | Component::RootDir | Component::CurDir => None,
    }
}

/// A place the operating system keeps for the user's own files, and asks the
/// user to allow before a program reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProtectedPlace {
    /// `Desktop` in the home.
    Desktop,
    /// `Documents` in the home.
    Documents,
    /// `Downloads` in the home.
    Downloads,
    /// `Pictures` in the home.
    Pictures,
    /// `Movies` in the home.
    Movies,
    /// `Music` in the home.
    Music,
    /// `Public` in the home.
    Public,
    /// `Library/Mobile Documents`: the cloud drive's files.
    MobileDocuments,
    /// `Library/CloudStorage`: the files of the cloud providers.
    CloudStorage,
    /// `Library/Mail`.
    Mail,
    /// `Library/Messages`.
    Messages,
    /// `Library/Safari`.
    Safari,
    /// `Library/Calendars`.
    Calendars,
    /// `Library/Containers`.
    Containers,
    /// `Library/Group Containers`.
    GroupContainers,
    /// `Library/Application Support/AddressBook`.
    AddressBook,
    /// `Library/Photos`.
    Photos,
}

impl ProtectedPlace {
    /// Every protected place.
    pub const ALL: [Self; 17] = [
        Self::Desktop,
        Self::Documents,
        Self::Downloads,
        Self::Pictures,
        Self::Movies,
        Self::Music,
        Self::Public,
        Self::MobileDocuments,
        Self::CloudStorage,
        Self::Mail,
        Self::Messages,
        Self::Safari,
        Self::Calendars,
        Self::Containers,
        Self::GroupContainers,
        Self::AddressBook,
        Self::Photos,
    ];

    /// The names that make the path of the place below the home: the one table
    /// of where each place is.
    pub const fn path(self) -> &'static [&'static str] {
        match self {
            Self::Desktop => &["Desktop"],
            Self::Documents => &["Documents"],
            Self::Downloads => &["Downloads"],
            Self::Pictures => &["Pictures"],
            Self::Movies => &["Movies"],
            Self::Music => &["Music"],
            Self::Public => &["Public"],
            Self::MobileDocuments => &["Library", "Mobile Documents"],
            Self::CloudStorage => &["Library", "CloudStorage"],
            Self::Mail => &["Library", "Mail"],
            Self::Messages => &["Library", "Messages"],
            Self::Safari => &["Library", "Safari"],
            Self::Calendars => &["Library", "Calendars"],
            Self::Containers => &["Library", "Containers"],
            Self::GroupContainers => &["Library", "Group Containers"],
            Self::AddressBook => &["Library", "Application Support", "AddressBook"],
            Self::Photos => &["Library", "Photos"],
        }
    }
}

impl fmt::Display for ProtectedPlace {
    /// The path of the place below the home, with `/` between the names.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.path().join("/"))
    }
}

/// The protected place `names` (below the home) is or lies inside, if any.
fn place_of(names: &[String]) -> Option<ProtectedPlace> {
    ProtectedPlace::ALL.into_iter().find(|place| {
        let path = place.path();
        names.len() >= path.len()
            && path
                .iter()
                .zip(names)
                .all(|(wanted, name)| name.eq_ignore_ascii_case(wanted))
    })
}

/// Whether a walk of the disk may enter a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entrance {
    /// It may.
    Open,
    /// It is, or lies inside, this protected place: it is not entered.
    Protected(ProtectedPlace),
    /// The home is not known, so it cannot be told: it is not entered.
    HomeUnknown,
}

/// Whether a directory standing as `standing` may be entered: the one judgement
/// of the places a walk of the disk keeps out of.
pub fn entrance(standing: &Standing) -> Entrance {
    match standing {
        Standing::Unguarded | Standing::Apart => Entrance::Open,
        Standing::HomeUnknown => Entrance::HomeUnknown,
        Standing::Below(names) => match place_of(names) {
            Some(place) => Entrance::Protected(place),
            None => Entrance::Open,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Protection {
        Protection::InHome(HomeDir::new("/home/me").unwrap())
    }

    fn judged(protection: &Protection, path: &str) -> Entrance {
        entrance(&protection.standing_of(Path::new(path)))
    }

    #[test]
    fn a_home_is_not_empty() {
        assert!(HomeDir::new("").is_err());
        assert_eq!(HomeDir::new("/home/me").unwrap().to_string(), "/home/me");
    }

    #[test]
    fn every_place_of_the_table_is_protected_with_what_lies_inside_it() {
        for place in ProtectedPlace::ALL {
            let at = format!("/home/me/{place}");
            assert_eq!(judged(&home(), &at), Entrance::Protected(place), "{at}");
            let inside = format!("{at}/deeper/still");
            assert_eq!(
                judged(&home(), &inside),
                Entrance::Protected(place),
                "{inside}"
            );
        }
    }

    #[test]
    fn a_place_is_told_by_its_name_whatever_the_case_of_its_letters() {
        assert_eq!(
            judged(&home(), "/home/me/documents"),
            Entrance::Protected(ProtectedPlace::Documents)
        );
        assert_eq!(
            judged(
                &home(),
                "/home/me/LIBRARY/application support/addressbook/x"
            ),
            Entrance::Protected(ProtectedPlace::AddressBook)
        );
    }

    #[test]
    fn what_is_beside_a_place_or_above_it_is_open() {
        for path in [
            "/home/me",
            "/home/me/projects",
            "/home/me/projects/Documents",
            "/home/me/Library",
            "/home/me/Library/Caches",
            "/home/me/Library/Application Support",
            "/home/me/Library/Application Support/Code",
            "/home/me/Documents2",
            "/home",
            "/",
        ] {
            assert_eq!(judged(&home(), path), Entrance::Open, "{path}");
        }
    }

    #[test]
    fn a_place_above_a_protected_place_holds_it_and_one_beside_it_does_not() {
        let home = home();
        for path in ["/home/me", "/home/me/Library", "/home/me/library"] {
            assert!(home.holds_place_below(Path::new(path)), "{path}");
        }
        for path in [
            "/home/me/Documents",
            "/home/me/Library/Caches/x",
            "/home/me/projects/a/target",
            "/srv",
        ] {
            assert!(!home.holds_place_below(Path::new(path)), "{path}");
        }
        assert!(!Protection::NoPlaces.holds_place_below(Path::new("/home/me")));
        assert!(Protection::HomeUnknown.holds_place_below(Path::new("/x")));
    }

    #[test]
    fn a_directory_of_another_home_with_the_same_name_is_open() {
        // The text of the home is the start of this path, but the home is not
        // a directory above it.
        let served = Protection::InHome(HomeDir::new("/srv/me").unwrap());
        assert_eq!(judged(&served, "/srv/me2/Documents"), Entrance::Open);
        assert_eq!(judged(&home(), "/srv/Documents"), Entrance::Open);
    }

    #[test]
    fn a_path_that_goes_through_a_place_and_out_of_it_is_still_protected() {
        assert_eq!(
            judged(&home(), "/home/me/Documents/../projects"),
            Entrance::Protected(ProtectedPlace::Documents)
        );
    }

    #[test]
    fn a_platform_without_such_places_opens_everything() {
        assert_eq!(
            judged(&Protection::NoPlaces, "/home/me/Documents"),
            Entrance::Open
        );
    }

    #[test]
    fn with_the_home_unknown_nothing_is_open() {
        assert_eq!(
            judged(&Protection::HomeUnknown, "/anywhere"),
            Entrance::HomeUnknown
        );
    }

    #[test]
    fn a_place_is_named_by_its_path_below_the_home() {
        assert_eq!(ProtectedPlace::Documents.to_string(), "Documents");
        assert_eq!(
            ProtectedPlace::AddressBook.to_string(),
            "Library/Application Support/AddressBook"
        );
    }
}
