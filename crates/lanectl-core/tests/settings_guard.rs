//! The settings of the guard: `timing.guard_tick`, the `guard` section and the
//! `heavy` and `daemons` lists of a recipe. Their defaults, how the layers give
//! them, what is refused, and how the settings file and the environment are
//! read.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::key::{GuardKey, TimingKey};
use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialGuard, PartialRecipe, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::guard::{GuardMode, GuardPolicy, ProcessPattern};
use lanectl_core::domain::ids::RecipeName;
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

fn pattern(program: &[&str], any_arg: &[&str], no_arg: &[&str]) -> ProcessPattern {
    let owned = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
    ProcessPattern::new(owned(program), owned(any_arg), owned(no_arg)).unwrap()
}

fn layered(
    file: PartialSettings,
    env: PartialSettings,
    args: PartialSettings,
) -> Result<SourcedSettings, SettingsError> {
    Settings::layered(file, env, args)
}

fn defaults() -> SourcedSettings {
    layered(
        PartialSettings::default(),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap()
}

fn guard(edit: impl FnOnce(&mut PartialGuard)) -> PartialSettings {
    let mut partial = PartialSettings::default();
    edit(&mut partial.guard);
    partial
}

fn tick(secs: u64) -> PartialSettings {
    let mut partial = PartialSettings::default();
    partial.timing.guard_tick = Some(Span::from_secs(secs));
    partial
}

fn recipe(name: &str) -> RecipeName {
    RecipeName::new(name).unwrap()
}

fn invalid_key(error: SettingsError) -> String {
    match error {
        SettingsError::Invalid { key, .. } => key,
        other => panic!("not an invalid value: {other:?}"),
    }
}

#[test]
fn the_defaults_are_shadow_fifteen_seconds_five_second_ticks_and_rust_analyzer_left_alone() {
    let sourced = defaults();
    let settings = sourced.settings();

    assert_eq!(settings.timing().guard_tick(), Span::from_secs(5));
    assert_eq!(settings.guard().mode(), GuardMode::Shadow);
    assert_eq!(settings.guard().confirm_after(), Span::from_secs(15));
    assert_eq!(
        settings.guard().exempt_ancestors(),
        [pattern(&["rust-analyzer"], &[], &[])]
    );
    assert_eq!(
        settings.guard().policy(),
        GuardPolicy {
            mode: GuardMode::Shadow,
            confirm_after: Span::from_secs(15)
        }
    );
    for key in [
        "timing.guard_tick",
        "guard.mode",
        "guard.confirm_after",
        "guard.exempt_ancestors",
    ] {
        assert_eq!(sourced.layer_of(key), Some(Layer::Default), "{key}");
    }
}

#[test]
fn the_keys_are_spelt_in_one_place() {
    assert!(TimingKey::ALL.contains(&TimingKey::GuardTick));
    assert_eq!(TimingKey::GuardTick.key(), "timing.guard_tick");
    let keys: Vec<&str> = GuardKey::ALL.iter().map(|key| key.key()).collect();
    assert_eq!(
        keys,
        [
            "guard.mode",
            "guard.confirm_after",
            "guard.exempt_ancestors"
        ]
    );
}

#[test]
fn every_built_in_recipe_with_a_build_has_its_heavy_commands_and_gradle_has_daemons() {
    let sourced = defaults();
    let recipes = sourced.settings().recipes();
    for name in ["cargo", "dotnet", "gradle", "node"] {
        assert!(
            !recipes.get(&recipe(name)).unwrap().heavy().is_empty(),
            "{name}"
        );
    }
    assert!(!recipes.get(&recipe("gradle")).unwrap().daemons().is_empty());
    assert!(recipes.get(&recipe("cargo")).unwrap().daemons().is_empty());
}

#[test]
fn config_show_lists_the_guard_keys_and_the_lists_of_each_recipe_with_their_layer() {
    let sourced = defaults();
    let lines = config_show(&sourced, true);
    let find = |key: &str| lines.iter().find(|line| line.key == key).unwrap();
    assert_eq!(
        find("guard.mode").value,
        ConfigValue::GuardMode(GuardMode::Shadow)
    );
    assert_eq!(
        find("guard.confirm_after").value,
        ConfigValue::Span(Span::from_secs(15))
    );
    assert_eq!(
        find("guard.exempt_ancestors").value,
        ConfigValue::Processes(vec![pattern(&["rust-analyzer"], &[], &[])])
    );
    assert_eq!(
        find("timing.guard_tick").value,
        ConfigValue::Span(Span::from_secs(5))
    );
    for name in ["cargo", "dotnet", "gradle", "node"] {
        for list in ["heavy", "daemons"] {
            let line = find(&format!("recipes.{name}.{list}"));
            assert_eq!(line.layer, Some(Layer::Default));
            assert!(matches!(line.value, ConfigValue::Processes(_)));
        }
    }
}

#[test]
fn the_file_the_environment_and_the_command_line_each_win_over_the_one_before() {
    let sourced = layered(
        guard(|g| g.mode = Some(GuardMode::Off)),
        guard(|g| g.mode = Some(GuardMode::Shadow)),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(sourced.settings().guard().mode(), GuardMode::Shadow);
    assert_eq!(sourced.layer_of("guard.mode"), Some(Layer::Env));

    let sourced = layered(
        guard(|g| g.confirm_after = Some(Span::from_secs(30))),
        PartialSettings::default(),
        guard(|g| g.confirm_after = Some(Span::from_secs(20))),
    )
    .unwrap();
    assert_eq!(
        sourced.settings().guard().confirm_after(),
        Span::from_secs(20)
    );
    assert_eq!(sourced.layer_of("guard.confirm_after"), Some(Layer::Args));

    let sourced = layered(
        tick(2),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(sourced.settings().timing().guard_tick(), Span::from_secs(2));
    assert_eq!(sourced.layer_of("timing.guard_tick"), Some(Layer::File));
}

#[test]
fn a_layer_that_writes_a_list_replaces_the_whole_list_of_the_layers_below_it() {
    let mut file = PartialSettings::default();
    file.recipes.insert(
        recipe("cargo"),
        PartialRecipe {
            heavy: Some(vec![
                pattern(&["cargo"], &["build"], &[]),
                pattern(&["just"], &[], &[]),
            ]),
            daemons: Some(vec![pattern(&["sccache"], &[], &[])]),
            ..PartialRecipe::default()
        },
    );
    let mut env = PartialSettings::default();
    env.recipes.insert(
        recipe("cargo"),
        PartialRecipe {
            heavy: Some(vec![pattern(&["cargo"], &["test"], &[])]),
            ..PartialRecipe::default()
        },
    );
    let mut args = guard(|g| g.exempt_ancestors = Some(vec![pattern(&["code"], &[], &[])]));
    args.recipes.insert(
        recipe("bazel"),
        PartialRecipe {
            class: Some("build".try_into().unwrap()),
            heavy: Some(vec![pattern(&["bazel"], &["build"], &[])]),
            ..PartialRecipe::default()
        },
    );

    let sourced = layered(file, env, args).unwrap();

    let settings = sourced.settings();
    let cargo = settings.recipes().get(&recipe("cargo")).unwrap();
    assert_eq!(cargo.heavy(), [pattern(&["cargo"], &["test"], &[])]);
    assert_eq!(cargo.daemons(), [pattern(&["sccache"], &[], &[])]);
    assert_eq!(sourced.layer_of("recipes.cargo.heavy"), Some(Layer::Env));
    assert_eq!(sourced.layer_of("recipes.cargo.daemons"), Some(Layer::File));
    let bazel = settings.recipes().get(&recipe("bazel")).unwrap();
    assert_eq!(bazel.heavy(), [pattern(&["bazel"], &["build"], &[])]);
    assert!(bazel.daemons().is_empty());
    assert_eq!(sourced.layer_of("recipes.bazel.heavy"), Some(Layer::Args));
    assert_eq!(
        settings.guard().exempt_ancestors(),
        [pattern(&["code"], &[], &[])]
    );
    assert_eq!(
        sourced.layer_of("guard.exempt_ancestors"),
        Some(Layer::Args)
    );
    let gradle = settings.recipes().get(&recipe("gradle")).unwrap();
    assert!(
        !gradle.heavy().is_empty(),
        "a recipe nobody wrote keeps its own"
    );
}

#[test]
fn a_list_written_empty_turns_the_patterns_off() {
    let mut file = PartialSettings::default();
    file.recipes.insert(
        recipe("node"),
        PartialRecipe {
            heavy: Some(Vec::new()),
            ..PartialRecipe::default()
        },
    );
    file.guard.exempt_ancestors = Some(Vec::new());

    let sourced = layered(file, PartialSettings::default(), PartialSettings::default()).unwrap();

    assert!(
        sourced
            .settings()
            .recipes()
            .get(&recipe("node"))
            .unwrap()
            .heavy()
            .is_empty()
    );
    assert!(sourced.settings().guard().exempt_ancestors().is_empty());
}

#[test]
fn a_confirming_time_shorter_than_two_ticks_is_refused_naming_its_key() {
    let tight = layered(
        guard(|g| g.confirm_after = Some(Span::from_micros(9_999_999))),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap_err();
    assert_eq!(invalid_key(tight), "guard.confirm_after");
    let message = layered(
        guard(|g| g.confirm_after = Some(Span::from_secs(9))),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(message.contains("guard.confirm_after"), "{message}");
    assert!(message.contains("timing.guard_tick"), "{message}");
}

#[test]
fn a_confirming_time_of_exactly_two_ticks_is_accepted() {
    let sourced = layered(
        guard(|g| g.confirm_after = Some(Span::from_secs(10))),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(
        sourced.settings().guard().confirm_after(),
        Span::from_secs(10)
    );
}

#[test]
fn a_longer_tick_alone_lengthens_the_default_confirming_time_and_it_stays_the_default() {
    for (ticks, expected) in [(7, 15), (8, 16), (10, 20)] {
        let sourced = layered(
            tick(ticks),
            PartialSettings::default(),
            PartialSettings::default(),
        )
        .unwrap();
        assert_eq!(
            sourced.settings().guard().confirm_after(),
            Span::from_secs(expected),
            "a tick of {ticks} s"
        );
        assert_eq!(
            sourced.layer_of("guard.confirm_after"),
            Some(Layer::Default)
        );
    }
}

#[test]
fn a_confirming_time_that_a_layer_wrote_is_still_held_to_twice_the_tick() {
    let error = layered(
        tick(10),
        guard(|g| g.confirm_after = Some(Span::from_secs(15))),
        PartialSettings::default(),
    )
    .unwrap_err();
    assert_eq!(invalid_key(error), "guard.confirm_after");
    let both = layered(
        tick(10),
        PartialSettings::default(),
        guard(|g| g.confirm_after = Some(Span::from_secs(20))),
    )
    .unwrap();
    assert_eq!(both.settings().guard().confirm_after(), Span::from_secs(20));
    assert_eq!(both.layer_of("guard.confirm_after"), Some(Layer::Args));
}

#[test]
fn a_check_is_made_on_the_merged_values_so_a_later_layer_can_undo_a_bad_one() {
    let sourced = layered(
        guard(|g| g.confirm_after = Some(Span::from_secs(1))),
        PartialSettings::default(),
        guard(|g| g.confirm_after = Some(Span::from_secs(15))),
    );
    assert!(sourced.is_ok());
}

#[test]
fn a_zero_tick_or_a_zero_confirming_time_is_refused_naming_its_key() {
    let zero_tick = layered(
        PartialSettings {
            timing: lanectl_core::app::settings::PartialTiming {
                guard_tick: Some(Span::from_micros(0)),
                ..Default::default()
            },
            ..PartialSettings::default()
        },
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap_err();
    assert_eq!(invalid_key(zero_tick), "timing.guard_tick");
    let zero_confirm = layered(
        guard(|g| g.confirm_after = Some(Span::from_micros(0))),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap_err();
    assert_eq!(invalid_key(zero_confirm), "guard.confirm_after");
}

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

fn env_of(pairs: &[(&str, &str)]) -> Environment {
    Environment::from_pairs(pairs.iter().map(|(name, value)| (*name, *value)))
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
    match read_layers(&env_of(pairs), &locations).await {
        Ok(layers) => Ok(layers.env),
        Err(error) => {
            let cause = error.source().map(ToString::to_string).unwrap_or_default();
            Err((error, cause))
        }
    }
}

#[tokio::test]
async fn the_file_writes_the_guard_section_and_the_lists_of_a_recipe() {
    let text = r#"
[timing]
guard_tick = 2.5

[guard]
mode = "off"
confirm_after = 30
exempt_ancestors = [{ program = ["code", "cursor"], no_arg = ["--stop"] }, { program = ["idea"] }]

[recipes.cargo]
heavy = [{ program = ["cargo"], any_arg = ["build", "test"], no_arg = ["--help"] }]
daemons = []
"#;

    let layer = read_file(text).await.unwrap();

    assert_eq!(layer.timing.guard_tick, Some(Span::from_micros(2_500_000)));
    assert_eq!(layer.guard.mode, Some(GuardMode::Off));
    assert_eq!(layer.guard.confirm_after, Some(Span::from_secs(30)));
    assert_eq!(
        layer.guard.exempt_ancestors,
        Some(vec![
            pattern(&["code", "cursor"], &[], &["--stop"]),
            pattern(&["idea"], &[], &[])
        ])
    );
    let cargo = &layer.recipes[&recipe("cargo")];
    assert_eq!(
        cargo.heavy,
        Some(vec![pattern(&["cargo"], &["build", "test"], &["--help"])])
    );
    assert_eq!(cargo.daemons, Some(Vec::new()));
}

#[tokio::test]
async fn what_the_file_does_not_write_is_not_in_its_layer() {
    let layer = read_file("[guard]\nmode = \"shadow\"\n").await.unwrap();

    assert_eq!(layer.guard.mode, Some(GuardMode::Shadow));
    assert_eq!(layer.guard.confirm_after, None);
    assert_eq!(layer.guard.exempt_ancestors, None);
    assert_eq!(layer.timing.guard_tick, None);
}

#[tokio::test]
async fn the_mode_enforce_is_refused_naming_the_key_and_saying_it_is_not_available_yet() {
    let (error, cause) = read_file("[guard]\nmode = \"enforce\"\n")
        .await
        .unwrap_err();

    assert!(matches!(error, ConfigReadError::Parse { .. }), "{error:?}");
    assert!(cause.contains("guard.mode"), "{cause}");
    assert!(cause.contains("not available yet"), "{cause}");
}

#[tokio::test]
async fn the_wrong_shapes_of_the_guard_settings_are_parse_errors_naming_the_key() {
    let cases = [
        ("[guard]\nmode = \"loud\"\n", "guard.mode"),
        ("[guard]\nmode = 1\n", "mode"),
        ("[guard]\nconfirm_after = -3\n", "confirm_after"),
        ("[guard]\ncolour = \"red\"\n", "colour"),
        (
            "[guard]\nexempt_ancestors = [{ any_arg = [\"x\"] }]\n",
            "guard.exempt_ancestors[0]",
        ),
        (
            "[guard]\nexempt_ancestors = [{ program = [\"ok\"] }, { program = [] }]\n",
            "guard.exempt_ancestors[1]",
        ),
        (
            "[guard]\nexempt_ancestors = [{ program = [\"\"] }]\n",
            "guard.exempt_ancestors[0]",
        ),
        (
            "[guard]\nexempt_ancestors = [{ program = [\"a\"], extra = 1 }]\n",
            "extra",
        ),
        (
            "[recipes.cargo]\nheavy = [{ program = [] }]\n",
            "recipes.cargo.heavy[0]",
        ),
        (
            "[recipes.cargo]\ndaemons = [{ program = [\"a\"] }, { }]\n",
            "recipes.cargo.daemons[1]",
        ),
        ("[recipes.cargo]\nheavy = \"cargo build\"\n", "heavy"),
        ("[timing]\nguard_tick = \"fast\"\n", "guard_tick"),
    ];
    for (text, names) in cases {
        let (error, cause) = read_file(text).await.unwrap_err();
        assert!(
            matches!(error, ConfigReadError::Parse { .. }),
            "{text:?}: {error:?}"
        );
        let shown = format!(
            "{error:?} {cause} {}",
            error.source().map(|s| format!("{s:?}")).unwrap_or_default()
        );
        assert!(shown.contains(names), "{text:?}: {names} not in {shown}");
    }
}

#[tokio::test]
async fn the_environment_writes_the_scalar_keys_of_the_guard() {
    let layer = read_env(&[
        ("LANECTL_TIMING_GUARD_TICK", "1.5"),
        ("LANECTL_GUARD_MODE", "off"),
        ("LANECTL_GUARD_CONFIRM_AFTER", "20"),
    ])
    .await
    .unwrap();

    assert_eq!(layer.timing.guard_tick, Some(Span::from_micros(1_500_000)));
    assert_eq!(layer.guard.mode, Some(GuardMode::Off));
    assert_eq!(layer.guard.confirm_after, Some(Span::from_secs(20)));
    assert_eq!(layer.guard.exempt_ancestors, None);
}

#[tokio::test]
async fn an_empty_variable_is_the_same_as_an_unset_one() {
    let layer = read_env(&[
        ("LANECTL_GUARD_MODE", ""),
        ("LANECTL_GUARD_CONFIRM_AFTER", ""),
    ])
    .await
    .unwrap();

    assert_eq!(layer.guard, PartialGuard::default());
}

#[tokio::test]
async fn a_variable_of_the_wrong_shape_is_a_parse_error_naming_it_and_enforce_is_refused() {
    let cases = [
        ("LANECTL_GUARD_MODE", "enforce", "not available yet"),
        ("LANECTL_GUARD_MODE", "loud", "not a guard mode"),
        (
            "LANECTL_GUARD_CONFIRM_AFTER",
            "soon",
            "not a length of time",
        ),
        ("LANECTL_TIMING_GUARD_TICK", "-1", "not a length of time"),
    ];
    for (name, value, says) in cases {
        let (error, cause) = read_env(&[(name, value)]).await.unwrap_err();
        assert!(
            matches!(&error, ConfigReadError::Parse {
                origin: lanectl_core::infra::ConfigOrigin::Env(n), ..
            } if n == name),
            "{name}={value}: {error:?}"
        );
        assert!(cause.contains(says), "{name}={value}: {cause}");
    }
}

#[tokio::test]
async fn the_exempt_list_has_no_variable() {
    let layer = read_env(&[("LANECTL_GUARD_EXEMPT_ANCESTORS", "code")])
        .await
        .unwrap();

    assert_eq!(
        layer.guard,
        PartialGuard::default(),
        "ignored, with a warning"
    );
}
