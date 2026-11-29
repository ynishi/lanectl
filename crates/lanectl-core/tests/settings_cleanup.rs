//! The settings of the cleanup: `cleanup.mode`, `cleanup.idle_after`,
//! `cleanup.max_hold`, the `artifacts` of a recipe, and `{ do = "clean" }` in
//! the `on_alert` of the disk. Their defaults, how the layers give them, what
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

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialRecipe, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::cleanup::{ArtifactRule, CleanMode};
use lanectl_core::domain::health::{Conditioned, DiskReaction};
use lanectl_core::domain::ids::{RecipeName, ResourceClass};
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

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

fn defaults() -> SourcedSettings {
    from_file(PartialSettings::default()).unwrap()
}

fn rule(dir: &str, beside: &[&str], tag: bool) -> ArtifactRule {
    let beside = beside.iter().map(|marker| (*marker).to_owned()).collect();
    ArtifactRule::new(dir, beside, tag).unwrap()
}

fn recipe(name: &str) -> RecipeName {
    RecipeName::new(name).unwrap()
}

fn artifacts_of(sourced: &SourcedSettings, name: &str) -> Vec<ArtifactRule> {
    sourced
        .settings()
        .recipes()
        .get(&recipe(name))
        .unwrap()
        .clean()
        .dir_rules()
        .to_vec()
}

fn invalid_key(error: SettingsError) -> String {
    match error {
        SettingsError::Invalid { key, .. } => key,
        other => panic!("not an invalid value: {other:?}"),
    }
}

// ── the values ─────────────────────────────────────────────────────────────

#[test]
fn by_default_cleaning_only_says_what_it_would_remove_after_half_an_hour_idle_and_holds_for_half_an_hour_at_most()
 {
    let sourced = defaults();
    let cleanup = sourced.settings().cleanup();

    assert_eq!(cleanup.mode(), CleanMode::DryRun);
    assert_eq!(cleanup.idle_after(), Span::from_secs(1800));
    assert_eq!(cleanup.max_hold(), Span::from_secs(1800));
    for key in ["cleanup.mode", "cleanup.idle_after", "cleanup.max_hold"] {
        assert_eq!(sourced.layer_of(key), Some(Layer::Default), "{key}");
    }
}

#[test]
fn the_last_layer_that_wrote_a_key_gives_its_value_and_its_layer() {
    let mut file = PartialSettings::default();
    file.cleanup.mode = Some(CleanMode::On);
    file.cleanup.idle_after = Some(Span::from_secs(60));
    file.cleanup.max_hold = Some(Span::from_secs(120));
    let mut env = PartialSettings::default();
    env.cleanup.idle_after = Some(Span::from_secs(0));
    let mut args = PartialSettings::default();
    // Longer than twice `timing.signal_grace`, which a hold must outlast.
    args.cleanup.max_hold = Some(Span::from_secs(60));

    let sourced = layered(file, env, args).unwrap();
    let cleanup = sourced.settings().cleanup();

    assert_eq!(cleanup.mode(), CleanMode::On);
    assert_eq!(cleanup.idle_after(), Span::from_secs(0));
    assert_eq!(cleanup.max_hold(), Span::from_secs(60));
    assert_eq!(sourced.layer_of("cleanup.mode"), Some(Layer::File));
    assert_eq!(sourced.layer_of("cleanup.idle_after"), Some(Layer::Env));
    assert_eq!(sourced.layer_of("cleanup.max_hold"), Some(Layer::Args));
}

#[test]
fn a_workspace_may_be_idle_for_no_time_at_all_and_a_hold_must_last_some_time() {
    let mut zero_idle = PartialSettings::default();
    zero_idle.cleanup.idle_after = Some(Span::from_secs(0));
    assert!(from_file(zero_idle).is_ok());

    let mut zero_hold = PartialSettings::default();
    zero_hold.cleanup.max_hold = Some(Span::from_secs(0));
    let error = from_file(zero_hold).unwrap_err();
    assert_eq!(invalid_key(error), "cleanup.max_hold");
}

