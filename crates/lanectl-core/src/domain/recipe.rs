//! How a build system changes a job: which slot it needs and what environment
//! its child gets.
//!
//! A [`Recipe`] is one build system's habits in one value: how to recognize it
//! in a workspace (`detect`), the kind of slot its jobs need (`class`), the
//! environment variables its child process gets (`env`), how to recognize
//! its processes in the process table: the commands that are heavy work
//! (`heavy`) and the helper daemons it leaves running (`daemons`), and the
//! way its output is taken away (`clean`): the directories its build writes
//! output to, or a tool.
//! [`Recipes::resolve`] decides which recipes apply to one request and what
//! they add up to; the guard reads `heavy` and `daemons`, and the cleanup
//! reads `clean`.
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
//! - `heavy` and `daemons` are stored as given and never used to resolve a
//!   request. The built-in recipes name the commands that start a build or a
//!   test run, not every command of the tool (`cargo fmt` is not heavy), and a
//!   settings layer replaces the whole list of a recipe.
//! - `clean` is stored as given and never used to resolve a request either, and
//!   a settings layer replaces the whole of it. It is one of two things, never
//!   both ([`CleanMeans`]): directory rules (`artifacts`, written in the
//!   settings as `clean.dirs` as well), or a tool. The built-in recipes name
//!   only what a build regenerates: `target` of Cargo, `build` and `.gradle` of
//!   Gradle, `bin` and `obj` of .NET. Node names none, so `node_modules` is
//!   never removed. No built-in recipe has a tool.
//! - The clock belongs to the directory rules: it says whether the time those
//!   directories were last written is taken to show that a build ran (a
//!   cleaning then counts it as a use of the workspace). It is
//!   [`Untrusted`](OutputClock::Untrusted) unless a layer says otherwise, and a
//!   layer that replaces the directory rules of a recipe replaces the clock
//!   with them. A recipe whose means is a tool has no clock. Only the built-in
//!   recipe whose output was measured to show a rebuild is trusted: Cargo (the
//!   measurement is in the file system reader of the output time,
//!   `output_clock_fs`). Gradle and .NET were not measured and stay untrusted.
//!
//! # Errors
//!
//! [`ResolveError::UnknownRecipe`] means a name was not in the collection: fix
//! the spelling or add the recipe. [`ResolveError::Conflict`] means two
//! applying recipes disagree on the class or on a variable: name one recipe
//! with `--recipe`, or pass `--class`.

use std::collections::BTreeMap;

use thiserror::Error;

use super::cleanup::{ArtifactRule, CleanMeans, OutputClock};
use super::guard::ProcessPattern;
use super::ids::{EnvName, RecipeName, ResourceClass};

/// One build system's habits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    name: RecipeName,
    detect: Vec<String>,
    class: ResourceClass,
    env: BTreeMap<EnvName, String>,
    heavy: Vec<ProcessPattern>,
    daemons: Vec<ProcessPattern>,
    clean: CleanMeans,
}

