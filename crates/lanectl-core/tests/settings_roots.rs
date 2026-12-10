//! The settings of the targets of a cleaning: `cleanup.roots` and the
//! `output_clock` of a recipe. Their defaults, how the layers give them, what
//! is refused naming its key, and how the settings file and the environment are
//! read.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;
use std::path::PathBuf;

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialRecipe, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::cleanup::{ArtifactRule, OutputClock};
use lanectl_core::domain::ids::RecipeName;
use lanectl_core::domain::protected::{HomeDir, Protection};
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

fn paths(list: &[&str]) -> Option<Vec<PathBuf>> {
    Some(list.iter().map(PathBuf::from).collect())
}

fn rooted(list: &[&str]) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.cleanup.roots = paths(list);
    layer
}

fn layered(
    file: PartialSettings,
    env: PartialSettings,
    args: PartialSettings,
) -> Result<SourcedSettings, SettingsError> {
    Settings::layered(file, env, args)
}

fn from_file(file: PartialSettings) -> Result<SourcedSettings, SettingsError> {
    layered(file, PartialSettings::default(), PartialSettings::default())
}

fn roots_of(sourced: &SourcedSettings) -> Vec<String> {
    sourced
        .settings()
        .cleanup()
        .roots()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn recipe(name: &str) -> RecipeName {
    RecipeName::new(name).unwrap()
}

fn clock_of(sourced: &SourcedSettings, name: &str) -> OutputClock {
    sourced
        .settings()
        .recipes()
        .get(&recipe(name))
        .unwrap()
        .clean()
        .clock()
        .unwrap()
}

fn rule(dir: &str) -> ArtifactRule {
    ArtifactRule::new(dir, vec!["marker".to_owned()], false).unwrap()
}

fn recipe_layer(
    name: &str,
    artifacts: Option<Vec<ArtifactRule>>,
    output_clock: Option<OutputClock>,
) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.recipes.insert(
        recipe(name),
        PartialRecipe {
            artifacts,
            output_clock,
            ..PartialRecipe::default()
        },
    );
    layer
}

fn invalid(error: SettingsError) -> (String, String) {
    match error {
        SettingsError::Invalid { key, reason } => (key, reason),
        other => panic!("not an invalid value: {other:?}"),
    }
}

// ── cleanup.roots ──────────────────────────────────────────────────────────

#[test]
fn no_root_is_set_by_default_and_config_show_says_so() {
    let sourced = from_file(PartialSettings::default()).unwrap();
    assert!(sourced.settings().cleanup().roots().is_empty());
    assert_eq!(sourced.layer_of("cleanup.roots"), Some(Layer::Default));
    let lines = config_show(&sourced, true);
    let line = lines
        .iter()
        .find(|line| line.key == "cleanup.roots")
        .unwrap();
    assert_eq!(line.value, ConfigValue::Paths(Vec::new()));
}

#[test]
fn the_paths_written_are_the_roots_and_config_show_names_the_layer() {
    let sourced = from_file(rooted(&["/work", "/more/projects"])).unwrap();
    assert_eq!(roots_of(&sourced), ["/work", "/more/projects"]);
    assert_eq!(sourced.layer_of("cleanup.roots"), Some(Layer::File));
    let lines = config_show(&sourced, true);
    let line = lines
        .iter()
        .find(|line| line.key == "cleanup.roots")
        .unwrap();
    assert_eq!(
        line.value,
        ConfigValue::Paths(vec![
            PathBuf::from("/work"),
            PathBuf::from("/more/projects")
        ])
    );
}

#[test]
fn a_path_is_written_one_way_and_a_path_listed_twice_is_one_root() {
    let sourced = from_file(rooted(&["/work/", "/work", "/work/./x/", "/work/x"])).unwrap();
    assert_eq!(roots_of(&sourced), ["/work", "/work/x"]);
}

#[test]
fn the_layer_that_writes_the_list_replaces_the_list_below_it() {
    let sourced = layered(
        rooted(&["/work/a", "/work/b"]),
        PartialSettings::default(),
        rooted(&["/work/c"]),
    )
    .unwrap();
    assert_eq!(roots_of(&sourced), ["/work/c"]);
    assert_eq!(sourced.layer_of("cleanup.roots"), Some(Layer::Args));
    let emptied = layered(
        rooted(&["/work/a"]),
        PartialSettings::default(),
        rooted(&[]),
    )
    .unwrap();
    assert!(roots_of(&emptied).is_empty());
}

#[test]
fn a_relative_path_is_refused_naming_the_key_and_the_path() {
    let (key, reason) = invalid(from_file(rooted(&["work/relative"])).unwrap_err());
    assert_eq!(key, "cleanup.roots");
    assert!(reason.contains("work/relative"), "{reason}");
    assert!(reason.contains("absolute"), "{reason}");
}

/// The settings of `file` on a machine whose protected places are below
/// `/home/me`, or with `protection`.
fn protected_by(
    protection: Protection,
    file: PartialSettings,
) -> Result<SourcedSettings, SettingsError> {
    Settings::layered_with(
        protection,
        file,
        PartialSettings::default(),
        PartialSettings::default(),
    )
}

