//! The settings of the second level of a health rule (`critical`) and of the
//! disks that can be added (`[health.disks.<name>]`): what each makes, what is
//! listed in `config show`, what is refused naming its key, and that a
//! settings file that has neither is read as it always was.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::{
    Layer, PartialDisk, PartialHealth, PartialLevel, PartialMemory, PartialSettings, PartialSwap,
    SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings};
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskName, DiskReaction, DiskSlot, GaugeId, Level, Limits,
    ReactionKey, Reactions, StepSpec, Watched,
};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

const GIB: u64 = 1024 * 1024 * 1024;

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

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

async fn settings_of(text: &str) -> Result<SourcedSettings, SettingsError> {
    let file = read_file(text).await.unwrap();
    Settings::layered(file, PartialSettings::default(), PartialSettings::default())
}

/// The key a refusal names, and what it says.
async fn refused(text: &str) -> (String, String) {
    match settings_of(text).await {
        Err(SettingsError::Invalid { key, reason }) => (key, reason),
        other => panic!("not refused: {other:?}"),
    }
}

fn watched<'a>(sourced: &'a SourcedSettings, name: &str) -> &'a Watched {
    let id = GaugeId::from_name(name).unwrap();
    sourced
        .settings()
        .health()
        .get(&id)
        .unwrap_or_else(|| panic!("{name} is not watched"))
}

fn level<'a>(
    sourced: &'a SourcedSettings,
    name: &str,
    level: Level,
) -> lanectl_core::domain::health::StepRef<'a> {
    watched(sourced, name)
        .step(level)
        .unwrap_or_else(|| panic!("{name} has no {level:?}"))
}

/// The limits of a step that is judged by amounts: every step these tests ask
/// for is, and a step of the memory pressure, which has a stage, is not.
trait Amounts {
    fn limits(&self) -> &Limits;
}

impl Amounts for lanectl_core::domain::health::StepRef<'_> {
    fn limits(&self) -> &Limits {
        self.bounds()
            .limits()
            .expect("the step is judged by amounts")
    }
}

const DISK: &str = "[health.disk]\npath = \"/\"\nbelow = \"30GiB\"\nrecover_above = \"32GiB\"\n";
const CRITICAL: &str = "[health.disk.critical]\nbelow = \"10GiB\"\nrecover_above = \"12GiB\"\n";

fn disk_named(name: &str, path: &str) -> String {
    format!(
        "[health.disks.{name}]\npath = \"{path}\"\nbelow = \"50GiB\"\nrecover_above = \"55GiB\"\n"
    )
}

// ── the critical table ─────────────────────────────────────────────────────

#[tokio::test]
async fn a_critical_table_makes_the_second_level_and_a_rule_without_one_has_one_level() {
    let one = settings_of(DISK).await.unwrap();
    assert!(watched(&one, "disk").step(Level::Critical).is_none());

    let two = settings_of(&format!("{DISK}{CRITICAL}")).await.unwrap();
    let warning = level(&two, "disk", Level::Warning);
    let critical = level(&two, "disk", Level::Critical);
    assert_eq!(warning.limits().enter(), gib(30).into());
    assert_eq!(critical.limits().enter(), gib(10).into());
    assert_eq!(critical.limits().leave(), gib(12).into());
    assert_eq!(
        critical.alarm(),
        &Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level: Level::Critical
        }
    );
}

#[tokio::test]
async fn an_unwritten_critical_hold_has_the_origin_of_the_first_levels_hold() {
    let sourced = settings_of(&format!("{DISK}hold = 45\n{CRITICAL}"))
        .await
        .unwrap();
    assert_eq!(level(&sourced, "disk", Level::Critical).hold(), secs(45));
    assert_eq!(sourced.layer_of("health.disk.hold"), Some(Layer::File));
    assert_eq!(
        sourced.layer_of("health.disk.critical.hold"),
        Some(Layer::File),
        "it is the first level's hold, written in the file"
    );
    let default = settings_of(&format!("{DISK}{CRITICAL}")).await.unwrap();
    assert_eq!(
        default.layer_of("health.disk.critical.hold"),
        Some(Layer::Default)
    );
}

