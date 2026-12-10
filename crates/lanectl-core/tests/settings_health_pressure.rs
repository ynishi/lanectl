//! The settings of the memory pressure (`[health.pressure]`): what the table
//! makes, what `config show` lists, what is refused, that a settings file
//! without it is read as it always was, and that a lane with a burst has the
//! pressure watched even without the table.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::{Layer, PartialSettings, SettingsError};
use lanectl_core::app::{Settings, SourcedSettings};
use lanectl_core::domain::health::{
    Conditioned, GaugeId, GaugeKind, Level, PressureLevel, Reactions, StepRef, Watched,
};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

fn secs(n: u64) -> Span {
    Span::from_secs(n)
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

/// The layer a settings file with this text writes, or what is said of why not.
async fn read_file(text: &str) -> Result<PartialSettings, String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    tokio::fs::write(&path, text).await.unwrap();
    match read_layers(&Environment::default(), &file_at(&path)).await {
        Ok(layers) => Ok(layers.file),
        Err(error) => Err(format!(
            "{error:?} {}",
            error.source().map(ToString::to_string).unwrap_or_default()
        )),
    }
}

/// The settings a file with this text and nothing else gives.
async fn settings_of(text: &str) -> Result<SourcedSettings, SettingsError> {
    let file = read_file(text).await.unwrap();
    Settings::layered(file, PartialSettings::default(), PartialSettings::default())
}

fn pressure(sourced: &SourcedSettings) -> &Watched {
    sourced
        .settings()
        .health()
        .get(&GaugeId::Pressure)
        .expect("the pressure is not watched")
}

fn level(sourced: &SourcedSettings, level: Level) -> StepRef<'_> {
    pressure(sourced)
        .step(level)
        .unwrap_or_else(|| panic!("the pressure has no {level:?}"))
}

fn commands(step: &StepRef<'_>) -> Vec<Conditioned<CommandLine>> {
    let Reactions::Commands(commands) = step.reactions() else {
        panic!("the alert of the pressure is not commands");
    };
    commands.to_vec()
}

fn keys(sourced: &SourcedSettings) -> Vec<&str> {
    sourced
        .entries()
        .iter()
        .map(|entry| entry.key.as_str())
        .filter(|key| key.starts_with("health.pressure"))
        .collect()
}

const NOTIFY: &str = "on_alert = [{ do = \"command\", argv = [\"notify\"] }]\n";
const FREE: &str = "on_alert = [{ do = \"command\", argv = [\"free\"] }]\n";
const BURST: &str = "[lanes.local]\ncapacity = { build = 1 }\nburst = { build = 2 }\n";

#[tokio::test]
async fn a_pressure_table_makes_a_rule_with_a_stage_for_each_level() {
    let text = format!(
        "[health.pressure]\nhold = 30\n{NOTIFY}[health.pressure.critical]\nhold = 5\n{FREE}"
    );
    let sourced = settings_of(&text).await.unwrap();

    let warning = level(&sourced, Level::Warning);
    let critical = level(&sourced, Level::Critical);

    assert_eq!(pressure(&sourced).id(), GaugeId::Pressure);
    assert_eq!(
        pressure(&sourced).id().kind(),
        GaugeKind::MemoryPressure,
        "named `pressure`"
    );
    assert_eq!(warning.bounds().stage(), Some(PressureLevel::Elevated));
    assert_eq!(critical.bounds().stage(), Some(PressureLevel::Critical));
    assert_eq!(warning.bounds().limits(), None, "a stage has no limits");
    assert_eq!(warning.hold(), secs(30));
    assert_eq!(critical.hold(), secs(5));
    assert_eq!(
        commands(&warning),
        [Conditioned::always(CommandLine::new("notify", vec![]))]
    );
    assert_eq!(
        commands(&critical),
        [Conditioned::always(CommandLine::new("free", vec![]))]
    );
}

#[tokio::test]
async fn the_critical_level_exists_only_when_its_table_is_written_and_starts_from_the_hold_of_the_first()
 {
    let one = settings_of("[health.pressure]\nhold = 30\n").await.unwrap();
    assert!(pressure(&one).step(Level::Critical).is_none());
    assert_eq!(
        keys(&one),
        ["health.pressure.hold", "health.pressure.on_alert"]
    );

    let two = settings_of("[health.pressure]\nhold = 30\n[health.pressure.critical]\n")
        .await
        .unwrap();
    assert_eq!(
        level(&two, Level::Critical).hold(),
        secs(30),
        "not written: the first level's hold"
    );
    assert_eq!(
        two.layer_of("health.pressure.critical.hold"),
        Some(Layer::File)
    );
    assert!(keys(&two).contains(&"health.pressure.critical.on_alert"));
}

