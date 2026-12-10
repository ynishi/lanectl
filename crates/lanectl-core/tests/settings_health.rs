//! The settings of the health check: `health.repeat_after` and the rule of each
//! resource, and `timing.probe_timeout`. Their defaults, how the layers give
//! them, what is refused naming its key, and how the settings file and the
//! environment are read.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;
use std::path::PathBuf;

use lanectl_core::app::settings::key::TimingKey;
use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialDisk, PartialHealth, PartialMemory, PartialSettings, PartialSwap,
    PartialTiming, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::health::{
    Bytes, Conditioned, DiskReaction, DiskSlot, GaugeKind, Level, Reactions, StepRef, StepSpec,
    Watched,
};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, ConfigReadError, Environment, Locations, read_layers};

const GIB: u64 = 1024 * 1024 * 1024;

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

/// A level that is held for the default 60 seconds, short at `enter` GiB and
/// recovered at `leave` GiB, with these reactions.
fn step<R>(enter: u64, leave: u64, reactions: Vec<Conditioned<R>>) -> StepSpec<R> {
    StepSpec {
        enter: gib(enter),
        leave: gib(leave),
        hold: Span::from_secs(60),
        reactions,
    }
}

/// The first level of a rule that was written.
fn first_level(watched: Option<&Watched>) -> StepRef<'_> {
    watched.unwrap().step(Level::Warning).unwrap()
}

