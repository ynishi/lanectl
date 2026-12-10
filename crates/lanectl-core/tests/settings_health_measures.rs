//! The settings of the two measures the health check learned: the limits of
//! memory as a share of the total (`"15%"`), and a group of processes
//! (`[health.processes.<name>]`): what each makes, what `config show` lists,
//! what is refused naming its key, and that a settings file that has neither
//! is read as it always was.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialHealth, PartialProcesses, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings};
use lanectl_core::domain::guard::ProcessPattern;
use lanectl_core::domain::health::{
    Alarm, Amount, Bytes, Conditioned, GaugeId, GroupName, Level, Limits, Percent, Reactions,
    StepRef, Watched,
};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

fn gib(n: u64) -> Bytes {
    Bytes::new(n * GIB)
}

fn size(n: u64) -> Amount {
    Amount::Size(gib(n))
}

fn share(n: u8) -> Amount {
    Amount::Share(Percent::new(n).unwrap())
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

fn level<'a>(sourced: &'a SourcedSettings, name: &str, level: Level) -> StepRef<'a> {
    watched(sourced, name)
        .step(level)
        .unwrap_or_else(|| panic!("{name} has no {level:?}"))
}

/// The limits of a step that is judged by amounts: every step these tests ask
/// for is, and a step of the memory pressure, which has a stage, is not.
trait Amounts {
    fn limits(&self) -> &Limits;
}

impl Amounts for StepRef<'_> {
    fn limits(&self) -> &Limits {
        self.bounds()
            .limits()
            .expect("the step is judged by amounts")
    }
}

fn value_of(sourced: &SourcedSettings, key: &str) -> ConfigValue {
    sourced
        .entries()
        .iter()
        .find(|entry| entry.key == key)
        .unwrap_or_else(|| panic!("`config show` lists no {key}"))
        .value
        .clone()
}

fn names(sourced: &SourcedSettings) -> Vec<String> {
    sourced
        .settings()
        .health()
        .watches()
        .iter()
        .map(|watched| watched.id().name())
        .collect()
}

const JAVA: &str = "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"16GiB\"\nrecover_below = \"14GiB\"\n";

// ── memory as a share ──────────────────────────────────────────────────────

#[tokio::test]
async fn memory_limits_may_be_shares_and_the_critical_level_may_be_shares_too() {
    let sourced = settings_of(
        "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20%\"\n\
         [health.memory.critical]\nbelow = \"5%\"\nrecover_above = \"8%\"\n",
    )
    .await
    .unwrap();
    let warning = level(&sourced, "memory", Level::Warning);
    let critical = level(&sourced, "memory", Level::Critical);
    assert_eq!(warning.limits().enter(), share(15));
    assert_eq!(warning.limits().leave(), share(20));
    assert_eq!(critical.limits().enter(), share(5));
    assert_eq!(critical.limits().leave(), share(8));
    assert_eq!(
        warning.alarm(),
        &Alarm {
            gauge: GaugeId::Memory,
            level: Level::Warning
        }
    );
}

#[tokio::test]
async fn memory_limits_are_listed_as_shares_or_sizes_and_the_other_limits_as_sizes() {
    let shares = settings_of(
        "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20%\"\n\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n",
    )
    .await
    .unwrap();
    assert_eq!(
        value_of(&shares, "health.memory.below"),
        ConfigValue::Amount(share(15))
    );
    assert_eq!(
        value_of(&shares, "health.memory.recover_above"),
        ConfigValue::Amount(share(20))
    );
    assert_eq!(
        value_of(&shares, "health.swap.above"),
        ConfigValue::Size(gib(8))
    );
    let sizes = settings_of(
        "[health.memory]\nbelow = \"2GiB\"\nrecover_above = 4294967296\n\
         [health.disk]\npath = \"/\"\nbelow = \"30GiB\"\nrecover_above = \"32GiB\"\n",
    )
    .await
    .unwrap();
    assert_eq!(
        value_of(&sizes, "health.memory.below"),
        ConfigValue::Amount(size(2))
    );
    assert_eq!(
        value_of(&sizes, "health.memory.recover_above"),
        ConfigValue::Amount(size(4))
    );
    assert_eq!(
        value_of(&sizes, "health.disk.below"),
        ConfigValue::Size(gib(30))
    );
}

