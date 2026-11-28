//! Places: the directories of a workspace where a build system's output is
//! looked for (rule R-U3 of the cleanup, decision DEC-12).
//!
//! A workspace is usually one project, but a repository may hold several
//! (`services/api/Cargo.toml`, `web/build.gradle`). The place of a recipe is the
//! directory where the recipe's `detect` file stands, and the output the recipe
//! names (`target`, `build`) is looked for beside that file. A place is told
//! from the workspace root by a relative path, [`PlaceDir`].
//!
//! ```text
//!   Cleaner::places(workspace, [PlaceRecipe], Boundaries) ──> Places { found, unreadable }
//!        found       every (PlaceDir, recipe) where the recipe's detect file stands
//!        unreadable  the directories that could not be read, so places in them are not known
//!
//!   workspace root                      PlaceDir::root()                ""
//!   <workspace>/crates/a/Cargo.toml     PlaceDir::new("crates/a")       "crates/a"
//!   output of that place                <workspace>/crates/a/target     place.join(ArtifactDir "target")
//! ```
//!
//! # Invariants
//!
//! - A [`PlaceDir`] is a relative path of names: no empty name, no `.`, no
//!   `..`, no separator other than `/`, no `\` and no NUL, and not absolute.
//!   The workspace root is the empty one. So a place can never name something
//!   outside the workspace, and joining it with an [`ArtifactDir`] gives a path
//!   that stays inside it, like the one-name [`ArtifactDir`] itself. The domain
//!   does not look at the file system; whether a directory is a link or leaves
//!   the workspace is the adapter's to decide before it makes a place.
//! - [`Places`] says what the adapter found and what it could not read, and a
//!   place that could not be read is never taken for "no recipe there":
//!   [`Places::unreadable`] is its own list, and everything that depends on
//!   the recipes found ([`OutputClock::for_recipes`](super::OutputClock::for_recipes),
//!   the cleaning itself) treats it as not known.
//! - Only recipes that name output are searched for: [`PlaceRecipe`] carries the
//!   rules of the recipe, and a recipe with none has nothing to remove or to
//!   read the time of.

use core::fmt;

use thiserror::Error;

use super::rule::never_in_a_name;
use super::{ArtifactDir, ArtifactRule, OutputClock};
use crate::domain::ids::RecipeName;

/// Why a text is not a place.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidPlaceDir {
    /// A name of the path was empty, `.` or `..`, or the path was absolute.
    #[error(
        "{path:?} is not a relative path of names: no empty name, `.` or `..`, and not absolute"
    )]
    NotRelative {
        /// The refused path.
        path: String,
    },
    /// A name of the path held a `\` or a NUL.
    #[error("{path:?} holds a `\\` or a NUL, which a name of a place may not")]
    BadChar {
        /// The refused path.
        path: String,
    },
}

/// A directory of a workspace, as a path relative to the workspace; the
/// workspace itself is the empty one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct PlaceDir(String);

impl PlaceDir {
    /// The workspace itself.
    pub fn root() -> Self {
        Self(String::new())
    }

    /// Checks `raw` as a relative path of names, joined by `/`. The empty text
    /// is the workspace itself.
    ///
    /// # Errors
    ///
    /// [`InvalidPlaceDir`] when a name is empty, `.` or `..` (which is also
    /// what an absolute path or a trailing `/` comes to), or holds `\` or a
    /// NUL.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidPlaceDir> {
        let raw = raw.into();
        if raw.is_empty() {
            return Ok(Self::root());
        }
        if raw.chars().any(never_in_a_name) {
            return Err(InvalidPlaceDir::BadChar { path: raw });
        }
        if raw
            .split('/')
            .any(|name| name.is_empty() || name == "." || name == "..")
        {
            return Err(InvalidPlaceDir::NotRelative { path: raw });
        }
        Ok(Self(raw))
    }

    /// The place one name below this one.
    ///
    /// # Errors
    ///
    /// [`InvalidPlaceDir`] when `name` is not one name (it is empty, `.`, `..`,
    /// or holds a separator, `\` or a NUL).
    pub fn child(&self, name: &str) -> Result<Self, InvalidPlaceDir> {
        if name.is_empty() || name.contains('/') {
            return Err(InvalidPlaceDir::NotRelative {
                path: name.to_owned(),
            });
        }
        if self.is_root() {
            Self::new(name)
        } else {
            Self::new(format!("{}/{name}", self.0))
        }
    }

    /// Whether this is the workspace itself.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The path as text, `/` between the names; empty for the workspace.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path of the output directory `dir` of this place, relative to the
    /// workspace, as text: `target` for the workspace itself,
    /// `crates/a/target` for a place below it. This is how a report names a
    /// directory.
    pub fn path_to(&self, dir: &ArtifactDir) -> String {
        if self.is_root() {
            dir.to_string()
        } else {
            format!("{}/{dir}", self.0)
        }
    }
}

impl fmt::Display for PlaceDir {
    /// The path, or `.` for the workspace itself.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_root() {
            f.write_str(".")
        } else {
            f.write_str(&self.0)
        }
    }
}

/// A recipe as the search for places sees it: where its build is told from
/// (`detect`), what it writes (`rules`), and whether the time of what it
/// wrote may be trusted to show a build (`clock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceRecipe {
    /// The recipe.
    pub name: RecipeName,
    /// The marker file name patterns of the recipe (`Cargo.toml`, `*.csproj`).
    pub detect: Vec<String>,
    /// The output directories the recipe names.
    pub rules: Vec<ArtifactRule>,
    /// Whether the time of those directories is trusted.
    pub clock: OutputClock,
}

