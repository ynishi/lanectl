//! The health check's part of `status`: the block of text it ends with, its
//! JSON, and the health settings in `config show`.

use std::path::PathBuf;

use lanectl::app::settings::ConfigValue;
use lanectl::app::{ConfigLine, HealthStatus, WatchedStatus};
use lanectl::domain::health::{
    Amount, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeView, GroupName, Level, Percent,
    ProbeView, SelectionMark, Subject,
};
use lanectl::domain::job::CommandLine;
use lanectl::domain::time::Timestamp;
use serde_json::json;

use super::dto::to_json;
use super::exit::CliOutcome;
use super::testkit;
use super::text::stdout_text;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}

fn status_with(health: HealthStatus) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.health = health;
    CliOutcome::status(&report)
}

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn health_lines(outcome: &CliOutcome) -> String {
    let text = stdout_text(outcome);
    let (_, health) = text
        .split_once("guard: shadow, nothing outside a lease\n")
        .unwrap();
    health.to_owned()
}

fn disk(gauge: GaugeView, probe: ProbeView) -> WatchedStatus {
    WatchedStatus {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/".into(),
        },
        gauge,
        probe,
    }
}

fn other(subject: Subject, gauge: GaugeView, probe: ProbeView) -> WatchedStatus {
    WatchedStatus {
        subject,
        gauge,
        probe,
    }
}

fn watching(current: bool, watched: Vec<WatchedStatus>) -> CliOutcome {
    status_with(HealthStatus {
        current,
        watched,
        waiting: Vec::new(),
        schedules: Vec::new(),
        census: None,
    })
}

#[test]
fn a_check_that_watches_nothing_says_so_in_one_line() {
    assert_eq!(
        health_lines(&watching(true, Vec::new())),
        "health: nothing watched\n"
    );
    assert_eq!(
        health_lines(&watching(false, Vec::new())),
        "health: nothing watched\n"
    );
}

#[test]
fn each_watched_resource_has_a_line_of_its_own_in_words() {
    let outcome = watching(
        true,
        vec![
            disk(GaugeView::Ok, ProbeView::Readable),
            other(
                Subject::Memory,
                GaugeView::Short {
                    level: Level::Warning,
                    since: at(100),
                    reported: false,
                },
                ProbeView::Readable,
            ),
            other(
                Subject::Swap,
                GaugeView::Short {
                    level: Level::Warning,
                    since: at(100),
                    reported: true,
                },
                ProbeView::Readable,
            ),
        ],
    );
    assert_eq!(
        health_lines(&outcome),
        "health:\n\
         \x20 disk /: ok\n\
         \x20 memory: short since 1970-01-01T00:01:40Z (not yet reported)\n\
         \x20 swap: short since 1970-01-01T00:01:40Z (alerting)\n"
    );
}

fn group(name: &str) -> Subject {
    Subject::Processes {
        name: GroupName::new(name).unwrap(),
        selection: SelectionMark::from_stored("a mark nobody reads".into()),
    }
}

#[test]
fn a_group_of_processes_has_a_line_and_a_json_entry_by_its_name() {
    let outcome = watching(
        true,
        vec![
            other(group("java"), GaugeView::Ok, ProbeView::Readable),
            other(
                group("old-daemons"),
                GaugeView::Short {
                    level: Level::Warning,
                    since: at(100),
                    reported: true,
                },
                ProbeView::Readable,
            ),
        ],
    );
    assert_eq!(
        health_lines(&outcome),
        "health:\n\
         \x20 processes:java: ok\n\
         \x20 processes:old-daemons: short since 1970-01-01T00:01:40Z (alerting)\n"
    );
    let health = json_of(&outcome)["health"].clone();
    let watched = health["watched"].as_array().unwrap();
    assert_eq!(watched[0]["kind"], "processes");
    assert_eq!(watched[0]["name"], "processes:java");
    assert_eq!(watched[0]["state"], "ok");
    assert!(watched[0].get("path").is_none(), "{watched:?}");
    assert_eq!(watched[1]["name"], "processes:old-daemons");
    assert_eq!(watched[1]["state"], "alerting");
}

#[test]
fn memory_limits_are_shown_as_sizes_or_shares_in_config_show() {
    let share = Amount::Share(Percent::new(15).unwrap());
    let size = Amount::Size(Bytes::new(2 << 30));
    let outcome = CliOutcome::ConfigShow(vec![
        line("health.memory.below", ConfigValue::Amount(share)),
        line("health.memory.recover_above", ConfigValue::Amount(size)),
    ]);
    assert_eq!(
        stdout_text(&outcome),
        "health.memory.below = 15%\nhealth.memory.recover_above = 2GiB\n"
    );
    let settings = json_of(&outcome)["settings"].clone();
    assert_eq!(settings[0]["value"], json!("15%"));
    assert_eq!(settings[1]["value"], json!("2GiB"));
}

#[test]
fn a_resource_that_cannot_be_read_or_has_not_been_says_so() {
    let outcome = watching(
        true,
        vec![
            disk(GaugeView::NotRead, ProbeView::Readable),
            other(
                Subject::Memory,
                GaugeView::Ok,
                ProbeView::Failing { since: at(200) },
            ),
            other(
                Subject::Swap,
                GaugeView::Short {
                    level: Level::Warning,
                    since: at(100),
                    reported: true,
                },
                ProbeView::Failing { since: at(200) },
            ),
        ],
    );
    assert_eq!(
        health_lines(&outcome),
        "health:\n\
         \x20 disk /: not read yet\n\
         \x20 memory: cannot be read since 1970-01-01T00:03:20Z\n\
         \x20 swap: cannot be read since 1970-01-01T00:03:20Z \
         (last known: short since 1970-01-01T00:01:40Z (alerting))\n"
    );
}

