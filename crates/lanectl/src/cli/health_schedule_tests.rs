//! The schedules of the health check as the command line shows them: where
//! each stands in `status`, the events that name a schedule or a time limit in
//! `log`, and the schedules and the time limits in `config show`.

use lanectl::app::settings::ConfigValue;
use lanectl::app::{ConfigLine, LogReport, ScheduleStatus, ScheduleView, StatusReport};
use lanectl::domain::health::{
    Alarm, Cadence, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, Limit, ReactionOwner,
    ReactionTerms, ReactionWhat, Schedule, ScheduleName, ScheduledReaction, SkipKind, SkipReason,
    TimeOfDay, Waiting, When,
};
use lanectl::domain::history::{LogLine, WatchLine};
use lanectl::domain::job::{ChildExit, CommandLine, RunOutcome};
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

fn secs(n: u64) -> Span {
    Span::from_secs(n)
}

fn name(text: &str) -> ScheduleName {
    ScheduleName::new(text).unwrap()
}

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn command() -> CommandLine {
    CommandLine::new("/opt/tools/bin/free-disk", vec!["--now".into()])
}

fn status_with(schedules: Vec<(&str, ScheduleView)>) -> CliOutcome {
    CliOutcome::status(&report_with(schedules))
}

fn report_with(schedules: Vec<(&str, ScheduleView)>) -> StatusReport {
    let mut health = testkit::nothing_watched();
    health.schedules = schedules
        .into_iter()
        .map(|(who, view)| ScheduleStatus {
            name: name(who),
            view,
        })
        .collect();
    let mut report = testkit::empty_status();
    report.health = health;
    report
}

fn every_view() -> Vec<(&'static str, ScheduleView)> {
    vec![
        ("unseen", ScheduleView::NotSeen),
        ("nightly", ScheduleView::Next(at(3600))),
        (
            "late",
            ScheduleView::Overdue {
                since: at(100),
                waiting: None,
            },
        ),
        (
            "waits",
            ScheduleView::Overdue {
                since: at(100),
                waiting: Some(Waiting {
                    kind: SkipKind::Leases,
                    since: at(200),
                }),
            },
        ),
    ]
}

// ── status ─────────────────────────────────────────────────────────────────

#[test]
fn status_says_for_each_schedule_when_it_is_next_due_or_since_when_and_why_it_waits() {
    let text = stdout_text(&status_with(every_view()));
    assert!(
        text.ends_with(
            "health:\n\
             \x20 schedule \"unseen\": not seen by a daemon yet\n\
             \x20 schedule \"nightly\": next due 1970-01-01T01:00:00Z\n\
             \x20 schedule \"late\": due since 1970-01-01T00:01:40Z\n\
             \x20 schedule \"waits\": due since 1970-01-01T00:01:40Z, waits: a lease is active (since 1970-01-01T00:03:20Z)\n"
        ),
        "{text}"
    );
}

#[test]
fn with_only_schedules_and_no_daemon_running_the_header_says_the_lines_are_from_its_last_round() {
    let mut report = report_with(every_view());
    report.health.current = false;
    let outcome = CliOutcome::status(&report);

    let text = stdout_text(&outcome);

    assert!(
        text.contains("health: as of the daemon's last round (the daemon is not running)\n"),
        "{text}"
    );
    assert_eq!(json_of(&outcome)["health"]["current"], json!(false));
}

#[test]
fn a_check_that_watches_nothing_and_has_no_schedule_says_so_in_one_line() {
    let text = stdout_text(&status_with(Vec::new()));
    assert!(text.ends_with("health: nothing watched\n"), "{text}");
}

