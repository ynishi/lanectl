//! The schedules of the health check (`[[health.schedule]]`) and the time limit
//! an `on_alert` entry may carry (`timeout`): what the file may write, what is
//! refused naming its key, and how both show in `config show`.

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
    Cadence, Conditioned, DiskReaction, Level, Limit, ReactionTerms, Reactions, Schedule,
    ScheduledReaction, TimeOfDay, When,
};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

fn command(program: &str, args: &[&str]) -> CommandLine {
    CommandLine::new(program, args.iter().map(|a| (*a).to_owned()).collect())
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
            "{error:?} {} {}",
            error.source().map(ToString::to_string).unwrap_or_default(),
            error.source().map(|s| format!("{s:?}")).unwrap_or_default()
        )),
    }
}

async fn settings_of(text: &str) -> Result<SourcedSettings, SettingsError> {
    let file = read_file(text).await.unwrap();
    Settings::layered(file, PartialSettings::default(), PartialSettings::default())
}

/// The key a refusal of the layers names.
async fn refused_key(text: &str) -> String {
    match settings_of(text).await {
        Err(SettingsError::Invalid { key, .. }) => key,
        other => panic!("not refused as an invalid value: {other:?}"),
    }
}

const FREE_DISK: &str = "[[health.schedule]]\n\
    name = \"free-disk\"\n\
    every = 21600\n\
    when = \"quiet\"\n\
    timeout = 1800\n\
    run = [\n\
      { do = \"command\", argv = [\"/opt/tools/bin/free-disk\", \"--now\"] },\n\
      { do = \"clean\" },\n\
    ]\n";

const DISK: &str = "[health.disk]\npath = \"/\"\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n";

// ── what is written ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_schedule_of_the_file_has_its_name_interval_condition_limit_and_list() {
    let sourced = settings_of(FREE_DISK).await.unwrap();

    let schedules = sourced.settings().health().schedules();
    assert_eq!(schedules.len(), 1);
    let schedule = &schedules[0];
    assert_eq!(schedule.name().as_str(), "free-disk");
    assert_eq!(schedule.cadence(), Cadence::Every(secs(21_600)));
    assert_eq!(schedule.when(), When::Quiet);
    assert_eq!(schedule.timeout(), secs(1800));
    assert_eq!(
        schedule.run(),
        [
            ScheduledReaction::Command(command("/opt/tools/bin/free-disk", &["--now"])),
            ScheduledReaction::CleanAll,
        ]
    );
}

#[tokio::test]
async fn the_condition_is_always_unless_written_and_the_list_keeps_its_order() {
    let sourced = settings_of(
        "[[health.schedule]]\nname = \"b\"\nevery = 10\ntimeout = 5\nrun = [{ do = \"clean\" }]\n\
         [[health.schedule]]\nname = \"a\"\nevery = 0.5\ntimeout = 1\nrun = [{ do = \"command\", argv = [\"x\"] }]\n",
    )
    .await
    .unwrap();

    let schedules = sourced.settings().health().schedules();
    let names: Vec<&str> = schedules.iter().map(|s| s.name().as_str()).collect();
    assert_eq!(names, ["b", "a"], "as written, not sorted");
    assert_eq!(schedules[0].when(), When::Always);
    assert_eq!(
        schedules[1].cadence(),
        Cadence::Every(Span::from_micros(500_000))
    );
}

#[tokio::test]
async fn a_schedule_may_name_a_time_of_day_and_its_offset_instead_of_an_interval() {
    let entry = |at: &str| {
        format!(
            "[[health.schedule]]\nname = \"a\"\nat = {at:?}\ntimeout = 1\nrun = [{{ do = \"clean\" }}]\n"
        )
    };
    let cases = [
        ("03:00+09:00", 3, 0, 540),
        ("03:00Z", 3, 0, 0),
        ("23:59-05:30", 23, 59, -330),
        ("00:00+23:59", 0, 0, 1439),
    ];
    for (text, hour, minute, offset) in cases {
        let sourced = settings_of(&entry(text)).await.unwrap();
        let schedules = sourced.settings().health().schedules();
        let expected = Cadence::Daily(TimeOfDay::new(hour, minute, offset).unwrap());
        assert_eq!(schedules[0].cadence(), expected, "{text}");
        assert_eq!(expected.period(), secs(86_400));
        let Cadence::Daily(time) = schedules[0].cadence() else {
            panic!("a daily schedule was expected");
        };
        assert_eq!(time.to_string(), text, "shown as it was written");
    }
}

