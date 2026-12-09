//! The volumes of a container engine that the ledger names.

use core::fmt;

use thiserror::Error;

/// The longest name of a volume.
const VOLUME_MAX_LEN: usize = 255;

/// Why a text was refused as the name of a volume.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidContainerVolume {
    /// The text was empty.
    #[error("a volume name must not be empty")]
    Empty,
    /// The text was longer than 255 characters.
    #[error(
        "a volume name is {len} characters long; at most {} are allowed",
        VOLUME_MAX_LEN
    )]
    TooLong {
        /// The length of the rejected text.
        len: usize,
    },
    /// The text held a character outside ASCII letters, digits, `_`, `.`, `-`.
    #[error(
        "a volume name contains {found:?}; only ASCII letters, digits, '_', '.' and '-' are allowed"
    )]
    BadChar {
        /// The first character that is not allowed.
        found: char,
    },
    /// The first character was not a letter or a digit, so the engine could
    /// read the name as an option.
    #[error("a volume name must begin with an ASCII letter or digit, not {found:?}")]
    BadFirst {
        /// The first character.
        found: char,
    },
}

/// A volume of a container engine, named in the ledger. 1 to 255 of ASCII
/// letters, digits, `_`, `.` and `-`, the first a letter or a digit: never read
/// as an option by the program it is given to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ContainerVolume(String);

impl ContainerVolume {
    /// Checks `raw` and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidContainerVolume`] when `raw` is empty, longer than 255
    /// characters, holds a character outside ASCII letters, digits, `_`, `.`
    /// and `-`, or does not begin with a letter or a digit.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidContainerVolume> {
        let raw = raw.into();
        let Some(first) = raw.chars().next() else {
            return Err(InvalidContainerVolume::Empty);
        };
        if let Some(found) = raw
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
        {
            return Err(InvalidContainerVolume::BadChar { found });
        }
        if !first.is_ascii_alphanumeric() {
            return Err(InvalidContainerVolume::BadFirst { found: first });
        }
        // Every character is ASCII here, so the byte length is the length.
        if raw.len() > VOLUME_MAX_LEN {
            return Err(InvalidContainerVolume::TooLong { len: raw.len() });
        }
        Ok(Self(raw))
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContainerVolume {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a list of volumes was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InvalidVolumes {
    /// The list was empty.
    Empty,
    /// A volume was named twice.
    Twice(ContainerVolume),
}

/// One or more volumes, each once.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Volumes(Vec<ContainerVolume>);

impl Volumes {
    /// The volumes of a list: not empty, each once. Built only by
    /// [`Holding::from_parts`](super::Holding::from_parts).
    pub(super) fn of(volumes: Vec<ContainerVolume>) -> Result<Self, InvalidVolumes> {
        if volumes.is_empty() {
            return Err(InvalidVolumes::Empty);
        }
        for (at, volume) in volumes.iter().enumerate() {
            if volumes.iter().skip(at + 1).any(|other| other == volume) {
                return Err(InvalidVolumes::Twice(volume.clone()));
            }
        }
        Ok(Self(volumes))
    }

    /// The volumes, in the order written.
    pub fn as_slice(&self) -> &[ContainerVolume] {
        &self.0
    }

    /// The volumes, in the order written.
    pub fn iter(&self) -> impl Iterator<Item = &ContainerVolume> {
        self.0.iter()
    }

    /// Splits the volumes by what a container uses now: the ones that are not
    /// in use, and the ones that are (both in the order written). `None` when
    /// every volume is in use. Used by
    /// [`plan_reclaim`](super::plan_reclaim) alone.
    pub(super) fn apart_from(
        &self,
        in_use: &[ContainerVolume],
    ) -> Option<(Volumes, Vec<ContainerVolume>)> {
        let (held, free): (Vec<_>, Vec<_>) = self
            .0
            .iter()
            .cloned()
            .partition(|volume| in_use.contains(volume));
        if free.is_empty() {
            None
        } else {
            Some((Self(free), held))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(raw: &str) -> ContainerVolume {
        ContainerVolume::new(raw).unwrap()
    }

    #[test]
    fn a_volume_name_is_never_read_as_an_option() {
        assert_eq!(ContainerVolume::new(""), Err(InvalidContainerVolume::Empty));
        assert_eq!(
            ContainerVolume::new("-rf"),
            Err(InvalidContainerVolume::BadFirst { found: '-' })
        );
        assert_eq!(
            ContainerVolume::new("a/b"),
            Err(InvalidContainerVolume::BadChar { found: '/' })
        );
        assert_eq!(
            ContainerVolume::new("a b"),
            Err(InvalidContainerVolume::BadChar { found: ' ' })
        );
        assert_eq!(
            ContainerVolume::new("a".repeat(256)),
            Err(InvalidContainerVolume::TooLong { len: 256 })
        );
    }

    #[test]
    fn the_names_of_real_volumes_are_taken() {
        assert_eq!(
            volume("lanectl-verify-target").as_str(),
            "lanectl-verify-target"
        );
        assert_eq!(volume("a.b_c").to_string(), "a.b_c");
        assert_eq!(volume(&"a".repeat(255)).as_str().len(), 255);
    }

    #[test]
    fn volumes_are_not_empty_and_each_is_named_once() {
        assert_eq!(Volumes::of(Vec::new()), Err(InvalidVolumes::Empty));
        assert_eq!(
            Volumes::of(vec![volume("a"), volume("b"), volume("a")]),
            Err(InvalidVolumes::Twice(volume("a")))
        );
        let volumes = Volumes::of(vec![volume("a"), volume("b")]).unwrap();
        assert_eq!(volumes.as_slice(), [volume("a"), volume("b")]);
        assert_eq!(volumes.iter().count(), 2);
    }

    #[test]
    fn volumes_are_split_by_what_is_in_use() {
        let volumes = Volumes::of(vec![volume("a"), volume("b")]).unwrap();
        assert_eq!(
            volumes.apart_from(&[volume("a")]),
            Some((Volumes::of(vec![volume("b")]).unwrap(), vec![volume("a")]))
        );
        assert_eq!(volumes.apart_from(&[volume("a"), volume("b")]), None);
        assert_eq!(volumes.apart_from(&[]), Some((volumes.clone(), Vec::new())));
        assert_eq!(
            volumes.apart_from(&[volume("c")]),
            Some((volumes.clone(), Vec::new()))
        );
    }
}
