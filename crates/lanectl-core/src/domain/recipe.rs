//! How a build system changes a job: which slot it needs and what environment
//! its child gets.
//!
//! A [`Recipe`] is one build system's habits in one value: how to recognize it
//! in a workspace (`detect`), the kind of slot its jobs need (`class`) and the
//! environment variables its child process gets (`env`). [`Recipes::resolve`]
//! decides which recipes apply to one request and what they add up to.
//!
//! ```text
//!   named (--recipe) ──┐
//!                      ├─> which recipes apply ──> class + env + sources
//!   detected in the ───┘     (named wins; else every detected one)
//!   workspace
//!
//!   class: --class if given, else the applying recipes' class (they must agree),
//!          else the default class
//!   env:   merged by name (a name given two different values is a conflict)
//! ```
//!
//! # Invariants
//!
//! - A named recipe beats detection: when any recipe is named, only the named
//!   ones apply. Otherwise every recipe whose marker was found applies.
//! - Two applying recipes that disagree are an error, not a choice: the
//!   resolution never silently picks the later or the earlier one. The error
//!   names both recipes.
//! - The built-in recipes set no environment. A variable such as a compiler
//!   cache wrapper is added only when a user writes it into a recipe, so a
//!   machine without that tool is never broken by a default.
//! - `detect` patterns are only stored. Matching them against files is the
//!   infrastructure's job, which reports the names of the recipes it found.
//!
//! # Errors
//!
//! [`ResolveError::UnknownRecipe`] means a name was not in the collection: fix
//! the spelling or add the recipe. [`ResolveError::Conflict`] means two
//! applying recipes disagree on the class or on a variable: name one recipe
//! with `--recipe`, or pass `--class`.

use std::collections::BTreeMap;

use thiserror::Error;

use super::ids::{EnvName, RecipeName, ResourceClass};

/// One build system's habits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    name: RecipeName,
    detect: Vec<String>,
    class: ResourceClass,
    env: BTreeMap<EnvName, String>,
}

impl Recipe {
    /// A recipe. `detect` lists file name patterns (`Cargo.toml`, `*.csproj`)
    /// whose presence in a workspace means the build system is used there.
    pub fn new(
        name: RecipeName,
        detect: Vec<String>,
        class: ResourceClass,
        env: BTreeMap<EnvName, String>,
    ) -> Self {
        Self {
            name,
            detect,
            class,
            env,
        }
    }

    /// The recipe's name.
    pub fn name(&self) -> &RecipeName {
        &self.name
    }

    /// The marker file name patterns, kept as written.
    pub fn detect(&self) -> &[String] {
        &self.detect
    }

    /// The kind of slot this build system's jobs need by default.
    pub fn class(&self) -> &ResourceClass {
        &self.class
    }

    /// The environment variables added to the child process.
    pub fn env(&self) -> &BTreeMap<EnvName, String> {
        &self.env
    }
}

/// A collection of recipes: the built-in ones and those a user adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipes {
    recipes: BTreeMap<RecipeName, Recipe>,
}

/// Two applying recipes that cannot both hold.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RecipeConflict {
    /// They need different kinds of slot.
    #[error(
        "recipes {a} and {b} need different resource classes; name one with --recipe or pass --class"
    )]
    Class {
        /// One of the recipes.
        a: RecipeName,
        /// The other.
        b: RecipeName,
    },
    /// They set one variable to different values.
    #[error("recipes {a} and {b} set {name} to different values; name one with --recipe")]
    Env {
        /// The variable both set.
        name: EnvName,
        /// One of the recipes.
        a: RecipeName,
        /// The other.
        b: RecipeName,
    },
}

/// Why recipes could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ResolveError {
    /// A name is not in the collection.
    #[error("unknown recipe {0}")]
    UnknownRecipe(RecipeName),
    /// Two applying recipes disagree.
    #[error(transparent)]
    Conflict(#[from] RecipeConflict),
}

