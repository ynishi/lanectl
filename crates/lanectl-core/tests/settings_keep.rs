//! The setting `cleanup.keep`: the places whose build output is never removed.
//! Its default, how the settings file writes it and how the layers give it,
//! what is refused naming the key, and that the environment does not set it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;
use std::path::PathBuf;

use lanectl_core::app::settings::{ConfigValue, Layer, PartialSettings, SettingsError};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::cleanup::{Keep, KeepPath, Keeps};
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

fn paths(list: &[&str]) -> Option<Vec<PathBuf>> {
    Some(list.iter().map(PathBuf::from).collect())
}

fn keeping(list: &[&str]) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.cleanup.keep = paths(list);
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

fn kept_paths(sourced: &SourcedSettings) -> Vec<String> {
    sourced
        .settings()
        .cleanup()
        .keep()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn invalid(error: SettingsError) -> (String, String) {
    match error {
        SettingsError::Invalid { key, reason } => (key, reason),
        other => panic!("not an invalid value: {other:?}"),
    }
}

// ── the values ─────────────────────────────────────────────────────────────

#[test]
fn nothing_is_kept_by_default_and_config_show_says_so() {
    let sourced = from_file(PartialSettings::default()).unwrap();
    assert!(sourced.settings().cleanup().keep().is_empty());
    let lines = config_show(&sourced, true);
    let line = lines
        .iter()
        .find(|line| line.key == "cleanup.keep")
        .unwrap();
    assert_eq!(line.value, ConfigValue::Paths(Vec::new()));
    assert_eq!(line.layer, Some(Layer::Default));
}

#[test]
fn the_paths_written_are_the_places_kept_and_config_show_names_the_layer() {
    let sourced = from_file(keeping(&["/work/main", "/work/other"])).unwrap();

    assert_eq!(kept_paths(&sourced), ["/work/main", "/work/other"]);
    let lines = config_show(&sourced, true);
    let line = lines
        .iter()
        .find(|line| line.key == "cleanup.keep")
        .unwrap();
    assert_eq!(
        line.value,
        ConfigValue::Paths(vec![
            PathBuf::from("/work/main"),
            PathBuf::from("/work/other")
        ])
    );
    assert_eq!(line.layer, Some(Layer::File));
}

#[test]
fn a_path_is_written_one_way_and_a_path_listed_twice_is_one_keep() {
    let sourced = from_file(keeping(&["/work/main/", "/work/./main", "/work/other"])).unwrap();
    assert_eq!(kept_paths(&sourced), ["/work/main", "/work/other"]);
}

#[test]
fn the_layer_that_writes_the_list_replaces_the_list_below_it() {
    let sourced = layered(
        keeping(&["/work/a", "/work/b"]),
        keeping(&["/work/c"]),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(kept_paths(&sourced), ["/work/c"]);
    assert_eq!(sourced.layer_of("cleanup.keep"), Some(Layer::Env));

    let emptied = layered(
        keeping(&["/work/a"]),
        PartialSettings::default(),
        keeping(&[]),
    )
    .unwrap();
    assert!(kept_paths(&emptied).is_empty());
    assert_eq!(emptied.layer_of("cleanup.keep"), Some(Layer::Args));
}

#[test]
fn a_keep_of_the_settings_is_a_line_that_is_never_stored() {
    let sourced = from_file(keeping(&["/work/main"])).unwrap();
    let lines = sourced.settings().cleanup().keep().to_vec();
    let keeps = Keeps::new([], lines);
    assert_eq!(
        keeps.all(),
        [Keep::Settings {
            path: KeepPath::new("/work/main").unwrap()
        }]
    );
}

// ── what is refused ────────────────────────────────────────────────────────

#[test]
fn a_relative_path_is_refused_naming_the_key_and_the_path() {
    for relative in ["work/main", ".", "../main", "main"] {
        let error = from_file(keeping(&["/work/ok", relative])).unwrap_err();
        let (key, reason) = invalid(error);
        assert_eq!(key, "cleanup.keep", "{relative}");
        assert!(reason.contains(relative), "{relative}: {reason}");
        assert!(reason.contains("absolute"), "{relative}: {reason}");
    }
}

#[test]
fn a_bad_value_that_a_later_layer_overrides_is_not_an_error() {
    let sourced = layered(
        keeping(&["relative"]),
        keeping(&["/work/fine"]),
        PartialSettings::default(),
    )
    .unwrap();
    assert_eq!(kept_paths(&sourced), ["/work/fine"]);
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
async fn the_file_writes_the_list_in_the_cleanup_table() {
    let layer = read_file("[cleanup]\nkeep = [\"/work/main\", \"/work/other\"]\n")
        .await
        .unwrap();
    assert_eq!(layer.cleanup.keep, paths(&["/work/main", "/work/other"]));

    let empty = read_file("[cleanup]\nkeep = []\n").await.unwrap();
    assert_eq!(empty.cleanup.keep, Some(Vec::new()));

    let nothing = read_file("[cleanup]\nmax_hold = 60\n").await.unwrap();
    assert_eq!(nothing.cleanup.keep, None);
}

#[tokio::test]
async fn a_list_that_is_not_a_list_of_text_is_refused_naming_the_key() {
    for text in [
        "[cleanup]\nkeep = \"/work/main\"",
        "[cleanup]\nkeep = [1, 2]",
        "[cleanup]\nkeep = [[\"/work/main\"]]",
    ] {
        let error = read_file(text).await.unwrap_err();
        assert!(matches!(error, ConfigReadError::Parse { .. }), "{error:?}");
        let shown = format!(
            "{error:?} {}",
            error.source().map(ToString::to_string).unwrap_or_default()
        );
        assert!(shown.contains("keep"), "{text:?}: {shown}");
    }
}

#[tokio::test]
async fn the_environment_does_not_set_a_list() {
    let layer = read_env(&[
        ("LANECTL_CLEANUP_KEEP", "/work/main"),
        ("LANECTL_CLEANUP_MAX_HOLD", "60"),
    ])
    .await;
    assert_eq!(
        layer.cleanup.keep, None,
        "a variable is ignored, with a warning"
    );
    assert!(
        layer.cleanup.max_hold.is_some(),
        "the scalars still are read"
    );
}