#[tokio::test]
async fn the_critical_hold_is_the_hold_of_the_same_rules_first_level_unless_written() {
    // Not written: the rule's default (60 s), or what the rule wrote.
    let default = settings_of(&format!("{DISK}{CRITICAL}")).await.unwrap();
    assert_eq!(level(&default, "disk", Level::Warning).hold(), secs(60));
    assert_eq!(level(&default, "disk", Level::Critical).hold(), secs(60));

    let written = settings_of(&format!("{DISK}hold = 45\n{CRITICAL}"))
        .await
        .unwrap();
    assert_eq!(level(&written, "disk", Level::Critical).hold(), secs(45));
    assert_eq!(
        written.layer_of("health.disk.critical.hold"),
        Some(Layer::File),
        "it was not written, so it is the first level's hold, written in the file"
    );

    let own = settings_of(&format!("{DISK}hold = 45\n{CRITICAL}hold = 0\n"))
        .await
        .unwrap();
    assert_eq!(level(&own, "disk", Level::Warning).hold(), secs(45));
    assert_eq!(level(&own, "disk", Level::Critical).hold(), secs(0));
    assert_eq!(own.layer_of("health.disk.critical.hold"), Some(Layer::File));
}

#[tokio::test]
async fn the_reactions_of_each_level_are_its_own_and_the_same_one_may_be_written_for_both() {
    let sourced = settings_of(&format!(
        "{DISK}on_alert = [{{ do = \"command\", argv = [\"warn\"] }}, {{ do = \"clean\", when = \"quiet\" }}]\n\
         {CRITICAL}on_alert = [{{ do = \"clean\", when = \"quiet\" }}]\n"
    ))
    .await
    .unwrap();
    let Reactions::Disk(first) = level(&sourced, "disk", Level::Warning).reactions() else {
        panic!("a disk rule was expected");
    };
    let Reactions::Disk(second) = level(&sourced, "disk", Level::Critical).reactions() else {
        panic!("a disk rule was expected");
    };
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 1);
    // The same cleaning is two reactions with a record each.
    let keys: Vec<String> = watched(&sourced, "disk")
        .named_reactions()
        .into_iter()
        .map(|(_, key, _)| key.as_str().to_owned())
        .collect();
    assert_eq!(keys, ["disk/clean", "disk/critical/clean"]);
    let command = Conditioned::always(DiskReaction::Command(CommandLine::new("warn", vec![])));
    assert_eq!(first[0], command);
    assert_eq!(
        ReactionKey::of(
            level(&sourced, "disk", Level::Critical).alarm(),
            &DiskReaction::Clean
        )
        .as_str(),
        "disk/critical/clean"
    );
}

#[tokio::test]
async fn memory_and_swap_have_a_critical_table_too_with_the_limits_named_as_their_own() {
    let sourced = settings_of(
        "[health.memory]\nbelow = \"4GiB\"\nrecover_above = \"5GiB\"\n\
         [health.memory.critical]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         [health.swap.critical]\nabove = \"16GiB\"\nrecover_below = \"12GiB\"\n",
    )
    .await
    .unwrap();
    assert_eq!(
        level(&sourced, "memory", Level::Critical).limits().enter(),
        gib(1).into()
    );
    assert_eq!(
        level(&sourced, "swap", Level::Critical).limits().enter(),
        gib(16).into()
    );
    assert_eq!(
        level(&sourced, "swap", Level::Critical).limits().leave(),
        gib(12).into()
    );
    // Swap's critical table is written as swap's own is: `below` is refused.
    let wrong = read_file(
        "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         [health.swap.critical]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n",
    )
    .await;
    assert!(wrong.is_err());
}