#[test]
fn a_zero_hold_that_a_later_layer_overrides_is_not_an_error() {
    let mut file = PartialSettings::default();
    file.cleanup.max_hold = Some(Span::from_secs(0));
    let mut args = PartialSettings::default();
    args.cleanup.max_hold = Some(Span::from_secs(30));
    assert!(layered(file, PartialSettings::default(), args).is_ok());
}

// ── the output directories of a recipe ────────────────────────────────────

#[test]
fn the_builtin_recipes_name_their_output_and_node_names_none() {
    let sourced = defaults();

    assert_eq!(
        artifacts_of(&sourced, "cargo"),
        [rule("target", &["Cargo.toml"], true)]
    );
    assert_eq!(artifacts_of(&sourced, "gradle").len(), 2);
    assert_eq!(artifacts_of(&sourced, "dotnet").len(), 2);
    assert!(artifacts_of(&sourced, "node").is_empty());
    assert_eq!(
        sourced.layer_of("recipes.cargo.artifacts"),
        Some(Layer::Default)
    );
}

#[test]
fn a_layer_that_writes_the_artifacts_of_a_recipe_replaces_the_whole_list() {
    let replacement = vec![rule("out", &["build.ninja"], false)];
    let mut file = PartialSettings::default();
    file.recipes.insert(
        recipe("gradle"),
        PartialRecipe {
            artifacts: Some(replacement.clone()),
            ..PartialRecipe::default()
        },
    );
    let sourced = from_file(file).unwrap();

    assert_eq!(artifacts_of(&sourced, "gradle"), replacement);
    assert_eq!(
        sourced.layer_of("recipes.gradle.artifacts"),
        Some(Layer::File)
    );
    assert_eq!(
        artifacts_of(&sourced, "cargo"),
        [rule("target", &["Cargo.toml"], true)],
        "another recipe keeps its own"
    );
}

#[test]
fn an_empty_list_turns_the_cleaning_of_a_recipe_off_and_a_later_layer_replaces_an_earlier_one() {
    let mut file = PartialSettings::default();
    file.recipes.insert(
        recipe("cargo"),
        PartialRecipe {
            artifacts: Some(Vec::new()),
            ..PartialRecipe::default()
        },
    );
    assert!(artifacts_of(&from_file(file.clone()).unwrap(), "cargo").is_empty());

    let mut args = PartialSettings::default();
    args.recipes.insert(
        recipe("cargo"),
        PartialRecipe {
            artifacts: Some(vec![rule("target", &["Cargo.toml"], false)]),
            ..PartialRecipe::default()
        },
    );
    let sourced = layered(file, PartialSettings::default(), args).unwrap();
    assert_eq!(
        artifacts_of(&sourced, "cargo"),
        [rule("target", &["Cargo.toml"], false)]
    );
    assert_eq!(
        sourced.layer_of("recipes.cargo.artifacts"),
        Some(Layer::Args)
    );
}

#[test]
fn a_recipe_of_the_users_own_can_name_its_output() {
    let mut file = PartialSettings::default();
    file.recipes.insert(
        recipe("bazel"),
        PartialRecipe {
            class: Some(ResourceClass::builtin().unwrap()),
            artifacts: Some(vec![rule("bazel-out", &["MODULE.bazel"], false)]),
            ..PartialRecipe::default()
        },
    );
    let sourced = from_file(file).unwrap();
    assert_eq!(
        artifacts_of(&sourced, "bazel"),
        [rule("bazel-out", &["MODULE.bazel"], false)]
    );
}

#[test]
fn config_show_lists_the_cleanup_keys_and_the_artifacts_with_their_origin() {
    let lines = config_show(&defaults(), true);
    let find = |key: &str| lines.iter().find(|line| line.key == key).unwrap();

    assert_eq!(
        find("cleanup.mode").value,
        ConfigValue::CleanMode(CleanMode::DryRun)
    );
    assert_eq!(
        find("cleanup.idle_after").value,
        ConfigValue::Span(Span::from_secs(1800))
    );
    assert_eq!(
        find("cleanup.max_hold").value,
        ConfigValue::Span(Span::from_secs(1800))
    );
    assert_eq!(
        find("recipes.cargo.artifacts").value,
        ConfigValue::Artifacts(vec![rule("target", &["Cargo.toml"], true)])
    );
    assert_eq!(find("cleanup.mode").layer, Some(Layer::Default));
}

