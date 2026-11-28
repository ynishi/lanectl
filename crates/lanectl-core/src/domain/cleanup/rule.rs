//! What may be removed from a workspace as build output, and how a directory
//! found there is judged (rules R-C6 and R-C7).
//!
//! ```text
//!   Recipe ──artifacts──> ArtifactRule { dir, beside, cachedir_tag }
//!
//!   the file system adapter looks at <workspace>/<dir> and reports
//!        ArtifactCandidate { rule, marker, form, tag }
//!
//!   ArtifactRule::select(&candidate) ──> Selection
//!        form Absent                                    ──> Skip(Absent)       nothing to do
//!        form Unreadable | Redirected | Elsewhere       ──> Skip(the form)
//!        form Plain, marker Missing                     ──> Skip(MarkerMissing)
//!        form Plain, marker Found, tag Missing          ──> Skip(TagMissing)
//!        form Plain, marker Found, tag Valid | NotAsked ──> Remove
//! ```
//!
//! # Invariants
//!
//! - Only a directory a recipe names is ever a candidate, and a rule names one
//!   directory by a single name ([`ArtifactDir`]): no separator, not `.` or
//!   `..`. A rule cannot name a path, so it cannot reach beyond the directory
//!   the workspace holds, and it can never name the workspace itself.
//! - A rule has at least one marker pattern. A directory is removed only when a
//!   marker stands beside it, so a rule that lists none could never remove
//!   anything and is refused instead of kept as a rule that looks as if it did.
//! - [`ArtifactRule::select`] is the one place that decides what is removed.
//!   What a directory is (a plain directory, a link, on another volume, there at
//!   all) and whether its marker and tag are there are facts the file system
//!   adapter reports; the domain does not see a path.
//! - Only a plain directory with its marker, and with a valid tag when the rule
//!   asks for one, is removed. Every other directory is kept, with the reason.
//!
//! # Errors
//!
//! [`InvalidArtifactRule`] names what is wrong with the directory name or the
//! marker patterns written in the settings.

use thiserror::Error;

use crate::domain::ids::RecipeName;

/// Why a rule for build output was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidArtifactRule {
    /// The directory name was empty.
    #[error("the directory name must not be empty")]
    EmptyDir,
    /// The directory name was `.`, `..` or held a path separator or a NUL.
    #[error("{dir:?} is not the name of one directory: no separator, and not `.` or `..`")]
    NotOneName {
        /// The refused name.
        dir: String,
    },
    /// The rule lists no marker pattern.
    #[error("a rule needs at least one marker pattern in `beside`")]
    NoMarker,
    /// A marker pattern was empty or held a path separator or a NUL.
    #[error("{pattern:?} is not a file name pattern: it is empty, or holds a separator")]
    BadMarker {
        /// The refused pattern.
        pattern: String,
    },
}

/// The name of one directory a recipe's build writes its output to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArtifactDir(String);

impl ArtifactDir {
    /// Checks `raw` as the name of one directory and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidArtifactRule::EmptyDir`] for an empty name;
    /// [`InvalidArtifactRule::NotOneName`] for `.`, `..` or a name holding `/`,
    /// `\` or a NUL.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidArtifactRule> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidArtifactRule::EmptyDir);
        }
        let separator = |c: char| matches!(c, '/' | '\\' | '\0');
        if raw == "." || raw == ".." || raw.chars().any(separator) {
            return Err(InvalidArtifactRule::NotOneName { dir: raw });
        }
        Ok(Self(raw))
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for ArtifactDir {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A directory a recipe's build writes output to, and what must stand beside
/// it for it to be removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRule {
    dir: ArtifactDir,
    beside: Vec<String>,
    cachedir_tag: bool,
}

impl ArtifactRule {
    /// A rule for the directory `dir` of a workspace.
    ///
    /// `beside` lists file name patterns (`*` matches any run of characters, as
    /// in a recipe's `detect`); the directory is removed only when a file
    /// matching one of them stands in the workspace beside it. With
    /// `cachedir_tag` the directory must also hold a valid `CACHEDIR.TAG`.
    ///
    /// # Errors
    ///
    /// [`InvalidArtifactRule`] when `dir` is not the name of one directory, when
    /// `beside` is empty, or when a pattern is empty or holds a separator.
    pub fn new(
        dir: impl Into<String>,
        beside: Vec<String>,
        cachedir_tag: bool,
    ) -> Result<Self, InvalidArtifactRule> {
        let dir = ArtifactDir::new(dir)?;
        if beside.is_empty() {
            return Err(InvalidArtifactRule::NoMarker);
        }
        let bad = |pattern: &String| {
            pattern.is_empty() || pattern.chars().any(|c| matches!(c, '/' | '\\' | '\0'))
        };
        if let Some(pattern) = beside.iter().find(|pattern| bad(pattern)) {
            return Err(InvalidArtifactRule::BadMarker {
                pattern: pattern.clone(),
            });
        }
        Ok(Self {
            dir,
            beside,
            cachedir_tag,
        })
    }

    /// The directory.
    pub fn dir(&self) -> &ArtifactDir {
        &self.dir
    }

    /// The marker file name patterns, as written.
    pub fn beside(&self) -> &[String] {
        &self.beside
    }

    /// Whether the directory must hold a valid `CACHEDIR.TAG`.
    pub fn cachedir_tag(&self) -> bool {
        self.cachedir_tag
    }
}

/// Whether a file matching one of the rule's marker patterns stands directly in
/// the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerState {
    /// One does.
    Found,
    /// None does.
    Missing,
}