fn home() -> Protection {
    Protection::InHome(HomeDir::new("/home/me").unwrap())
}

#[test]
fn a_root_in_a_protected_place_is_refused_naming_the_key_the_root_and_the_place() {
    for (root, place) in [
        ("/home/me/Documents", "Documents"),
        ("/home/me/Documents/work", "Documents"),
        ("/home/me/Desktop/proj", "Desktop"),
    ] {
        let (key, reason) = invalid(protected_by(home(), rooted(&[root])).unwrap_err());
        assert_eq!(key, "cleanup.roots", "{root}");
        assert!(reason.contains(root), "{root}: {reason}");
        assert!(reason.contains(place), "{root}: {reason}");
    }
}

#[test]
fn a_root_beside_a_protected_place_or_with_the_home_unknown_is_not_refused() {
    let sourced = protected_by(home(), rooted(&["/home/me", "/home/me/projects"])).unwrap();
    assert_eq!(roots_of(&sourced), ["/home/me", "/home/me/projects"]);
    for protection in [Protection::NoPlaces, Protection::HomeUnknown] {
        let sourced = protected_by(protection, rooted(&["/home/me/Documents"])).unwrap();
        assert_eq!(roots_of(&sourced), ["/home/me/Documents"]);
    }
}

#[test]
fn a_bad_value_that_a_later_layer_overrides_is_not_an_error() {
    let sourced = layered(
        rooted(&["relative"]),
        PartialSettings::default(),
        rooted(&["/work/fine"]),
    )
    .unwrap();
    assert_eq!(roots_of(&sourced), ["/work/fine"]);
}

// ── the output clock of a recipe ───────────────────────────────────────────

#[test]
fn only_the_built_in_cargo_recipe_trusts_the_time_of_its_output_by_default() {
    let sourced = from_file(PartialSettings::default()).unwrap();
    assert_eq!(clock_of(&sourced, "cargo"), OutputClock::Trusted);
    for name in ["gradle", "dotnet", "node"] {
        assert_eq!(clock_of(&sourced, name), OutputClock::Untrusted, "{name}");
    }
    for name in ["cargo", "gradle", "dotnet", "node"] {
        assert_eq!(
            sourced.layer_of(&format!("recipes.{name}.output_clock")),
            Some(Layer::Default),
            "{name}"
        );
    }
    let lines = config_show(&sourced, true);
    let line = lines
        .iter()
        .find(|line| line.key == "recipes.cargo.output_clock")
        .unwrap();
    assert_eq!(line.value, ConfigValue::OutputClock(OutputClock::Trusted));
}

#[test]
fn a_layer_can_trust_or_distrust_a_recipe_by_writing_its_clock_alone() {
    let trusted = from_file(recipe_layer("gradle", None, Some(OutputClock::Trusted))).unwrap();
    assert_eq!(clock_of(&trusted, "gradle"), OutputClock::Trusted);
    assert_eq!(
        trusted.layer_of("recipes.gradle.output_clock"),
        Some(Layer::File)
    );
    let distrusted = from_file(recipe_layer("cargo", None, Some(OutputClock::Untrusted))).unwrap();
    assert_eq!(clock_of(&distrusted, "cargo"), OutputClock::Untrusted);
}

#[test]
fn a_layer_that_rewrites_the_artifacts_resets_the_clock_unless_it_restates_it() {
    // The built-in cargo is trusted; a layer that writes other directories
    // without saying so makes them untrusted.
    let rewritten = from_file(recipe_layer("cargo", Some(vec![rule("out")]), None)).unwrap();
    assert_eq!(clock_of(&rewritten, "cargo"), OutputClock::Untrusted);
    assert_eq!(
        rewritten.layer_of("recipes.cargo.output_clock"),
        Some(Layer::File),
        "the clock is the layer's, which reset it"
    );
    // It can restate it in the same layer.
    let restated = from_file(recipe_layer(
        "cargo",
        Some(vec![rule("out")]),
        Some(OutputClock::Trusted),
    ))
    .unwrap();
    assert_eq!(clock_of(&restated, "cargo"), OutputClock::Trusted);
}

#[test]
fn a_clock_written_in_a_layer_below_is_reset_by_a_layer_above_that_rewrites_the_artifacts() {
    let sourced = layered(
        recipe_layer("gradle", None, Some(OutputClock::Trusted)),
        PartialSettings::default(),
        recipe_layer("gradle", Some(vec![rule("out")]), None),
    )
    .unwrap();
    assert_eq!(clock_of(&sourced, "gradle"), OutputClock::Untrusted);
    assert_eq!(
        sourced.layer_of("recipes.gradle.output_clock"),
        Some(Layer::Args)
    );
    // A layer above that writes only the clock sets only the clock, and keeps
    // the artifacts.
    let again = layered(
        recipe_layer("gradle", Some(vec![rule("out")]), None),
        PartialSettings::default(),
        recipe_layer("gradle", None, Some(OutputClock::Trusted)),
    )
    .unwrap();
    assert_eq!(clock_of(&again, "gradle"), OutputClock::Trusted);
    let artifacts = again
        .settings()
        .recipes()
        .get(&recipe("gradle"))
        .unwrap()
        .clean()
        .dir_rules()
        .to_vec();
    assert_eq!(artifacts, [rule("out")]);
}