// ── the settings file ──────────────────────────────────────────────────────

fn file_at(path: &std::path::Path) -> Locations {
    Locations {
        config_file: ConfigFile {
            path: path.to_path_buf(),
            required: true,
        },
        state_dir: path.with_file_name("state"),
    }
}

async fn read_file(text: &str) -> Result<PartialSettings, (ConfigReadError, String)> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, text).await.unwrap();
    match read_layers(&Environment::default(), &file_at(&path)).await {
        Ok(layers) => Ok(layers.file),
        Err(error) => {
            let cause = error.source().map(ToString::to_string).unwrap_or_default();
            Err((error, cause))
        }
    }
}

async fn read_env(pairs: &[(&str, &str)]) -> Result<PartialSettings, (ConfigReadError, String)> {
    let dir = tempfile::tempdir().unwrap();
    let locations = Locations {
        config_file: ConfigFile {
            path: dir.path().join("none.toml"),
            required: false,
        },
        state_dir: dir.path().join("state"),
    };
    let env = Environment::from_pairs(pairs.iter().map(|(name, value)| (*name, *value)));
    match read_layers(&env, &locations).await {
        Ok(layers) => Ok(layers.env),
        Err(error) => {
            let cause = error.source().map(ToString::to_string).unwrap_or_default();
            Err((error, cause))
        }
    }
}

/// What a refused text names: the error, its cause and its debug form.
fn shown(error: &(ConfigReadError, String)) -> String {
    format!(
        "{:?} {} {}",
        error.0,
        error.1,
        error
            .0
            .source()
            .map(|s| format!("{s:?}"))
            .unwrap_or_default()
    )
}

#[tokio::test]
async fn the_file_writes_the_cleanup_table_and_the_artifacts_of_a_recipe() {
    let text = r#"
[cleanup]
mode = "on"
idle_after = 900
max_hold = 2.5

[recipes.cargo]
artifacts = [
    { dir = "target", beside = ["Cargo.toml"], cachedir_tag = true },
    { dir = "target-ra", beside = ["Cargo.toml", "rust-project.json"] },
]
"#;

    let layer = read_file(text).await.unwrap();

    assert_eq!(layer.cleanup.mode, Some(CleanMode::On));
    assert_eq!(layer.cleanup.idle_after, Some(Span::from_secs(900)));
    assert_eq!(layer.cleanup.max_hold, Some(Span::from_micros(2_500_000)));
    assert_eq!(
        layer.recipes[&recipe("cargo")].artifacts,
        Some(vec![
            rule("target", &["Cargo.toml"], true),
            rule("target-ra", &["Cargo.toml", "rust-project.json"], false),
        ])
    );
}

#[tokio::test]
async fn a_file_that_writes_nothing_of_the_cleanup_leaves_its_layer_empty() {
    let layer = read_file("[timing]\npoll_interval = 3\n").await.unwrap();
    assert_eq!(layer.cleanup, PartialSettings::default().cleanup);
    assert!(layer.recipes.is_empty());
}

#[tokio::test]
async fn what_the_file_gets_wrong_about_the_cleanup_is_refused_naming_the_key() {
    let cases = [
        ("[cleanup]\nmode = \"enforce\"", "cleanup.mode"),
        ("[cleanup]\nmode = \"ON\"", "cleanup.mode"),
        ("[cleanup]\nidle_after = \"soon\"", "idle_after"),
        ("[cleanup]\nmax_hold = -1", "max_hold"),
        ("[cleanup]\ncolour = 1", "colour"),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"..\", beside = [\"Cargo.toml\"] }]",
            "recipes.cargo.artifacts[0]",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"a/b\", beside = [\"Cargo.toml\"] }]",
            "recipes.cargo.artifacts[0]",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"\", beside = [\"Cargo.toml\"] }]",
            "recipes.cargo.artifacts[0]",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"target\" }]",
            "recipes.cargo.artifacts[0]",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"target\", beside = [] }]",
            "recipes.cargo.artifacts[0]",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"target\", beside = [\"a/Cargo.toml\"] }]",
            "recipes.cargo.artifacts[0]",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"target\", beside = [\"x\"], shell = true }]",
            "shell",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"ok\", beside = [\"x\"] }, { dir = \".\", beside = [\"x\"] }]",
            "recipes.cargo.artifacts[1]",
        ),
    ];
    for (text, names) in cases {
        let error = read_file(text).await.unwrap_err();
        assert!(
            matches!(error.0, ConfigReadError::Parse { .. }),
            "{text:?}: {:?}",
            error.0
        );
        let shown = shown(&error);
        assert!(shown.contains(names), "{text:?}: {names} not in {shown}");
    }
}