/// One recipe found at one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPlace {
    /// Where its marker file stands.
    pub dir: PlaceDir,
    /// The recipe.
    pub recipe: PlaceRecipe,
}

/// What the search of a workspace for places found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    /// Each recipe at each place where its marker file stands, in the order
    /// the adapter found them.
    pub found: Vec<FoundPlace>,
    /// The directories that could not be read (or made into a place), so
    /// that a place in them, or below them, is not known.
    pub unreadable: Vec<PlaceDir>,
}

impl Places {
    /// The distinct places a recipe was found at, in the order found.
    pub fn dirs(&self) -> Vec<PlaceDir> {
        let mut dirs: Vec<PlaceDir> = Vec::new();
        for found in &self.found {
            if !dirs.contains(&found.dir) {
                dirs.push(found.dir.clone());
            }
        }
        dirs
    }

    /// The output rules of the recipes found at `place`, each with its
    /// recipe, in the order found.
    pub fn rules_at(&self, place: &PlaceDir) -> Vec<(RecipeName, ArtifactRule)> {
        self.found
            .iter()
            .filter(|found| found.dir == *place)
            .flat_map(|found| {
                found
                    .recipe
                    .rules
                    .iter()
                    .map(|rule| (found.recipe.name.clone(), rule.clone()))
            })
            .collect()
    }

    /// Every output directory the recipes found name, once each, as the place
    /// and the directory: what the time of the output is read from.
    pub fn outputs(&self) -> Vec<(PlaceDir, ArtifactDir)> {
        let mut outputs: Vec<(PlaceDir, ArtifactDir)> = Vec::new();
        for (place, dir) in self.found.iter().flat_map(|found| {
            found
                .recipe
                .rules
                .iter()
                .map(|rule| (found.dir.clone(), rule.dir().clone()))
        }) {
            let output = (place, dir);
            if !outputs.contains(&output) {
                outputs.push(output);
            }
        }
        outputs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::recipe_name;

    fn dir(raw: &str) -> ArtifactDir {
        ArtifactDir::new(raw).unwrap()
    }

    fn recipe(name: &str, dirs: &[&str], clock: OutputClock) -> PlaceRecipe {
        PlaceRecipe {
            name: recipe_name(name),
            detect: vec![format!("{name}.marker")],
            rules: dirs
                .iter()
                .map(|d| ArtifactRule::new(*d, vec![format!("{name}.marker")], false).unwrap())
                .collect(),
            clock,
        }
    }

    #[test]
    fn a_place_is_a_relative_path_of_names_and_the_workspace_is_the_empty_one() {
        assert!(PlaceDir::new("").unwrap().is_root());
        assert_eq!(PlaceDir::root(), PlaceDir::new("").unwrap());
        let nested = PlaceDir::new("crates/a").unwrap();
        assert_eq!(nested.as_str(), "crates/a");
        assert!(!nested.is_root());
        for bad in ["/abs", "a//b", "a/", "./a", "a/./b", "../a", "a/..", "."] {
            assert!(
                matches!(PlaceDir::new(bad), Err(InvalidPlaceDir::NotRelative { .. })),
                "{bad:?}"
            );
        }
        for bad in ["a\\b", "a\0b"] {
            assert!(
                matches!(PlaceDir::new(bad), Err(InvalidPlaceDir::BadChar { .. })),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_child_adds_one_name_and_nothing_else() {
        let root = PlaceDir::root();
        let first = root.child("crates").unwrap();
        assert_eq!(first.as_str(), "crates");
        let second = first.child("a").unwrap();
        assert_eq!(second.as_str(), "crates/a");
        for bad in ["", ".", "..", "a/b", "a\\b"] {
            assert!(second.child(bad).is_err(), "{bad:?}");
            assert!(root.child(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_report_names_the_output_of_a_place_by_its_path_from_the_workspace() {
        let target = dir("target");
        assert_eq!(PlaceDir::root().path_to(&target), "target");
        assert_eq!(
            PlaceDir::new("crates/a").unwrap().path_to(&target),
            "crates/a/target"
        );
        assert_eq!(PlaceDir::root().to_string(), ".");
        assert_eq!(PlaceDir::new("a").unwrap().to_string(), "a");
    }

    #[test]
    fn places_list_each_place_and_each_output_once_and_the_rules_of_a_place() {
        let at = |raw: &str| PlaceDir::new(raw).unwrap();
        let places = Places {
            found: vec![
                FoundPlace {
                    dir: at(""),
                    recipe: recipe("cargo", &["target"], OutputClock::Trusted),
                },
                FoundPlace {
                    dir: at(""),
                    recipe: recipe("gradle", &["build", "target"], OutputClock::Untrusted),
                },
                FoundPlace {
                    dir: at("a"),
                    recipe: recipe("cargo", &["target"], OutputClock::Trusted),
                },
            ],
            unreadable: Vec::new(),
        };
        assert_eq!(places.dirs(), [at(""), at("a")]);
        assert_eq!(
            places.outputs(),
            [
                (at(""), dir("target")),
                (at(""), dir("build")),
                (at("a"), dir("target")),
            ]
        );
        let names: Vec<_> = places
            .rules_at(&at(""))
            .into_iter()
            .map(|(recipe, rule)| format!("{recipe}:{}", rule.dir()))
            .collect();
        assert_eq!(names, ["cargo:target", "gradle:build", "gradle:target"]);
        assert!(places.rules_at(&at("zzz")).is_empty());
    }
}