#[tokio::test]
async fn a_share_is_a_whole_number_up_to_one_hundred_and_a_percent_sign() {
    let good = [
        ("\"15%\"", share(15)),
        ("\"15 %\"", share(15)),
        ("\" 7% \"", share(7)),
        ("\"100%\"", share(100)),
        ("\"0%\"", share(0)),
        ("\"2GiB\"", size(2)),
        ("\"4096\"", Amount::Size(Bytes::new(4096))),
        ("4096", Amount::Size(Bytes::new(4096))),
    ];
    for (written, expected) in good {
        let layer = read_file(&format!("[health.memory]\nbelow = {written}\n"))
            .await
            .unwrap();
        assert_eq!(
            layer.health.memory.unwrap().below,
            Some(expected),
            "{written}"
        );
    }
    let bad = [
        "\"101%\"",
        "\"-1%\"",
        "\"1.5%\"",
        "\"%\"",
        "\"15%%\"",
        "\"15%GiB\"",
        "\"ten%\"",
        "\"15 GB\"",
        "\"\"",
        "\"+5%\"",
        "\"256%\"",
    ];
    for written in bad {
        let error = read_file(&format!("[health.memory]\nbelow = {written}\n"))
            .await
            .unwrap_err();
        assert!(error.contains("health.memory.below"), "{written}: {error}");
        assert!(error.contains("a share of the total"), "{written}: {error}");
        assert!(error.contains("GiB"), "names the sizes too: {error}");
    }
}

#[tokio::test]
async fn a_share_is_refused_for_the_limits_that_are_only_sizes() {
    let cases = [
        (
            "[health.disk]\npath = \"/\"\nbelow = \"15%\"\nrecover_above = \"20GiB\"\n",
            "health.disk.below",
        ),
        (
            "[health.swap]\nabove = \"50%\"\nrecover_below = \"6GiB\"\n",
            "health.swap.above",
        ),
        (
            "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
             [health.swap.critical]\nabove = \"16GiB\"\nrecover_below = \"10%\"\n",
            "health.swap.critical.recover_below",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"50%\"\nrecover_below = \"1GiB\"\n",
            "health.processes.java.above",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"2GiB\"\nrecover_below = \"1GiB\"\nlarger_than = \"5%\"\n",
            "health.processes.java.larger_than",
        ),
    ];
    for (text, key) in cases {
        let error = read_file(text).await.unwrap_err();
        assert!(error.contains(key), "{key}: {error}");
        assert!(error.contains("is not a size"), "{key}: {error}");
    }
}

#[tokio::test]
async fn limits_of_two_units_in_one_rule_are_refused_naming_the_key_of_the_field() {
    let cases = [
        (
            "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20GiB\"\n",
            "health.memory.recover_above",
        ),
        (
            "[health.memory]\nbelow = \"2GiB\"\nrecover_above = \"20%\"\n",
            "health.memory.recover_above",
        ),
        (
            "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20%\"\n\
             [health.memory.critical]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n",
            "health.memory.critical.below",
        ),
        (
            "[health.memory]\nbelow = \"4GiB\"\nrecover_above = \"5GiB\"\n\
             [health.memory.critical]\nbelow = \"1%\"\nrecover_above = \"2%\"\n",
            "health.memory.critical.below",
        ),
    ];
    for (text, key) in cases {
        let (named, why) = refused(text).await;
        assert_eq!(named, key, "{text}");
        assert!(
            why.contains("both be sizes or both be shares")
                || why.contains("all sizes or all shares"),
            "{why}"
        );
    }
}