#[tokio::test]
async fn config_show_lists_the_keys_of_each_level_and_of_each_disk() {
    let sourced = settings_of(&format!(
        "{DISK}{CRITICAL}{}[health.disks.data.critical]\nbelow = \"20GiB\"\nrecover_above = \"22GiB\"\n",
        disk_named("data", "/vol/data")
    ))
    .await
    .unwrap();
    let keys: Vec<&str> = sourced
        .entries()
        .iter()
        .map(|entry| entry.key.as_str())
        .filter(|key| key.starts_with("health."))
        .collect();
    assert_eq!(
        keys,
        [
            "health.disk.below",
            "health.disk.critical.below",
            "health.disk.critical.hold",
            "health.disk.critical.on_alert",
            "health.disk.critical.recover_above",
            "health.disk.hold",
            "health.disk.on_alert",
            "health.disk.path",
            "health.disk.recover_above",
            "health.disks.data.below",
            "health.disks.data.critical.below",
            "health.disks.data.critical.hold",
            "health.disks.data.critical.on_alert",
            "health.disks.data.critical.recover_above",
            "health.disks.data.hold",
            "health.disks.data.on_alert",
            "health.disks.data.path",
            "health.disks.data.recover_above",
            "health.repeat_after",
        ]
    );
    assert_eq!(
        sourced.layer_of("health.disks.data.critical.below"),
        Some(Layer::File)
    );
}

#[tokio::test]
async fn a_file_that_writes_no_critical_table_and_no_added_disk_lists_no_new_key() {
    let sourced = settings_of(DISK).await.unwrap();
    let keys: Vec<&str> = sourced
        .entries()
        .iter()
        .map(|entry| entry.key.as_str())
        .filter(|key| key.starts_with("health."))
        .collect();
    assert_eq!(
        keys,
        [
            "health.disk.below",
            "health.disk.hold",
            "health.disk.on_alert",
            "health.disk.path",
            "health.disk.recover_above",
            "health.repeat_after",
        ]
    );
}

// ── what is refused ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_critical_level_that_is_not_past_the_first_is_refused_naming_the_limit_and_the_side() {
    let swap = "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n";
    let memory = "[health.memory]\nbelow = \"4GiB\"\nrecover_above = \"5GiB\"\n";
    let cases = [
        // (rules, the key, what is said of the limit)
        (
            format!("{DISK}[health.disk.critical]\nbelow = \"30GiB\"\nrecover_above = \"32GiB\"\n"),
            "health.disk.critical.below",
            "must be below the warning one (30 GiB)",
        ),
        (
            format!("{DISK}[health.disk.critical]\nbelow = \"31GiB\"\nrecover_above = \"32GiB\"\n"),
            "health.disk.critical.below",
            "the critical entering limit (31 GiB)",
        ),
        (
            format!("{DISK}[health.disk.critical]\nbelow = \"10GiB\"\nrecover_above = \"33GiB\"\n"),
            "health.disk.critical.recover_above",
            "must be at most the warning one (32 GiB)",
        ),
        (
            format!(
                "{memory}[health.memory.critical]\nbelow = \"4GiB\"\nrecover_above = \"5GiB\"\n"
            ),
            "health.memory.critical.below",
            "must be below the warning one",
        ),
        (
            format!(
                "{memory}[health.memory.critical]\nbelow = \"1GiB\"\nrecover_above = \"6GiB\"\n"
            ),
            "health.memory.critical.recover_above",
            "must be at most the warning one (5 GiB)",
        ),
        (
            format!("{swap}[health.swap.critical]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n"),
            "health.swap.critical.above",
            "must be above the warning one (8 GiB)",
        ),
        (
            format!("{swap}[health.swap.critical]\nabove = \"16GiB\"\nrecover_below = \"5GiB\"\n"),
            "health.swap.critical.recover_below",
            "must be at least the warning one (6 GiB)",
        ),
        (
            format!("{swap}[health.swap.critical]\nabove = \"16GiB\"\nrecover_below = \"17GiB\"\n"),
            "health.swap.critical.recover_below",
            "the leaving limit (17 GiB) is above the entering limit (16 GiB)",
        ),
        (
            format!("{DISK}[health.disk.critical]\nbelow = \"10GiB\"\nrecover_above = \"9GiB\"\n"),
            "health.disk.critical.recover_above",
            "the leaving limit (9 GiB) is below the entering limit (10 GiB)",
        ),
    ];
    for (rules, key, said) in cases {
        let (named, reason) = refused(&rules).await;
        assert_eq!(named, key, "{rules}");
        assert!(reason.contains(said), "{said} not in {reason}");
    }
}

