//! The holdings and the census of the settings: from the settings file to the
//! ledger, which key each refusal names, and that only the settings file writes
//! them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use lanectl_core::app::settings::key::{CensusKey, holding_key};
use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialSettings, Settings, SettingsError, SourcedSettings,
};
use lanectl_core::domain::census::{HomeDir, Protection};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::holding::{
    HoldingKeyPath, HoldingKind, HoldingPart, ReclaimWhenPart, ReclaimableKind, SizeCapPart,
};
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

const GIB: u64 = 1024 * 1024 * 1024;

/// A sweep that runs as written, and one that runs for each volume.
const SWEEPS: &str = r#"
[[cleanup.sweeps]]
name = "plain"
program = "/opt/bin/free"
args = ["--all"]
frees = "/work"

[[cleanup.sweeps]]
name = "per-volume"
program = "/opt/bin/docker"
args = ["volume", "rm", "{volume}"]
frees = "/work"
"#;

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

fn layered(
    file: PartialSettings,
    env: PartialSettings,
    args: PartialSettings,
) -> Result<SourcedSettings, SettingsError> {
    Settings::layered(file, env, args)
}

/// The settings the file `text` makes alone.
async fn settings(text: &str) -> Result<SourcedSettings, SettingsError> {
    let file = read_file(text).await.unwrap();
    layered(file, PartialSettings::default(), PartialSettings::default())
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

// ── what is not written is nothing held ────────────────────────────────────

#[tokio::test]
async fn nothing_is_held_and_no_census_runs_unless_written() {
    let sourced = settings("").await.unwrap();
    assert!(sourced.settings().ledger().holdings().is_empty());
    assert!(sourced.settings().ledger().free_sweeps().is_empty());
    assert!(sourced.settings().census().is_none());
    assert_eq!(sourced.layer_of("holdings"), Some(Layer::Default));
    assert_eq!(sourced.layer_of(CensusKey::Scan.key()), None);
    let shown = sourced
        .entries()
        .iter()
        .find(|entry| entry.key == "holdings")
        .map(|entry| entry.value.clone());
    assert_eq!(shown, Some(ConfigValue::Holdings(Vec::new())));
}

// ── from the settings file to the ledger ───────────────────────────────────

fn full() -> String {
    format!(
        r#"{SWEEPS}
[[cleanup.sweeps]]
name = "free-one"
program = "/opt/bin/other"
frees = "/work"

[[holdings]]
name = "claude-transcripts"
kind = "transcript"
root = "/home/me/.claude/projects"
warn_above = {{ high = "30GiB", low = "20GiB" }}

[[holdings]]
name = "gradle-cache"
kind = "cache"
root = "/home/me/.gradle/caches"
sweep = "plain"
reclaim_when = {{ above = {{ high = "15GiB", low = "8GiB" }} }}

[[holdings]]
name = "docker"
kind = "container_store"
root = "/home/me/docker.raw"
engine = "/usr/local/bin/docker"
volumes = ["lanectl-verify-target"]
sweep = "per-volume"
reclaim_when = {{ idle_for = 86400 }}

[[holdings]]
name = "app-log"
kind = "log"
root = "/var/log/app"
warn_above = {{ high = "2GiB", low = "1GiB" }}
"#
    )
}

#[tokio::test]
async fn a_file_with_holdings_makes_the_ledger_with_every_sweep_assigned() {
    let sourced = settings(&full()).await.unwrap();
    let ledger = sourced.settings().ledger();
    let kinds: Vec<HoldingKind> = ledger
        .holdings()
        .iter()
        .map(|holding| holding.kind())
        .collect();
    assert_eq!(
        kinds,
        [
            HoldingKind::Transcript,
            HoldingKind::Cache,
            HoldingKind::ContainerStore,
            HoldingKind::Log
        ]
    );
    let reclaimable = ledger.reclaimable();
    let names: Vec<&str> = reclaimable.iter().map(|one| one.name().as_str()).collect();
    assert_eq!(names, ["gradle-cache", "docker"]);
    assert!(matches!(
        reclaimable[0].kind(),
        ReclaimableKind::Cache { sweep, .. } if sweep.name().as_str() == "plain"
    ));
    assert!(matches!(
        reclaimable[1].kind(),
        ReclaimableKind::ContainerStore { sweep, .. } if sweep.name().as_str() == "per-volume"
    ));
    let warned: Vec<&str> = ledger
        .warnable()
        .iter()
        .map(|one| one.name().as_str())
        .collect();
    assert_eq!(warned, ["claude-transcripts", "app-log"]);
    let free: Vec<&str> = ledger
        .free_sweeps()
        .iter()
        .map(|sweep| sweep.name().as_str())
        .collect();
    assert_eq!(free, ["free-one"], "a sweep a holding names is not free");
    assert_eq!(sourced.layer_of("holdings"), Some(Layer::File));
}

#[tokio::test]
async fn a_root_is_written_the_way_a_keep_is() {
    let sourced =
        settings("[[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"/var/log/app/\"\n")
            .await
            .unwrap();
    assert_eq!(
        sourced.settings().ledger().holdings()[0].root().as_str(),
        "/var/log/app"
    );
}

#[tokio::test]
async fn config_show_lists_the_holdings_and_the_census_when_they_are_written() {
    let text = format!(
        "{}\n[census]\nscan = [\"/home/me\"]\ntop = 30\nmin_size = \"2GiB\"\nmin_growth = \"1GiB\"\n",
        full()
    );
    let sourced = settings(&text).await.unwrap();
    let value = |key: &str| {
        sourced
            .entries()
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.value.clone())
    };
    assert!(matches!(value("holdings"), Some(ConfigValue::Holdings(list)) if list.len() == 4));
    assert_eq!(value(CensusKey::Top.key()), Some(ConfigValue::Count(30)));
    assert_eq!(
        value(CensusKey::MinSize.key()),
        Some(ConfigValue::Size(Bytes::new(2 * GIB)))
    );
    assert_eq!(
        value(CensusKey::MinGrowth.key()),
        Some(ConfigValue::Size(Bytes::new(GIB)))
    );
    assert!(
        matches!(value(CensusKey::Scan.key()), Some(ConfigValue::Paths(paths)) if paths.len() == 1)
    );
    assert_eq!(sourced.layer_of(CensusKey::Top.key()), Some(Layer::File));
}