#[tokio::test]
async fn a_schedule_needs_no_rule_and_a_rule_needs_no_schedule() {
    let only_schedule = settings_of(FREE_DISK).await.unwrap();
    assert!(only_schedule.settings().health().watches().is_empty());
    assert_eq!(only_schedule.settings().health().schedules().len(), 1);

    let only_rule = settings_of(DISK).await.unwrap();
    assert!(only_rule.settings().health().schedules().is_empty());
    assert!(only_rule.settings().health().disk().is_some());
}

#[tokio::test]
async fn with_no_schedule_written_there_is_none_and_no_key_for_it() {
    let sourced = settings_of("").await.unwrap();

    assert!(sourced.settings().health().schedules().is_empty());
    assert_eq!(sourced.layer_of("health.schedule"), None);
}

// ── refused, naming the key ────────────────────────────────────────────────

#[tokio::test]
async fn a_field_that_is_missing_is_refused_naming_its_key() {
    let cases = [
        (
            "[[health.schedule]]\nevery = 1\ntimeout = 1\nrun = [{ do = \"clean\" }]\n",
            "health.schedule[0].name",
        ),
        (
            "[[health.schedule]]\nname = \"a\"\ntimeout = 1\nrun = [{ do = \"clean\" }]\n",
            "health.schedule[0].every",
        ),
        (
            "[[health.schedule]]\nname = \"a\"\nevery = 1\nrun = [{ do = \"clean\" }]\n",
            "health.schedule[0].timeout",
        ),
        (
            "[[health.schedule]]\nname = \"a\"\nevery = 1\ntimeout = 1\n",
            "health.schedule[0].run",
        ),
    ];
    for (text, key) in cases {
        let cause = read_file(text).await.unwrap_err();
        assert!(cause.contains(key), "{key}: {cause}");
    }
}

#[tokio::test]
async fn an_entry_with_both_an_interval_and_a_time_of_day_or_neither_is_refused_naming_the_key() {
    let both = "[[health.schedule]]\nname = \"a\"\nevery = 60\nat = \"03:00Z\"\ntimeout = 1\n\
                run = [{ do = \"clean\" }]\n";
    let cause = read_file(both).await.unwrap_err();
    assert!(cause.contains("health.schedule[0].at: "), "{cause}");
    assert!(cause.contains("not both"), "{cause}");

    let neither = "[[health.schedule]]\nname = \"a\"\ntimeout = 1\nrun = [{ do = \"clean\" }]\n";
    let cause = read_file(neither).await.unwrap_err();
    assert!(cause.contains("health.schedule[0].every: "), "{cause}");
    assert!(
        cause.contains("`at`"),
        "the cause names the other way too: {cause}"
    );
}

#[tokio::test]
async fn a_time_of_day_that_is_not_written_as_hh_mm_and_an_offset_is_refused_naming_the_key() {
    let entry = |at: &str| {
        format!(
            "[[health.schedule]]\nname = \"a\"\nat = {at:?}\ntimeout = 1\nrun = [{{ do = \"clean\" }}]\n"
        )
    };
    let bad = [
        // The hour has two digits.
        "3:00+09:00",
        // The offset is required.
        "03:00",
        // The hour, the minute and the offset are in range.
        "24:00Z",
        "03:60Z",
        "03:00+24:00",
        "03:00-23:60",
        // Another shape.
        "03:00+0900",
        "03:00 Z",
        "03:00z",
        "",
        "noon",
    ];
    for text in bad {
        let cause = read_file(&entry(text)).await.unwrap_err();
        assert!(
            cause.contains("health.schedule[0].at: "),
            "{text:?}: {cause}"
        );
    }
}

#[tokio::test]
async fn a_zero_an_empty_list_or_a_name_used_twice_is_refused_naming_its_key() {
    let entry = |name: &str, every: &str, timeout: &str, run: &str| {
        format!(
            "[[health.schedule]]\nname = {name:?}\nevery = {every}\ntimeout = {timeout}\nrun = {run}\n"
        )
    };
    let clean = "[{ do = \"clean\" }]";
    assert_eq!(
        refused_key(&entry("a", "0", "1", clean)).await,
        "health.schedule[0].every"
    );
    assert_eq!(
        refused_key(&entry("a", "1", "0", clean)).await,
        "health.schedule[0].timeout"
    );
    assert_eq!(
        refused_key(&entry("a", "1", "1", "[]")).await,
        "health.schedule[0].run"
    );
    let twice = format!(
        "{}{}",
        entry("a", "1", "1", clean),
        entry("a", "2", "2", clean)
    );
    assert_eq!(refused_key(&twice).await, "health.schedule[1].name");
}