impl Recipe {
    /// A recipe. `detect` lists file name patterns (`Cargo.toml`, `*.csproj`)
    /// whose presence in a workspace means the build system is used there.
    /// It has no process patterns until [`Recipe::with_patterns`] gives it some
    /// and no output directory until [`Recipe::with_clean`] does.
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
            heavy: Vec::new(),
            daemons: Vec::new(),
            clean: CleanMeans::default(),
        }
    }

    /// This recipe with the patterns of its heavy processes and of its
    /// daemons, replacing the ones it had.
    #[must_use]
    pub fn with_patterns(
        mut self,
        heavy: Vec<ProcessPattern>,
        daemons: Vec<ProcessPattern>,
    ) -> Self {
        self.heavy = heavy;
        self.daemons = daemons;
        self
    }

    /// This recipe with the way its output is taken away, replacing the one it
    /// had: the directories its build writes output to with the word on
    /// whether the time they were last written shows a build, or a tool.
    #[must_use]
    pub fn with_clean(mut self, clean: CleanMeans) -> Self {
        self.clean = clean;
        self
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

    /// The commands that are an entry of this build system's heavy work (a
    /// `cargo build`, a `gradle` run). The guard looks for them outside a
    /// lease.
    pub fn heavy(&self) -> &[ProcessPattern] {
        &self.heavy
    }

    /// The long-lived helper processes of this build system (a build daemon).
    /// They are never judged: they outlive the build that started them.
    pub fn daemons(&self) -> &[ProcessPattern] {
        &self.daemons
    }

    /// How this build system's output is taken away: the directories its
    /// builds write output to, which a cleaning may remove when their marker
    /// stands beside them, with the clock that belongs to them (whether the
    /// time they were last written is taken to show that a build ran), or a
    /// tool. Nothing else in a workspace is ever removed by lanectl.
    pub fn clean(&self) -> &CleanMeans {
        &self.clean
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
    let (heavy, daemons) = builtin_patterns(name);
    let recipe = Recipe::new(
        RecipeName::new(name).ok()?,
        markers.iter().map(|marker| (*marker).to_owned()).collect(),
        ResourceClass::builtin().ok()?,
        BTreeMap::new(),
    );
    Some(
        recipe
            .with_patterns(heavy, daemons)
            .with_clean(CleanMeans::dirs(
                builtin_artifacts(name),
                builtin_clock(name),
            )),
    )
}

/// Whether the time a built-in recipe's output was last written is trusted to
/// show a build: only for Cargo, whose `target` was measured to show every
/// build, check and test run down to two levels below it (the measurement and
/// the rule are in the file system reader of the output time). Gradle and .NET
/// were not measured.
fn builtin_clock(name: &str) -> OutputClock {
    match name {
        "cargo" => OutputClock::Trusted,
        _ => OutputClock::Untrusted,
    }
}

/// A rule from words, or `None` for a rule the domain refuses, which no
/// built-in one is.
fn artifact(dir: &str, beside: &[&str], cachedir_tag: bool) -> Option<ArtifactRule> {
    let beside = beside.iter().map(|marker| (*marker).to_owned()).collect();
    ArtifactRule::new(dir, beside, cachedir_tag).ok()
}

/// The output directories of a built-in recipe. Node has none: `node_modules`
/// is an input as much as an output, and removing it frees little for what it
/// costs to fetch again.
fn builtin_artifacts(name: &str) -> Vec<ArtifactRule> {
    let rules = match name {
        "cargo" => vec![artifact("target", &["Cargo.toml"], true)],
        "gradle" => vec![
            artifact("build", &["build.gradle", "build.gradle.kts"], false),
            artifact(
                ".gradle",
                &[
                    "settings.gradle",
                    "settings.gradle.kts",
                    "build.gradle",
                    "build.gradle.kts",
                ],
                false,
            ),
        ],
        "dotnet" => vec![
            artifact("bin", &["*.csproj", "*.fsproj"], false),
            artifact("obj", &["*.csproj", "*.fsproj"], false),
        ],
        _ => Vec::new(),
    };
    rules.into_iter().flatten().collect()
}

/// A pattern from words, or `None` for the empty program list that no
/// built-in pattern has.
fn pattern(program: &[&str], any_arg: &[&str], no_arg: &[&str]) -> Option<ProcessPattern> {
    let owned = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
    ProcessPattern::new(owned(program), owned(any_arg), owned(no_arg)).ok()
}

/// The arguments that make a Gradle command line ask something instead of
/// building.
const GRADLE_NOT_BUILDING: [&str; 7] = [
    "--status",
    "--stop",
    "--version",
    "-v",
    "--help",
    "-h",
    "-?",
];

/// The heavy patterns and the daemon patterns of a built-in recipe, in that
/// order.
fn builtin_patterns(name: &str) -> (Vec<ProcessPattern>, Vec<ProcessPattern>) {
    let heavy = match name {
        "cargo" => vec![pattern(
            &["cargo"],
            &[
                "build", "test", "check", "clippy", "run", "bench", "doc", "nextest", "install",
            ],
            &[],
        )],
        "gradle" => vec![
            pattern(
                &["java"],
                &[
                    "org.gradle.wrapper.GradleWrapperMain",
                    "org.gradle.launcher.GradleMain",
                ],
                &GRADLE_NOT_BUILDING,
            ),
            pattern(&["gradle", "gradlew"], &[], &GRADLE_NOT_BUILDING),
        ],
        "dotnet" => vec![pattern(
            &["dotnet"],
            &[
                "build", "test", "restore", "publish", "pack", "run", "msbuild", "vstest",
            ],
            &[],
        )],
        "node" => vec![pattern(
            &["npm", "pnpm", "yarn"],
            &["build", "test", "ci", "install"],
            &[],
        )],
        _ => Vec::new(),
    };
    let daemons = match name {
        "gradle" => vec![pattern(
            &["java"],
            &[
                "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
                "org.jetbrains.kotlin.daemon.KotlinCompileDaemon",
            ],
            &[],
        )],
        _ => Vec::new(),
    };
    (
        heavy.into_iter().flatten().collect(),
        daemons.into_iter().flatten().collect(),
    )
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

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_owned()).collect()
    }

    fn heavy_of(name: &str, program: &str, args: &[&str]) -> bool {
        let builtin = Recipes::builtin();
        let args = words(args);
        builtin
            .get(&recipe_name(name))
            .unwrap()
            .heavy()
            .iter()
            .any(|pattern| pattern.matches(program, &args))
    }

    fn daemon_of(name: &str, program: &str, args: &[&str]) -> bool {
        let builtin = Recipes::builtin();
        let args = words(args);
        builtin
            .get(&recipe_name(name))
            .unwrap()
            .daemons()
            .iter()
            .any(|pattern| pattern.matches(program, &args))
    }

    #[test]
    fn a_recipe_made_by_new_has_no_process_patterns_until_it_is_given_some() {
        let bare = recipe("a", "build", &[]);
        assert!(bare.heavy().is_empty() && bare.daemons().is_empty());
        let pattern = ProcessPattern::new(words(&["a"]), Vec::new(), Vec::new()).unwrap();
        let given = bare.with_patterns(vec![pattern.clone()], vec![pattern.clone()]);
        assert_eq!(given.heavy(), std::slice::from_ref(&pattern));
        assert_eq!(given.daemons(), [pattern]);
    }

    #[test]
    fn cargo_is_heavy_for_the_commands_that_build_or_run_and_not_for_the_others() {
        for sub in [
            "build", "test", "check", "clippy", "run", "bench", "doc", "nextest", "install",
        ] {
            assert!(heavy_of("cargo", "cargo", &[sub]), "{sub}");
        }
        assert!(heavy_of("cargo", "cargo", &["+nightly", "test", "-p", "x"]));
        for sub in ["fmt", "metadata", "tree", "--version"] {
            assert!(!heavy_of("cargo", "cargo", &[sub]), "{sub}");
        }
        assert!(!heavy_of("cargo", "rustc", &["build"]));
    }

    #[test]
    fn gradle_is_heavy_through_its_wrapper_or_launcher_unless_it_only_asks_something() {
        let wrapper = "org.gradle.wrapper.GradleWrapperMain";
        let launcher = "org.gradle.launcher.GradleMain";
        assert!(heavy_of(
            "gradle",
            "java",
            &["-cp", "x.jar", wrapper, "build"]
        ));
        assert!(heavy_of("gradle", "java", &[launcher, "test"]));
        assert!(heavy_of("gradle", "gradle", &["build"]));
        assert!(heavy_of("gradle", "gradlew", &["test"]));
        for asking in [
            "--status",
            "--stop",
            "--version",
            "-v",
            "--help",
            "-h",
            "-?",
        ] {
            assert!(!heavy_of("gradle", "java", &[wrapper, asking]), "{asking}");
            assert!(!heavy_of("gradle", "gradle", &[asking]), "{asking}");
            assert!(!heavy_of("gradle", "gradlew", &[asking]), "{asking}");
        }
        assert!(!heavy_of("gradle", "java", &["-jar", "app.jar"]));
    }

    #[test]
    fn the_gradle_and_kotlin_daemons_are_daemons_and_not_heavy() {
        let gradle = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
        let kotlin = "org.jetbrains.kotlin.daemon.KotlinCompileDaemon";
        assert!(daemon_of("gradle", "java", &["-Xmx1g", gradle, "8.5"]));
        assert!(daemon_of("gradle", "java", &[kotlin]));
        assert!(!heavy_of("gradle", "java", &[gradle]));
        assert!(!daemon_of("gradle", "java", &["-jar", "app.jar"]));
        assert!(
            Recipes::builtin()
                .iter()
                .filter(|r| r.name().as_str() != "gradle")
                .all(|r| r.daemons().is_empty())
        );
    }

    #[test]
    fn dotnet_and_node_are_heavy_for_their_build_and_test_commands() {
        for sub in [
            "build", "test", "restore", "publish", "pack", "run", "msbuild", "vstest",
        ] {
            assert!(heavy_of("dotnet", "dotnet", &[sub]), "{sub}");
        }
        assert!(!heavy_of("dotnet", "dotnet", &["--info"]));
        for tool in ["npm", "pnpm", "yarn"] {
            for sub in ["build", "test", "ci", "install"] {
                assert!(heavy_of("node", tool, &[sub]), "{tool} {sub}");
            }
            assert!(!heavy_of("node", tool, &["--version"]), "{tool}");
        }
        assert!(!heavy_of("node", "node", &["build"]));
    }

    fn artifacts_of(name: &str) -> Vec<(String, Vec<String>, bool)> {
        Recipes::builtin()
            .get(&recipe_name(name))
            .unwrap()
            .clean()
            .dir_rules()
            .iter()
            .map(|rule| {
                (
                    rule.dir().as_str().to_owned(),
                    rule.beside().to_vec(),
                    rule.cachedir_tag(),
                )
            })
            .collect()
    }

    #[test]
    fn the_builtin_recipes_name_only_the_directories_their_builds_regenerate() {
        let words = |list: &[&str]| list.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            artifacts_of("cargo"),
            [("target".to_owned(), words(&["Cargo.toml"]), true)]
        );
        assert_eq!(
            artifacts_of("gradle"),
            [
                (
                    "build".to_owned(),
                    words(&["build.gradle", "build.gradle.kts"]),
                    false
                ),
                (
                    ".gradle".to_owned(),
                    words(&[
                        "settings.gradle",
                        "settings.gradle.kts",
                        "build.gradle",
                        "build.gradle.kts"
                    ]),
                    false
                ),
            ]
        );
        assert_eq!(
            artifacts_of("dotnet"),
            [
                ("bin".to_owned(), words(&["*.csproj", "*.fsproj"]), false),
                ("obj".to_owned(), words(&["*.csproj", "*.fsproj"]), false),
            ]
        );
    }

    #[test]
    fn node_has_no_output_directory_so_node_modules_is_never_removed() {
        assert_eq!(artifacts_of("node"), []);
        let everything: Vec<String> = Recipes::builtin()
            .iter()
            .flat_map(|recipe| recipe.clean().dir_rules().iter())
            .map(|rule| rule.dir().as_str().to_owned())
            .collect();
        assert!(!everything.iter().any(|dir| dir == "node_modules"));
    }

    #[test]
    fn a_recipe_has_the_output_directories_it_is_given_and_none_before() {
        let bare = recipe("a", "build", &[]);
        assert!(bare.clean().dir_rules().is_empty());
        let rule = ArtifactRule::new("out", vec!["a.marker".to_owned()], false).unwrap();
        let given = bare.with_clean(CleanMeans::dirs(vec![rule.clone()], OutputClock::default()));
        assert_eq!(given.clean().dir_rules(), [rule]);
    }

    #[test]
    fn a_recipe_can_be_cleaned_by_a_tool_and_then_has_no_directory_and_no_clock() {
        use crate::domain::cleanup::{CleanTool, ToolProgram, ToolScope};
        let tool = CleanTool::new(
            ToolProgram::new("/opt/tools/bin/cleaner").unwrap(),
            vec!["{workspace}".to_owned()],
            ToolScope::Workspace,
        )
        .unwrap();
        let by_tool = recipe("a", "build", &[]).with_clean(CleanMeans::Tool(tool.clone()));
        assert!(by_tool.clean().dir_rules().is_empty());
        assert_eq!(by_tool.clean().clock(), None);
        assert_eq!(by_tool.clean().tool(), Some(&tool));
        assert!(
            Recipes::builtin()
                .iter()
                .all(|recipe| recipe.clean().tool().is_none()),
            "no built-in recipe has a tool"
        );
    }

    #[test]
    fn only_cargo_trusts_the_time_of_its_output_and_a_recipe_made_by_new_does_not() {
        let builtin = Recipes::builtin();
        for recipe in builtin.iter() {
            let expected = if recipe.name().as_str() == "cargo" {
                OutputClock::Trusted
            } else {
                OutputClock::Untrusted
            };
            assert_eq!(recipe.clean().clock(), Some(expected), "{}", recipe.name());
        }
        let bare = recipe("a", "build", &[]);
        assert_eq!(bare.clean().clock(), Some(OutputClock::Untrusted));
        let trusted = bare.with_clean(CleanMeans::dirs(Vec::new(), OutputClock::Trusted));
        assert_eq!(trusted.clean().clock(), Some(OutputClock::Trusted));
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

    /// The patterns of the built-in recipes are assembled with `.ok()` (a rule
    /// that failed to validate is left out and not an error), so a built-in
    /// pattern that failed validation would vanish without a word (rule
    /// AR-014). The recipes, their markers, their output rules, their clocks and
    /// their tools are compared exactly by the tests above; this one compares
    /// exactly every pattern of every recipe, so that none can be dropped.
    #[test]
    fn every_builtin_process_pattern_is_there_in_the_order_it_is_written() {
        let pattern = |program: &[&str], any_arg: &[&str], no_arg: &[&str]| {
            ProcessPattern::new(words(program), words(any_arg), words(no_arg)).unwrap()
        };
        let not_building = [
            "--status",
            "--stop",
            "--version",
            "-v",
            "--help",
            "-h",
            "-?",
        ];
        let expected: [(&str, Vec<ProcessPattern>, Vec<ProcessPattern>); 4] = [
            (
                "cargo",
                vec![pattern(
                    &["cargo"],
                    &[
                        "build", "test", "check", "clippy", "run", "bench", "doc", "nextest",
                        "install",
                    ],
                    &[],
                )],
                Vec::new(),
            ),
            (
                "dotnet",
                vec![pattern(
                    &["dotnet"],
                    &[
                        "build", "test", "restore", "publish", "pack", "run", "msbuild", "vstest",
                    ],
                    &[],
                )],
                Vec::new(),
            ),
            (
                "gradle",
                vec![
                    pattern(
                        &["java"],
                        &[
                            "org.gradle.wrapper.GradleWrapperMain",
                            "org.gradle.launcher.GradleMain",
                        ],
                        &not_building,
                    ),
                    pattern(&["gradle", "gradlew"], &[], &not_building),
                ],
                vec![pattern(
                    &["java"],
                    &[
                        "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
                        "org.jetbrains.kotlin.daemon.KotlinCompileDaemon",
                    ],
                    &[],
                )],
            ),
            (
                "node",
                vec![pattern(
                    &["npm", "pnpm", "yarn"],
                    &["build", "test", "ci", "install"],
                    &[],
                )],
                Vec::new(),
            ),
        ];
        let builtin = Recipes::builtin();
        assert_eq!(builtin.iter().count(), expected.len());
        for (name, heavy, daemons) in expected {
            let recipe = builtin.get(&recipe_name(name)).unwrap();
            assert_eq!(recipe.heavy(), heavy, "{name}: heavy");
            assert_eq!(recipe.daemons(), daemons, "{name}: daemons");
        }
    }
}
