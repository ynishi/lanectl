//! The terms an `on_alert` entry may carry (`when`, `min_interval`), the
//! variables of `[health.env]`, what is refused naming its key, and how both
//! show in `config show`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::{ConfigValue, Layer, PartialSettings, SettingsError};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::health::{
    Conditioned, DiskReaction, Level, ReactionTerms, Reactions, StepRef, Watched, When,
};
use lanectl_core::domain::ids::EnvName;
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

/// The first level of a rule that was written.
fn first_level(watched: Option<&Watched>) -> StepRef<'_> {
    watched.unwrap().step(Level::Warning).unwrap()
}

fn command(program: &str, args: &[&str]) -> CommandLine {
    CommandLine::new(program, args.iter().map(|a| (*a).to_owned()).collect())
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
            "{error:?} {} {}",
            error.source().map(ToString::to_string).unwrap_or_default(),
            error.source().map(|s| format!("{s:?}")).unwrap_or_default()
        )),
    }
}

/// The settings a file with this text and nothing else gives.
async fn settings_of(text: &str) -> Result<SourcedSettings, SettingsError> {
    let file = read_file(text).await.unwrap();
    Settings::layered(file, PartialSettings::default(), PartialSettings::default())
}

fn secs(n: u64) -> Span {
    Span::from_secs(n)
}

const DISK: &str = "[health.disk]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n";

// ── when and min_interval ──────────────────────────────────────────────────

#[tokio::test]
async fn an_entry_without_terms_has_none_and_one_with_terms_has_them() {
    let sourced = settings_of(&format!(
        "{DISK}on_alert = [\n\
         {{ do = \"command\", argv = [\"notify\"] }},\n\
         {{ do = \"command\", argv = [\"free\", \"--now\"], when = \"quiet\", min_interval = 3600 }},\n\
         {{ do = \"clean\", when = \"quiet\" }},\n\
         {{ do = \"command\", argv = [\"later\"], when = \"always\", min_interval = 0.5 }},\n\
         ]\n"
    ))
    .await
    .unwrap();

    let Reactions::Disk(reactions) = first_level(sourced.settings().health().disk()).reactions()
    else {
        panic!("a disk rule was expected");
    };
    assert_eq!(
        reactions,
        &vec![
            Conditioned::always(DiskReaction::Command(command("notify", &[]))),
            Conditioned::new(
                DiskReaction::Command(command("free", &["--now"])),
                ReactionTerms {
                    when: When::Quiet,
                    min_interval: Some(secs(3600)),
                }
            ),
            Conditioned::new(
                DiskReaction::Clean,
                ReactionTerms {
                    when: When::Quiet,
                    min_interval: None,
                }
            ),
            Conditioned::new(
                DiskReaction::Command(command("later", &[])),
                ReactionTerms {
                    when: When::Always,
                    min_interval: Some(Span::from_micros(500_000)),
                }
            ),
        ]
    );
}