#[tokio::test]
async fn the_units_of_two_layers_that_do_not_agree_are_refused_too() {
    let file = read_file("[health.memory]\nbelow = \"15%\"\nrecover_above = \"20%\"\n")
        .await
        .unwrap();
    let stronger = PartialSettings {
        health: PartialHealth {
            memory: Some(lanectl_core::app::settings::PartialMemory {
                recover_above: Some(size(2)),
                ..lanectl_core::app::settings::PartialMemory::default()
            }),
            ..PartialHealth::default()
        },
        ..PartialSettings::default()
    };
    let refused = Settings::layered(file, stronger, PartialSettings::default());
    assert!(matches!(
        refused,
        Err(SettingsError::Invalid { ref key, .. }) if key == "health.memory.recover_above"
    ));
}

#[tokio::test]
async fn a_limit_that_could_never_move_is_refused_naming_its_key() {
    let cases = [
        // One that can never recover: it leaves at the whole.
        (
            "[health.memory]\nbelow = \"15%\"\nrecover_above = \"100%\"\n",
            "health.memory.recover_above",
            "below 100%",
        ),
        (
            "[health.memory]\nbelow = \"15%\"\nrecover_above = \"20%\"\n\
             [health.memory.critical]\nbelow = \"5%\"\nrecover_above = \"100%\"\n",
            "health.memory.critical.recover_above",
            "below 100%",
        ),
        // A disk that recovers only above the largest size never recovers.
        (
            "[health.disk]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"18446744073709551615\"\n",
            "health.disk.recover_above",
            "largest size",
        ),
        // Swap and a group that recover below nothing never recover.
        (
            "[health.swap]\nabove = \"8GiB\"\nrecover_below = \"0\"\n",
            "health.swap.recover_below",
            "above zero",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"1GiB\"\nrecover_below = \"0\"\n",
            "health.processes.java.recover_below",
            "above zero",
        ),
    ];
    for (text, key, said) in cases {
        let (named, why) = refused(text).await;
        assert_eq!(named, key, "{text}");
        assert!(why.contains(said), "{text}: {why}");
    }
}

#[tokio::test]
async fn a_limit_of_the_whole_or_of_one_byte_that_can_still_move_is_accepted() {
    for text in [
        "[health.memory]\nbelow = \"1%\"\nrecover_above = \"99%\"\n",
        "[health.memory]\nbelow = \"99%\"\nrecover_above = \"99%\"\n",
        "[health.memory]\nbelow = \"1\"\nrecover_above = \"1\"\n",
        "[health.swap]\nabove = \"1\"\nrecover_below = \"1\"\n",
    ] {
        let result = settings_of(text).await;
        assert!(result.is_ok(), "{text}: {result:?}");
    }
    // A memory share that enters at the whole and leaves lower is refused by
    // the order of its limits (leaving must not be below entering).
    let (key, _) = refused("[health.memory]\nbelow = \"100%\"\nrecover_above = \"99%\"\n").await;
    assert_eq!(key, "health.memory.recover_above");
}

// ── a group of processes ───────────────────────────────────────────────────

const OLD_DAEMONS: &str = "[health.processes.old-daemons]\n\
    match = [{ program = [\"java\"], any_arg = [\"org.gradle.launcher.daemon.bootstrap.GradleDaemon\", \"org.jetbrains.kotlin.daemon.KotlinCompileDaemon\"] }]\n\
    older_than = 10800\nlarger_than = \"1GiB\"\nabove = \"512MiB\"\nrecover_below = \"512MiB\"\n";

