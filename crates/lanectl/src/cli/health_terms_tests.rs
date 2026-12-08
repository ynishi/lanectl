//! The terms of an alert's reactions as the command line shows them: the
//! reactions that wait in `status`, the reasons a reaction was left out in
//! `log`, and the terms in `config show`.

use std::path::PathBuf;
use std::time::Duration;

use lanectl::app::settings::ConfigValue;
use lanectl::app::{ConfigLine, HealthStatus, LogReport, WaitingReaction};
use lanectl::domain::health::{
    Alarm, BusyWhy, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, ReactionOwner,
    ReactionTerms, ReactionWhat, SkipKind, SkipReason, When,
};
use lanectl::domain::history::{LogLine, WatchLine};
use lanectl::domain::job::CommandLine;
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watch::{Seq, WatchEvent};
use serde_json::json;

use super::dto::to_json;
use super::exit::CliOutcome;
use super::testkit;
use super::text::stdout_text;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn command() -> CommandLine {
    CommandLine::new("/opt/tools/bin/free-disk", vec!["--now".into()])
}

/// The first level of the disk of `[health.disk]`.
fn disk_alarm() -> Alarm {
    Alarm {
        gauge: GaugeId::Disk(DiskSlot::Main),
        level: Level::Warning,
    }
}

fn waiting_health() -> HealthStatus {
    HealthStatus {
        current: true,
        watched: Vec::new(),
        waiting: vec![
            WaitingReaction {
                alarm: disk_alarm(),
                what: ReactionWhat::Command(command()),
                why: SkipKind::Leases,
                since: at(100),
            },
            WaitingReaction {
                alarm: disk_alarm(),
                what: ReactionWhat::Clean,
                why: SkipKind::TooSoon,
                since: at(200),
            },
        ],
        schedules: Vec::new(),
        census: None,
    }
}

fn status_of(health: HealthStatus) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.health = health;
    CliOutcome::status(&report)
}

#[test]
fn a_reaction_that_waits_says_what_it_is_and_why_and_since_when() {
    let mut health = waiting_health();
    health.watched.push(lanectl::app::WatchedStatus {
        subject: lanectl::domain::health::Subject::Disk {
            slot: DiskSlot::Main,
            path: "/".into(),
        },
        gauge: lanectl::domain::health::GaugeView::Ok,
        probe: lanectl::domain::health::ProbeView::Readable,
    });
    let text = stdout_text(&status_of(health));
    assert!(
        text.ends_with(
            "health:\n\
             \x20 disk /: ok\n\
             \x20 disk: command \"/opt/tools/bin/free-disk\" \"--now\" waits: a lease is active (since 1970-01-01T00:01:40Z)\n\
             \x20 disk: clean waits: its minimum interval is not over (since 1970-01-01T00:03:20Z)\n"
        ),
        "{text}"
    );
}

#[test]
fn the_json_lists_the_reactions_that_wait_and_leaves_the_list_out_when_none_does() {
    let outcome = status_of(waiting_health());
    let health = json_of(&outcome)["health"].clone();
    assert_eq!(
        health["waiting"],
        json!([
            {
                "resource": "disk",
                "do": "command",
                "argv": ["/opt/tools/bin/free-disk", "--now"],
                "why": "leases",
                "since_micros": 100_000_000
            },
            {
                "resource": "disk",
                "do": "clean",
                "why": "too_soon",
                "since_micros": 200_000_000
            }
        ])
    );
    let none = json_of(&status_of(testkit::nothing_watched()));
    assert!(none["health"].get("waiting").is_none());
}

fn skipped(reason: SkipReason) -> LogLine {
    LogLine::Watch(WatchLine::new(
        Seq::new(1),
        WatchEvent::ReactionSkipped {
            at: at(5),
            owner: ReactionOwner::Gauge(disk_alarm()),
            reason,
        },
    ))
}