// ── every refusal names the key of the field, spelt by one function ───────

#[tokio::test]
async fn a_field_the_kind_does_not_take_is_refused_naming_it() {
    let text = format!(
        r#"{SWEEPS}
[[holdings]]
name = "a"
kind = "cache"
root = "/a"
sweep = "plain"
reclaim_when = {{ idle_for = 60 }}

[[holdings]]
name = "b"
kind = "log"
root = "/b"

[[holdings]]
name = "claude"
kind = "transcript"
root = "/c"
sweep = "plain"
"#
    );
    assert_eq!(refused_key(&text).await, "holdings[2].sweep");
}

#[tokio::test]
async fn an_idle_time_of_zero_names_the_idle_key() {
    let text = format!(
        r#"{SWEEPS}
[[holdings]]
name = "a"
kind = "log"
root = "/a"

[[holdings]]
name = "b"
kind = "cache"
root = "/b"
sweep = "plain"
reclaim_when = {{ idle_for = 0 }}
"#
    );
    assert_eq!(
        refused_key(&text).await,
        "holdings[1].reclaim_when.idle_for"
    );
}

#[tokio::test]
async fn a_cap_whose_high_mark_is_not_above_its_low_mark_names_the_high_key() {
    let text = format!(
        r#"{SWEEPS}
[[holdings]]
name = "a"
kind = "log"
root = "/a"

[[holdings]]
name = "b"
kind = "cache"
root = "/b"
sweep = "plain"
reclaim_when = {{ above = {{ high = "8GiB", low = "8GiB" }} }}
"#
    );
    assert_eq!(
        refused_key(&text).await,
        "holdings[1].reclaim_when.above.high"
    );
    let warned = "[[holdings]]\nname = \"a\"\nkind = \"transcript\"\nroot = \"/a\"\n\
                  warn_above = { high = \"1GiB\", low = \"2GiB\" }\n";
    assert_eq!(refused_key(warned).await, "holdings[0].warn_above.high");
}

