//! The settings of the cleanup that stay beside `[space]`: `cleanup.max_hold`
//! (and the time of the work under a hold it gives), and the refusal of the
//! keys that were removed, each naming the `[space]` key that replaced it.
//! `cleanup.keep` has its own tests (`settings_keep.rs`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::key::{RemovedKey, RemovedRecipeKey};
use lanectl_core::app::settings::{ConfigValue, Layer, PartialSettings, SettingsError};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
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

fn refusal(error: SettingsError) -> (String, String) {
    match error {
        SettingsError::Invalid { key, reason } => (key, reason),
        other => panic!("not an invalid value: {other:?}"),
    }
}

fn holding(secs: u64) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.cleanup.max_hold = Some(Span::from_secs(secs));
    layer
}

fn grace(secs: u64) -> PartialSettings {
    let mut layer = PartialSettings::default();
    layer.timing.signal_grace = Some(Span::from_secs(secs));
    layer
}

// ── the hold of a removal ──────────────────────────────────────────────────

#[test]
fn by_default_a_hold_lasts_half_an_hour_and_its_work_half_of_that() {
    let sourced = defaults();
    let cleanup = sourced.settings().cleanup();
    assert_eq!(cleanup.max_hold(), Span::from_secs(1800));
    assert_eq!(cleanup.work_budget(), Span::from_secs(900));
    assert_eq!(sourced.layer_of("cleanup.max_hold"), Some(Layer::Default));
    assert_eq!(
        sourced.layer_of("cleanup.work_budget"),
        None,
        "the time of the work is no key"
    );
}

#[test]
fn the_last_layer_that_wrote_the_hold_gives_its_value_and_its_layer() {
    let sourced = layered(holding(120), PartialSettings::default(), holding(60)).unwrap();
    assert_eq!(sourced.settings().cleanup().max_hold(), Span::from_secs(60));
    assert_eq!(sourced.layer_of("cleanup.max_hold"), Some(Layer::Args));
}

#[test]
fn a_hold_must_last_some_time_and_longer_than_the_grace_period() {
    let (key, _) = refusal(from_file(holding(0)).unwrap_err());
    assert_eq!(key, "cleanup.max_hold");

    // The default grace period is 10 s.
    let (key, reason) = refusal(from_file(holding(10)).unwrap_err());
    assert_eq!(key, "cleanup.max_hold");
    assert!(reason.contains("timing.signal_grace"), "{reason}");

    let mut file = holding(30);
    file.timing.signal_grace = Some(Span::from_secs(30));
    let (key, _) = refusal(from_file(file).unwrap_err());
    assert_eq!(key, "cleanup.max_hold");

    assert!(from_file(holding(11)).is_ok());
}

#[test]
fn the_work_under_a_hold_leaves_room_for_the_grace_period() {
    let sourced = layered(holding(100), PartialSettings::default(), grace(60)).unwrap();
    let cleanup = sourced.settings().cleanup();
    // Half of 100 s with 60 s of grace would end after the hold: half of
    // what is left after the grace period.
    assert_eq!(cleanup.work_budget(), Span::from_secs(20));
    let budget = cleanup.work_budget().as_micros();
    let grace = Span::from_secs(60).as_micros();
    assert!(budget + grace < cleanup.max_hold().as_micros());
}

#[test]
fn a_zero_hold_that_a_later_layer_overrides_is_not_an_error() {
    assert!(layered(holding(0), PartialSettings::default(), holding(30)).is_ok());
}

#[test]
fn config_show_lists_the_hold_and_the_keeps_and_no_removed_key() {
    let lines = config_show(&defaults(), true);
    let find = |key: &str| lines.iter().find(|line| line.key == key);
    assert_eq!(
        find("cleanup.max_hold").unwrap().value,
        ConfigValue::Span(Span::from_secs(1800))
    );
    assert_eq!(
        find("cleanup.keep").unwrap().value,
        ConfigValue::Paths(Vec::new())
    );
    for removed in RemovedKey::ALL {
        assert!(find(removed.key()).is_none(), "{}", removed.key());
    }
    for removed in RemovedRecipeKey::ALL {
        assert!(find(&removed.key("cargo")).is_none(), "{}", removed.name());
    }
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

/// What a refused text says: the error and each of its causes.
fn said(error: &ConfigReadError) -> String {
    let mut said = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        said.push_str(": ");
        said.push_str(&cause.to_string());
        source = cause.source();
    }
    said
}

async fn read_file(text: &str) -> Result<PartialSettings, ConfigReadError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, text).await.unwrap();
    read_layers(&Environment::default(), &file_at(&path))
        .await
        .map(|layers| layers.file)
}

async fn read_env(pairs: &[(&str, &str)]) -> Result<PartialSettings, ConfigReadError> {
    let dir = tempfile::tempdir().unwrap();
    let locations = Locations {
        config_file: ConfigFile {
            path: dir.path().join("none.toml"),
            required: false,
        },
        state_dir: dir.path().join("state"),
    };
    let env = Environment::from_pairs(pairs.iter().map(|(name, value)| (*name, *value)));
    read_layers(&env, &locations).await.map(|layers| layers.env)
}