/// What the applying recipes add up to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRecipe {
    /// The kind of slot the job needs.
    pub class: ResourceClass,
    /// The environment variables to add to the child process.
    pub env: BTreeMap<EnvName, String>,
    /// The recipes that applied, in the order they were given and without
    /// repeats; empty when none applied.
    pub sources: Vec<RecipeName>,
}

impl Recipes {
    /// A collection of recipes. A recipe named like an earlier one replaces it,
    /// so a user's recipe overrides a built-in one of the same name.
    pub fn new(recipes: impl IntoIterator<Item = Recipe>) -> Self {
        Self {
            recipes: recipes
                .into_iter()
                .map(|recipe| (recipe.name.clone(), recipe))
                .collect(),
        }
    }

    /// The built-in recipes: `cargo`, `gradle`, `dotnet` and `node`. Each has
    /// its marker files and the `build` class, and no environment.
    pub fn builtin() -> Self {
        let builtin = [
            ("cargo", &["Cargo.toml"][..]),
            (
                "gradle",
                &[
                    "build.gradle",
                    "build.gradle.kts",
                    "settings.gradle",
                    "settings.gradle.kts",
                ][..],
            ),
            ("dotnet", &["*.csproj", "*.fsproj"][..]),
            ("node", &["package.json"][..]),
        ];
        Self::new(
            builtin
                .into_iter()
                .filter_map(|(name, markers)| builtin_recipe(name, markers)),
        )
    }

    /// This collection with `recipe` added, replacing one of the same name.
    #[must_use]
    pub fn with(mut self, recipe: Recipe) -> Self {
        self.recipes.insert(recipe.name.clone(), recipe);
        self
    }

    /// The recipe of this name, if any.
    pub fn get(&self, name: &RecipeName) -> Option<&Recipe> {
        self.recipes.get(name)
    }

    /// Every recipe, in name order.
    pub fn iter(&self) -> impl Iterator<Item = &Recipe> {
        self.recipes.values()
    }

    /// Decides which recipes apply and what they add up to.
    ///
    /// - When `named` is not empty only those recipes apply; otherwise the
    ///   `detected` ones do. A name listed twice counts once.
    /// - The class is `class_override` when given. Otherwise it is the
    ///   applying recipes' class, which must be one class
    ///   ([`RecipeConflict::Class`] if two differ), or `default_class` when no
    ///   recipe applies.
    /// - The environment is the applying recipes' variables merged by name;
    ///   one name with two different values is [`RecipeConflict::Env`].
    ///
    /// # Errors
    ///
    /// [`ResolveError::UnknownRecipe`] for a name not in the collection;
    /// [`ResolveError::Conflict`] when applying recipes disagree.
    pub fn resolve(
        &self,
        named: &[RecipeName],
        detected: &[RecipeName],
        class_override: Option<ResourceClass>,
        default_class: &ResourceClass,
    ) -> Result<ResolvedRecipe, ResolveError> {
        let chosen = if named.is_empty() { detected } else { named };
        let mut applying: Vec<&Recipe> = Vec::new();
        for name in chosen {
            let recipe = self
                .get(name)
                .ok_or_else(|| ResolveError::UnknownRecipe(name.clone()))?;
            if !applying.iter().any(|seen| seen.name == recipe.name) {
                applying.push(recipe);
            }
        }

        let class = match class_override {
            Some(class) => class,
            None => merged_class(&applying, default_class)?,
        };
        Ok(ResolvedRecipe {
            class,
            env: merged_env(&applying)?,
            sources: applying.iter().map(|recipe| recipe.name.clone()).collect(),
        })
    }
}

fn builtin_recipe(name: &str, markers: &[&str]) -> Option<Recipe> {
    Some(Recipe::new(
        RecipeName::new(name).ok()?,
        markers.iter().map(|marker| (*marker).to_owned()).collect(),
        ResourceClass::builtin().ok()?,
        BTreeMap::new(),
    ))
}