#[tokio::test]
async fn the_entries_of_memory_and_swap_take_the_same_terms() {
    let sourced = settings_of(
        "[health.memory]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
         on_alert = [{ do = \"command\", argv = [\"vm_stat\"], when = \"quiet\" }]\n\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         on_alert = [{ do = \"command\", argv = [\"purge\"], min_interval = 60 }]\n",
    )
    .await
    .unwrap();

    let Reactions::Commands(commands) =
        first_level(sourced.settings().health().memory()).reactions()
    else {
        panic!("a memory rule was expected");
    };
    assert_eq!(commands[0].terms.when, When::Quiet);
    let Reactions::Commands(commands) = first_level(sourced.settings().health().swap()).reactions()
    else {
        panic!("a swap rule was expected");
    };
    assert_eq!(commands[0].terms.min_interval, Some(secs(60)));
}

#[tokio::test]
async fn a_condition_that_is_not_one_is_refused_naming_the_entry() {
    let cause = read_file(&format!(
        "{DISK}on_alert = [{{ do = \"command\", argv = [\"a\"] }}, {{ do = \"command\", argv = [\"b\"], when = \"never\" }}]"
    ))
    .await
    .unwrap_err();

    assert!(cause.contains("health.disk.on_alert[1].when"), "{cause}");
    assert!(cause.contains("\"always\" and \"quiet\""), "{cause}");
}

#[tokio::test]
async fn an_interval_of_zero_is_refused_naming_the_entry() {
    for resource in ["disk", "memory", "swap"] {
        let table = match resource {
            "disk" => DISK.to_owned(),
            "memory" => "[health.memory]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n".to_owned(),
            _ => "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n".to_owned(),
        };
        let error = settings_of(&format!(
            "{table}on_alert = [{{ do = \"command\", argv = [\"a\"], min_interval = 0 }}]"
        ))
        .await
        .unwrap_err();
        match error {
            SettingsError::Invalid { key, reason } => {
                assert_eq!(key, format!("health.{resource}.on_alert[0].min_interval"));
                assert!(reason.contains("longer than zero"), "{reason}");
            }
            other => panic!("not an invalid value: {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_negative_interval_is_refused_naming_the_entry() {
    let cause = read_file(&format!(
        "{DISK}on_alert = [{{ do = \"command\", argv = [\"a\"], min_interval = -1 }}]"
    ))
    .await
    .unwrap_err();
    assert!(
        cause.contains("health.disk.on_alert[0].min_interval"),
        "{cause}"
    );
}

// ── the same thing twice ───────────────────────────────────────────────────

#[tokio::test]
async fn two_entries_with_terms_that_do_the_same_are_refused_naming_the_second() {
    let cases = [
        (
            format!(
                "{DISK}on_alert = [{{ do = \"command\", argv = [\"a\", \"x\"], when = \"quiet\" }}, {{ do = \"clean\" }}, {{ do = \"command\", argv = [\"a\", \"x\"], min_interval = 9 }}]"
            ),
            "health.disk.on_alert[2]",
        ),
        (
            format!("{DISK}on_alert = [{{ do = \"clean\", when = \"quiet\" }}, {{ do = \"clean\", min_interval = 5 }}]"),
            "health.disk.on_alert[1]",
        ),
        (
            "[health.memory]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
             on_alert = [{ do = \"command\", argv = [\"a\"], when = \"quiet\" }, { do = \"command\", argv = [\"a\"], when = \"quiet\" }]"
                .to_owned(),
            "health.memory.on_alert[1]",
        ),
        (
            "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
             on_alert = [{ do = \"command\", argv = [\"a\"] }, { do = \"command\", argv = [\"b\"], min_interval = 1 }, { do = \"command\", argv = [\"b\"], min_interval = 2 }]"
                .to_owned(),
            "health.swap.on_alert[2]",
        ),
    ];
    for (text, names) in cases {
        match settings_of(&text).await.unwrap_err() {
            SettingsError::Invalid { key, reason } => {
                assert_eq!(key, names, "{text}");
                assert!(reason.contains("the same as"), "{reason}");
            }
            other => panic!("not an invalid value: {other:?}"),
        }
    }
}

#[tokio::test]
async fn entries_without_terms_may_repeat_as_they_always_could() {
    let sourced = settings_of(&format!(
        "{DISK}on_alert = [{{ do = \"command\", argv = [\"notify\"] }}, {{ do = \"command\", argv = [\"notify\"] }}, {{ do = \"clean\" }}, {{ do = \"clean\" }}]"
    ))
    .await
    .unwrap();
    let Reactions::Disk(reactions) = first_level(sourced.settings().health().disk()).reactions()
    else {
        panic!("a disk rule was expected");
    };
    assert_eq!(reactions.len(), 4);
    // One with terms beside the same one without is not a clash either: only
    // the one with terms has a record.
    let mixed = settings_of(&format!(
        "{DISK}on_alert = [{{ do = \"clean\" }}, {{ do = \"clean\", when = \"quiet\" }}]"
    ))
    .await;
    assert!(mixed.is_ok());
}

#[tokio::test]
async fn an_entry_wrong_in_its_do_and_its_when_is_refused_naming_the_do() {
    for (table, resource, action) in [
        (DISK, "disk", "reboot"),
        (
            "[health.memory]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n",
            "memory",
            "clean",
        ),
    ] {
        let cause = read_file(&format!(
            "{table}on_alert = [{{ do = \"{action}\", argv = [\"a\"], when = \"never\" }}]"
        ))
        .await
        .unwrap_err();
        assert!(
            cause.contains(&format!("health.{resource}.on_alert[0].do")),
            "{cause}"
        );
        assert!(!cause.contains(".when"), "{cause}");
    }
}

#[tokio::test]
async fn commands_that_split_their_words_differently_are_not_the_same() {
    let sourced = settings_of(&format!(
        "{DISK}on_alert = [{{ do = \"command\", argv = [\"a\", \"b c\"] }}, {{ do = \"command\", argv = [\"a\", \"b\", \"c\"] }}]"
    ))
    .await;
    assert!(sourced.is_ok());
}

// ── [health.env] ───────────────────────────────────────────────────────────

#[tokio::test]
async fn health_env_gives_the_variables_and_by_default_there_are_none() {
    let none = settings_of("").await.unwrap();
    assert!(none.settings().health().env().is_empty());
    assert!(
        none.entries()
            .iter()
            .all(|entry| !entry.key.starts_with("health.env")),
        "no variable, no key"
    );

    let sourced =
        settings_of("[health.env]\nLANG = \"en_US.UTF-8\"\nPATH = \"/opt/tools/bin:/usr/bin\"\n")
            .await
            .unwrap();
    let env: Vec<(&str, &str)> = sourced
        .settings()
        .health()
        .env()
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        env,
        [("LANG", "en_US.UTF-8"), ("PATH", "/opt/tools/bin:/usr/bin")]
    );
}

#[tokio::test]
async fn a_name_a_recipe_refuses_is_refused_in_health_env_naming_its_key() {
    for name in ["\"BAD NAME\"", "\"A=B\"", "\"\""] {
        let cause = read_file(&format!("[health.env]\n{name} = \"x\"\n"))
            .await
            .unwrap_err();
        assert!(cause.contains("health.env."), "{name}: {cause}");
        assert!(cause.contains("not a valid name"), "{name}: {cause}");
    }
    // The same name is refused in a recipe's env, so the two checks are one.
    let recipe = read_file("[recipes.r.env]\n\"A=B\" = \"x\"\n")
        .await
        .unwrap_err();
    assert!(recipe.contains("not a valid name"), "{recipe}");
}

#[tokio::test]
async fn a_variable_is_picked_by_name_across_the_layers() {
    let file = read_file("[health.env]\nLANG = \"C\"\nTOOLS = \"/opt/a\"\n")
        .await
        .unwrap();
    let mut args = PartialSettings::default();
    args.health
        .env
        .insert(EnvName::new("LANG").unwrap(), "en_US.UTF-8".to_owned());

    let sourced = Settings::layered(file, PartialSettings::default(), args).unwrap();

    let env = sourced.settings().health().env();
    assert_eq!(env.len(), 2);
    assert_eq!(
        env.get(&EnvName::new("LANG").unwrap()).map(String::as_str),
        Some("en_US.UTF-8")
    );
    assert_eq!(sourced.layer_of("health.env.LANG"), Some(Layer::Args));
    assert_eq!(sourced.layer_of("health.env.TOOLS"), Some(Layer::File));
}

// ── config show ────────────────────────────────────────────────────────────

#[tokio::test]
async fn config_show_lists_the_terms_of_each_entry_and_the_variables() {
    let sourced = settings_of(&format!(
        "[health.env]\nLANG = \"C\"\n{DISK}on_alert = [{{ do = \"command\", argv = [\"free\"], when = \"quiet\", min_interval = 60 }}]"
    ))
    .await
    .unwrap();

    let lines = config_show(&sourced, true);
    let find = |key: &str| lines.iter().find(|line| line.key == key).unwrap();

    assert_eq!(
        find("health.disk.on_alert").value,
        ConfigValue::Reactions(vec![Conditioned::new(
            DiskReaction::Command(command("free", &[])),
            ReactionTerms {
                when: When::Quiet,
                min_interval: Some(secs(60)),
            }
        )])
    );
    assert_eq!(find("health.env.LANG").value, ConfigValue::Text("C".into()));
    assert_eq!(find("health.env.LANG").layer, Some(Layer::File));
}

#[tokio::test]
async fn an_unknown_key_of_an_entry_is_still_refused() {
    let cause = read_file(&format!(
        "{DISK}on_alert = [{{ do = \"command\", argv = [\"a\"], shell = true }}]"
    ))
    .await
    .unwrap_err();
    assert!(cause.contains("shell"), "{cause}");
}

#[test]
fn a_rule_without_terms_in_its_entries_is_the_rule_the_defaults_made_before() {
    // A layer written in code, as the tests before terms wrote it.
    let mut file = PartialSettings::default();
    file.health.disk = Some(lanectl_core::app::settings::PartialDisk {
        path: Some("/".into()),
        below: Some(lanectl_core::domain::health::Bytes::new(1 << 30)),
        recover_above: Some(lanectl_core::domain::health::Bytes::new(2 << 30)),
        hold: None,
        on_alert: Some(vec![Conditioned::always(DiskReaction::Clean)]),
        critical: None,
    });
    let sourced =
        Settings::layered(file, PartialSettings::default(), PartialSettings::default()).unwrap();
    let Reactions::Disk(reactions) = first_level(sourced.settings().health().disk()).reactions()
    else {
        panic!("a disk rule was expected");
    };
    assert!(reactions[0].terms.is_unconditional());
}