#[tokio::test]
async fn a_group_is_read_with_its_patterns_its_filters_its_limits_and_its_commands() {
    let sourced = settings_of(&format!(
        "{JAVA}hold = 30\non_alert = [{{ do = \"command\", argv = [\"notify\", \"java is large\"] }}]\n\
         {OLD_DAEMONS}"
    ))
    .await
    .unwrap();

    let java = level(&sourced, "processes:java", Level::Warning);
    assert_eq!(java.limits().enter(), size(16));
    assert_eq!(java.limits().leave(), size(14));
    assert_eq!(java.hold(), secs(30));
    let Reactions::Commands(commands) = java.reactions() else {
        panic!("commands were expected");
    };
    assert_eq!(
        commands,
        [Conditioned::always(CommandLine::new(
            "notify",
            vec!["java is large".into()]
        ))]
    );
    assert_eq!(
        java.alarm(),
        &Alarm {
            gauge: GaugeId::from_name("processes:java").unwrap(),
            level: Level::Warning
        }
    );

    let old = watched(&sourced, "processes:old-daemons");
    let selection = old.group().unwrap().selection();
    assert_eq!(selection.older_than(), Some(secs(10_800)));
    assert_eq!(selection.larger_than(), Some(gib(1)));
    assert_eq!(selection.patterns().len(), 1);
    assert_eq!(selection.patterns()[0].program(), ["java"]);
    assert_eq!(selection.patterns()[0].any_arg().len(), 2);
    let step = level(&sourced, "processes:old-daemons", Level::Warning);
    assert_eq!(step.limits().enter(), Amount::Size(Bytes::new(512 * MIB)));
    assert_eq!(step.limits().leave(), Amount::Size(Bytes::new(512 * MIB)));
    assert_eq!(step.hold(), secs(60), "the default hold");
}

#[tokio::test]
async fn the_watches_come_in_the_order_disks_memory_swap_and_then_groups_by_name() {
    let sourced = settings_of(&format!(
        "{JAVA}{OLD_DAEMONS}\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n\
         [health.memory]\nbelow = \"2GiB\"\nrecover_above = \"3GiB\"\n\
         [health.disks.b]\npath = \"/b\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
         [health.disk]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n"
    ))
    .await
    .unwrap();
    assert_eq!(
        names(&sourced),
        [
            "disk",
            "disk:b",
            "memory",
            "swap",
            "processes:java",
            "processes:old-daemons"
        ]
    );
}

#[tokio::test]
async fn a_group_may_have_a_critical_level_with_its_own_limits_and_the_hold_of_the_first() {
    let sourced = settings_of(&format!(
        "{JAVA}hold = 45\n[health.processes.java.critical]\nabove = \"32GiB\"\nrecover_below = \"28GiB\"\n\
         on_alert = [{{ do = \"command\", argv = [\"page\"] }}]\n"
    ))
    .await
    .unwrap();
    let critical = level(&sourced, "processes:java", Level::Critical);
    assert_eq!(critical.limits().enter(), size(32));
    assert_eq!(critical.limits().leave(), size(28));
    assert_eq!(critical.hold(), secs(45));
    assert_eq!(
        critical.alarm().name(),
        "processes:java critical",
        "the name `log` says"
    );
    // A critical limit not past the first is refused naming its key.
    let (key, _) = refused(&format!(
        "{JAVA}[health.processes.java.critical]\nabove = \"16GiB\"\nrecover_below = \"14GiB\"\n"
    ))
    .await;
    assert_eq!(key, "health.processes.java.critical.above");
}

#[tokio::test]
async fn config_show_lists_the_keys_of_a_group_with_the_match_as_patterns() {
    let sourced = settings_of(OLD_DAEMONS).await.unwrap();
    let keys: Vec<&str> = sourced
        .entries()
        .iter()
        .map(|entry| entry.key.as_str())
        .filter(|key| key.starts_with("health.processes."))
        .collect();
    for key in [
        "health.processes.old-daemons.match",
        "health.processes.old-daemons.older_than",
        "health.processes.old-daemons.larger_than",
        "health.processes.old-daemons.above",
        "health.processes.old-daemons.recover_below",
        "health.processes.old-daemons.hold",
        "health.processes.old-daemons.on_alert",
    ] {
        assert!(keys.contains(&key), "{key} is not listed in {keys:?}");
    }
    let ConfigValue::Processes(patterns) = value_of(&sourced, "health.processes.old-daemons.match")
    else {
        panic!("the match is listed as patterns");
    };
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0].program(), ["java"]);
    assert_eq!(
        value_of(&sourced, "health.processes.old-daemons.older_than"),
        ConfigValue::Span(secs(10_800))
    );
    assert_eq!(
        value_of(&sourced, "health.processes.old-daemons.larger_than"),
        ConfigValue::Size(gib(1))
    );
    assert_eq!(
        value_of(&sourced, "health.processes.old-daemons.above"),
        ConfigValue::Size(Bytes::new(512 * MIB))
    );
    assert_eq!(
        sourced.layer_of("health.processes.old-daemons.above"),
        Some(Layer::File)
    );
    assert_eq!(
        sourced.layer_of("health.processes.old-daemons.hold"),
        Some(Layer::Default)
    );
}

