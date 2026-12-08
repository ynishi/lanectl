//! The guard's part of `status`: the block of text it ends with, its JSON, and
//! the guard's settings in `config show`.

use lanectl::app::ConfigLine;
use lanectl::app::settings::ConfigValue;
use lanectl::domain::guard::{GuardMode, LeaseLoad, ProcessPattern, SightingEnd};
use serde_json::json;

use super::dto::to_json;
use super::exit::CliOutcome;
use super::testkit;
use super::text::stdout_text;

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn guard_lines(outcome: &CliOutcome) -> String {
    let text = stdout_text(outcome);
    let (_, rest) = text.split_once("daemon: never started\n").unwrap();
    // The health check's block follows the guard's and is not part of it.
    let (guard, _) = rest.split_once("health:").unwrap();
    guard.to_owned()
}

fn status_with(guard: lanectl::app::GuardStatus) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.guard = guard;
    CliOutcome::status(&report)
}

#[test]
fn a_guard_that_saw_nothing_says_so_in_one_line() {
    let outcome = status_with(testkit::quiet_guard());
    assert_eq!(
        guard_lines(&outcome),
        "guard: shadow, nothing outside a lease\n"
    );
}

#[test]
fn a_guard_that_is_off_says_so_and_nothing_else() {
    let mut guard = testkit::quiet_guard();
    guard.mode = GuardMode::Off;
    assert_eq!(guard_lines(&status_with(guard)), "guard: off\n");
}

#[test]
fn each_build_outside_a_lease_has_its_own_line_and_the_count_is_in_the_first() {
    let mut guard = testkit::quiet_guard();
    guard.strays.push(testkit::flagged(123, 100, 115));
    assert_eq!(
        guard_lines(&status_with(guard.clone())),
        "guard: shadow, 1 build outside a lease\n\
         \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws\n"
    );
    guard.strays.push(testkit::flagged(124, 200, 215));
    let text = guard_lines(&status_with(guard));
    assert!(
        text.starts_with("guard: shadow, 2 builds outside a lease\n"),
        "{text}"
    );
    assert!(text.contains("  pid 124 cargo build"), "{text}");
}

#[test]
fn strays_of_a_daemon_that_is_not_running_are_said_to_be_from_its_last_round() {
    let mut guard = testkit::quiet_guard();
    guard.current = false;
    guard.strays.push(testkit::flagged(123, 100, 115));
    let outcome = status_with(guard.clone());
    assert_eq!(
        guard_lines(&outcome),
        "guard: shadow, 1 build outside a lease as of the daemon's last round \
         (the daemon is not running)\n\
         \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws\n"
    );
    assert_eq!(json_of(&outcome)["guard"]["current"], json!(false));

    guard.current = true;
    assert_eq!(
        json_of(&status_with(guard))["guard"]["current"],
        json!(true)
    );
}

#[test]
fn a_guard_with_no_strays_does_not_blame_the_daemon_for_a_list_it_does_not_show() {
    let mut guard = testkit::quiet_guard();
    guard.current = false;
    assert_eq!(
        guard_lines(&status_with(guard)),
        "guard: shadow, nothing outside a lease\n"
    );
}

#[test]
fn what_was_cleared_lately_is_listed_with_why() {
    let mut guard = testkit::quiet_guard();
    guard.recently_cleared = vec![
        testkit::ended(7, 10, 400, SightingEnd::CoveredLater),
        testkit::ended(8, 10, 300, SightingEnd::ExitedItself),
    ];
    assert_eq!(
        guard_lines(&status_with(guard)),
        "guard: shadow, nothing outside a lease\n\
         recently cleared\n\
         \x20 pid 7 cargo build --release (recipe cargo), outside since 1970-01-01T00:00:10Z, in /opt/u/ws, \
         cleared 1970-01-01T00:06:40Z (a lease covers it now)\n\
         \x20 pid 8 cargo build --release (recipe cargo), outside since 1970-01-01T00:00:10Z, in /opt/u/ws, \
         cleared 1970-01-01T00:05:00Z (it ended)\n"
    );
}

#[test]
fn the_load_of_a_lease_is_listed_with_its_holder_and_kind() {
    let (_, lease) = testkit::granted();
    let mut guard = testkit::quiet_guard();
    let load = LeaseLoad {
        lease: lease.id(),
        ticks_with_entries: 12,
        ticks_shared: 3,
        max_entries: 4,
    };
    guard.loads.push(testkit::load_of(&lease, load));
    assert_eq!(
        guard_lines(&status_with(guard)),
        format!(
            "guard: shadow, nothing outside a lease\n\
             lease loads\n\
             \x20 lease {} alpha manual: build entries seen in 12 rounds, 2 or more at once in 3, at most 4\n",
            lease.id()
        )
    );
}

