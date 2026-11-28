//! The settings of a guard that can stop what it finds: `guard.mode = "enforce"`
//! in the file and in the environment, `guard.stop_grace`, and the default,
//! which stays `shadow`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialGuard, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::guard::{GuardMode, GuardPolicy};
use lanectl_core::domain::time::Span;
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

#[test]
fn the_default_mode_is_shadow_and_the_default_grace_is_ten_seconds() {
    let sourced = defaults();
    let guard = sourced.settings().guard();
    assert_eq!(guard.mode(), GuardMode::Shadow);
    assert_eq!(guard.stop_grace(), Span::from_secs(10));
    assert_eq!(
        guard.policy(),
        GuardPolicy {
            mode: GuardMode::Shadow,
            confirm_after: Span::from_secs(15),
            stop_grace: Span::from_secs(10),
        }
    );
    assert_eq!(sourced.layer_of("guard.mode"), Some(Layer::Default));
    assert_eq!(sourced.layer_of("guard.stop_grace"), Some(Layer::Default));
}

#[test]
fn a_layer_that_writes_enforce_gives_the_mode_and_the_policy_carries_it() {
    let sourced = layered(
        guard(|g| g.mode = Some(GuardMode::Enforce)),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(sourced.settings().guard().mode(), GuardMode::Enforce);
    assert_eq!(sourced.settings().guard().policy().mode, GuardMode::Enforce);
    assert_eq!(sourced.layer_of("guard.mode"), Some(Layer::File));
}

#[test]
fn the_grace_is_taken_from_the_last_layer_that_writes_it_and_is_never_zero() {
    let sourced = layered(
        guard(|g| g.stop_grace = Some(Span::from_secs(30))),
        guard(|g| g.stop_grace = Some(Span::from_secs(20))),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(sourced.settings().guard().stop_grace(), Span::from_secs(20));
    assert_eq!(sourced.layer_of("guard.stop_grace"), Some(Layer::Env));
    assert_eq!(
        sourced.settings().guard().policy().stop_grace,
        Span::from_secs(20)
    );

    let refused = layered(
        guard(|g| g.stop_grace = Some(Span::from_micros(0))),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap_err();
    assert!(
        matches!(&refused, SettingsError::Invalid { key, .. } if key == "guard.stop_grace"),
        "{refused:?}"
    );
}

#[test]
fn config_show_lists_the_mode_and_the_grace_with_their_layer() {
    let sourced = layered(
        guard(|g| {
            g.mode = Some(GuardMode::Enforce);
            g.stop_grace = Some(Span::from_secs(3));
        }),
        PartialSettings::default(),
        PartialSettings::default(),
    )
    .unwrap();
    let lines = config_show(&sourced, true);
    let find = |key: &str| lines.iter().find(|line| line.key == key).unwrap();
    assert_eq!(
        find("guard.mode").value,
        ConfigValue::GuardMode(GuardMode::Enforce)
    );
    assert_eq!(find("guard.mode").layer, Some(Layer::File));
    assert_eq!(
        find("guard.stop_grace").value,
        ConfigValue::Span(Span::from_secs(3))
    );
}

#[tokio::test]
async fn the_file_writes_enforce_and_the_grace() {
    let layer = read_file("[guard]\nmode = \"enforce\"\nstop_grace = 4.5\n")
        .await
        .unwrap();
    assert_eq!(layer.guard.mode, Some(GuardMode::Enforce));
    assert_eq!(layer.guard.stop_grace, Some(Span::from_micros(4_500_000)));
}

#[tokio::test]
async fn the_environment_writes_enforce_and_the_grace() {
    let layer = read_env(&[
        ("LANECTL_GUARD_MODE", "enforce"),
        ("LANECTL_GUARD_STOP_GRACE", "7"),
    ])
    .await
    .unwrap();
    assert_eq!(layer.guard.mode, Some(GuardMode::Enforce));
    assert_eq!(layer.guard.stop_grace, Some(Span::from_secs(7)));
}

#[tokio::test]
async fn a_mode_that_is_none_of_the_three_is_refused_and_the_message_names_all_three() {
    let (error, cause) = read_file("[guard]\nmode = \"loud\"\n").await.unwrap_err();
    assert!(matches!(error, ConfigReadError::Parse { .. }), "{error:?}");
    assert!(cause.contains("guard.mode"), "{cause}");
    for mode in ["off", "shadow", "enforce"] {
        assert!(cause.contains(&format!("\"{mode}\"")), "{cause}");
    }
    let (_, cause) = read_env(&[("LANECTL_GUARD_MODE", "loud")])
        .await
        .unwrap_err();
    assert!(cause.contains("not a guard mode"), "{cause}");
    assert!(cause.contains("\"enforce\""), "{cause}");
}

#[tokio::test]
async fn a_grace_of_the_wrong_shape_names_its_key() {
    let (_, cause) = read_file("[guard]\nstop_grace = -1\n").await.unwrap_err();
    assert!(cause.contains("guard.stop_grace"), "{cause}");
    let (_, cause) = read_env(&[("LANECTL_GUARD_STOP_GRACE", "soon")])
        .await
        .unwrap_err();
    assert!(cause.contains("not a length of time"), "{cause}");
}