#[test]
fn the_json_lists_each_schedule_with_its_state_and_leaves_the_list_out_when_there_is_none() {
    let health = json_of(&status_with(every_view()))["health"].clone();
    assert_eq!(
        health["schedules"],
        json!([
            {"name": "unseen", "state": "not_seen"},
            {"name": "nightly", "state": "scheduled", "next_micros": 3_600_000_000_i64},
            {"name": "late", "state": "due", "since_micros": 100_000_000},
            {
                "name": "waits",
                "state": "due",
                "since_micros": 100_000_000,
                "why": "leases",
                "why_since_micros": 200_000_000
            }
        ])
    );
    let none = json_of(&status_with(Vec::new()));
    assert!(none["health"].get("schedules").is_none());
}

// ── log ────────────────────────────────────────────────────────────────────

fn watch(event: WatchEvent) -> LogLine {
    LogLine::Watch(WatchLine::new(Seq::new(1), event))
}

#[test]
fn log_says_whose_order_each_reaction_event_is_and_what_was_stopped() {
    let free = ReactionOwner::Schedule(name("free-disk"));
    let disk = ReactionOwner::Gauge(Alarm {
        gauge: GaugeId::Disk(DiskSlot::Main),
        level: Level::Warning,
    });
    let report = LogReport {
        lines: vec![
            watch(WatchEvent::ReactionRan {
                at: at(1),
                owner: free.clone(),
                command: command(),
                outcome: RunOutcome::Completed(ChildExit::Exited(0)),
            }),
            watch(WatchEvent::ReactionSkipped {
                at: at(2),
                owner: free.clone(),
                reason: SkipReason::Busy,
            }),
            watch(WatchEvent::ReactionAbandoned {
                at: at(3),
                owner: free.clone(),
            }),
            watch(WatchEvent::ReactionTimedOut {
                at: at(4),
                owner: free,
                what: ReactionWhat::Command(command()),
            }),
            watch(WatchEvent::ReactionTimedOut {
                at: at(5),
                owner: disk,
                what: ReactionWhat::Clean,
            }),
        ],
    };

    let text = stdout_text(&CliOutcome::Log(report));

    let details: Vec<(&str, &str)> = text
        .lines()
        .map(|line| {
            let kind = [
                "reaction_ran",
                "reaction_skipped",
                "reaction_abandoned",
                "reaction_timed_out",
            ]
            .into_iter()
            .find(|kind| line.contains(kind))
            .unwrap();
            (kind, line.split(kind).nth(1).unwrap().trim())
        })
        .collect();
    assert_eq!(
        details,
        [
            (
                "reaction_ran",
                "schedule:free-disk: /opt/tools/bin/free-disk --now, exited 0"
            ),
            ("reaction_skipped", "schedule:free-disk: busy"),
            ("reaction_abandoned", "schedule:free-disk"),
            (
                "reaction_timed_out",
                "schedule:free-disk: timed out, command /opt/tools/bin/free-disk --now"
            ),
            ("reaction_timed_out", "disk: timed out, clean"),
        ]
    );
}

// ── config show ────────────────────────────────────────────────────────────

fn line(key: &str, value: ConfigValue) -> ConfigLine {
    ConfigLine {
        key: key.into(),
        value,
        layer: None,
    }
}

fn nightly() -> Schedule {
    Schedule::new(
        name("free-disk"),
        Cadence::Every(secs(21_600)),
        When::Quiet,
        secs(1800),
        vec![
            ScheduledReaction::Command(command()),
            ScheduledReaction::CleanAll,
        ],
    )
    .unwrap()
}

fn plain() -> Schedule {
    Schedule::new(
        name("tidy"),
        Cadence::Every(Span::from_micros(1_500_000)),
        When::Always,
        secs(60),
        vec![ScheduledReaction::CleanAll],
    )
    .unwrap()
}

fn morning() -> Schedule {
    Schedule::new(
        name("morning"),
        Cadence::Daily(TimeOfDay::new(3, 0, 540).unwrap()),
        When::Always,
        secs(60),
        vec![ScheduledReaction::CleanAll],
    )
    .unwrap()
}