/// What the adapter found at `<workspace>/<dir>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// A real directory on the volume the workspace is on.
    Plain,
    /// A symbolic link, or anything that is not a real directory: it may lead
    /// somewhere else, so it is not removed.
    Redirected,
    /// A directory on another volume than the workspace: a mount point.
    Elsewhere,
    /// Nothing is there.
    Absent,
    /// It could not be looked at.
    Unreadable,
}

/// Whether the directory holds a valid `CACHEDIR.TAG`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagState {
    /// A regular file `CACHEDIR.TAG` that starts with the signature.
    Valid,
    /// The rule asks for one and there is none, or it is not valid.
    Missing,
    /// The rule does not ask for one.
    NotAsked,
}

/// What the adapter reports about one rule's directory in one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactCandidate {
    /// The recipe that names the directory and the directory.
    pub rule: (RecipeName, ArtifactDir),
    /// Whether a marker stands beside it.
    pub marker: MarkerState,
    /// What it is.
    pub form: Form,
    /// Whether it holds a valid tag.
    pub tag: TagState,
}

/// Why a directory is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// It is not there, so there is nothing to do. This is not a problem.
    Absent,
    /// It could not be looked at.
    Unreadable,
    /// It is a link or not a real directory.
    Redirected,
    /// It is on another volume than the workspace.
    Elsewhere,
    /// No marker stands beside it.
    MarkerMissing,
    /// The rule asks for a `CACHEDIR.TAG` and there is no valid one.
    TagMissing,
}

/// What to do with one candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// Remove the directory.
    Remove,
    /// Leave it, for this reason.
    Skip(SkipReason),
}

impl ArtifactRule {
    /// Decides what is removed of one candidate (rule R-C6).
    pub fn select(candidate: &ArtifactCandidate) -> Selection {
        match candidate.form {
            Form::Absent => Selection::Skip(SkipReason::Absent),
            Form::Unreadable => Selection::Skip(SkipReason::Unreadable),
            Form::Redirected => Selection::Skip(SkipReason::Redirected),
            Form::Elsewhere => Selection::Skip(SkipReason::Elsewhere),
            Form::Plain => match (candidate.marker, candidate.tag) {
                (MarkerState::Missing, _) => Selection::Skip(SkipReason::MarkerMissing),
                (MarkerState::Found, TagState::Missing) => Selection::Skip(SkipReason::TagMissing),
                (MarkerState::Found, TagState::Valid | TagState::NotAsked) => Selection::Remove,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::recipe_name;

    fn candidate(marker: MarkerState, form: Form, tag: TagState) -> ArtifactCandidate {
        ArtifactCandidate {
            rule: (recipe_name("cargo"), ArtifactDir::new("target").unwrap()),
            marker,
            form,
            tag,
        }
    }

    const MARKERS: [MarkerState; 2] = [MarkerState::Found, MarkerState::Missing];
    const TAGS: [TagState; 3] = [TagState::Valid, TagState::Missing, TagState::NotAsked];

    #[test]
    fn only_a_plain_directory_with_its_marker_and_a_good_tag_is_removed() {
        for marker in MARKERS {
            for tag in TAGS {
                let selection = ArtifactRule::select(&candidate(marker, Form::Plain, tag));
                let expected = match (marker, tag) {
                    (MarkerState::Missing, _) => Selection::Skip(SkipReason::MarkerMissing),
                    (MarkerState::Found, TagState::Missing) => {
                        Selection::Skip(SkipReason::TagMissing)
                    }
                    (MarkerState::Found, _) => Selection::Remove,
                };
                assert_eq!(selection, expected, "{marker:?} {tag:?}");
            }
        }
    }

    #[test]
    fn a_directory_that_is_not_plain_is_kept_whatever_its_marker_and_tag() {
        let cases = [
            (Form::Redirected, SkipReason::Redirected),
            (Form::Elsewhere, SkipReason::Elsewhere),
            (Form::Unreadable, SkipReason::Unreadable),
            (Form::Absent, SkipReason::Absent),
        ];
        for (form, reason) in cases {
            for marker in MARKERS {
                for tag in TAGS {
                    let selection = ArtifactRule::select(&candidate(marker, form, tag));
                    assert_eq!(selection, Selection::Skip(reason), "{marker:?} {tag:?}");
                }
            }
        }
    }

    #[test]
    fn a_directory_is_one_name_and_never_a_path_or_a_dot() {
        assert!(ArtifactDir::new("target").is_ok());
        assert!(ArtifactDir::new(".gradle").is_ok());
        assert_eq!(ArtifactDir::new(""), Err(InvalidArtifactRule::EmptyDir));
        for bad in [".", "..", "a/b", "/abs", "../x", "a\\b", "nul\0", "target/"] {
            assert!(
                matches!(
                    ArtifactDir::new(bad),
                    Err(InvalidArtifactRule::NotOneName { .. })
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_rule_needs_a_marker_and_each_marker_is_a_file_name_pattern() {
        let markers = |list: &[&str]| list.iter().map(|m| (*m).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            ArtifactRule::new("target", Vec::new(), true),
            Err(InvalidArtifactRule::NoMarker)
        );
        for bad in ["", "a/Cargo.toml", "..\\x"] {
            assert!(
                matches!(
                    ArtifactRule::new("target", markers(&[bad]), true),
                    Err(InvalidArtifactRule::BadMarker { .. })
                ),
                "{bad:?}"
            );
        }
        let rule = ArtifactRule::new("target", markers(&["Cargo.toml", "*.toml"]), true).unwrap();
        assert_eq!(rule.dir().as_str(), "target");
        assert_eq!(rule.beside(), ["Cargo.toml", "*.toml"]);
        assert!(rule.cachedir_tag());
    }
}