#[test]
fn the_json_of_status_has_a_guard_object_with_its_three_lists() {
    let (_, lease) = testkit::granted();
    let mut guard = testkit::quiet_guard();
    guard.strays.push(testkit::flagged(123, 100, 115));
    guard
        .recently_cleared
        .push(testkit::ended(7, 10, 400, SightingEnd::GuardOff));
    guard.loads.push(testkit::load_of(
        &lease,
        LeaseLoad {
            lease: lease.id(),
            ticks_with_entries: 2,
            ticks_shared: 1,
            max_entries: 2,
        },
    ));

    let status = json_of(&status_with(guard));

    assert_eq!(
        status["guard"],
        json!({
            "mode": "shadow",
            "current": true,
            "strays": [{
                "pid": 123,
                "started_at_micros": 1_000_000,
                "program": "cargo",
                "args": ["build", "--release"],
                "recipe": "cargo",
                "outside_since_micros": 100_000_000,
                "flagged_at_micros": 115_000_000,
                "place": "at",
                "cwd": "/opt/u/ws/crates",
                "workspace": "/opt/u/ws",
            }],
            "recently_cleared": [{
                "pid": 7,
                "started_at_micros": 1_000_000,
                "program": "cargo",
                "args": ["build", "--release"],
                "recipe": "cargo",
                "outside_since_micros": 10_000_000,
                "ended_at_micros": 400_000_000,
                "end": "guard_off",
                "place": "at",
                "cwd": "/opt/u/ws/crates",
                "workspace": "/opt/u/ws",
            }],
            "loads": [{
                "lease": lease.id().to_string(),
                "owner": "alpha",
                "work": "manual",
                "ticks_with_entries": 2,
                "ticks_shared": 1,
                "max_entries": 2,
            }],
        })
    );
}

#[test]
fn the_json_names_each_reason_a_sighting_ended() {
    let cases = [
        (SightingEnd::CoveredLater, "covered_later"),
        (SightingEnd::NoLongerJudged, "no_longer_judged"),
        (SightingEnd::ExitedItself, "exited_itself"),
        (SightingEnd::GuardOff, "guard_off"),
    ];
    for (end, name) in cases {
        let mut guard = testkit::quiet_guard();
        guard.recently_cleared.push(testkit::ended(7, 10, 20, end));
        let status = json_of(&status_with(guard));
        assert_eq!(status["guard"]["recently_cleared"][0]["end"], name);
    }
}

fn patterns() -> ConfigValue {
    let owned = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
    ConfigValue::Processes(vec![
        ProcessPattern::new(owned(&["cargo"]), owned(&["build", "test"]), Vec::new()).unwrap(),
        ProcessPattern::new(owned(&["java"]), Vec::new(), owned(&["--stop"])).unwrap(),
        ProcessPattern::new(owned(&["node"]), Vec::new(), Vec::new())
            .unwrap()
            .with_lead(owned(&["run"]), owned(&["vitest.mjs"]))
            .unwrap(),
    ])
}

#[test]
fn config_show_writes_the_guard_settings_as_the_file_does() {
    let lines = vec![
        ConfigLine {
            key: "guard.mode".into(),
            value: ConfigValue::GuardMode(GuardMode::Off),
            layer: None,
        },
        ConfigLine {
            key: "recipes.cargo.heavy".into(),
            value: patterns(),
            layer: None,
        },
        ConfigLine {
            key: "recipes.node.daemons".into(),
            value: ConfigValue::Processes(Vec::new()),
            layer: None,
        },
    ];

    let text = stdout_text(&CliOutcome::ConfigShow(lines.clone()));

    assert_eq!(
        text,
        "guard.mode = off\n\
         recipes.cargo.heavy = [{ program = [\"cargo\"], any_arg = [\"build\", \"test\"] }, \
         { program = [\"java\"], no_arg = [\"--stop\"] }, \
         { program = [\"node\"], lead = [\"run\"], script = [\"vitest.mjs\"] }]\n\
         recipes.node.daemons = []\n"
    );
    assert_eq!(
        json_of(&CliOutcome::ConfigShow(lines)),
        json!({"outcome": "config", "settings": [
            {"key": "guard.mode", "value": "off"},
            {"key": "recipes.cargo.heavy", "value": [
                {"program": ["cargo"], "any_arg": ["build", "test"], "no_arg": [], "lead": [], "script": []},
                {"program": ["java"], "any_arg": [], "no_arg": ["--stop"], "lead": [], "script": []},
                {"program": ["node"], "any_arg": [], "no_arg": [], "lead": ["run"], "script": ["vitest.mjs"]},
            ]},
            {"key": "recipes.node.daemons", "value": []},
        ]})
    );
}