#[test]
fn a_recipe_of_the_users_own_is_untrusted_unless_it_says_otherwise() {
    let mut layer = PartialSettings::default();
    layer.recipes.insert(
        recipe("bazel"),
        PartialRecipe {
            class: Some(lanectl_core::domain::ids::ResourceClass::new("build").unwrap()),
            artifacts: Some(vec![rule("bazel-out")]),
            ..PartialRecipe::default()
        },
    );
    let sourced = from_file(layer).unwrap();
    assert_eq!(clock_of(&sourced, "bazel"), OutputClock::Untrusted);
}

// ── the settings file and the environment ──────────────────────────────────

fn file_at(path: &std::path::Path) -> Locations {
    Locations {
        config_file: ConfigFile {
            path: path.to_path_buf(),
            required: true,
        },
        state_dir: path.with_file_name("state"),
    }
}

async fn read_file(text: &str) -> Result<PartialSettings, ConfigReadError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, text).await.unwrap();
    read_layers(&Environment::default(), &file_at(&path))
        .await
        .map(|layers| layers.file)
}

async fn read_env(pairs: &[(&str, &str)]) -> PartialSettings {
    let dir = tempfile::tempdir().unwrap();
    let locations = Locations {
        config_file: ConfigFile {
            path: dir.path().join("none.toml"),
            required: false,
        },
        state_dir: dir.path().join("state"),
    };
    let env = Environment::from_pairs(pairs.iter().map(|(name, value)| (*name, *value)));
    read_layers(&env, &locations).await.unwrap().env
}

#[tokio::test]
async fn the_file_writes_the_roots_in_the_cleanup_table() {
    let layer = read_file("[cleanup]\nroots = [\"/work\", \"/more\"]\n")
        .await
        .unwrap();
    assert_eq!(layer.cleanup.roots, paths(&["/work", "/more"]));
    let empty = read_file("[cleanup]\nroots = []\n").await.unwrap();
    assert_eq!(empty.cleanup.roots, Some(Vec::new()));
    let nothing = read_file("[cleanup]\nmode = \"on\"\n").await.unwrap();
    assert_eq!(nothing.cleanup.roots, None);
}

#[tokio::test]
async fn roots_that_are_not_a_list_of_text_are_refused_naming_the_key() {
    for text in [
        "[cleanup]\nroots = \"/work\"",
        "[cleanup]\nroots = [1, 2]",
        "[cleanup]\nroots = [[\"/work\"]]",
    ] {
        let error = read_file(text).await.unwrap_err();
        assert!(matches!(error, ConfigReadError::Parse { .. }), "{error:?}");
        let shown = format!(
            "{error:?} {}",
            error.source().map(ToString::to_string).unwrap_or_default()
        );
        assert!(shown.contains("roots"), "{text:?}: {shown}");
    }
}

#[tokio::test]
async fn the_environment_does_not_set_the_roots() {
    let layer = read_env(&[
        ("LANECTL_CLEANUP_ROOTS", "/work"),
        ("LANECTL_CLEANUP_MODE", "on"),
    ])
    .await;
    assert_eq!(layer.cleanup.roots, None, "a variable is ignored");
    assert!(layer.cleanup.mode.is_some(), "the scalars still are read");
}

#[tokio::test]
async fn the_file_writes_the_output_clock_of_a_recipe() {
    let layer = read_file(
        "[recipes.cargo]\noutput_clock = \"untrusted\"\n[recipes.gradle]\noutput_clock = \"trusted\"\n",
    )
    .await
    .unwrap();
    assert_eq!(
        layer.recipes[&recipe("cargo")].output_clock,
        Some(OutputClock::Untrusted)
    );
    assert_eq!(
        layer.recipes[&recipe("gradle")].output_clock,
        Some(OutputClock::Trusted)
    );
    let none = read_file("[recipes.cargo]\nclass = \"build\"\n")
        .await
        .unwrap();
    assert_eq!(none.recipes[&recipe("cargo")].output_clock, None);
}

#[tokio::test]
async fn an_output_clock_that_is_not_one_is_refused_naming_the_key_and_the_clocks() {
    for text in [
        "[recipes.cargo]\noutput_clock = \"sometimes\"",
        "[recipes.cargo]\noutput_clock = true",
        "[recipes.cargo]\noutput_clock = 1",
    ] {
        let error = read_file(text).await.unwrap_err();
        assert!(matches!(error, ConfigReadError::Parse { .. }), "{error:?}");
    }
    let error = read_file("[recipes.cargo]\noutput_clock = \"sometimes\"")
        .await
        .unwrap_err();
    let shown = format!(
        "{error:?} {}",
        error.source().map(ToString::to_string).unwrap_or_default()
    );
    assert!(shown.contains("recipes.cargo.output_clock"), "{shown}");
    assert!(shown.contains("trusted"), "{shown}");
    assert!(shown.contains("untrusted"), "{shown}");
}
