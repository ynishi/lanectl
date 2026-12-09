//! The guard's part of `status` and `log` when it follows what runs below a
//! stray: a line for each process below one, indented under its stray, saying
//! which pid it is below, the JSON with `origin` and `root_pid`, and the scope
//! in `config show`.

use lanectl::app::ConfigLine;
use lanectl::app::LogReport;
use lanectl::app::settings::ConfigValue;
use lanectl::domain::guard::{
    NoPlace, Origin, Place, SightingEnd, StopKind, StopScope, Whereabouts,
};
use lanectl::domain::history::{LogLine, WatchLine};
use lanectl::domain::ids::RecipeName;
use lanectl::domain::owner::ProcessIdentity;
use lanectl::domain::watch::{Seq, WatchEvent};
use serde_json::json;

use super::dto::to_json;
use super::exit::CliOutcome;
use super::testkit;
use super::text::{stdout_text, watch_event_detail};

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn guard_lines(outcome: &CliOutcome) -> String {
    let text = stdout_text(outcome);
    let (_, rest) = text.split_once("  settings: the daemon's\n").unwrap();
    let (guard, _) = rest.split_once("health:").unwrap();
    guard.to_owned()
}

fn status_with(guard: lanectl::app::GuardStatus) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.guard = guard;
    CliOutcome::status(&report)
}

const NOT_READ: &str = "place not read (it runs below a stray, whose directory is not asked for)";

#[test]
fn a_process_below_a_stray_is_listed_under_it_and_says_which_pid_it_is_below() {
    let mut guard = testkit::quiet_guard();
    guard.strays.push(testkit::flagged(123, 100, 115));
    guard
        .strays
        .push(testkit::flagged_below(124, 123, 100, 115));
    guard.strays.push(testkit::flagged(200, 300, 315));

    assert_eq!(
        guard_lines(&status_with(guard)),
        format!(
            "guard: shadow, 3 builds outside a lease\n\
             \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws\n\
             \x20   pid 124 java -jar server.jar (recipe cargo), below pid 123, outside since 1970-01-01T00:01:40Z, {NOT_READ}\n\
             \x20 pid 200 cargo build --release (recipe cargo), outside since 1970-01-01T00:05:00Z, in /opt/u/ws\n"
        )
    );
}

#[test]
fn what_is_below_a_stray_is_listed_with_its_stray_whatever_the_order_of_the_list() {
    let mut guard = testkit::quiet_guard();
    guard
        .strays
        .push(testkit::flagged_below(124, 123, 100, 115));
    guard.strays.push(testkit::flagged(123, 100, 115));
    guard
        .strays
        .push(testkit::flagged_below(125, 123, 100, 115));

    let text = guard_lines(&status_with(guard));
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[1].starts_with("  pid 123 "), "{text}");
    assert!(lines[2].starts_with("    pid 124 "), "{text}");
    assert!(lines[3].starts_with("    pid 125 "), "{text}");
}

#[test]
fn a_process_whose_stray_is_gone_is_listed_after_the_others_and_still_says_what_it_is_below() {
    let mut guard = testkit::quiet_guard();
    guard
        .strays
        .push(testkit::flagged_below(124, 123, 100, 115));
    guard.strays.push(testkit::flagged(200, 300, 315));

    assert_eq!(
        guard_lines(&status_with(guard)),
        format!(
            "guard: shadow, 2 builds outside a lease\n\
             \x20 pid 200 cargo build --release (recipe cargo), outside since 1970-01-01T00:05:00Z, in /opt/u/ws\n\
             \x20 pid 124 java -jar server.jar (recipe cargo), below pid 123, outside since 1970-01-01T00:01:40Z, {NOT_READ}\n"
        )
    );
}

#[test]
fn a_stray_of_its_own_says_nothing_of_a_root() {
    let mut guard = testkit::quiet_guard();
    guard.strays.push(testkit::flagged(123, 100, 115));
    let text = guard_lines(&status_with(guard));
    assert!(!text.contains("below"), "{text}");
}

#[test]
fn the_json_of_a_process_below_a_stray_has_its_origin_its_root_and_a_place_that_was_not_read() {
    let mut guard = testkit::quiet_guard();
    guard.strays.push(testkit::flagged(123, 100, 115));
    guard
        .strays
        .push(testkit::flagged_below(124, 123, 100, 115));

    let strays = &json_of(&status_with(guard))["guard"]["strays"];

    assert_eq!(
        strays[0].get("origin"),
        None,
        "a stray of its own has neither key"
    );
    assert_eq!(strays[0].get("root_pid"), None);
    assert_eq!(
        strays[1],
        json!({
            "pid": 124,
            "started_at_micros": 1_000_000,
            "program": "java",
            "args": ["-jar", "server.jar"],
            "recipe": "cargo",
            "origin": "below",
            "root_pid": 123,
            "root_started_at_micros": 1_000_000,
            "outside_since_micros": 100_000_000,
            "flagged_at_micros": 115_000_000,
            "place": "not_read",
        })
    );
}

