//! The setting that says how much of what runs below a stray the guard stops
//! with it: `guard.stop_scope`, in the file and in the environment, its default
//! (`process`, which is what the guard did before the setting) and `config show`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::key::GuardKey;
use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialGuard, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::guard::StopScope;
use lanectl_core::infra::config_toml::environment_settings;
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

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

async fn read_file(text: &str) -> Result<PartialSettings, (ConfigReadError, String)> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, text).await.unwrap();
    let locations = Locations {
        config_file: ConfigFile {
            path: path.clone(),
            required: true,
        },
        state_dir: path.with_file_name("state"),
    };
    match read_layers(&Environment::default(), &locations).await {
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

#[test]
fn the_default_scope_is_the_process_alone() {
    let sourced = defaults();
    assert_eq!(sourced.settings().guard().stop_scope(), StopScope::Process);
    assert_eq!(sourced.layer_of("guard.stop_scope"), Some(Layer::Default));
}

#[test]
fn the_scope_is_taken_from_the_last_layer_that_writes_it() {
    let sourced = layered(
        guard(|g| g.stop_scope = Some(StopScope::Tree)),
        guard(|g| g.stop_scope = Some(StopScope::Process)),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(sourced.settings().guard().stop_scope(), StopScope::Process);
    assert_eq!(sourced.layer_of("guard.stop_scope"), Some(Layer::Env));

    let sourced = layered(
        PartialSettings::default(),
        PartialSettings::default(),
        guard(|g| g.stop_scope = Some(StopScope::Tree)),
    )
    .unwrap();
    assert_eq!(sourced.settings().guard().stop_scope(), StopScope::Tree);
    assert_eq!(sourced.layer_of("guard.stop_scope"), Some(Layer::Args));
}

#[test]
fn the_key_is_spelt_in_the_key_table_and_the_environment_can_set_it() {
    assert_eq!(GuardKey::StopScope.key(), "guard.stop_scope");
    assert!(GuardKey::ALL.contains(&GuardKey::StopScope));
    assert!(
        environment_settings()
            .iter()
            .any(|setting| setting.key == "guard.stop_scope")
    );
}

#[test]
fn config_show_lists_the_scope_with_its_layer() {
    let sourced = layered(
        guard(|g| g.stop_scope = Some(StopScope::Tree)),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();
    let lines = config_show(&sourced, true);
    let line = lines
        .iter()
        .find(|line| line.key == "guard.stop_scope")
        .unwrap();
    assert_eq!(line.value, ConfigValue::StopScope(StopScope::Tree));
    assert_eq!(line.layer, Some(Layer::File));

    let lines = config_show(&defaults(), true);
    let line = lines
        .iter()
        .find(|line| line.key == "guard.stop_scope")
        .unwrap();
    assert_eq!(line.value, ConfigValue::StopScope(StopScope::Process));
    assert_eq!(line.layer, Some(Layer::Default));
}

#[tokio::test]
async fn the_file_and_the_environment_write_the_scope() {
    for (name, scope) in [("process", StopScope::Process), ("tree", StopScope::Tree)] {
        let layer = read_file(&format!("[guard]\nstop_scope = \"{name}\"\n"))
            .await
            .unwrap();
        assert_eq!(layer.guard.stop_scope, Some(scope), "file {name}");
        let layer = read_env(&[("LANECTL_GUARD_STOP_SCOPE", name)])
            .await
            .unwrap();
        assert_eq!(layer.guard.stop_scope, Some(scope), "environment {name}");
    }
    let layer = read_file("[guard]\nmode = \"shadow\"\n").await.unwrap();
    assert_eq!(layer.guard.stop_scope, None, "a key not written is absent");
}

#[tokio::test]
async fn a_scope_that_is_neither_is_refused_and_the_message_names_both() {
    let (error, cause) = read_file("[guard]\nstop_scope = \"group\"\n")
        .await
        .unwrap_err();
    assert!(matches!(error, ConfigReadError::Parse { .. }), "{error:?}");
    assert!(cause.contains("guard.stop_scope"), "{cause}");
    for scope in ["process", "tree"] {
        assert!(cause.contains(&format!("\"{scope}\"")), "{cause}");
    }
    let (_, cause) = read_env(&[("LANECTL_GUARD_STOP_SCOPE", "group")])
        .await
        .unwrap_err();
    assert!(cause.contains("not a stop scope"), "{cause}");
    assert!(cause.contains("\"tree\""), "{cause}");
}
