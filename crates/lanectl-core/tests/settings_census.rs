//! The census of the settings: from the settings file to the census, which key
//! each refusal names, and that only the settings file writes it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_core::app::settings::key::CensusKey;
use lanectl_core::app::settings::{PartialSettings, Settings, SettingsError, SourcedSettings};
use lanectl_core::domain::census::{HomeDir, Protection};
use lanectl_core::domain::health::Bytes;
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

const GIB: u64 = 1024 * 1024 * 1024;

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

/// The settings the file `text` makes alone.
async fn settings(text: &str) -> Result<SourcedSettings, SettingsError> {
    let file = read_file(text).await.unwrap();
    Settings::layered(file, PartialSettings::default(), PartialSettings::default())
}

/// The key a refusal names, and what it says.
fn refusal(result: Result<SourcedSettings, SettingsError>) -> (String, String) {
    match result {
        Err(SettingsError::Invalid { key, reason }) => (key, reason),
        other => panic!("not refused as an invalid value: {other:?}"),
    }
}

async fn refused_key(text: &str) -> String {
    refusal(settings(text).await).0
}

fn census(scan: &str, top: u32, min_size: &str, min_growth: &str) -> String {
    format!(
        "[census]\nscan = {scan}\ntop = {top}\nmin_size = {min_size}\nmin_growth = {min_growth}\n"
    )
}

// ── what is not written is no census ───────────────────────────────────────

#[tokio::test]
async fn no_census_runs_unless_written() {
    let sourced = settings("").await.unwrap();
    assert!(sourced.settings().census().is_none());
    assert_eq!(sourced.layer_of(CensusKey::Scan.key()), None);
}

#[tokio::test]
async fn the_environment_does_not_read_a_census() {
    let layer = read_env(&[("LANECTL_CENSUS_TOP", "3"), ("LANECTL_CENSUS_SCAN", "/")]).await;
    assert_eq!(layer.census, None);
}

// ── [census] ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_census_that_is_written_is_the_census_with_what_was_written() {
    let sourced = settings(&census(
        "[\"/home/me\", \"/data/\", \"/home/me\"]",
        30,
        "\"2GiB\"",
        "\"1GiB\"",
    ))
    .await
    .unwrap();
    let census = sourced.settings().census().unwrap();
    let scan: Vec<&str> = census.scan().iter().map(|root| root.as_str()).collect();
    assert_eq!(
        scan,
        ["/home/me", "/data"],
        "each once, as a keep is written"
    );
    assert_eq!(census.terms().top().get(), 30);
    assert_eq!(census.terms().min_size(), Bytes::new(2 * GIB));
    assert_eq!(census.terms().min_growth(), Bytes::new(GIB));
}

#[tokio::test]
async fn a_census_key_that_is_wrong_is_refused_naming_it() {
    let cases = [
        (census("[]", 30, "\"2GiB\"", "\"1GiB\""), CensusKey::Scan),
        (
            census("[\"home\"]", 30, "\"2GiB\"", "\"1GiB\""),
            CensusKey::Scan,
        ),
        (
            census("[\"/a\"]", 0, "\"2GiB\"", "\"1GiB\""),
            CensusKey::Top,
        ),
        (
            census("[\"/a\"]", 1001, "\"2GiB\"", "\"1GiB\""),
            CensusKey::Top,
        ),
        (census("[\"/a\"]", 30, "0", "\"1GiB\""), CensusKey::MinSize),
        (
            census("[\"/a\"]", 30, "\"2GiB\"", "0"),
            CensusKey::MinGrowth,
        ),
    ];
    for (text, key) in cases {
        assert_eq!(refused_key(&text).await, key.key(), "{text}");
    }
    for top in [1, 1000] {
        assert!(
            settings(&census("[\"/a\"]", top, "1", "1")).await.is_ok(),
            "{top}"
        );
    }
}

// ── a scan root in a place the system protects ─────────────────────────────

/// A machine whose protected places are below this home directory.
fn home() -> Protection {
    Protection::InHome(HomeDir::new("/home/me").unwrap())
}

async fn settings_in(protection: Protection, text: &str) -> Result<SourcedSettings, SettingsError> {
    let file = read_file(text).await.unwrap();
    Settings::layered_with(
        protection,
        file,
        PartialSettings::default(),
        PartialSettings::default(),
    )
}

fn census_of(root: &str) -> String {
    census(&format!("[\"{root}\"]"), 30, "\"2GiB\"", "\"1GiB\"")
}

#[tokio::test]
async fn a_scan_root_in_a_protected_place_is_refused_naming_the_root_and_the_place() {
    let cases = [
        ("/home/me/Documents", "Documents"),
        ("/home/me/Documents/work", "Documents"),
        ("/home/me/documents", "Documents"),
        ("/home/me/Library/Mail", "Library/Mail"),
        (
            "/home/me/Library/Mobile Documents/x",
            "Library/Mobile Documents",
        ),
    ];
    for (root, place) in cases {
        let (key, reason) = refusal(settings_in(home(), &census_of(root)).await);
        assert_eq!(key, CensusKey::Scan.key(), "{root}");
        assert!(reason.contains(root), "{root}: {reason}");
        assert!(reason.contains(place), "{root}: {reason}");
    }
}

#[tokio::test]
async fn a_scan_root_is_not_refused_where_it_is_not_in_a_protected_place() {
    let roots = [
        "/home/me",
        "/home/me/work",
        "/home/me/Library/Caches",
        "/data/Documents",
    ];
    for root in roots {
        let kept = settings_in(home(), &census_of(root)).await;
        assert!(kept.is_ok(), "{root}");
    }
    for protection in [Protection::NoPlaces, Protection::HomeUnknown] {
        let kept = settings_in(protection, &census_of("/home/me/Documents")).await;
        assert!(kept.is_ok());
    }
}