#[tokio::test]
async fn what_a_schedule_may_do_is_a_command_or_the_cleaning_and_nothing_else() {
    let run = |entries: &str| {
        format!("[[health.schedule]]\nname = \"a\"\nevery = 1\ntimeout = 1\nrun = [{entries}]\n")
    };
    let cases = [
        (run("{ do = \"reboot\" }"), "health.schedule[0].run[0].do"),
        (
            run("{ do = \"clean\" }, { do = \"clean\", argv = [\"x\"] }"),
            "health.schedule[0].run[1].argv",
        ),
        (
            run("{ do = \"command\" }"),
            "health.schedule[0].run[0].argv",
        ),
        (
            run("{ do = \"command\", argv = [] }"),
            "health.schedule[0].run[0].argv",
        ),
    ];
    for (text, key) in cases {
        let cause = read_file(&text).await.unwrap_err();
        assert!(cause.contains(key), "{key}: {cause}");
    }
}

#[tokio::test]
async fn an_unknown_do_of_a_step_is_refused_with_the_full_text_of_the_place() {
    let text =
        "[[health.schedule]]\nname = \"a\"\nevery = 1\ntimeout = 1\nrun = [{ do = \"x\" }]\n";
    let cause = read_file(text).await.unwrap_err();
    let shown = "health.schedule[0].run[0].do: \"x\" is not something a schedule does; the ones are \"command\", \"clean\", \"worktrees\" and \"census\"";
    assert!(cause.contains(shown), "{cause}");
}

#[tokio::test]
async fn a_step_wrong_in_more_than_one_way_names_the_key_of_the_part_checked_first() {
    let run = |entry: &str| {
        format!("[[health.schedule]]\nname = \"a\"\nevery = 1\ntimeout = 1\nrun = [{entry}]\n")
    };
    let cases = [
        // A project beside a cleaning, with a bad name: the project is not wanted at all.
        (
            run("{ do = \"clean\", project = \"web\" }"),
            "health.schedule[0].run[0].project",
        ),
        (
            run("{ do = \"clean\", argv = [\"x\"], project = \"not a name\" }"),
            "health.schedule[0].run[0].project",
        ),
        // The words come before the name of the project.
        (
            run("{ do = \"worktrees\", argv = [\"x\"], project = \"not a name\" }"),
            "health.schedule[0].run[0].argv",
        ),
        (
            run("{ do = \"worktrees\", project = \"not a name\" }"),
            "health.schedule[0].run[0].project",
        ),
        // A command with a project and no argv: the project is checked first.
        (
            run("{ do = \"command\", project = \"web\" }"),
            "health.schedule[0].run[0].project",
        ),
    ];
    for (text, key) in cases {
        let cause = read_file(&text).await.unwrap_err();
        assert!(cause.contains(&format!("{key}: ")), "{key}: {cause}");
    }
}

#[tokio::test]
async fn a_name_with_a_colon_or_a_slash_a_wrong_condition_or_a_stray_key_is_refused() {
    let entry = |name: &str, extra: &str| {
        format!(
            "[[health.schedule]]\nname = {name:?}\nevery = 1\ntimeout = 1\n{extra}run = [{{ do = \"clean\" }}]\n"
        )
    };
    for name in ["a:b", "a/b", ""] {
        let cause = read_file(&entry(name, "")).await.unwrap_err();
        assert!(
            cause.contains("health.schedule[0].name"),
            "{name:?}: {cause}"
        );
    }
    let cause = read_file(&entry("a", "when = \"sometimes\"\n"))
        .await
        .unwrap_err();
    assert!(cause.contains("health.schedule[0].when"), "{cause}");
    let cause = read_file(&entry("a", "min_interval = 5\n"))
        .await
        .unwrap_err();
    assert!(cause.contains("min_interval"), "{cause}");
}

// ── the limit of an on_alert entry ─────────────────────────────────────────