#[tokio::test]
async fn a_critical_table_without_the_rule_around_it_is_refused_as_a_rule_without_its_limits_is() {
    let (key, reason) = refused(CRITICAL).await;
    assert_eq!(key, "health.disk.path");
    assert!(reason.contains("needs it"), "{reason}");
    let (key, _) = refused(
        "[health.disk]\npath = \"/\"\n[health.disk.critical]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n",
    )
    .await;
    assert_eq!(key, "health.disk.below");
    let (key, _) =
        refused("[health.swap.critical]\nabove = \"16GiB\"\nrecover_below = \"12GiB\"\n").await;
    assert_eq!(key, "health.swap.above");
    // A critical table that lacks a limit is refused naming that limit.
    let (key, _) = refused(&format!("{DISK}[health.disk.critical]\nbelow = \"1GiB\"\n")).await;
    assert_eq!(key, "health.disk.critical.recover_above");
}

#[tokio::test]
async fn the_entries_of_a_critical_on_alert_are_checked_naming_their_keys() {
    let (key, reason) = refused(&format!(
        "{DISK}{CRITICAL}on_alert = [{{ do = \"clean\", when = \"quiet\" }}, {{ do = \"clean\", when = \"quiet\" }}]\n"
    ))
    .await;
    assert_eq!(key, "health.disk.critical.on_alert[1]");
    assert!(
        reason.contains("health.disk.critical.on_alert[0]"),
        "{reason}"
    );
    let (key, _) = refused(&format!(
        "{DISK}{CRITICAL}on_alert = [{{ do = \"command\", argv = [\"a\"], min_interval = 0 }}]\n"
    ))
    .await;
    assert_eq!(key, "health.disk.critical.on_alert[0].min_interval");
    // Memory and swap still refuse a cleaning, at the level that wrote it.
    let cause = read_file(
        "[health.memory]\nbelow = \"4GiB\"\nrecover_above = \"5GiB\"\n\
         [health.memory.critical]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
         on_alert = [{ do = \"clean\" }]\n",
    )
    .await
    .unwrap_err();
    assert!(
        cause.contains("health.memory.critical.on_alert[0].do"),
        "{cause}"
    );
}

#[tokio::test]
async fn two_disks_that_name_the_same_path_are_refused_naming_the_later_one() {
    let (key, reason) = refused(&format!("{DISK}{}", disk_named("data", "/"))).await;
    assert_eq!(key, "health.disks.data.path");
    assert!(reason.contains("health.disk.path"), "{reason}");
    assert!(
        reason.contains("two disks cannot watch the same path"),
        "{reason}"
    );
    let (key, _) = refused(&format!(
        "{}{}",
        disk_named("a", "/vol/x"),
        disk_named("b", "/vol/x")
    ))
    .await;
    assert_eq!(key, "health.disks.b.path");
    // Another spelling of a path is another path: the volume is found by the
    // probe at each reading, not now.
    let fine = settings_of(&format!("{DISK}{}", disk_named("data", "//"))).await;
    assert!(fine.is_ok());
}

#[tokio::test]
async fn an_added_disk_is_made_by_the_rules_of_the_disk_and_a_name_that_no_disk_can_have_is_refused()
 {
    let (key, reason) =
        refused("[health.disks.data]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n").await;
    assert_eq!(key, "health.disks.data.path");
    assert!(reason.contains("needs it"), "{reason}");
    let (key, _) = refused(
        "[health.disks.data]\npath = \"relative\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n",
    )
    .await;
    assert_eq!(key, "health.disks.data.path");
    let (key, _) = refused(
        "[health.disks.data]\npath = \"/vol\"\nbelow = \"2GiB\"\nrecover_above = \"1GiB\"\n",
    )
    .await;
    assert_eq!(key, "health.disks.data.recover_above");
    // `a critical` would print as disk `a` at its critical level, and `a.b`
    // would make `health.disks.a.b.path` ambiguous.
    for bad in ["a:b", "a/b", "", "a critical", "a b", "a.b"] {
        let cause = read_file(&format!(
            "[health.disks.\"{bad}\"]\npath = \"/vol\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n"
        ))
        .await
        .unwrap_err();
        assert!(
            cause.contains(&format!("health.disks.{bad}")),
            "{bad:?}: {cause}"
        );
        assert!(cause.contains("not a valid disk name"), "{bad:?}: {cause}");
    }
}

// ── the disks ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_disks_are_watched_by_name_in_the_order_of_their_names_then_memory_then_swap() {
    let sourced = settings_of(&format!(
        "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         {}{DISK}[health.memory]\nbelow = \"4GiB\"\nrecover_above = \"5GiB\"\n{}",
        disk_named("zeta", "/vol/z"),
        disk_named("alpha", "/vol/a")
    ))
    .await
    .unwrap();
    let names: Vec<String> = sourced
        .settings()
        .health()
        .watches()
        .iter()
        .map(|watched| watched.id().name())
        .collect();
    assert_eq!(names, ["disk", "disk:alpha", "disk:zeta", "memory", "swap"]);
    let health = sourced.settings().health();
    assert_eq!(
        health.disk().map(|w| w.id().name()),
        Some("disk".to_owned())
    );
    // Each keeps its own path and limits.
    let alpha = watched(&sourced, "disk:alpha");
    assert_eq!(
        alpha.subject(),
        lanectl_core::domain::health::Subject::Disk {
            slot: DiskSlot::Named(DiskName::new("alpha").unwrap()),
            path: "/vol/a".into()
        }
    );
    assert_eq!(
        level(&sourced, "disk:alpha", Level::Warning)
            .limits()
            .enter(),
        gib(50).into()
    );
    assert_eq!(
        level(&sourced, "disk", Level::Warning).limits().enter(),
        gib(30).into()
    );
}

#[tokio::test]
async fn every_level_of_every_rule_repeats_at_the_one_interval_of_the_health_section() {
    let sourced = settings_of(&format!(
        "[health]\nrepeat_after = 30\n{DISK}{CRITICAL}{}",
        disk_named("data", "/vol/data")
    ))
    .await
    .unwrap();
    for watched in sourced.settings().health().watches() {
        for level in Level::ALL {
            if let Some(step) = watched.step(level) {
                assert_eq!(step.repeat_after(), secs(30), "{:?}", step.alarm());
            }
        }
    }
}

#[tokio::test]
async fn a_critical_table_and_an_added_disk_can_be_written_by_a_layer_in_code_too() {
    let mut file = PartialSettings::default();
    file.health.disk = Some(PartialDisk {
        path: Some("/".into()),
        below: Some(gib(30)),
        recover_above: Some(gib(32)),
        critical: Some(PartialLevel {
            enter: Some(gib(10)),
            leave: Some(gib(12)),
            ..PartialLevel::default()
        }),
        ..PartialDisk::default()
    });
    file.health.disks.insert(
        DiskName::new("data").unwrap(),
        PartialDisk {
            path: Some("/vol/data".into()),
            below: Some(gib(50)),
            recover_above: Some(gib(55)),
            ..PartialDisk::default()
        },
    );
    let mut stronger = PartialSettings {
        health: PartialHealth {
            disk: Some(PartialDisk {
                critical: Some(PartialLevel {
                    hold: Some(secs(5)),
                    ..PartialLevel::default()
                }),
                ..PartialDisk::default()
            }),
            memory: Some(PartialMemory {
                below: Some(gib(2).into()),
                recover_above: Some(gib(3).into()),
                critical: Some(PartialLevel {
                    enter: Some(gib(1).into()),
                    leave: Some(gib(2).into()),
                    ..PartialLevel::default()
                }),
                ..PartialMemory::default()
            }),
            swap: Some(PartialSwap::default()),
            ..PartialHealth::default()
        },
        ..PartialSettings::default()
    };
    // The stronger layer leaves swap without its limits: refused.
    let refused = Settings::layered(file.clone(), stronger.clone(), PartialSettings::default());
    assert!(matches!(
        refused,
        Err(SettingsError::Invalid { ref key, .. }) if key == "health.swap.above"
    ));
    stronger.health.swap = None;
    let sourced = Settings::layered(file, stronger, PartialSettings::default()).unwrap();
    // A layer that writes only a part of the critical table changes that part.
    assert_eq!(level(&sourced, "disk", Level::Critical).hold(), secs(5));
    assert_eq!(
        level(&sourced, "disk", Level::Critical).limits().enter(),
        gib(10).into()
    );
    assert_eq!(
        sourced.layer_of("health.disk.critical.hold"),
        Some(Layer::Env)
    );
    assert_eq!(
        sourced.layer_of("health.disk.critical.below"),
        Some(Layer::File)
    );
    assert!(
        sourced
            .settings()
            .health()
            .get(&GaugeId::Disk(DiskSlot::Named(
                DiskName::new("data").unwrap()
            )))
            .is_some()
    );
}

// ── the file ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_file_reads_a_critical_table_and_added_disks_into_the_layer() {
    let layer = read_file(&format!(
        "{DISK}hold = 30\n{CRITICAL}hold = 0\n{}",
        disk_named("data", "/vol/data")
    ))
    .await
    .unwrap();
    let disk = layer.health.disk.unwrap();
    assert_eq!(
        disk.critical,
        Some(PartialLevel {
            enter: Some(gib(10)),
            leave: Some(gib(12)),
            hold: Some(secs(0)),
            on_alert: None,
        })
    );
    let added = &layer.health.disks[&DiskName::new("data").unwrap()];
    assert_eq!(added.path, Some("/vol/data".into()));
    assert_eq!(added.below, Some(gib(50)));
    assert_eq!(added.critical, None);
}