#[tokio::test]
async fn the_disk_alert_may_clean_and_memory_and_swap_may_not() {
    let layer = read_file(
        "[health.disk]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
         on_alert = [{ do = \"command\", argv = [\"true\"] }, { do = \"clean\" }]\n",
    )
    .await
    .unwrap();
    let reactions = layer.health.disk.unwrap().on_alert.unwrap();
    assert_eq!(reactions.len(), 2);
    assert_eq!(reactions[1], Conditioned::always(DiskReaction::Clean));

    for (text, key) in [
        (
            "[health.memory]\non_alert = [{ do = \"clean\" }]",
            "health.memory.on_alert[0].do",
        ),
        (
            "[health.swap]\non_alert = [{ do = \"clean\" }]",
            "health.swap.on_alert[0].do",
        ),
    ] {
        let error = read_file(text).await.unwrap_err();
        let shown = shown(&error);
        assert!(shown.contains(key), "{text:?}: {key} not in {shown}");
        assert!(shown.contains("the only one is \"command\""), "{shown}");
    }
}

#[tokio::test]
async fn a_cleaning_that_is_given_an_argv_is_refused_naming_the_key() {
    let error = read_file(
        "[health.disk]\non_alert = [{ do = \"clean\", argv = [\"rm\", \"-rf\", \"/\"] }]",
    )
    .await
    .unwrap_err();
    let shown = shown(&error);
    assert!(shown.contains("health.disk.on_alert[0].argv"), "{shown}");
}

#[tokio::test]
async fn a_clean_in_the_alert_of_the_disk_is_shown_by_config_show() {
    let layer = read_file(
        "[health.disk]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
         on_alert = [{ do = \"clean\" }]\n",
    )
    .await
    .unwrap();
    let sourced = from_file(layer).unwrap();
    let lines = config_show(&sourced, false);
    let line = lines
        .iter()
        .find(|line| line.key == "health.disk.on_alert")
        .unwrap();
    assert_eq!(
        line.value,
        ConfigValue::Reactions(vec![Conditioned::always(DiskReaction::Clean)])
    );
}

// ── the environment ────────────────────────────────────────────────────────

#[tokio::test]
async fn the_environment_sets_the_three_scalars_of_the_cleanup() {
    let layer = read_env(&[
        ("LANECTL_CLEANUP_MODE", "on"),
        ("LANECTL_CLEANUP_IDLE_AFTER", "90"),
        ("LANECTL_CLEANUP_MAX_HOLD", "0.5"),
    ])
    .await
    .unwrap();

    assert_eq!(layer.cleanup.mode, Some(CleanMode::On));
    assert_eq!(layer.cleanup.idle_after, Some(Span::from_secs(90)));
    assert_eq!(layer.cleanup.max_hold, Some(Span::from_micros(500_000)));
}

#[tokio::test]
async fn an_unset_or_empty_variable_writes_nothing_and_a_wrong_one_is_refused_naming_the_variable()
{
    let layer = read_env(&[("LANECTL_CLEANUP_MODE", "")]).await.unwrap();
    assert_eq!(layer.cleanup.mode, None);

    for (name, value) in [
        ("LANECTL_CLEANUP_MODE", "maybe"),
        ("LANECTL_CLEANUP_IDLE_AFTER", "soon"),
        ("LANECTL_CLEANUP_MAX_HOLD", "-3"),
    ] {
        let error = read_env(&[(name, value)]).await.unwrap_err();
        assert!(shown(&error).contains(name), "{name}: {}", shown(&error));
    }
}
