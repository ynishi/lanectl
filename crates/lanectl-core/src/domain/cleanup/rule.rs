//! What may be removed from a workspace as build output, and how a directory
//! found there is judged (rules R-C6 and R-C7).
//!
//! ```text
//!   Recipe ──artifacts──> ArtifactRule { dir, beside, cachedir_tag }
//!
//!   the file system adapter looks at <workspace>/<place>/<dir> and reports
//!        ArtifactCandidate { rule, state: DirState }
//!             DirState::Plain(PlainDir { marker, tag, boundary })   only a plain directory has these
//!             DirState::Redirected | Elsewhere | Absent | Unreadable
//!
//!   ArtifactRule::select(&candidate) ──> Selection
//!        Absent                                       ──> Skip(Absent)       nothing to do
//!        Unreadable | Redirected | Elsewhere          ──> Skip(the state)
//!        Plain, a boundary in it (Boundaries::allows) ──> Skip(HoldsBoundary)
//!        Plain, marker Missing                        ──> Skip(MarkerMissing)
//!        Plain, marker Found, tag Missing             ──> Skip(TagMissing)
//!        Plain, marker Found, tag Unreadable          ──> Skip(Unreadable)
//!        Plain, marker Found, tag Valid | NotAsked    ──> Remove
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
//!   asks for one, and with no boundary in it, is removed. Every other
//!   directory is kept, with the reason.
//! - A tag that is not there or is not valid ([`TagState::Missing`]) and a tag
//!   that could not be read ([`TagState::Unreadable`]) are different facts and
//!   are kept for different reasons ([`SkipReason::TagMissing`] and
//!   [`SkipReason::Unreadable`]): what could not be looked at is never taken
//!   for what is not there.
//! - Whether a boundary (a keep inside the workspace, another workspace) is in
//!   a directory is a question about paths, so the adapter answers it with the
//!   candidate ([`PlainDir::boundary`]) and
//!   [`Boundaries::allows`](super::Boundaries::allows) turns the answer into a
//!   passage; [`ArtifactRule::select`] only maps that to
//!   [`SkipReason::HoldsBoundary`] and judges no containment of its own. A
//!   directory that is not plain carries no such answer: the marker, the tag
//!   and the boundary are fields of [`PlainDir`], so no value stands in for one
//!   that was never looked for. A
//!   directory that holds a boundary is not removed, whatever its marker.
//!
//! # Errors
//!
//! [`InvalidArtifactRule`] names what is wrong with the directory name or the
//! marker patterns written in the settings.

use thiserror::Error;

use super::{Boundaries, BoundaryAnswer, Passage};
use crate::domain::ids::RecipeName;

/// Whether a character can never stand in the name of a directory or of a
/// marker, on any platform lanectl runs on: a backslash or a NUL.
///
/// This is the one place the set is written; a name of one directory
/// ([`not_in_one_name`]) and a relative path of several
/// ([`PlaceDir`](super::PlaceDir)) both read it.
pub(super) const fn never_in_a_name(c: char) -> bool {
    matches!(c, '\\' | '\0')
}

/// Whether a character cannot stand in ONE name: the separator `/`, or what
/// [`never_in_a_name`] refuses.
const fn not_in_one_name(c: char) -> bool {
    c == '/' || never_in_a_name(c)
}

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
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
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
        if raw == "." || raw == ".." || raw.chars().any(not_in_one_name) {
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
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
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
        let bad = |pattern: &String| pattern.is_empty() || pattern.chars().any(not_in_one_name);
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
    /// The rule asks for one and there is none (no such file), or what is there
    /// is not one (a link, a directory, a file that does not start with the
    /// signature): it was looked at and is not a tag.
    Missing,
    /// The rule asks for one and the file could not be looked at or read (no
    /// permission, an I/O error): whether there is a valid tag is not known.
    Unreadable,
    /// The rule does not ask for one.
    NotAsked,
}

/// What the adapter found of a plain directory: the facts that only mean
/// something for a directory that is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlainDir {
    /// Whether a marker stands beside it.
    pub marker: MarkerState,
    /// Whether it holds a valid tag.
    pub tag: TagState,
    /// Whether a boundary (a keep inside the workspace, another workspace) is
    /// the directory or in it. An adapter that is given no boundary says
    /// [`BoundaryAnswer::Free`].
    pub boundary: BoundaryAnswer,
}

/// What the adapter found at `<workspace>/<place>/<dir>`. Only a plain
/// directory has a marker, a tag and a boundary to tell of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirState {
    /// A real directory on the volume the workspace is on.
    Plain(PlainDir),
    /// A symbolic link, or anything that is not a real directory.
    Redirected,
    /// A directory on another volume than the workspace.
    Elsewhere,
    /// Nothing is there.
    Absent,
    /// It could not be looked at.
    Unreadable,
}

impl DirState {
    /// What it is, without the facts only a plain directory has.
    pub fn form(&self) -> Form {
        match self {
            Self::Plain(_) => Form::Plain,
            Self::Redirected => Form::Redirected,
            Self::Elsewhere => Form::Elsewhere,
            Self::Absent => Form::Absent,
            Self::Unreadable => Form::Unreadable,
        }
    }

    /// The facts of a plain directory; none for anything else.
    pub fn plain(&self) -> Option<&PlainDir> {
        match self {
            Self::Plain(plain) => Some(plain),
            Self::Redirected | Self::Elsewhere | Self::Absent | Self::Unreadable => None,
        }
    }
}

/// What the adapter reports about one rule's directory at one place of one
/// workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactCandidate {
    /// The recipe that names the directory and the directory.
    pub rule: (RecipeName, ArtifactDir),
    /// What it is, and for a plain directory its marker, tag and boundary.
    pub state: DirState,
}