#[tokio::test]
async fn the_name_of_the_critical_table_is_the_name_of_the_level() {
    // The table is a field of the file's shape, and the name of a level is the
    // domain's: the two are the same word, or this fails.
    let text = format!(
        "[health.disk]\npath = \"/\"\n[health.disk.{}]\nbelow = \"1GiB\"\n",
        Level::Critical.name()
    );
    let layer = read_file(&text).await.unwrap();
    assert!(layer.health.disk.unwrap().critical.is_some());
    for table in ["memory", "swap"] {
        let (enter, leave) = if table == "swap" {
            ("above", "recover_below")
        } else {
            ("below", "recover_above")
        };
        let text = format!(
            "[health.{table}]\n{enter} = \"1GiB\"\n[health.{table}.{}]\n{enter} = \"1GiB\"\n{leave} = \"1GiB\"\n",
            Level::Critical.name()
        );
        let layer = read_file(&text).await.unwrap();
        let written = if table == "swap" {
            layer.health.swap.unwrap().critical.is_some()
        } else {
            layer.health.memory.unwrap().critical.is_some()
        };
        assert!(written, "{table}");
    }
    // And no other word is a table of a level.
    assert!(
        read_file(&format!(
            "[health.disk]\npath = \"/\"\n[health.disk.{}]\nbelow = \"1GiB\"\n",
            Level::Warning.name()
        ))
        .await
        .is_err()
    );
}