#[tokio::test]
async fn the_filters_are_listed_only_when_a_layer_wrote_them() {
    let sourced = settings_of(JAVA).await.unwrap();
    assert_eq!(sourced.layer_of("health.processes.java.older_than"), None);
    assert_eq!(sourced.layer_of("health.processes.java.larger_than"), None);
    assert_eq!(
        sourced.layer_of("health.processes.java.match"),
        Some(Layer::File)
    );
}

#[tokio::test]
async fn a_stronger_layer_changes_a_field_of_a_group_and_the_rest_stays() {
    let file = read_file(JAVA).await.unwrap();
    let mut stronger = PartialSettings::default();
    stronger.health.processes.insert(
        GroupName::new("java").unwrap(),
        PartialProcesses {
            above: Some(gib(20)),
            larger_than: Some(gib(2)),
            ..PartialProcesses::default()
        },
    );
    let sourced = Settings::layered(file, stronger, PartialSettings::default()).unwrap();
    let java = level(&sourced, "processes:java", Level::Warning);
    assert_eq!(java.limits().enter(), size(20));
    assert_eq!(java.limits().leave(), size(14));
    assert_eq!(
        sourced.layer_of("health.processes.java.above"),
        Some(Layer::Env)
    );
    assert_eq!(
        sourced.layer_of("health.processes.java.recover_below"),
        Some(Layer::File)
    );
    assert_eq!(
        watched(&sourced, "processes:java")
            .group()
            .unwrap()
            .selection()
            .larger_than(),
        Some(gib(2))
    );
}

#[tokio::test]
async fn a_group_that_misses_what_it_needs_is_refused_naming_the_key() {
    let cases = [
        (
            "[health.processes.java]\nabove = \"1GiB\"\nrecover_below = \"1GiB\"\n",
            "health.processes.java.match",
        ),
        (
            "[health.processes.java]\nmatch = []\nabove = \"1GiB\"\nrecover_below = \"1GiB\"\n",
            "health.processes.java.match",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nrecover_below = \"1GiB\"\n",
            "health.processes.java.above",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"1GiB\"\n",
            "health.processes.java.recover_below",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"1GiB\"\nrecover_below = \"1GiB\"\nolder_than = 0\n",
            "health.processes.java.older_than",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"1GiB\"\nrecover_below = \"1GiB\"\nlarger_than = 0\n",
            "health.processes.java.larger_than",
        ),
        (
            "[health.processes.java]\nmatch = [{ program = [\"java\"] }]\nabove = \"1GiB\"\nrecover_below = \"2GiB\"\n",
            "health.processes.java.recover_below",
        ),
        (
            "[health.processes.java.critical]\nabove = \"1GiB\"\nrecover_below = \"1GiB\"\n",
            "health.processes.java.match",
        ),
    ];
    for (text, key) in cases {
        let (named, _) = refused(text).await;
        assert_eq!(named, key, "{text}");
    }
}

