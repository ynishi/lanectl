//! Where something is on the disk, as a value: an absolute path of plain names.
//!
//! ```text
//!   Location::new(path)     absolute, no `.` or `..`  ──> Location (written the same way every time)
//!   a.contains(b)           by components: `/a/b` contains `/a/b/c`, not `/a/bc`
//!   a.overlaps(b)           one contains the other
//!   a.child(name)           one plain name below
//! ```
//!
//! # Invariants
//!
//! - A [`Location`] is absolute and has no `.` or `..` part, so two spellings
//!   of one place that differ only by a trailing separator or a doubled one are
//!   one value. What it leads to (a link, another device) is the adapter's: no
//!   file is touched here.
//! - Paths are compared by components, never by text.

use core::fmt;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Why a path was refused as a [`Location`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidLocation {
    /// The path is not absolute.
    #[error("{path:?} is not an absolute path")]
    NotAbsolute {
        /// The path as given.
        path: String,
    },
    /// The path has a `.` or `..` part.
    #[error("{path:?} has a `.` or `..` part")]
    NotPlain {
        /// The path as given.
        path: String,
    },
    /// A name to add below a location is not one plain name.
    #[error("{name:?} is not one plain name")]
    NotAName {
        /// The name as given.
        name: String,
    },
}

/// An absolute path of plain names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Location(PathBuf);

impl Location {
    /// The location of `path`, written the same way every time.
    ///
    /// # Errors
    ///
    /// [`InvalidLocation::NotAbsolute`] for a relative path,
    /// [`InvalidLocation::NotPlain`] for one with a `.` or `..` part.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, InvalidLocation> {
        let path = path.into();
        if !path.has_root() {
            return Err(InvalidLocation::NotAbsolute {
                path: path.to_string_lossy().into_owned(),
            });
        }
        if path
            .components()
            .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
        {
            return Err(InvalidLocation::NotPlain {
                path: path.to_string_lossy().into_owned(),
            });
        }
        Ok(Self(path.components().collect()))
    }

    /// The path.
    pub fn as_path(&self) -> &Path {
        &self.0
    }

    /// Whether `other` is this location or lies below it, by components.
    pub fn contains(&self, other: &Self) -> bool {
        other.0.starts_with(&self.0)
    }

    /// Whether one of the two contains the other.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.contains(other) || other.contains(self)
    }

    /// The last name of the path; `None` for the root of the file system.
    pub fn name(&self) -> Option<String> {
        self.0
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    }

    /// The plain names of the path, in order (the root is not a name). A name
    /// that is not text is kept as it reads lossily.
    pub fn parts(&self) -> Vec<String> {
        self.0
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
                Component::Prefix(_)
                | Component::RootDir
                | Component::CurDir
                | Component::ParentDir => None,
            })
            .collect()
    }

    /// The location one name below this one.
    ///
    /// # Errors
    ///
    /// [`InvalidLocation::NotAName`] when `name` is empty, `.`, `..` or holds
    /// a separator.
    pub fn child(&self, name: &str) -> Result<Self, InvalidLocation> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(InvalidLocation::NotAName {
                name: name.to_owned(),
            });
        }
        Ok(Self(self.0.join(name)))
    }

    /// The location this one lies directly in; `None` for the root of the file
    /// system.
    pub fn parent(&self) -> Option<Self> {
        self.0.parent().map(|parent| Self(parent.to_path_buf()))
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0.display(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Location {
        Location::new(text).unwrap()
    }

    #[test]
    fn a_location_is_absolute_and_plain() {
        assert!(matches!(
            Location::new("relative/x"),
            Err(InvalidLocation::NotAbsolute { .. })
        ));
        assert!(matches!(
            Location::new("/a/../b"),
            Err(InvalidLocation::NotPlain { .. })
        ));
        assert_eq!(at("/a//b/"), at("/a/b"));
    }

    #[test]
    fn containment_is_by_components() {
        assert!(at("/a/b").contains(&at("/a/b/c")));
        assert!(at("/a/b").contains(&at("/a/b")));
        assert!(!at("/a/b").contains(&at("/a/bc")));
        assert!(at("/a/b/c").overlaps(&at("/a/b")));
        assert!(!at("/a/x").overlaps(&at("/a/y")));
    }

    #[test]
    fn a_child_is_one_plain_name() {
        assert_eq!(at("/a").child("b").unwrap(), at("/a/b"));
        assert!(at("/a").child("b/c").is_err());
        assert!(at("/a").child("..").is_err());
        assert_eq!(at("/a/b").parent(), Some(at("/a")));
        assert_eq!(at("/a/b").name().as_deref(), Some("b"));
        assert_eq!(at("/a/b").parts(), vec!["a".to_owned(), "b".to_owned()]);
    }
}