#[tokio::test]
async fn an_entry_with_a_timeout_has_a_limit_and_no_terms() {
    let sourced = settings_of(&format!(
        "{DISK}on_alert = [\n\
         {{ do = \"command\", argv = [\"free\"], timeout = 1800 }},\n\
         {{ do = \"clean\", timeout = 0.5 }},\n\
         {{ do = \"command\", argv = [\"slow\"], when = \"quiet\", min_interval = 60, timeout = 9 }},\n\
         {{ do = \"command\", argv = [\"plain\"] }},\n\
         ]\n"
    ))
    .await
    .unwrap();

    let first = sourced
        .settings()
        .health()
        .disk()
        .unwrap()
        .step(Level::Warning)
        .unwrap();
    let Reactions::Disk(reactions) = first.reactions() else {
        panic!("a disk rule was expected");
    };
    assert_eq!(
        reactions,
        &[
            Conditioned::limited(
                DiskReaction::Command(command("free", &[])),
                ReactionTerms::ALWAYS,
                Limit::Within(secs(1800))
            ),
            Conditioned::limited(
                DiskReaction::Clean,
                ReactionTerms::ALWAYS,
                Limit::Within(Span::from_micros(500_000))
            ),
            Conditioned::limited(
                DiskReaction::Command(command("slow", &[])),
                ReactionTerms {
                    when: When::Quiet,
                    min_interval: Some(secs(60)),
                },
                Limit::Within(secs(9))
            ),
            Conditioned::always(DiskReaction::Command(command("plain", &[]))),
        ]
    );
    assert!(reactions[0].terms.is_unconditional(), "a limit is no term");
}

#[tokio::test]
async fn a_timeout_of_zero_is_refused_naming_its_key_and_memory_and_swap_take_one_too() {
    assert_eq!(
        refused_key(&format!(
            "{DISK}on_alert = [{{ do = \"command\", argv = [\"a\"] }}, {{ do = \"clean\", timeout = 0 }}]"
        ))
        .await,
        "health.disk.on_alert[1].timeout"
    );
    assert_eq!(
        refused_key(
            "[health.swap]\nabove = \"2GiB\"\nrecover_below = \"1GiB\"\n\
             on_alert = [{ do = \"command\", argv = [\"a\"], timeout = 0 }]"
        )
        .await,
        "health.swap.on_alert[0].timeout"
    );
    let sourced = settings_of(
        "[health.memory]\nbelow = \"1GiB\"\nrecover_above = \"2GiB\"\n\
         on_alert = [{ do = \"command\", argv = [\"a\"], timeout = 30 }]",
    )
    .await
    .unwrap();
    let first = sourced
        .settings()
        .health()
        .memory()
        .unwrap()
        .step(Level::Warning)
        .unwrap();
    let Reactions::Commands(commands) = first.reactions() else {
        panic!("a memory rule was expected");
    };
    assert_eq!(commands[0].limit, Limit::Within(secs(30)));
}

#[tokio::test]
async fn an_entry_that_has_only_a_limit_may_be_written_twice_as_one_without_terms_may() {
    let settings = settings_of(&format!(
        "{DISK}on_alert = [\n\
         {{ do = \"command\", argv = [\"a\"], timeout = 5 }},\n\
         {{ do = \"command\", argv = [\"a\"], timeout = 9 }},\n\
         ]"
    ))
    .await;
    assert!(settings.is_ok(), "{settings:?}");
}

// ── config show ────────────────────────────────────────────────────────────

#[tokio::test]
async fn config_show_lists_the_schedules_and_the_limits_with_the_layer_that_wrote_them() {
    let sourced = settings_of(&format!(
        "{FREE_DISK}{DISK}on_alert = [{{ do = \"command\", argv = [\"free\"], timeout = 60 }}]"
    ))
    .await
    .unwrap();

    let lines = config_show(&sourced, true);
    let find = |key: &str| lines.iter().find(|line| line.key == key).unwrap();

    let ConfigValue::Schedules(schedules) = &find("health.schedule").value else {
        panic!("the schedules were expected");
    };
    let expected = Schedule::new(
        lanectl_core::domain::health::ScheduleName::new("free-disk").unwrap(),
        Cadence::Every(secs(21_600)),
        When::Quiet,
        secs(1800),
        vec![
            ScheduledReaction::Command(command("/opt/tools/bin/free-disk", &["--now"])),
            ScheduledReaction::CleanAll,
        ],
    )
    .unwrap();
    assert_eq!(schedules, &[expected]);
    assert_eq!(find("health.schedule").layer, Some(Layer::File));
    assert_eq!(
        find("health.disk.on_alert").value,
        ConfigValue::Reactions(vec![Conditioned::limited(
            DiskReaction::Command(command("free", &[])),
            ReactionTerms::ALWAYS,
            Limit::Within(secs(60))
        )])
    );
}