#[tokio::test]
async fn a_pattern_of_a_group_takes_program_any_arg_and_no_arg_and_nothing_else() {
    let layer = read_file(
        "[health.processes.java]\nmatch = [{ program = [\"java\"], any_arg = [\"x\"], no_arg = [\"y\"] }]\n\
         above = \"1GiB\"\nrecover_below = \"1GiB\"\n",
    )
    .await
    .unwrap();
    let patterns = layer.health.processes[&GroupName::new("java").unwrap()]
        .patterns
        .clone()
        .unwrap();
    assert_eq!(
        patterns,
        [ProcessPattern::new(vec!["java".into()], vec!["x".into()], vec!["y".into()]).unwrap()]
    );
    for field in [
        "lead = [\"build\"]",
        "script = [\"build.sh\"]",
        "other = [\"x\"]",
    ] {
        let error = read_file(&format!(
            "[health.processes.java]\nmatch = [{{ program = [\"java\"], {field} }}]\n\
             above = \"1GiB\"\nrecover_below = \"1GiB\"\n"
        ))
        .await
        .unwrap_err();
        let word = field.split(' ').next().unwrap();
        assert!(error.contains(word), "{field}: {error}");
        assert!(error.contains("unknown field"), "{field}: {error}");
    }
    // A pattern without a program is refused naming its position.
    let error = read_file(
        "[health.processes.java]\nmatch = [{ any_arg = [\"x\"] }]\nabove = \"1GiB\"\nrecover_below = \"1GiB\"\n",
    )
    .await
    .unwrap_err();
    assert!(error.contains("health.processes.java.match[0]"), "{error}");
}

#[tokio::test]
async fn the_name_of_a_group_follows_the_rule_of_the_name_of_a_disk() {
    let ok = read_file("[health.processes.old-Daemons_2]\nmatch = [{ program = [\"x\"] }]\n")
        .await
        .unwrap();
    assert_eq!(ok.health.processes.len(), 1);
    for bad in ["a b", "a:b", "日本", "a/b"] {
        let error = read_file(&format!(
            "[health.processes.{bad:?}]\nmatch = [{{ program = [\"x\"] }}]\n"
        ))
        .await
        .unwrap_err();
        assert!(error.contains("health.processes."), "{bad}: {error}");
        assert!(error.contains("process group name"), "{bad}: {error}");
    }
    // The empty name is refused as well.
    let error = read_file("[health.processes.\"\"]\nmatch = [{ program = [\"x\"] }]\n")
        .await
        .unwrap_err();
    assert!(error.contains("health.processes."), "{error}");
    assert!(error.contains("process group name"), "{error}");
}

#[tokio::test]
async fn a_group_alerts_with_commands_only() {
    let error = read_file(&format!("{JAVA}on_alert = [{{ do = \"clean\" }}]\n"))
        .await
        .unwrap_err();
    assert!(
        error.contains("health.processes.java.on_alert[0].do"),
        "{error}"
    );
    let error = read_file(&format!("{JAVA}hold = 0\nwhen = \"x\"\n"))
        .await
        .unwrap_err();
    assert!(error.contains("when"), "{error}");
}

#[tokio::test]
async fn the_table_of_all_groups_is_not_a_group() {
    let error = read_file("[health.processes]\nabove = \"1GiB\"\n")
        .await
        .unwrap_err();
    assert!(
        error.contains("above") || error.contains("invalid type"),
        "{error}"
    );
    let error = read_file(&format!("{JAVA}[health.processes.java.other]\nabove = 1\n"))
        .await
        .unwrap_err();
    assert!(error.contains("other"), "{error}");
}

#[tokio::test]
async fn settings_without_a_group_or_a_share_read_as_they_always_did() {
    let sourced = settings_of(
        "[health.memory]\nbelow = \"4GiB\"\nrecover_above = \"5GiB\"\n\
         [health.swap]\nabove = \"8GiB\"\nrecover_below = \"6GiB\"\n",
    )
    .await
    .unwrap();
    assert_eq!(names(&sourced), ["memory", "swap"]);
    assert!(
        sourced
            .entries()
            .iter()
            .all(|entry| !entry.key.starts_with("health.processes")),
        "no key of a group is listed"
    );
    assert_eq!(
        level(&sourced, "memory", Level::Warning).limits().enter(),
        size(4)
    );
}