#[tokio::test]
async fn a_field_a_kind_needs_is_refused_naming_it() {
    let text = format!(
        "{SWEEPS}\n[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\nsweep = \"plain\"\n"
    );
    assert_eq!(refused_key(&text).await, "holdings[0].reclaim_when");
}

#[tokio::test]
async fn a_root_or_an_engine_that_is_not_absolute_is_refused_naming_it() {
    for (text, key) in [
        (
            "[[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"relative/dir\"\n".to_owned(),
            "holdings[0].root",
        ),
        (
            format!(
                "{SWEEPS}\n[[holdings]]\nname = \"a\"\nkind = \"container_store\"\nroot = \"/a\"\n\
                 engine = \"docker\"\nvolumes = [\"v\"]\nsweep = \"per-volume\"\n\
                 reclaim_when = {{ idle_for = 1 }}\n"
            ),
            "holdings[0].engine",
        ),
    ] {
        assert_eq!(refused_key(&text).await, key);
    }
}

#[tokio::test]
async fn a_container_store_without_a_volume_or_with_one_twice_is_refused_naming_volumes() {
    let store = |volumes: &str| {
        format!(
            "{SWEEPS}\n[[holdings]]\nname = \"a\"\nkind = \"container_store\"\nroot = \"/a\"\n\
             engine = \"/bin/docker\"\nvolumes = {volumes}\nsweep = \"per-volume\"\n\
             reclaim_when = {{ idle_for = 1 }}\n"
        )
    };
    assert_eq!(refused_key(&store("[]")).await, "holdings[0].volumes");
    assert_eq!(
        refused_key(&store("[\"v\", \"w\", \"v\"]")).await,
        "holdings[0].volumes"
    );
}

#[tokio::test]
async fn two_forms_of_reclaim_when_are_refused_by_the_reader_naming_it() {
    let text = "[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\n\
                reclaim_when = { idle_for = 1, above = { high = 2, low = 1 } }\n";
    let error = read_file(text).await.unwrap_err();
    let mut said = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        said.push_str(": ");
        said.push_str(&cause.to_string());
        source = cause.source();
    }
    assert!(said.contains("holdings[0].reclaim_when"), "{said}");
}

// ── the holdings against each other and against the sweeps ─────────────────

#[tokio::test]
async fn a_name_or_a_root_used_twice_is_refused_naming_the_second_entry() {
    let names = "[[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"/a\"\n\n\
                 [[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"/b\"\n";
    assert_eq!(refused_key(names).await, "holdings[1].name");
    let roots = "[[holdings]]\nname = \"a\"\nkind = \"log\"\nroot = \"/a\"\n\n\
                 [[holdings]]\nname = \"b\"\nkind = \"log\"\nroot = \"/a/\"\n";
    assert_eq!(refused_key(roots).await, "holdings[1].root");
}

#[tokio::test]
async fn a_sweep_that_is_not_written_is_refused_naming_the_holding() {
    let text = "[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\n\
                sweep = \"nothing\"\nreclaim_when = { idle_for = 1 }\n";
    assert_eq!(refused_key(text).await, "holdings[0].sweep");
}

#[tokio::test]
async fn a_sweep_two_holdings_name_is_refused_naming_the_second() {
    let text = format!(
        "{SWEEPS}\n[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\nsweep = \"plain\"\n\
         reclaim_when = {{ idle_for = 1 }}\n\n\
         [[holdings]]\nname = \"b\"\nkind = \"cache\"\nroot = \"/b\"\nsweep = \"plain\"\n\
         reclaim_when = {{ idle_for = 1 }}\n"
    );
    assert_eq!(refused_key(&text).await, "holdings[1].sweep");
}

#[tokio::test]
async fn a_container_store_with_a_plain_sweep_is_refused_naming_its_sweep() {
    let text = format!(
        "{SWEEPS}\n[[holdings]]\nname = \"a\"\nkind = \"container_store\"\nroot = \"/a\"\n\
         engine = \"/bin/docker\"\nvolumes = [\"v\"]\nsweep = \"plain\"\n\
         reclaim_when = {{ idle_for = 1 }}\n"
    );
    assert_eq!(refused_key(&text).await, "holdings[0].sweep");
}