#[test]
fn a_resource_that_was_never_read_and_cannot_be_is_not_said_to_be_ok() {
    let outcome = watching(
        true,
        vec![disk(
            GaugeView::NotRead,
            ProbeView::Failing { since: at(200) },
        )],
    );
    assert_eq!(
        health_lines(&outcome),
        "health:\n\
         \x20 disk /: not read yet (cannot be read since 1970-01-01T00:03:20Z)\n"
    );
    assert_eq!(
        json_of(&outcome)["health"]["watched"][0],
        json!({
            "kind": "disk",
            "path": "/",
            "state": "not_read",
            "probe": {"state": "failing", "since_micros": 200_000_000},
        })
    );
}

#[test]
fn states_of_a_daemon_that_is_not_running_are_said_to_be_from_its_last_round() {
    let outcome = watching(false, vec![disk(GaugeView::Ok, ProbeView::Readable)]);
    assert_eq!(
        health_lines(&outcome),
        "health: as of the daemon's last round (the daemon is not running)\n\
         \x20 disk /: ok\n"
    );
    assert_eq!(json_of(&outcome)["health"]["current"], json!(false));
}

#[test]
fn nothing_is_said_to_be_as_of_a_round_that_never_happened() {
    let outcome = watching(false, vec![disk(GaugeView::NotRead, ProbeView::Readable)]);
    assert_eq!(
        health_lines(&outcome),
        "health:\n\
         \x20 disk /: not read yet\n"
    );
}

#[test]
fn the_json_has_one_entry_for_each_watched_resource() {
    let outcome = watching(
        true,
        vec![
            disk(
                GaugeView::Short {
                    level: Level::Warning,
                    since: at(100),
                    reported: true,
                },
                ProbeView::Readable,
            ),
            other(
                Subject::Memory,
                GaugeView::Short {
                    level: Level::Warning,
                    since: at(100),
                    reported: false,
                },
                ProbeView::Failing { since: at(200) },
            ),
            other(Subject::Swap, GaugeView::NotRead, ProbeView::Readable),
        ],
    );
    assert_eq!(
        json_of(&outcome)["health"],
        json!({
            "current": true,
            "watched": [
                {
                    "kind": "disk",
                    "path": "/",
                    "state": "alerting",
                    "since_micros": 100_000_000,
                    "probe": {"state": "readable"},
                },
                {
                    "kind": "memory",
                    "state": "pending",
                    "since_micros": 100_000_000,
                    "probe": {"state": "failing", "since_micros": 200_000_000},
                },
                {
                    "kind": "swap",
                    "state": "not_read",
                    "probe": {"state": "readable"},
                },
            ],
        })
    );
}

#[test]
fn a_check_that_watches_nothing_has_an_empty_list_in_json() {
    assert_eq!(
        json_of(&watching(false, Vec::new()))["health"],
        json!({"current": false, "watched": []})
    );
}

fn line(key: &str, value: ConfigValue) -> ConfigLine {
    ConfigLine {
        key: key.into(),
        value,
        layer: None,
    }
}

fn command() -> CommandLine {
    CommandLine::new("notify-send", vec!["disk is \"low\"".into()])
}

#[test]
fn the_health_settings_of_config_show_read_as_the_file_writes_them() {
    let lines = vec![
        line("health.disk.path", ConfigValue::Path(PathBuf::from("/"))),
        line("health.disk.below", ConfigValue::Size(Bytes::new(10 << 30))),
        line("health.swap.above", ConfigValue::Size(Bytes::new(1000))),
        line(
            "health.disk.on_alert",
            ConfigValue::Reactions(vec![Conditioned::always(DiskReaction::Command(command()))]),
        ),
        line(
            "health.memory.on_alert",
            ConfigValue::Commands(vec![Conditioned::always(command())]),
        ),
        line("health.swap.on_alert", ConfigValue::Commands(Vec::new())),
    ];
    let outcome = CliOutcome::ConfigShow(lines);
    assert_eq!(
        stdout_text(&outcome),
        "health.disk.path = /\n\
         health.disk.below = 10GiB\n\
         health.swap.above = 1000\n\
         health.disk.on_alert = [{ do = \"command\", argv = [\"notify-send\", \"disk is \\\"low\\\"\"] }]\n\
         health.memory.on_alert = [{ do = \"command\", argv = [\"notify-send\", \"disk is \\\"low\\\"\"] }]\n\
         health.swap.on_alert = []\n"
    );
    let settings = json_of(&outcome)["settings"].clone();
    assert_eq!(settings[0]["value"], json!("/"));
    assert_eq!(settings[1]["value"], json!("10GiB"));
    assert_eq!(settings[2]["value"], json!("1000"));
    assert_eq!(
        settings[3]["value"],
        json!([{"do": "command", "argv": ["notify-send", "disk is \"low\""]}])
    );
    assert_eq!(settings[5]["value"], json!([]));
}