fn merged_class(
    applying: &[&Recipe],
    default_class: &ResourceClass,
) -> Result<ResourceClass, RecipeConflict> {
    let Some((first, rest)) = applying.split_first() else {
        return Ok(default_class.clone());
    };
    match rest.iter().find(|other| other.class != first.class) {
        Some(other) => Err(RecipeConflict::Class {
            a: first.name.clone(),
            b: other.name.clone(),
        }),
        None => Ok(first.class.clone()),
    }
}

fn merged_env(applying: &[&Recipe]) -> Result<BTreeMap<EnvName, String>, RecipeConflict> {
    let mut merged: BTreeMap<EnvName, (String, &RecipeName)> = BTreeMap::new();
    for recipe in applying {
        for (name, value) in &recipe.env {
            match merged.get(name) {
                Some((existing, owner)) if existing != value => {
                    return Err(RecipeConflict::Env {
                        name: name.clone(),
                        a: (*owner).clone(),
                        b: recipe.name.clone(),
                    });
                }
                Some(_) => {}
                None => {
                    merged.insert(name.clone(), (value.clone(), &recipe.name));
                }
            }
        }
    }
    Ok(merged
        .into_iter()
        .map(|(name, (value, _))| (name, value))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::testkit::{class, env_name, recipe_name};

    fn recipe(name: &str, class_name: &str, env: &[(&str, &str)]) -> Recipe {
        Recipe::new(
            recipe_name(name),
            vec![format!("{name}.marker")],
            class(class_name),
            env.iter()
                .map(|(k, v)| (env_name(k), (*v).to_owned()))
                .collect(),
        )
    }

    fn names(list: &[&str]) -> Vec<RecipeName> {
        list.iter().map(|n| recipe_name(n)).collect()
    }

    fn resolve(
        recipes: &Recipes,
        named: &[&str],
        detected: &[&str],
        over: Option<&str>,
    ) -> Result<ResolvedRecipe, ResolveError> {
        recipes.resolve(
            &names(named),
            &names(detected),
            over.map(class),
            &class("build"),
        )
    }

    #[test]
    fn the_builtin_recipes_are_cargo_gradle_dotnet_and_node_with_the_build_class_and_no_env() {
        let builtin = Recipes::builtin();
        let found: Vec<_> = builtin
            .iter()
            .map(|r| r.name().as_str().to_owned())
            .collect();
        assert_eq!(found, ["cargo", "dotnet", "gradle", "node"]);
        assert!(builtin.iter().all(|r| r.class() == &class("build")));
        assert!(builtin.iter().all(|r| r.env().is_empty()));
    }

    #[test]
    fn the_builtin_markers_are_those_of_each_build_system() {
        let builtin = Recipes::builtin();
        let markers = |name: &str| {
            builtin
                .get(&recipe_name(name))
                .map(|r| r.detect().to_vec())
                .unwrap_or_default()
        };
        assert_eq!(markers("cargo"), ["Cargo.toml"]);
        assert_eq!(
            markers("gradle"),
            [
                "build.gradle",
                "build.gradle.kts",
                "settings.gradle",
                "settings.gradle.kts"
            ]
        );
        assert_eq!(markers("dotnet"), ["*.csproj", "*.fsproj"]);
        assert_eq!(markers("node"), ["package.json"]);
    }

    #[test]
    fn a_named_recipe_wins_over_detection() {
        let recipes = Recipes::new([recipe("a", "build", &[]), recipe("b", "heavy", &[])]);
        let resolved = resolve(&recipes, &["a"], &["b"], None).unwrap();
        assert_eq!(resolved.sources, names(&["a"]));
        assert_eq!(resolved.class, class("build"));
    }

    #[test]
    fn without_a_name_every_detected_recipe_applies() {
        let recipes = Recipes::new([
            recipe("a", "build", &[("A", "1")]),
            recipe("b", "build", &[("B", "2")]),
        ]);
        let resolved = resolve(&recipes, &[], &["a", "b"], None).unwrap();
        assert_eq!(resolved.sources, names(&["a", "b"]));
        let env: Vec<_> = resolved.env.into_iter().collect();
        assert_eq!(
            env,
            [
                (env_name("A"), "1".to_owned()),
                (env_name("B"), "2".to_owned())
            ]
        );
    }

    #[test]
    fn a_class_conflict_names_both_recipes() {
        let recipes = Recipes::new([recipe("a", "build", &[]), recipe("b", "heavy", &[])]);
        let err = resolve(&recipes, &[], &["a", "b"], None).unwrap_err();
        assert_eq!(
            err,
            ResolveError::Conflict(RecipeConflict::Class {
                a: recipe_name("a"),
                b: recipe_name("b")
            })
        );
        let shown = err.to_string();
        assert!(shown.contains('a') && shown.contains('b'), "{shown}");
    }

    #[test]
    fn an_env_conflict_names_the_variable_and_both_recipes() {
        let recipes = Recipes::new([
            recipe("a", "build", &[("JOBS", "2")]),
            recipe("b", "build", &[("JOBS", "8")]),
        ]);
        let err = resolve(&recipes, &[], &["a", "b"], None).unwrap_err();
        assert_eq!(
            err,
            ResolveError::Conflict(RecipeConflict::Env {
                name: env_name("JOBS"),
                a: recipe_name("a"),
                b: recipe_name("b")
            })
        );
    }

    #[test]
    fn two_recipes_that_set_a_variable_to_the_same_value_do_not_conflict() {
        let recipes = Recipes::new([
            recipe("a", "build", &[("JOBS", "4")]),
            recipe("b", "build", &[("JOBS", "4")]),
        ]);
        let resolved = resolve(&recipes, &[], &["a", "b"], None).unwrap();
        assert_eq!(resolved.env.len(), 1);
    }

    #[test]
    fn an_unknown_name_is_an_error_whether_named_or_detected() {
        let recipes = Recipes::new([recipe("a", "build", &[])]);
        assert_eq!(
            resolve(&recipes, &["nope"], &[], None).unwrap_err(),
            ResolveError::UnknownRecipe(recipe_name("nope"))
        );
        assert_eq!(
            resolve(&recipes, &[], &["nope"], None).unwrap_err(),
            ResolveError::UnknownRecipe(recipe_name("nope"))
        );
    }

    #[test]
    fn the_class_override_wins_even_over_a_conflict() {
        let recipes = Recipes::new([recipe("a", "build", &[]), recipe("b", "heavy", &[])]);
        let resolved = resolve(&recipes, &[], &["a", "b"], Some("server")).unwrap();
        assert_eq!(resolved.class, class("server"));
    }

    #[test]
    fn with_no_recipe_and_no_override_the_default_class_applies() {
        let recipes = Recipes::new([recipe("a", "heavy", &[])]);
        let resolved = recipes.resolve(&[], &[], None, &class("fallback")).unwrap();
        assert_eq!(resolved.class, class("fallback"));
        assert!(resolved.sources.is_empty());
        assert!(resolved.env.is_empty());
    }

    #[test]
    fn a_name_given_twice_applies_once() {
        let recipes = Recipes::new([recipe("a", "build", &[("A", "1")])]);
        let resolved = resolve(&recipes, &["a", "a"], &[], None).unwrap();
        assert_eq!(resolved.sources, names(&["a"]));
    }

    #[test]
    fn a_recipe_added_later_replaces_one_of_the_same_name() {
        let base = Recipes::builtin();
        let custom = recipe("cargo", "heavy", &[("RUSTC_WRAPPER", "sccache")]);
        let recipes = base.with(custom);
        let resolved = resolve(&recipes, &["cargo"], &[], None).unwrap();
        assert_eq!(resolved.class, class("heavy"));
        assert_eq!(resolved.env.len(), 1);
    }
}