/// The resource a watch is about.
fn kind_of(watched: &Watched) -> GaugeKind {
    watched.id().kind()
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

fn defaults() -> SourcedSettings {
    from_file(PartialSettings::default()).unwrap()
}

fn invalid_key(error: SettingsError) -> String {
    match error {
        SettingsError::Invalid { key, .. } => key,
        other => panic!("not an invalid value: {other:?}"),
    }
}

fn health(edit: impl FnOnce(&mut PartialHealth)) -> PartialSettings {
    let mut partial = PartialSettings::default();
    edit(&mut partial.health);
    partial
}

fn command(program: &str, args: &[&str]) -> CommandLine {
    CommandLine::new(program, args.iter().map(|a| (*a).to_owned()).collect())
}

/// A disk rule with both limits: short below 10 GiB, recovered above 12 GiB.
fn disk() -> PartialDisk {
    PartialDisk {
        path: Some(PathBuf::from("/")),
        below: Some(gib(10)),
        recover_above: Some(gib(12)),
        ..PartialDisk::default()
    }
}

fn memory() -> PartialMemory {
    PartialMemory {
        below: Some(gib(2).into()),
        recover_above: Some(gib(3).into()),
        ..PartialMemory::default()
    }
}

fn swap() -> PartialSwap {
    PartialSwap {
        above: Some(gib(8)),
        recover_below: Some(gib(6)),
        ..PartialSwap::default()
    }
}

#[test]
fn by_default_nothing_is_watched_and_a_shortage_is_repeated_after_fifteen_minutes() {
    let sourced = defaults();
    let health = sourced.settings().health();

    assert!(health.watches().is_empty());
    assert!(health.disk().is_none());
    assert!(health.memory().is_none());
    assert!(health.swap().is_none());
    assert_eq!(health.repeat_after(), Span::from_secs(900));
    assert_eq!(
        sourced.layer_of("health.repeat_after"),
        Some(Layer::Default)
    );
    let keys: Vec<&str> = sourced
        .entries()
        .iter()
        .map(|entry| entry.key.as_str())
        .filter(|key| key.starts_with("health."))
        .collect();
    assert_eq!(keys, ["health.repeat_after"], "no table, no rule, no key");
}

#[test]
fn a_table_the_file_writes_makes_a_rule_for_that_resource_only() {
    let sourced = from_file(health(|h| h.disk = Some(disk()))).unwrap();
    let health = sourced.settings().health();

    assert!(health.memory().is_none());
    assert!(health.swap().is_none());
    let watch = health.disk().unwrap();
    let expected = Watched::disk(
        DiskSlot::Main,
        "/",
        step(10, 12, Vec::new()),
        None,
        Span::from_secs(900),
    )
    .unwrap();
    assert_eq!(watch, &expected);
    let kinds: Vec<GaugeKind> = health.watches().iter().map(kind_of).collect();
    assert_eq!(kinds, [GaugeKind::DiskFree]);
}

#[test]
fn the_three_tables_make_three_rules_in_the_order_of_the_kinds() {
    let sourced = from_file(health(|h| {
        h.swap = Some(swap());
        h.memory = Some(memory());
        h.disk = Some(disk());
    }))
    .unwrap();

    let kinds: Vec<GaugeKind> = sourced
        .settings()
        .health()
        .watches()
        .iter()
        .map(kind_of)
        .collect();
    assert_eq!(
        kinds,
        [
            GaugeKind::DiskFree,
            GaugeKind::MemoryAvailable,
            GaugeKind::SwapUsed
        ]
    );
    let swap_rule = sourced.settings().health().swap().unwrap();
    assert_eq!(
        swap_rule,
        &Watched::swap(step(8, 6, vec![]), None, Span::from_secs(900)).unwrap()
    );
}

#[test]
fn the_holding_time_is_sixty_seconds_unless_written_and_may_be_zero() {
    let default = from_file(health(|h| h.memory = Some(memory()))).unwrap();
    let rule = first_level(default.settings().health().memory());
    assert_eq!(rule.hold(), Span::from_secs(60));
    assert_eq!(default.layer_of("health.memory.hold"), Some(Layer::Default));

    let zero = from_file(health(|h| {
        h.memory = Some(PartialMemory {
            hold: Some(Span::from_micros(0)),
            ..memory()
        });
    }))
    .unwrap();
    let rule = first_level(zero.settings().health().memory());
    assert_eq!(rule.hold(), Span::from_micros(0));
    assert_eq!(zero.layer_of("health.memory.hold"), Some(Layer::File));
}

#[test]
fn every_rule_repeats_at_the_one_interval_of_the_health_section() {
    let sourced = from_file(health(|h| {
        h.repeat_after = Some(Span::from_secs(30));
        h.disk = Some(disk());
        h.swap = Some(swap());
    }))
    .unwrap();

    for watch in sourced.settings().health().watches() {
        assert_eq!(
            first_level(Some(&watch)).repeat_after(),
            Span::from_secs(30),
            "{:?}",
            kind_of(&watch)
        );
    }
}

#[test]
fn what_the_alert_does_is_empty_unless_written_and_is_replaced_as_a_whole() {
    let none = from_file(health(|h| h.swap = Some(swap()))).unwrap();
    let Reactions::Commands(commands) = first_level(none.settings().health().swap()).reactions()
    else {
        panic!("a swap rule was expected");
    };
    assert!(commands.is_empty());

    let file = health(|h| {
        h.swap = Some(PartialSwap {
            on_alert: Some(vec![
                Conditioned::always(command("a", &[])),
                Conditioned::always(command("b", &[])),
            ]),
            ..swap()
        });
    });
    let env = health(|h| {
        h.swap = Some(PartialSwap {
            on_alert: Some(vec![Conditioned::always(command("c", &["--now"]))]),
            ..PartialSwap::default()
        });
    });
    let sourced = layered(file, env, PartialSettings::default()).unwrap();
    let Reactions::Commands(commands) = first_level(sourced.settings().health().swap()).reactions()
    else {
        panic!("a swap rule was expected");
    };
    assert_eq!(
        commands,
        &vec![Conditioned::always(command("c", &["--now"]))]
    );
    assert_eq!(sourced.layer_of("health.swap.on_alert"), Some(Layer::Env));
    assert_eq!(
        sourced.layer_of("health.swap.above"),
        Some(Layer::File),
        "the keys the stronger layer did not write stay as the file wrote them"
    );
}

#[test]
fn the_disk_alert_can_run_a_command_and_it_is_kept_in_order() {
    let sourced = from_file(health(|h| {
        h.disk = Some(PartialDisk {
            on_alert: Some(vec![
                Conditioned::always(DiskReaction::Command(command("first", &[]))),
                Conditioned::always(DiskReaction::Command(command("second", &["x"]))),
            ]),
            ..disk()
        });
    }))
    .unwrap();

    let Reactions::Disk(reactions) = first_level(sourced.settings().health().disk()).reactions()
    else {
        panic!("a disk rule was expected");
    };
    assert_eq!(
        reactions,
        &vec![
            Conditioned::always(DiskReaction::Command(command("first", &[]))),
            Conditioned::always(DiskReaction::Command(command("second", &["x"]))),
        ]
    );
}

#[test]
fn a_rule_that_lacks_a_limit_or_the_disk_its_path_is_refused_naming_the_key() {
    let cases = [
        (
            health(|h| h.disk = Some(PartialDisk::default())),
            "health.disk.path",
        ),
        (
            health(|h| {
                h.disk = Some(PartialDisk {
                    below: None,
                    ..disk()
                });
            }),
            "health.disk.below",
        ),
        (
            health(|h| {
                h.disk = Some(PartialDisk {
                    recover_above: None,
                    ..disk()
                });
            }),
            "health.disk.recover_above",
        ),
        (
            health(|h| h.memory = Some(PartialMemory::default())),
            "health.memory.below",
        ),
        (
            health(|h| {
                h.memory = Some(PartialMemory {
                    recover_above: None,
                    ..memory()
                });
            }),
            "health.memory.recover_above",
        ),
        (
            health(|h| h.swap = Some(PartialSwap::default())),
            "health.swap.above",
        ),
        (
            health(|h| {
                h.swap = Some(PartialSwap {
                    recover_below: None,
                    ..swap()
                });
            }),
            "health.swap.recover_below",
        ),
    ];
    for (partial, key) in cases {
        let error = from_file(partial).unwrap_err();
        assert_eq!(invalid_key(error), key);
    }
}

#[test]
fn a_disk_path_that_is_not_absolute_is_refused_naming_its_key() {
    // The last case is a path that starts with a tilde: no shell expands it
    // here, so it is a relative path like the others.
    for path in ["data", "./data", "", concat!("~", "/data")] {
        let error = from_file(health(|h| {
            h.disk = Some(PartialDisk {
                path: Some(PathBuf::from(path)),
                ..disk()
            });
        }))
        .unwrap_err();
        assert_eq!(invalid_key(error), "health.disk.path", "{path:?}");
    }
}

#[test]
fn a_leaving_limit_on_the_wrong_side_is_refused_naming_the_leaving_key() {
    let disk_low = from_file(health(|h| {
        h.disk = Some(PartialDisk {
            recover_above: Some(gib(9)),
            ..disk()
        });
    }))
    .unwrap_err();
    assert_eq!(invalid_key(disk_low), "health.disk.recover_above");

    let memory_low = from_file(health(|h| {
        h.memory = Some(PartialMemory {
            recover_above: Some(gib(1).into()),
            ..memory()
        });
    }))
    .unwrap_err();
    assert_eq!(invalid_key(memory_low), "health.memory.recover_above");

    let swap_high = from_file(health(|h| {
        h.swap = Some(PartialSwap {
            recover_below: Some(gib(9)),
            ..swap()
        });
    }))
    .unwrap_err();
    assert_eq!(invalid_key(swap_high), "health.swap.recover_below");
}

#[test]
fn the_message_for_limits_on_the_wrong_side_says_how_they_must_lie() {
    let error = from_file(health(|h| {
        h.swap = Some(PartialSwap {
            recover_below: Some(gib(9)),
            ..swap()
        });
    }))
    .unwrap_err();
    let shown = error.to_string();
    assert!(shown.contains("health.swap.recover_below"), "{shown}");
    assert!(shown.contains("at most as high"), "{shown}");
}

#[test]
fn equal_limits_are_allowed() {
    let sourced = from_file(health(|h| {
        h.disk = Some(PartialDisk {
            recover_above: Some(gib(10)),
            ..disk()
        });
        h.swap = Some(PartialSwap {
            recover_below: Some(gib(8)),
            ..swap()
        });
    }));
    assert!(sourced.is_ok());
}

#[test]
fn a_repeat_interval_of_zero_is_refused_naming_its_key() {
    let error = from_file(health(|h| h.repeat_after = Some(Span::from_micros(0)))).unwrap_err();
    assert_eq!(invalid_key(error), "health.repeat_after");
}

#[test]
fn a_bad_value_that_a_later_layer_overrides_is_no_error() {
    let file = health(|h| h.repeat_after = Some(Span::from_micros(0)));
    let env = health(|h| h.repeat_after = Some(Span::from_secs(20)));
    let sourced = layered(file, env, PartialSettings::default()).unwrap();
    assert_eq!(
        sourced.settings().health().repeat_after(),
        Span::from_secs(20)
    );
    assert_eq!(sourced.layer_of("health.repeat_after"), Some(Layer::Env));
}

#[test]
fn config_show_lists_each_key_of_a_rule_with_its_value_and_layer() {
    let sourced = from_file(health(|h| {
        h.disk = Some(PartialDisk {
            on_alert: Some(vec![Conditioned::always(DiskReaction::Command(command(
                "notify",
                &["low"],
            )))]),
            ..disk()
        });
        h.swap = Some(swap());
    }))
    .unwrap();
    let lines = config_show(&sourced, true);
    let find = |key: &str| lines.iter().find(|line| line.key == key).unwrap();

    assert_eq!(
        find("health.disk.path").value,
        ConfigValue::Path(PathBuf::from("/"))
    );
    assert_eq!(find("health.disk.below").value, ConfigValue::Size(gib(10)));
    assert_eq!(
        find("health.disk.recover_above").value,
        ConfigValue::Size(gib(12))
    );
    assert_eq!(
        find("health.disk.hold").value,
        ConfigValue::Span(Span::from_secs(60))
    );
    assert_eq!(find("health.disk.hold").layer, Some(Layer::Default));
    assert_eq!(find("health.disk.below").layer, Some(Layer::File));
    assert_eq!(
        find("health.disk.on_alert").value,
        ConfigValue::Reactions(vec![Conditioned::always(DiskReaction::Command(command(
            "notify",
            &["low"]
        )))])
    );
    assert_eq!(find("health.swap.above").value, ConfigValue::Size(gib(8)));
    assert_eq!(
        find("health.swap.on_alert").value,
        ConfigValue::Commands(Vec::new())
    );
    assert!(
        lines
            .iter()
            .all(|line| !line.key.starts_with("health.memory"))
    );
    let keys: Vec<&str> = lines.iter().map(|line| line.key.as_str()).collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(keys, sorted, "the lines are in key order");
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

#[tokio::test]
async fn the_file_writes_the_health_section_and_a_table_for_each_resource() {
    let text = r#"
[health]
repeat_after = 600

[health.disk]
path = "/Volumes/work"
below = "10GiB"
recover_above = "12GiB"
hold = 30
on_alert = [{ do = "command", argv = ["notify-send", "disk is low"] }, { do = "command", argv = ["true"] }]

[health.memory]
below = "512MiB"
recover_above = 1073741824
on_alert = [{ do = "command", argv = ["vm_stat"] }]

[health.swap]
above = "1TiB"
recover_below = "0"
hold = 0
"#;

    let layer = read_file(text).await.unwrap();

    assert_eq!(layer.health.repeat_after, Some(Span::from_secs(600)));
    assert_eq!(
        layer.health.disk,
        Some(PartialDisk {
            path: Some(PathBuf::from("/Volumes/work")),
            below: Some(gib(10)),
            recover_above: Some(gib(12)),
            hold: Some(Span::from_secs(30)),
            on_alert: Some(vec![
                Conditioned::always(DiskReaction::Command(command(
                    "notify-send",
                    &["disk is low"]
                ))),
                Conditioned::always(DiskReaction::Command(command("true", &[]))),
            ]),
            critical: None,
        })
    );
    assert_eq!(
        layer.health.memory,
        Some(PartialMemory {
            below: Some(Bytes::new(512 * 1024 * 1024).into()),
            recover_above: Some(gib(1).into()),
            hold: None,
            on_alert: Some(vec![Conditioned::always(command("vm_stat", &[]))]),
            critical: None,
        })
    );
    assert_eq!(
        layer.health.swap,
        Some(PartialSwap {
            above: Some(Bytes::new(1024 * GIB)),
            recover_below: Some(Bytes::new(0)),
            hold: Some(Span::from_micros(0)),
            on_alert: None,
            critical: None,
        })
    );
}

#[tokio::test]
async fn a_table_that_is_not_written_is_not_in_the_layer() {
    let layer = read_file("[health]\nrepeat_after = 5\n").await.unwrap();

    assert_eq!(layer.health.disk, None);
    assert_eq!(layer.health.memory, None);
    assert_eq!(layer.health.swap, None);
    let empty = read_file("[health.swap]\n").await.unwrap();
    assert_eq!(empty.health.swap, Some(PartialSwap::default()));
}

#[tokio::test]
async fn sizes_may_be_bytes_or_a_number_with_a_unit() {
    let cases = [
        ("\"1KiB\"", 1024),
        ("\"2MiB\"", 2 * 1024 * 1024),
        ("\"3 GiB\"", 3 * GIB),
        ("\"1TiB\"", 1024 * GIB),
        ("\"4096\"", 4096),
        ("4096", 4096),
        ("0", 0),
        ("\"0\"", 0),
    ];
    for (written, bytes) in cases {
        let text = format!("[health.memory]\nbelow = {written}\n");
        let layer = read_file(&text).await.unwrap();
        assert_eq!(
            layer.health.memory.unwrap().below,
            Some(Bytes::new(bytes).into()),
            "{written}"
        );
    }
}

#[tokio::test]
async fn a_value_of_the_wrong_shape_is_a_parse_error_naming_the_key() {
    let cases = [
        ("[health.disk]\nbelow = \"10GB\"", "health.disk.below"),
        (
            "[health.disk]\nrecover_above = \"ten\"",
            "health.disk.recover_above",
        ),
        ("[health.disk]\nbelow = \"1.5GiB\"", "health.disk.below"),
        ("[health.disk]\nbelow = \"-1GiB\"", "health.disk.below"),
        ("[health.disk]\nbelow = \"\"", "health.disk.below"),
        (
            "[health.disk]\nbelow = \"99999999999999999999TiB\"",
            "health.disk.below",
        ),
        ("[health.memory]\nbelow = \"2 GB\"", "health.memory.below"),
        ("[health.swap]\nabove = \"x\"", "health.swap.above"),
        (
            "[health.swap]\nrecover_below = \"9PiB\"",
            "health.swap.recover_below",
        ),
        ("[health.swap]\nhold = -1", "health.swap.hold"),
        ("[health]\nrepeat_after = \"soon\"", "repeat_after"),
        (
            "[health.disk]\non_alert = [{ do = \"reboot\" }]",
            "health.disk.on_alert[0].do",
        ),
        (
            "[health.disk]\non_alert = [{ do = \"command\", argv = [\"a\"] }, { do = \"reboot\" }]",
            "health.disk.on_alert[1].do",
        ),
        (
            "[health.memory]\non_alert = [{ do = \"clean\" }]",
            "health.memory.on_alert[0].do",
        ),
        (
            "[health.swap]\non_alert = [{ do = \"clean\", argv = [\"a\"] }]",
            "health.swap.on_alert[0].do",
        ),
        (
            "[health.disk]\non_alert = [{ do = \"command\", argv = [] }]",
            "health.disk.on_alert[0].argv",
        ),
        (
            "[health.memory]\non_alert = [{ do = \"command\", argv = [] }]",
            "health.memory.on_alert[0].argv",
        ),
        (
            "[health.swap]\non_alert = [{ do = \"command\" }]",
            "health.swap.on_alert[0].argv",
        ),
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
async fn clean_is_something_only_the_alert_of_the_disk_can_do() {
    for resource in ["memory", "swap"] {
        let (_, cause) = read_file(&format!(
            "[health.{resource}]\non_alert = [{{ do = \"clean\" }}]"
        ))
        .await
        .unwrap_err();
        assert!(cause.contains("\"clean\""), "{cause}");
        assert!(cause.contains("the only one is \"command\""), "{cause}");
    }
    let (_, cause) = read_file("[health.disk]\non_alert = [{ do = \"reboot\" }]")
        .await
        .unwrap_err();
    assert!(
        cause.contains("\"command\", \"clean\" and \"census\""),
        "{cause}"
    );
}

#[tokio::test]
async fn an_unknown_do_is_refused_with_the_full_text_of_the_place() {
    let cases = [
        (
            "[health.memory]\non_alert = [{ do = \"x\" }]",
            "health.memory.on_alert[0].do: \"x\" is not something to do on an alert; the only one is \"command\"",
        ),
        (
            "[health.disk]\non_alert = [{ do = \"x\" }]",
            "health.disk.on_alert[0].do: \"x\" is not something to do on an alert of the disk; the ones are \"command\", \"clean\" and \"census\"",
        ),
    ];
    for (text, shown) in cases {
        let (_, cause) = read_file(text).await.unwrap_err();
        assert_eq!(cause, shown, "{text:?}");
    }
}

#[tokio::test]
async fn an_entry_wrong_in_more_than_one_way_names_the_key_of_the_part_checked_first() {
    // (the file, the key it is refused by)
    let cases = [
        // A `do` the disk does not have (the removal of worktrees never was
        // one, and is gone) is `do`'s, even when the removed `when` is written
        // too.
        (
            "[health.disk]\non_alert = [{ do = \"worktrees\", when = \"sometimes\" }]",
            "health.disk.on_alert[0].do",
        ),
        (
            "[health.disk]\non_alert = [{ do = \"worktrees\", timeout = -1 }]",
            "health.disk.on_alert[0].do",
        ),
        // The words and the removed `when`: the `when` comes first.
        (
            "[health.disk]\non_alert = [{ do = \"command\", argv = [], when = \"sometimes\" }]",
            "health.disk.on_alert[0].when",
        ),
        (
            "[health.memory]\non_alert = [{ do = \"command\", argv = [], when = \"quiet\" }]",
            "health.memory.on_alert[0].when",
        ),
        (
            "[health.swap]\non_alert = [{ do = \"command\", timeout = -1 }]",
            "health.swap.on_alert[0].timeout",
        ),
        // A cleaning on memory is `do`'s, even when `when` is written too.
        (
            "[health.memory]\non_alert = [{ do = \"clean\", when = \"sometimes\" }]",
            "health.memory.on_alert[0].do",
        ),
    ];
    for (text, key) in cases {
        let (_, cause) = read_file(text).await.unwrap_err();
        assert!(cause.starts_with(&format!("{key}: ")), "{text:?}: {cause}");
    }
}

#[tokio::test]
async fn a_key_a_table_does_not_have_is_an_error() {
    let cases = [
        "[health.disk]\nabove = \"1GiB\"",
        "[health.disk]\ncolour = 1",
        "[health.memory]\npath = \"/\"",
        "[health.memory]\nabove = \"1GiB\"",
        "[health.swap]\nbelow = \"1GiB\"",
        "[health.cpu]\nbelow = \"1GiB\"",
        "[health]\ntick = 60",
        "[health.disk]\non_alert = [{ do = \"command\", argv = [\"a\"], shell = true }]",
    ];
    for text in cases {
        let (error, _) = read_file(text).await.unwrap_err();
        assert!(
            matches!(error, ConfigReadError::Parse { .. }),
            "{text:?}: {error:?}"
        );
    }
}

#[tokio::test]
async fn the_environment_writes_the_repeat_interval_and_nothing_of_a_rule() {
    let layer = read_env(&[
        ("LANECTL_HEALTH_REPEAT_AFTER", "120"),
        ("LANECTL_HEALTH_DISK_BELOW", "10GiB"),
        ("LANECTL_HEALTH_DISK_PATH", "/"),
    ])
    .await
    .unwrap();

    assert_eq!(layer.health.repeat_after, Some(Span::from_secs(120)));
    assert_eq!(layer.health.disk, None, "a rule is set in the file only");
}

#[tokio::test]
async fn an_empty_variable_is_the_same_as_an_unset_one_and_a_bad_one_names_itself() {
    let layer = read_env(&[("LANECTL_HEALTH_REPEAT_AFTER", "")])
        .await
        .unwrap();
    assert_eq!(layer.health, PartialHealth::default());

    let (error, cause) = read_env(&[("LANECTL_HEALTH_REPEAT_AFTER", "soon")])
        .await
        .unwrap_err();
    assert!(
        matches!(&error, ConfigReadError::Parse {
            origin: lanectl_core::infra::ConfigOrigin::Env(n), ..
        } if n == "LANECTL_HEALTH_REPEAT_AFTER"),
        "{error:?}"
    );
    assert!(cause.contains("health.repeat_after"), "{cause}");
}

#[tokio::test]
async fn a_file_and_an_environment_together_give_the_layers_their_say() {
    let file = read_file(
        "[health]\nrepeat_after = 600\n[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n",
    )
    .await
    .unwrap();
    let env = read_env(&[("LANECTL_HEALTH_REPEAT_AFTER", "60")])
        .await
        .unwrap();

    let sourced = layered(file, env, PartialSettings::default()).unwrap();

    assert_eq!(
        sourced.settings().health().repeat_after(),
        Span::from_secs(60)
    );
    assert_eq!(sourced.layer_of("health.repeat_after"), Some(Layer::Env));
    let rule = first_level(sourced.settings().health().swap());
    assert_eq!(rule.repeat_after(), Span::from_secs(60));
}

#[tokio::test]
async fn a_size_with_a_unit_that_is_not_in_the_table_names_the_units_of_the_table() {
    let (_, cause) = read_file("[health.memory]\nbelow = \"2 GB\"\n")
        .await
        .unwrap_err();

    assert!(cause.contains("health.memory.below"), "{cause}");
    for unit in Bytes::unit_names() {
        assert!(cause.contains(unit), "{unit} not in {cause}");
    }
}

// ── timing.probe_timeout ───────────────────────────────────────────────────

fn timeout(secs: u64) -> PartialSettings {
    PartialSettings {
        timing: PartialTiming {
            probe_timeout: Some(Span::from_secs(secs)),
            ..PartialTiming::default()
        },
        ..PartialSettings::default()
    }
}

#[test]
fn the_default_probe_timeout_is_ten_seconds_and_reported_as_the_default() {
    let sourced = defaults();

    assert_eq!(
        sourced.settings().timing().probe_timeout(),
        Span::from_secs(10)
    );
    assert_eq!(
        sourced.layer_of("timing.probe_timeout"),
        Some(Layer::Default)
    );
}

#[test]
fn the_probe_timeout_is_in_the_list_of_timing_keys_with_its_own_name() {
    assert!(TimingKey::ALL.contains(&TimingKey::ProbeTimeout));
    assert_eq!(TimingKey::ProbeTimeout.key(), "timing.probe_timeout");
}

#[test]
fn the_file_the_environment_and_the_command_line_each_win_over_the_one_before_for_the_timeout() {
    let none = PartialSettings::default;
    let seen = |sourced: &SourcedSettings| {
        (
            sourced.settings().timing().probe_timeout(),
            sourced.layer_of("timing.probe_timeout"),
        )
    };

    let from_file = layered(timeout(30), none(), none()).unwrap();
    let from_env = layered(timeout(30), timeout(20), none()).unwrap();
    let from_args = layered(timeout(30), timeout(20), timeout(5)).unwrap();

    assert_eq!(seen(&from_file), (Span::from_secs(30), Some(Layer::File)));
    assert_eq!(seen(&from_env), (Span::from_secs(20), Some(Layer::Env)));
    assert_eq!(seen(&from_args), (Span::from_secs(5), Some(Layer::Args)));
}

#[test]
fn a_probe_timeout_of_zero_is_refused_naming_the_key() {
    let error = layered(
        PartialSettings::default(),
        PartialSettings::default(),
        timeout(0),
    )
    .unwrap_err();

    assert_eq!(invalid_key(error), "timing.probe_timeout");
}

#[test]
fn config_show_lists_the_probe_timeout_with_its_origin() {
    let sourced = layered(
        PartialSettings::default(),
        timeout(15),
        PartialSettings::default(),
    )
    .unwrap();

    let lines = config_show(&sourced, true);

    let line = lines
        .iter()
        .find(|line| line.key == "timing.probe_timeout")
        .unwrap();
    assert_eq!(line.value, ConfigValue::Span(Span::from_secs(15)));
    assert_eq!(line.layer, Some(Layer::Env));
}

#[tokio::test]
async fn the_file_writes_the_probe_timeout_in_seconds_with_a_fraction_allowed() {
    for (text, expected) in [
        ("[timing]\nprobe_timeout = 3", Span::from_secs(3)),
        ("[timing]\nprobe_timeout = 0.5", Span::from_micros(500_000)),
    ] {
        let layer = read_file(text).await.unwrap();
        assert_eq!(layer.timing.probe_timeout, Some(expected), "{text}");
    }
    let (_, cause) = read_file("[timing]\nprobe_timeout = -1").await.unwrap_err();
    assert!(cause.contains("timing.probe_timeout"), "{cause}");
}

#[tokio::test]
async fn the_variable_derived_from_the_key_writes_the_probe_timeout() {
    let layer = read_env(&[("LANECTL_TIMING_PROBE_TIMEOUT", "2")])
        .await
        .unwrap();
    assert_eq!(layer.timing.probe_timeout, Some(Span::from_secs(2)));

    let (_, cause) = read_env(&[("LANECTL_TIMING_PROBE_TIMEOUT", "soon")])
        .await
        .unwrap_err();
    assert!(cause.contains("timing.probe_timeout"), "{cause}");
}