#[tokio::test]
async fn a_table_of_a_level_or_a_disk_with_a_field_it_does_not_have_is_refused() {
    for text in [
        "[health.disk]\npath = \"/\"\n[health.disk.critical]\npath = \"/\"\n",
        "[health.swap]\nabove = \"1GiB\"\n[health.swap.critical]\nbelow = \"1GiB\"\n",
        "[health.disks.data]\npath = \"/v\"\nsize = 1\n",
        "[health.disk.critical.critical]\nbelow = \"1GiB\"\n",
    ] {
        assert!(read_file(text).await.is_err(), "{text}");
    }
}

#[tokio::test]
async fn a_rule_built_by_hand_and_the_same_rule_from_the_file_are_equal() {
    let sourced = settings_of(&format!("{DISK}hold = 30\n{CRITICAL}hold = 0\n"))
        .await
        .unwrap();
    let step = |enter, leave, hold| StepSpec {
        enter: gib(enter),
        leave: gib(leave),
        hold: secs(hold),
        reactions: Vec::<Conditioned<DiskReaction>>::new(),
    };
    let expected = Watched::disk(
        DiskSlot::Main,
        "/",
        step(30, 32, 30),
        Some(step(10, 12, 0)),
        secs(900),
    )
    .unwrap();
    assert_eq!(watched(&sourced, "disk"), &expected);
}