#[tokio::test]
async fn a_cache_with_a_volume_sweep_is_refused_naming_the_arguments_of_the_sweep() {
    let text = format!(
        "{SWEEPS}\n[[holdings]]\nname = \"a\"\nkind = \"cache\"\nroot = \"/a\"\n\
         sweep = \"per-volume\"\nreclaim_when = {{ idle_for = 1 }}\n"
    );
    assert_eq!(refused_key(&text).await, "cleanup.sweeps[1].args");
}

#[tokio::test]
async fn a_volume_sweep_is_refused_even_when_no_holding_is_written() {
    let (key, reason) = refusal(settings(SWEEPS).await);
    assert_eq!(key, "cleanup.sweeps[1].args");
    assert!(reason.contains("{volume}"), "{reason}");
}

#[tokio::test]
async fn sweeps_alone_are_free_sweeps() {
    let plain =
        "[[cleanup.sweeps]]\nname = \"plain\"\nprogram = \"/opt/bin/free\"\nfrees = \"/work\"\n";
    let sourced = settings(plain).await.unwrap();
    assert_eq!(sourced.settings().ledger().free_sweeps().len(), 1);
}

// ── only the settings file writes them, and a layer replaces the whole ────

#[tokio::test]
async fn the_environment_does_not_read_holdings_or_a_census() {
    let layer = read_env(&[
        ("LANECTL_HOLDINGS", "[]"),
        ("LANECTL_HOLDINGS_0_NAME", "a"),
        ("LANECTL_CENSUS_TOP", "3"),
        ("LANECTL_CENSUS_SCAN", "/"),
    ])
    .await;
    assert_eq!(layer.holdings, None);
    assert_eq!(layer.census, None);
}

#[tokio::test]
async fn the_last_layer_that_writes_the_list_replaces_the_whole_list() {
    let file = read_file(&full()).await.unwrap();
    // The per-volume sweep of the file has no container store once the
    // holdings are replaced, so this layer replaces the sweeps as well.
    let args = read_file(
        "[[cleanup.sweeps]]\nname = \"plain\"\nprogram = \"/opt/bin/free\"\nfrees = \"/work\"\n\n\
         [[holdings]]\nname = \"only\"\nkind = \"log\"\nroot = \"/only\"\n",
    )
    .await
    .unwrap();
    let sourced = layered(file, PartialSettings::default(), args).unwrap();
    let names: Vec<&str> = sourced
        .settings()
        .ledger()
        .holdings()
        .iter()
        .map(|holding| holding.name().as_str())
        .collect();
    assert_eq!(names, ["only"]);
    assert_eq!(sourced.layer_of("holdings"), Some(Layer::Args));
}

// ── [census] ───────────────────────────────────────────────────────────────

fn census(scan: &str, top: u32, min_size: &str, min_growth: &str) -> String {
    format!(
        "[census]\nscan = {scan}\ntop = {top}\nmin_size = {min_size}\nmin_growth = {min_growth}\n"
    )
}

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

// ── the spelling of a key ──────────────────────────────────────────────────

#[test]
fn every_key_path_of_a_holding_is_spelled_by_one_function() {
    let cases = [
        (
            HoldingKeyPath::Field(HoldingPart::Sweep),
            "holdings[2].sweep",
        ),
        (
            HoldingKeyPath::Field(HoldingPart::When),
            "holdings[2].reclaim_when",
        ),
        (
            HoldingKeyPath::WarnAbove(SizeCapPart::High),
            "holdings[2].warn_above.high",
        ),
        (
            HoldingKeyPath::WarnAbove(SizeCapPart::Low),
            "holdings[2].warn_above.low",
        ),
        (
            HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::IdleFor),
            "holdings[2].reclaim_when.idle_for",
        ),
        (
            HoldingKeyPath::ReclaimWhen(ReclaimWhenPart::Above),
            "holdings[2].reclaim_when.above",
        ),
        (
            HoldingKeyPath::ReclaimAbove(SizeCapPart::High),
            "holdings[2].reclaim_when.above.high",
        ),
        (
            HoldingKeyPath::ReclaimAbove(SizeCapPart::Low),
            "holdings[2].reclaim_when.above.low",
        ),
    ];
    for (path, expected) in cases {
        assert_eq!(holding_key(2, path), expected, "{path:?}");
    }
}