/// Why a directory is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum SkipReason {
    /// It is not there, so there is nothing to do. This is not a problem.
    Absent,
    /// It, or the `CACHEDIR.TAG` the rule asks of it, could not be looked at.
    Unreadable,
    /// It is a link or not a real directory.
    Redirected,
    /// It is on another volume than the workspace.
    Elsewhere,
    /// No marker stands beside it.
    MarkerMissing,
    /// The rule asks for a `CACHEDIR.TAG` and there is no valid one.
    TagMissing,
    /// A boundary is in it: a keep inside the workspace, or another workspace,
    /// or whether one is could not be told.
    HoldsBoundary,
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
        match candidate.state {
            DirState::Absent => Selection::Skip(SkipReason::Absent),
            DirState::Unreadable => Selection::Skip(SkipReason::Unreadable),
            DirState::Redirected => Selection::Skip(SkipReason::Redirected),
            DirState::Elsewhere => Selection::Skip(SkipReason::Elsewhere),
            DirState::Plain(plain) => {
                match (Boundaries::allows(plain.boundary), plain.marker, plain.tag) {
                    (Passage::HoldsBoundary, _, _) => Selection::Skip(SkipReason::HoldsBoundary),
                    (Passage::Allowed, MarkerState::Missing, _) => {
                        Selection::Skip(SkipReason::MarkerMissing)
                    }
                    (Passage::Allowed, MarkerState::Found, TagState::Missing) => {
                        Selection::Skip(SkipReason::TagMissing)
                    }
                    (Passage::Allowed, MarkerState::Found, TagState::Unreadable) => {
                        Selection::Skip(SkipReason::Unreadable)
                    }
                    (
                        Passage::Allowed,
                        MarkerState::Found,
                        TagState::Valid | TagState::NotAsked,
                    ) => Selection::Remove,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::recipe_name;

    fn candidate(marker: MarkerState, form: Form, tag: TagState) -> ArtifactCandidate {
        holding(marker, form, tag, BoundaryAnswer::Free)
    }

    fn holding(
        marker: MarkerState,
        form: Form,
        tag: TagState,
        boundary: BoundaryAnswer,
    ) -> ArtifactCandidate {
        let state = match form {
            Form::Plain => DirState::Plain(PlainDir {
                marker,
                tag,
                boundary,
            }),
            Form::Redirected => DirState::Redirected,
            Form::Elsewhere => DirState::Elsewhere,
            Form::Absent => DirState::Absent,
            Form::Unreadable => DirState::Unreadable,
        };
        ArtifactCandidate {
            rule: (recipe_name("cargo"), ArtifactDir::new("target").unwrap()),
            state,
        }
    }

    #[test]
    fn only_a_plain_directory_has_a_marker_a_tag_and_a_boundary_to_tell_of() {
        let plain = PlainDir {
            marker: MarkerState::Found,
            tag: TagState::Valid,
            boundary: BoundaryAnswer::Free,
        };
        assert_eq!(DirState::Plain(plain).form(), Form::Plain);
        assert_eq!(DirState::Plain(plain).plain(), Some(&plain));
        for (state, form) in [
            (DirState::Redirected, Form::Redirected),
            (DirState::Elsewhere, Form::Elsewhere),
            (DirState::Absent, Form::Absent),
            (DirState::Unreadable, Form::Unreadable),
        ] {
            assert_eq!(state.form(), form);
            assert_eq!(state.plain(), None);
        }
    }

    #[test]
    fn a_plain_directory_that_holds_a_boundary_or_may_is_kept_whatever_its_marker_and_tag() {
        for boundary in [BoundaryAnswer::Holds, BoundaryAnswer::Unreadable] {
            for marker in MARKERS {
                for tag in TAGS {
                    let selection =
                        ArtifactRule::select(&holding(marker, Form::Plain, tag, boundary));
                    assert_eq!(
                        selection,
                        Selection::Skip(SkipReason::HoldsBoundary),
                        "{boundary:?} {marker:?} {tag:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_directory_that_is_not_there_or_not_plain_says_so_before_it_says_boundary() {
        for (form, reason) in [
            (Form::Absent, SkipReason::Absent),
            (Form::Redirected, SkipReason::Redirected),
        ] {
            let selection = ArtifactRule::select(&holding(
                MarkerState::Found,
                form,
                TagState::Valid,
                BoundaryAnswer::Holds,
            ));
            assert_eq!(selection, Selection::Skip(reason));
        }
    }

    const MARKERS: [MarkerState; 2] = [MarkerState::Found, MarkerState::Missing];
    const TAGS: [TagState; 4] = [
        TagState::Valid,
        TagState::Missing,
        TagState::Unreadable,
        TagState::NotAsked,
    ];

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
                    (MarkerState::Found, TagState::Unreadable) => {
                        Selection::Skip(SkipReason::Unreadable)
                    }
                    (MarkerState::Found, TagState::Valid | TagState::NotAsked) => Selection::Remove,
                };
                assert_eq!(selection, expected, "{marker:?} {tag:?}");
            }
        }
    }

    #[test]
    fn a_tag_that_could_not_be_read_is_not_a_tag_that_is_missing() {
        let unreadable = ArtifactRule::select(&candidate(
            MarkerState::Found,
            Form::Plain,
            TagState::Unreadable,
        ));
        let missing = ArtifactRule::select(&candidate(
            MarkerState::Found,
            Form::Plain,
            TagState::Missing,
        ));
        assert_eq!(unreadable, Selection::Skip(SkipReason::Unreadable));
        assert_eq!(missing, Selection::Skip(SkipReason::TagMissing));
        assert_ne!(unreadable, missing);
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