fn below_123() -> Origin {
    Origin::Below {
        root: ProcessIdentity::new(123, testkit::at(1)),
        since: testkit::at(100),
    }
}

/// An event of each of the five kinds, for process 124.
fn events_of(origin: Origin) -> [WatchEvent; 5] {
    let process = ProcessIdentity::new(124, testkit::at(1));
    let place = Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead));
    [
        WatchEvent::StraySeen {
            at: testkit::at(115),
            process,
            recipe: RecipeName::new("cargo").unwrap(),
            place: place.clone(),
            origin,
        },
        WatchEvent::StopAsked {
            at: testkit::at(120),
            process,
            kind: StopKind::Graceful,
            place: place.clone(),
            origin,
        },
        WatchEvent::StopDenied {
            at: testkit::at(121),
            process,
            kind: StopKind::Forced,
            place: place.clone(),
            origin,
        },
        WatchEvent::ProcessStopped {
            at: testkit::at(125),
            process,
            by: StopKind::Graceful,
            place: place.clone(),
            origin,
        },
        WatchEvent::StrayCleared {
            at: testkit::at(126),
            process,
            reason: SightingEnd::ExitedItself,
            place,
            origin,
        },
    ]
}

#[test]
fn every_guard_event_of_a_process_below_a_stray_says_below_pid_n_as_status_does() {
    for event in events_of(below_123()) {
        let detail = watch_event_detail(&event);
        assert!(
            detail.ends_with(&format!(", below pid 123, {NOT_READ}")),
            "{}: {detail}",
            event.kind().name()
        );
    }
    for event in events_of(Origin::Itself) {
        let detail = watch_event_detail(&event);
        assert!(
            !detail.contains("below pid"),
            "{}: {detail}",
            event.kind().name()
        );
    }
}

#[test]
fn the_json_of_log_has_origin_and_root_pid_for_a_process_below_a_stray_only() {
    let report = |origin| LogReport {
        lines: events_of(origin)
            .into_iter()
            .zip(1..)
            .map(|(event, seq)| LogLine::Watch(WatchLine::new(Seq::new(seq), event)))
            .collect(),
    };

    let below = json_of(&CliOutcome::Log(report(below_123())));
    for line in below["lines"].as_array().unwrap() {
        assert_eq!(line["origin"], "below", "{line}");
        assert_eq!(line["root_pid"], 123, "{line}");
        assert_eq!(line["place"], "not_read", "{line}");
    }
    let itself = json_of(&CliOutcome::Log(report(Origin::Itself)));
    for line in itself["lines"].as_array().unwrap() {
        assert_eq!(line.get("origin"), None, "{line}");
        assert_eq!(line.get("root_pid"), None, "{line}");
    }
    let daemon = json_of(&CliOutcome::Log(LogReport {
        lines: vec![LogLine::Watch(WatchLine::new(
            Seq::new(1),
            WatchEvent::DaemonStarted { at: testkit::at(1) },
        ))],
    }));
    assert_eq!(daemon["lines"][0].get("origin"), None);
}

#[test]
fn the_log_says_that_the_place_of_a_process_below_a_stray_was_not_read() {
    let event = WatchEvent::StraySeen {
        at: super::testkit::at(115),
        process: ProcessIdentity::new(124, super::testkit::at(1)),
        recipe: RecipeName::new("cargo").unwrap(),
        place: Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
        origin: below_123(),
    };
    assert_eq!(
        watch_event_detail(&event),
        format!("cargo pid 124, below pid 123, {NOT_READ}"),
        "the same words as `status`"
    );
}

#[test]
fn config_show_writes_the_scope_as_the_file_does() {
    let lines = vec![ConfigLine {
        key: "guard.stop_scope".into(),
        value: ConfigValue::StopScope(StopScope::Tree),
        layer: None,
    }];

    assert_eq!(
        stdout_text(&CliOutcome::ConfigShow(lines.clone())),
        "guard.stop_scope = tree\n"
    );
    assert_eq!(
        json_of(&CliOutcome::ConfigShow(lines)),
        json!({"outcome": "config", "settings": [
            {"key": "guard.stop_scope", "value": "tree"},
        ]})
    );
}