#[tokio::test]
async fn the_file_writes_the_hold_and_the_keeps_in_the_cleanup_table() {
    let layer = read_file("[cleanup]\nmax_hold = 2.5\nkeep = [\"/work/main\"]\n")
        .await
        .unwrap();
    assert_eq!(layer.cleanup.max_hold, Some(Span::from_micros(2_500_000)));
    assert_eq!(
        layer.cleanup.keep,
        Some(vec![std::path::PathBuf::from("/work/main")])
    );
}

#[tokio::test]
async fn a_file_that_writes_nothing_of_the_cleanup_leaves_its_layer_empty() {
    let layer = read_file("[timing]\npoll_interval = 3\n").await.unwrap();
    assert_eq!(layer.cleanup, PartialSettings::default().cleanup);
}

#[tokio::test]
async fn what_the_file_gets_wrong_about_the_cleanup_is_refused_naming_the_key() {
    for (text, names) in [
        ("[cleanup]\nmax_hold = -1", "max_hold"),
        ("[cleanup]\ncolour = 1", "colour"),
    ] {
        let error = read_file(text).await.unwrap_err();
        assert!(
            matches!(error, ConfigReadError::Parse { .. }),
            "{text:?}: {error:?}"
        );
        let shown = format!("{} {error:?}", said(&error));
        assert!(shown.contains(names), "{text:?}: {names} not in {shown}");
    }
}

#[tokio::test]
async fn each_removed_key_is_refused_naming_it_and_what_replaced_it() {
    let cases = [
        ("[cleanup]\nmode = \"on\"\n", "cleanup.mode", "[space]"),
        (
            "[cleanup]\nidle_after = 900\n",
            "cleanup.idle_after",
            "space.ages",
        ),
        (
            "[cleanup]\nroots = [\"/work\"]\n",
            "cleanup.roots",
            "space.allow",
        ),
        (
            "[cleanup]\nwork_budget = 600\n",
            "cleanup.work_budget",
            "time limit of the reaction",
        ),
        (
            "[[cleanup.targets]]\nunder = \"/work/big\"\n",
            "cleanup.targets",
            "space.allow",
        ),
        (
            "[cleanup]\nsweep_budget = 600\n",
            "cleanup.sweep_budget",
            "time limit of the reaction",
        ),
        (
            "[[cleanup.sweeps]]\nname = \"go-build\"\nempty = true\nfrees = \"/work/go-build\"\n",
            "cleanup.sweeps",
            "space.resources",
        ),
        (
            "[[holdings]]\nname = \"agent-copy\"\nkind = \"work_copy\"\nroot = \"/work/copy\"\n",
            "holdings",
            "space.allow",
        ),
        (
            "[recipes.cargo]\nartifacts = [{ dir = \"target\", beside = [\"Cargo.toml\"] }]\n",
            "recipes.cargo.artifacts",
            "space.resources",
        ),
        (
            "[recipes.cargo.clean]\ndirs = [{ dir = \"target\", beside = [\"Cargo.toml\"] }]\n",
            "recipes.cargo.clean",
            "space.resources",
        ),
        (
            "[recipes.gradle]\noutput_clock = \"trusted\"\n",
            "recipes.gradle.output_clock",
            "space.ages",
        ),
    ];
    for (text, key, hint) in cases {
        let error = read_file(text).await.unwrap_err();
        let said = said(&error);
        assert!(
            said.contains(&format!("{key}: was removed")),
            "{text:?}: {said}"
        );
        assert!(said.contains(hint), "{text:?}: {said}");
    }
}

// ── the environment ────────────────────────────────────────────────────────

#[tokio::test]
async fn the_environment_sets_the_hold() {
    let layer = read_env(&[("LANECTL_CLEANUP_MAX_HOLD", "0.5")])
        .await
        .unwrap();
    assert_eq!(layer.cleanup.max_hold, Some(Span::from_micros(500_000)));

    let error = read_env(&[("LANECTL_CLEANUP_MAX_HOLD", "-3")])
        .await
        .unwrap_err();
    assert!(
        said(&error).contains("LANECTL_CLEANUP_MAX_HOLD"),
        "{}",
        said(&error)
    );
}

#[tokio::test]
async fn a_variable_of_a_removed_key_is_refused_naming_the_variable_and_what_replaced_it() {
    for (name, hint) in [
        ("LANECTL_CLEANUP_MODE", "[space]"),
        ("LANECTL_CLEANUP_IDLE_AFTER", "space.ages"),
    ] {
        let error = read_env(&[(name, "1")]).await.unwrap_err();
        let said = said(&error);
        assert!(said.contains(name), "{name}: {said}");
        assert!(said.contains("was removed"), "{name}: {said}");
        assert!(said.contains(hint), "{name}: {said}");
    }
    let unset = read_env(&[("LANECTL_CLEANUP_MODE", "")]).await.unwrap();
    assert_eq!(unset, PartialSettings::default(), "an empty value is unset");
}
