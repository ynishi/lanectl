//! A project: a git repository whose worktrees lanectl may remove, and the
//! names and terms that go with it (rules R-W1 and R-W2).
//!
//! ```text
//!   [worktrees.projects.<name>]
//!        ├─ name ──> ProjectName     (the one name check of the gauge names)
//!        ├─ repo ──> RepoPath        (absolute)
//!        ├─ mode ──> CleanMode       (the cleanup's mode: off | dry_run | on)
//!        ├─ terms ─> RemovalTerms    (see terms.rs)
//!        └─ main_branch ─> Option<BranchName>   (checked as a ref name)
//! ```
//!
//! # Invariants
//!
//! - A project name is made of ASCII letters, digits, `-` and `_`, by the same
//!   function that checks the name of a disk or a group of processes
//!   (`check_name`), so there is one rule for such names.
//! - A repository path is absolute. It is kept as written: which repository
//!   it leads to is the adapter's to say.
//! - A branch name is a ref name that cannot be taken for an option or a
//!   path: not empty, not starting with `-`, and without white space, control
//!   characters, `..`, `@{`, or any of `~ ^ : ? * [ \`.
//! - Nothing here reads a file: all of it is values.
//!
//! # Errors
//!
//! [`InvalidProjectName`], [`InvalidRepoPath`] and [`InvalidBranchName`] say
//! what is wrong with the text.

use std::path::Path;

use thiserror::Error;

use super::terms::RemovalTerms;
use crate::domain::cleanup::CleanMode;
use crate::domain::health::{NameFault, check_name};

/// Why a text is not the name of a project.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidProjectName {
    /// The text was empty.
    #[error("a project name must not be empty; it is made of ASCII letters, digits, `-` and `_`")]
    Empty,
    /// The text held a character that is not allowed.
    #[error(
        "a project name must not contain {found:?}; it is made of ASCII letters, digits, `-` and `_`"
    )]
    BadChar {
        /// The first character that is not allowed.
        found: char,
    },
}

/// The name of a project, such as `webapp` for `[worktrees.projects.webapp]`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct ProjectName(String);

impl ProjectName {
    /// Checks `raw` and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidProjectName`] when `raw` is empty or holds a character that is
    /// not an ASCII letter, a digit, `-` or `_`.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidProjectName> {
        let raw = raw.into();
        match check_name(&raw) {
            Ok(()) => Ok(Self(raw)),
            Err(NameFault::Empty) => Err(InvalidProjectName::Empty),
            Err(NameFault::BadChar(found)) => Err(InvalidProjectName::BadChar { found }),
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ProjectName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a text is not a repository path.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0:?} is not an absolute path")]
pub struct InvalidRepoPath(String);

/// The absolute path of a git repository, as the user wrote it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct RepoPath(String);

impl RepoPath {
    /// Checks that `raw` is an absolute path and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidRepoPath`] when `raw` is not absolute.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidRepoPath> {
        let raw = raw.into();
        if Path::new(&raw).is_absolute() && !raw.contains('\0') {
            Ok(Self(raw))
        } else {
            Err(InvalidRepoPath(raw))
        }
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path.
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
}

impl std::fmt::Display for RepoPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a text is not a branch name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidBranchName {
    /// The text was empty.
    #[error("a branch name must not be empty")]
    Empty,
    /// The text starts with `-`, so a command could take it for an option.
    #[error("a branch name must not start with `-`")]
    LeadingDash,
    /// The text holds white space or a control character.
    #[error("a branch name must not contain white space or a control character")]
    Blank,
    /// The text holds a spelling a ref name cannot have.
    #[error("a branch name must not contain {0:?}")]
    Forbidden(&'static str),
}

/// A branch name, checked as a ref name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct BranchName(String);

/// The pieces of text a ref name cannot hold.
const FORBIDDEN: [&str; 9] = ["..", "@{", "~", "^", ":", "?", "*", "[", "\\"];

impl BranchName {
    /// Checks `raw` as a ref name and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidBranchName`] saying which rule it breaks.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidBranchName> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(InvalidBranchName::Empty);
        }
        if raw.starts_with('-') {
            return Err(InvalidBranchName::LeadingDash);
        }
        if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(InvalidBranchName::Blank);
        }
        if let Some(found) = FORBIDDEN.into_iter().find(|part| raw.contains(part)) {
            return Err(InvalidBranchName::Forbidden(found));
        }
        Ok(Self(raw))
    }

    /// The name as text, without `refs/heads/`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BranchName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A repository whose worktrees may be removed, under which terms and in which
/// mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The name the settings and the command line call it by.
    pub name: ProjectName,
    /// The repository.
    pub repo: RepoPath,
    /// How far a run goes: nothing, a report, or removal.
    pub mode: CleanMode,
    /// What a worktree must satisfy to be removed.
    pub terms: RemovalTerms,
    /// The branch `merged` compares with, when the settings name one.
    pub main_branch: Option<BranchName>,
}

impl Project {
    /// The branch `merged` compares with: the one the settings name, or else
    /// the branch the main checkout is on (`None` when that is no branch, and
    /// then whether a worktree is merged cannot be read).
    pub fn merge_target<'a>(&'a self, checkout: Option<&'a BranchName>) -> Option<&'a BranchName> {
        self.main_branch.as_ref().or(checkout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::time::Span;

    #[test]
    fn a_project_name_follows_the_rule_of_the_names_of_gauges() {
        for good in ["webapp", "a-b_c9", "9"] {
            assert_eq!(ProjectName::new(good).unwrap().as_str(), good);
        }
        assert_eq!(ProjectName::new(""), Err(InvalidProjectName::Empty));
        for (bad, found) in [
            ("a b", ' '),
            ("a.b", '.'),
            ("a/b", '/'),
            ("caf\u{e9}", '\u{e9}'),
        ] {
            assert_eq!(
                ProjectName::new(bad),
                Err(InvalidProjectName::BadChar { found })
            );
        }
    }

    #[test]
    fn a_repository_path_must_be_absolute() {
        assert!(RepoPath::new("/abs/repo").is_ok());
        for bad in ["repo", "./repo", "", "a/b"] {
            assert!(RepoPath::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_branch_name_is_checked_as_a_ref_name() {
        for good in ["main", "feat/a", "release-1.2", "a_b"] {
            assert_eq!(BranchName::new(good).unwrap().as_str(), good);
        }
        let cases = [
            ("", InvalidBranchName::Empty),
            ("-x", InvalidBranchName::LeadingDash),
            ("a b", InvalidBranchName::Blank),
            ("a\tb", InvalidBranchName::Blank),
            ("a\u{7}b", InvalidBranchName::Blank),
            ("a..b", InvalidBranchName::Forbidden("..")),
            ("a@{1}", InvalidBranchName::Forbidden("@{")),
            ("a~1", InvalidBranchName::Forbidden("~")),
            ("a:b", InvalidBranchName::Forbidden(":")),
            ("a*", InvalidBranchName::Forbidden("*")),
        ];
        for (raw, expected) in cases {
            assert_eq!(BranchName::new(raw), Err(expected), "{raw:?}");
        }
    }

    #[test]
    fn the_branch_merged_compares_with_is_the_written_one_or_the_checkouts() {
        let terms = RemovalTerms::new(Span::from_secs(900), None, true, true).unwrap();
        let project = |main: Option<&str>| Project {
            name: ProjectName::new("p").unwrap(),
            repo: RepoPath::new("/r").unwrap(),
            mode: CleanMode::DryRun,
            terms: terms.clone(),
            main_branch: main.map(|m| BranchName::new(m).unwrap()),
        };
        let checkout = BranchName::new("trunk").unwrap();
        let written = BranchName::new("main").unwrap();
        assert_eq!(
            project(Some("main")).merge_target(Some(&checkout)),
            Some(&written)
        );
        assert_eq!(project(None).merge_target(Some(&checkout)), Some(&checkout));
        assert_eq!(project(None).merge_target(None), None);
    }
}