#[test]
fn config_show_writes_a_daily_schedule_with_its_time_of_day_and_no_interval() {
    let outcome = CliOutcome::ConfigShow(vec![line(
        "health.schedule",
        ConfigValue::Schedules(vec![morning()]),
    )]);

    assert_eq!(
        stdout_text(&outcome),
        "health.schedule = [\
         { name = \"morning\", at = \"03:00+09:00\", timeout = 60, run = [{ do = \"clean\" }] }]\n"
    );
    let value = json_of(&outcome)["settings"][0]["value"].clone();
    assert_eq!(
        value,
        json!([{
            "name": "morning",
            "at": "03:00+09:00",
            "timeout": 60.0,
            "run": [{"do": "clean"}]
        }])
    );
    assert!(value[0].get("every").is_none(), "exactly one of the two");
}

#[test]
fn config_show_writes_a_schedule_as_the_file_does_and_leaves_always_out() {
    let outcome = CliOutcome::ConfigShow(vec![line(
        "health.schedule",
        ConfigValue::Schedules(vec![nightly(), plain()]),
    )]);

    assert_eq!(
        stdout_text(&outcome),
        "health.schedule = [\
         { name = \"free-disk\", every = 21600, when = \"quiet\", timeout = 1800, \
         run = [{ do = \"command\", argv = [\"/opt/tools/bin/free-disk\", \"--now\"] }, { do = \"clean\" }] }, \
         { name = \"tidy\", every = 1.5, timeout = 60, run = [{ do = \"clean\" }] }]\n"
    );
    assert_eq!(
        json_of(&outcome)["settings"][0]["value"],
        json!([
            {
                "name": "free-disk",
                "every": 21600.0,
                "when": "quiet",
                "timeout": 1800.0,
                "run": [
                    {"do": "command", "argv": ["/opt/tools/bin/free-disk", "--now"]},
                    {"do": "clean"}
                ]
            },
            {"name": "tidy", "every": 1.5, "timeout": 60.0, "run": [{"do": "clean"}]}
        ])
    );
}

#[test]
fn config_show_writes_the_time_limit_of_an_entry_after_its_terms_and_nothing_without_one() {
    let quiet = ReactionTerms {
        when: When::Quiet,
        min_interval: Some(secs(60)),
    };
    let reactions = vec![
        Conditioned::always(DiskReaction::Command(CommandLine::new("notify", vec![]))),
        Conditioned::limited(
            DiskReaction::Command(command()),
            ReactionTerms::ALWAYS,
            Limit::Within(secs(1800)),
        ),
        Conditioned::limited(DiskReaction::Clean, quiet, Limit::Within(secs(9))),
    ];
    let commands = vec![Conditioned::limited(
        CommandLine::new("free", vec![]),
        ReactionTerms::ALWAYS,
        Limit::Within(Span::from_micros(500_000)),
    )];
    let outcome = CliOutcome::ConfigShow(vec![
        line("health.disk.on_alert", ConfigValue::Reactions(reactions)),
        line("health.memory.on_alert", ConfigValue::Commands(commands)),
    ]);

    assert_eq!(
        stdout_text(&outcome),
        "health.disk.on_alert = [{ do = \"command\", argv = [\"notify\"] }, \
         { do = \"command\", argv = [\"/opt/tools/bin/free-disk\", \"--now\"], timeout = 1800 }, \
         { do = \"clean\", when = \"quiet\", min_interval = 60, timeout = 9 }]\n\
         health.memory.on_alert = [{ do = \"command\", argv = [\"free\"], timeout = 0.5 }]\n"
    );
    let settings = json_of(&outcome)["settings"].clone();
    assert_eq!(
        settings[0]["value"],
        json!([
            {"do": "command", "argv": ["notify"]},
            {"do": "command", "argv": ["/opt/tools/bin/free-disk", "--now"], "timeout": 1800.0},
            {"do": "clean", "when": "quiet", "min_interval": 60.0, "timeout": 9.0}
        ])
    );
    assert_eq!(
        settings[1]["value"],
        json!([{"do": "command", "argv": ["free"], "timeout": 0.5}])
    );
}