#[test]
fn log_says_why_a_reaction_was_left_out_in_each_reason() {
    let report = LogReport {
        lines: vec![
            skipped(SkipReason::Busy),
            skipped(SkipReason::ShuttingDown),
            skipped(SkipReason::TooSoon { again_at: at(3600) }),
            skipped(SkipReason::NotQuiet(BusyWhy::Leases(2))),
            skipped(SkipReason::NotQuiet(BusyWhy::BuildsUnknown)),
            skipped(SkipReason::Unchecked),
            skipped(SkipReason::Preempted),
        ],
    };
    let text = stdout_text(&CliOutcome::Log(report));
    let details: Vec<&str> = text
        .lines()
        .map(|line| line.split("reaction_skipped").nth(1).unwrap().trim())
        .collect();
    assert_eq!(
        details,
        [
            "disk: busy",
            "disk: shutting_down",
            "disk: too_soon until 1970-01-01T01:00:00Z",
            "disk: not_quiet leases=2",
            "disk: not_quiet builds_unknown",
            "disk: unchecked",
            "disk: preempted",
        ]
    );
}

#[test]
fn log_says_which_critical_alert_cut_an_order_short() {
    let report = LogReport {
        lines: vec![LogLine::Watch(WatchLine::new(
            Seq::new(1),
            WatchEvent::ReactionPreempted {
                at: at(5),
                owner: ReactionOwner::Gauge(disk_alarm()),
                by: Alarm {
                    gauge: GaugeId::Swap,
                    level: Level::Critical,
                },
            },
        ))],
    };
    let text = stdout_text(&CliOutcome::Log(report));
    let detail = text
        .lines()
        .map(|line| line.split("reaction_preempted").nth(1).unwrap().trim())
        .collect::<Vec<_>>();
    assert_eq!(detail, ["disk: cut short by swap critical"]);
}

fn line(key: &str, value: ConfigValue) -> ConfigLine {
    ConfigLine {
        key: key.into(),
        value,
        layer: None,
    }
}

#[test]
fn config_show_writes_the_terms_after_the_entry_and_nothing_for_an_entry_without() {
    let hourly_quiet = ReactionTerms {
        when: When::Quiet,
        min_interval: Some(Span::from_secs(3600)),
    };
    let only_quiet = ReactionTerms {
        when: When::Quiet,
        min_interval: None,
    };
    let reactions = vec![
        Conditioned::always(DiskReaction::Command(CommandLine::new("notify", vec![]))),
        Conditioned::new(DiskReaction::Command(command()), hourly_quiet),
        Conditioned::new(DiskReaction::Clean, only_quiet),
    ];
    let outcome = CliOutcome::ConfigShow(vec![
        line("health.disk.path", ConfigValue::Path(PathBuf::from("/"))),
        line("health.disk.on_alert", ConfigValue::Reactions(reactions)),
        line("health.env.LANG", ConfigValue::Text("en_US.UTF-8".into())),
    ]);
    assert_eq!(
        stdout_text(&outcome),
        "health.disk.path = /\n\
         health.disk.on_alert = [{ do = \"command\", argv = [\"notify\"] }, \
         { do = \"command\", argv = [\"/opt/tools/bin/free-disk\", \"--now\"], when = \"quiet\", min_interval = 3600 }, \
         { do = \"clean\", when = \"quiet\" }]\n\
         health.env.LANG = en_US.UTF-8\n"
    );
    let settings = json_of(&outcome)["settings"].clone();
    assert_eq!(
        settings[1]["value"],
        json!([
            {"do": "command", "argv": ["notify"]},
            {"do": "command", "argv": ["/opt/tools/bin/free-disk", "--now"], "when": "quiet", "min_interval": 3600.0},
            {"do": "clean", "when": "quiet"}
        ])
    );
    assert_eq!(settings[2]["value"], json!("en_US.UTF-8"));
}

#[test]
fn a_fraction_of_a_second_in_an_interval_is_kept() {
    let terms = ReactionTerms {
        when: When::Always,
        min_interval: Some(Span::from_micros(
            Duration::from_millis(1500).as_micros() as u64
        )),
    };
    let outcome = CliOutcome::ConfigShow(vec![line(
        "health.disk.on_alert",
        ConfigValue::Reactions(vec![Conditioned::new(DiskReaction::Clean, terms)]),
    )]);
    assert_eq!(
        stdout_text(&outcome),
        "health.disk.on_alert = [{ do = \"clean\", min_interval = 1.5 }]\n"
    );
}