#[tokio::test]
async fn a_table_with_nothing_in_it_watches_the_pressure_with_the_default_hold_and_no_command() {
    let sourced = settings_of("[health.pressure]\n").await.unwrap();

    let warning = level(&sourced, Level::Warning);

    assert_eq!(warning.hold(), secs(60));
    assert!(commands(&warning).is_empty());
    assert_eq!(
        sourced.layer_of("health.pressure.hold"),
        Some(Layer::Default)
    );
}

#[tokio::test]
async fn without_the_table_or_a_burst_the_pressure_is_not_watched_and_no_key_of_it_is_listed() {
    let sourced = settings_of("[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n")
        .await
        .unwrap();

    assert!(sourced.settings().health().pressure().is_none());
    assert!(keys(&sourced).is_empty(), "{:?}", keys(&sourced));
    let names: Vec<String> = sourced
        .settings()
        .health()
        .watches()
        .iter()
        .map(|watched| watched.id().name())
        .collect();
    assert_eq!(names, ["swap"]);
}

#[tokio::test]
async fn a_burst_without_the_table_watches_the_pressure_with_the_defaults() {
    // A settings file written before `[health.pressure]` existed still loads,
    // and its burst is not left with a gate that could never open.
    let sourced = settings_of(BURST).await.unwrap();

    let warning = level(&sourced, Level::Warning);

    assert_eq!(warning.bounds().stage(), Some(PressureLevel::Elevated));
    assert_eq!(warning.hold(), secs(60));
    assert!(commands(&warning).is_empty());
    assert!(pressure(&sourced).step(Level::Critical).is_none());
    assert_eq!(
        sourced.layer_of("health.pressure.hold"),
        Some(Layer::Default)
    );
    let names: Vec<String> = sourced
        .settings()
        .health()
        .watches()
        .iter()
        .map(|watched| watched.id().name())
        .collect();
    assert_eq!(names, ["pressure"]);
}

#[tokio::test]
async fn a_burst_with_the_table_takes_what_the_table_says() {
    let sourced = settings_of(&format!("{BURST}[health.pressure]\nhold = 15\n{NOTIFY}"))
        .await
        .unwrap();

    let warning = level(&sourced, Level::Warning);

    assert_eq!(warning.hold(), secs(15));
    assert_eq!(
        commands(&warning),
        [Conditioned::always(CommandLine::new("notify", vec![]))]
    );
    assert_eq!(
        sourced.layer_of("health.pressure.hold"),
        Some(Layer::File)
    );
}

#[tokio::test]
async fn a_limit_is_not_a_key_of_the_pressure_and_the_file_is_refused_naming_it() {
    for (table, key) in [
        ("[health.pressure]\nbelow = \"1GiB\"\n", "below"),
        ("[health.pressure]\nabove = \"1GiB\"\n", "above"),
        (
            "[health.pressure]\nrecover_above = \"1GiB\"\n",
            "recover_above",
        ),
        (
            "[health.pressure]\nrecover_below = \"1GiB\"\n",
            "recover_below",
        ),
        ("[health.pressure.critical]\nbelow = \"1GiB\"\n", "below"),
        ("[health.pressure]\nlevel = \"critical\"\n", "level"),
    ] {
        let refused = read_file(table).await.unwrap_err();
        assert!(refused.contains(key), "{table}: {refused}");
    }
}

#[tokio::test]
async fn a_reaction_the_pressure_may_not_run_is_refused_naming_its_key() {
    let refused = read_file("[health.pressure]\non_alert = [{ do = \"clean\" }]\n")
        .await
        .unwrap_err();
    assert!(
        refused.contains("health.pressure.on_alert[0].do"),
        "{refused}"
    );

    let critical = read_file("[health.pressure.critical]\non_alert = [{ do = \"clean\" }]\n")
        .await
        .unwrap_err();
    assert!(
        critical.contains("health.pressure.critical.on_alert[0].do"),
        "{critical}"
    );
}
