//! What the adapter found when it walked the disk, as values.

use core::fmt;
use core::num::NonZeroU16;

use thiserror::Error;

use crate::domain::health::Bytes;
use crate::domain::ids::InvalidName;
use crate::domain::time::Timestamp;

/// A directory the census starts its walk from: absolute, spelled the way a
/// keep is (no trailing separator, no `.`). The entry makes the spelling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CensusRoot(String);

impl CensusRoot {
    /// Wraps a root the entry has made absolute and written the same way
    /// every time.
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "census root",
            });
        }
        Ok(Self(raw))
    }

    /// The root as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CensusRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A directory the adapter reports, as text. The domain compares it for
/// equality and nothing else: which directory lies in which is what the
/// adapter says ([`TopDir::parent`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct DirPath(String);

impl DirPath {
    /// Wraps the path of a directory as the adapter spelled it.
    ///
    /// # Errors
    ///
    /// [`InvalidName::Empty`] when `raw` is empty.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidName::Empty {
                kind: "census directory",
            });
        }
        Ok(Self(raw))
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DirPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why the terms of a census were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidCensusTerms {
    /// `min_size` was zero: every directory would be reported.
    #[error("the smallest size to report must be more than zero")]
    MinSizeZero,
    /// `min_growth` was zero: a directory would be reported again at every
    /// census.
    #[error("the growth that is reported again must be more than zero")]
    MinGrowthZero,
}

/// How many directories the census lists and what is worth reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CensusTerms {
    top: NonZeroU16,
    min_size: Bytes,
    min_growth: Bytes,
}

impl CensusTerms {
    /// The terms of a census.
    ///
    /// # Errors
    ///
    /// [`InvalidCensusTerms`] when `min_size` or `min_growth` is zero.
    pub fn new(
        top: NonZeroU16,
        min_size: Bytes,
        min_growth: Bytes,
    ) -> Result<Self, InvalidCensusTerms> {
        if min_size.get() == 0 {
            return Err(InvalidCensusTerms::MinSizeZero);
        }
        if min_growth.get() == 0 {
            return Err(InvalidCensusTerms::MinGrowthZero);
        }
        Ok(Self {
            top,
            min_size,
            min_growth,
        })
    }

    /// How many of the largest directories are listed.
    pub const fn top(&self) -> NonZeroU16 {
        self.top
    }

    /// What remains of a directory below this size is not reported.
    pub const fn min_size(&self) -> Bytes {
        self.min_size
    }

    /// A reported directory is reported again when what is unaccounted in it
    /// grew this much since it was last reported.
    pub const fn min_growth(&self) -> Bytes {
        self.min_growth
    }
}

/// A directory the census lists, with its size and where it lies in the forest
/// of the listed directories.
///
/// A snapshot an older version kept may carry a `placement` of each directory
/// (where it stood against a ledger of holdings, which is gone): serde passes
/// over it, so such a snapshot is still read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct TopDir {
    /// The directory.
    pub dir: DirPath,
    /// What it takes (blocks, links not followed).
    pub size: Bytes,
    /// The nearest listed directory it lies in.
    pub parent: Option<DirPath>,
}

/// What the adapter found of a directory that was reported before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum DirState {
    /// It is there.
    Present,
    /// It is not there any more.
    Gone,
    /// It could not be looked at.
    Unreadable,
}

/// Why the census did not look at a directory, or did not look at all of it.
/// None of these is a read that failed: the census chose not to look, and that
/// is a different thing from [`Snapshot::unreadable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum WithheldWhy {
    /// The directory is a place the operating system protects (see
    /// [`entrance`](super::entrance)): it was not entered, and nothing in it is
    /// counted.
    Protected,
    /// A listed directory that has a protected place in it or below it: its size
    /// leaves what is in that place out.
    ShortOfProtected,
    /// The home directory is not known, so a scan root could not be told apart
    /// from a protected place: it was not walked.
    HomeUnknown,
}

/// A directory the census did not look at, or not at all of, and why.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Withheld {
    /// The directory.
    pub dir: DirPath,
    /// Why.
    pub why: WithheldWhy,
}

/// One walk of the disk.
///
/// A snapshot an older version kept may carry a `held` field (the sizes of the
/// roots of a ledger of holdings, which is gone): serde passes over it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Snapshot {
    /// When the walk was made.
    pub at: Timestamp,
    /// The largest directories, each with the nearest listed directory it lies
    /// in.
    pub top: Vec<TopDir>,
    /// Directories the adapter could not read all of: it tried, and a read
    /// failed.
    pub unreadable: Vec<DirPath>,
    /// Directories the adapter did not look at, or not at all of, because the
    /// census must not enter them; each with its reason, which is not that a
    /// read failed.
    pub withheld: Vec<Withheld>,
    /// What the adapter found of each directory already reported (the
    /// application asks for them).
    pub reported: Vec<(DirPath, DirState)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_and_a_directory_are_not_empty() {
        assert!(CensusRoot::new("").is_err());
        assert!(DirPath::new("").is_err());
        assert_eq!(CensusRoot::new("/a").unwrap().to_string(), "/a");
        assert_eq!(DirPath::new("/a/b").unwrap().as_str(), "/a/b");
    }

    #[test]
    fn terms_need_a_size_and_a_growth_above_zero() {
        let top = NonZeroU16::new(30).unwrap();
        assert_eq!(
            CensusTerms::new(top, Bytes::new(0), Bytes::new(1)),
            Err(InvalidCensusTerms::MinSizeZero)
        );
        assert_eq!(
            CensusTerms::new(top, Bytes::new(1), Bytes::new(0)),
            Err(InvalidCensusTerms::MinGrowthZero)
        );
        let terms = CensusTerms::new(top, Bytes::new(2), Bytes::new(1)).unwrap();
        assert_eq!(
            (terms.top(), terms.min_size(), terms.min_growth()),
            (top, Bytes::new(2), Bytes::new(1))
        );
    }
}
