//! What `status` and `config show --daemon` say of what the daemon started with:
//! the program and the settings under the daemon line, in text and in JSON.

use std::sync::Arc;

use lanectl::app::ports::{ProgramError, ProgramFiles};
use lanectl::app::settings::{ConfigValue, PartialSettings, Settings, SettingsError};
use lanectl::app::{
    Change, ConfigLine, DaemonStatus, Drift, ProgramCheck, Record, RecordedSettings, SettingsFrom,
    Unreadable, Why,
};
use lanectl::app::{Input, RunInput};
use lanectl::domain::time::Span;
use lanectl::domain::watch::{Caller, DaemonRun, Mark, ProgramMatch, ProgramSeen, Withheld};
use lanectl::infra::Placed;
use serde_json::json;

use super::commands::boot;
use super::dto::to_json;
use super::exit::{CliOutcome, DaemonConfig, exit_code};
use super::explain::stderr_text;
use super::testkit;
use super::text::stdout_text;

const SHOWN: &str = "/abs/path/bin/lanectl";

fn defaults() -> Settings {
    match Settings::layered(
        PartialSettings::default(),
        PartialSettings::default(),
        PartialSettings::default(),
    ) {
        Ok(sourced) => sourced.into_settings(),
        Err(error) => panic!("the defaults are refused: {error:?}"),
    }
}

fn run() -> DaemonRun {
    let beat = testkit::beat(100);
    DaemonRun::of_beat(
        &beat,
        "0.1.0".to_owned(),
        ProgramSeen {
            shown: SHOWN.to_owned(),
            mark: Mark::Read("1:2".to_owned()),
        },
    )
}

fn change(key: &str, daemon: Option<u64>, here: Option<u64>) -> Change {
    Change {
        key: key.to_owned(),
        daemon: daemon.map(|secs| ConfigValue::Span(Span::from_secs(secs))),
        here: here.map(|secs| ConfigValue::Span(Span::from_secs(secs))),
    }
}

fn found(matched: ProgramMatch, caller: Caller, settings: RecordedSettings) -> Record {
    Record::Found {
        run: Box::new(run()),
        program: ProgramCheck { matched, caller },
        settings,
    }
}

fn read(changes: Vec<Change>) -> RecordedSettings {
    RecordedSettings::Read {
        settings: Box::new(defaults()),
        drift: Drift { changes },
    }
}

/// The text of a `status` whose daemon runs with `record`, built with `from`.
fn status_text(record: Record, from: SettingsFrom) -> String {
    stdout_text(&status_outcome(record, from))
}

fn status_outcome(record: Record, from: SettingsFrom) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.daemon = DaemonStatus::Running {
        beat: testkit::beat(100),
        record,
    };
    report.from = from;
    CliOutcome::status(&report)
}

fn daemon_lines(text: &str) -> Vec<&str> {
    text.lines()
        .skip_while(|line| !line.starts_with("daemon:"))
        .take_while(|line| !line.starts_with("guard:"))
        .collect()
}

fn same_file() -> SettingsFrom {
    SettingsFrom::Daemon {
        rebuilt_by: Caller::SameFile,
    }
}

// -- the program line ---------------------------------------------------------

#[test]
fn the_program_line_says_whether_the_file_was_replaced_since_the_daemon_started() {
    let cases = [
        (ProgramMatch::Same, "unchanged since the daemon started"),
        (
            ProgramMatch::Replaced,
            "replaced since the daemon started; it still runs the old one",
        ),
        (
            ProgramMatch::Gone,
            "gone since the daemon started; it still runs the old one",
        ),
        (
            ProgramMatch::Unknown,
            "whether it changed since the daemon started is not known",
        ),
    ];
    for (matched, said) in cases {
        let text = status_text(
            found(matched, Caller::SameFile, read(Vec::new())),
            same_file(),
        );
        let lines = daemon_lines(&text);
        assert_eq!(
            lines[1],
            format!("  program: 0.1.0, {SHOWN}, {said}"),
            "{text}"
        );
    }
}

#[test]
fn the_program_line_says_when_this_lanectl_is_another_file() {
    let text = status_text(
        found(ProgramMatch::Same, Caller::Another, read(Vec::new())),
        SettingsFrom::Daemon {
            rebuilt_by: Caller::Another,
        },
    );
    assert!(
        daemon_lines(&text)[1]
            .ends_with("unchanged since the daemon started (this lanectl is another file)"),
        "{text}"
    );
}

#[test]
fn a_daemon_that_left_no_record_has_no_program_line() {
    let text = status_text(Record::None, SettingsFrom::ThisCall(Why::NoRecord));
    let lines = daemon_lines(&text);
    assert_eq!(
        lines,
        [
            "daemon: running (pid 4242), last round 1970-01-01T00:01:40Z",
            "  settings: this call's; the running daemon left no record of its own"
        ]
    );
}

// -- the settings line --------------------------------------------------------

#[test]
fn the_settings_line_says_they_are_the_same_when_nothing_differs() {
    let text = status_text(
        found(ProgramMatch::Same, Caller::SameFile, read(Vec::new())),
        same_file(),
    );
    assert_eq!(
        daemon_lines(&text)[2],
        "  settings: the daemon's, the same as this call reads"
    );
}

#[test]
fn the_settings_line_lists_what_differs_with_both_values() {
    let text = status_text(
        found(
            ProgramMatch::Replaced,
            Caller::SameFile,
            read(vec![
                change("guard.mode", None, None),
                change("timing.guard_tick", Some(5), Some(2)),
                change("timing.poll_interval", None, Some(3)),
            ]),
        ),
        same_file(),
    );
    let lines = daemon_lines(&text);
    assert_eq!(
        lines[2],
        "  settings: the daemon's; 3 differ from what this call reads (start the daemon again to apply); rebuilt with the defaults of this lanectl, which can differ from the daemon's"
    );
    assert_eq!(
        lines[3],
        "    guard.mode = (not set)  (this call: (not set))"
    );
    assert_eq!(lines[4], "    timing.guard_tick = 5s  (this call: 2s)");
    assert_eq!(
        lines[5],
        "    timing.poll_interval = (not set)  (this call: 3s)"
    );
    assert_eq!(lines.len(), 6);
}

#[test]
fn the_settings_line_lists_ten_differences_and_counts_the_rest() {
    let many = |count: u64| {
        (0..count)
            .map(|n| change(&format!("timing.key_{n:02}"), Some(1), Some(2)))
            .collect::<Vec<_>>()
    };
    let text = status_text(
        found(ProgramMatch::Same, Caller::SameFile, read(many(10))),
        same_file(),
    );
    let lines = daemon_lines(&text);
    assert!(lines[2].contains("10 differ"), "{text}");
    assert_eq!(
        lines.len(),
        3 + 10,
        "all ten, and no line for the rest: {text}"
    );
    assert!(!text.contains(" more"), "{text}");

    let text = status_text(
        found(ProgramMatch::Same, Caller::SameFile, read(many(13))),
        same_file(),
    );
    let lines = daemon_lines(&text);
    assert!(lines[2].contains("13 differ"), "{text}");
    assert_eq!(
        lines.len(),
        3 + 10 + 1,
        "ten, and one line for the rest: {text}"
    );
    assert_eq!(lines[13], "    and 3 more");
    assert!(text.contains("timing.key_09"), "{text}");
    assert!(!text.contains("timing.key_10"), "{text}");
}

#[test]
fn the_settings_line_says_why_a_daemon_that_did_not_record_them_is_shown_with_this_calls() {
    for (reason, because) in [
        (
            Withheld::NotOwner,
            "the state directory or the store belongs to another user",
        ),
        (
            Withheld::CouldNotTighten,
            "the state directory or the store could be read by others, and could not be made private",
        ),
    ] {
        let text = status_text(
            found(
                ProgramMatch::Same,
                Caller::SameFile,
                RecordedSettings::Withheld(reason),
            ),
            SettingsFrom::ThisCall(Why::Withheld(reason)),
        );
        assert_eq!(
            daemon_lines(&text)[2],
            format!("  settings: this call's; the daemon did not record its settings: {because}")
        );
    }
}

#[test]
fn the_settings_line_gives_the_error_of_a_record_that_could_not_be_read() {
    let why = Arc::new(Unreadable::Settings(SettingsError::Invalid {
        key: "guard.mode".to_owned(),
        reason: "not a mode".to_owned(),
    }));
    let text = status_text(
        found(
            ProgramMatch::Same,
            Caller::SameFile,
            RecordedSettings::Unreadable(Arc::clone(&why)),
        ),
        SettingsFrom::ThisCall(Why::Unreadable(why)),
    );
    assert_eq!(
        daemon_lines(&text)[2],
        "  settings: this call's; the daemon's record could not be read: setting guard.mode is invalid: not a mode"
    );
}

#[test]
fn a_daemon_that_is_not_running_has_no_lines_under_it() {
    let mut report = testkit::empty_status();
    report.daemon = DaemonStatus::NotRunning {
        beat: testkit::beat(100),
    };
    let text = stdout_text(&CliOutcome::status(&report));
    assert_eq!(
        daemon_lines(&text),
        ["daemon: not running (last round 1970-01-01T00:01:40Z)"]
    );
}

#[test]
fn the_program_line_says_when_it_is_not_known_whether_this_lanectl_is_the_daemons_file() {
    let text = status_text(
        found(ProgramMatch::Same, Caller::Unknown, read(Vec::new())),
        SettingsFrom::Daemon {
            rebuilt_by: Caller::Unknown,
        },
    );
    let lines = daemon_lines(&text);
    assert!(
        lines[1].ends_with(
            "unchanged since the daemon started (whether this lanectl is the same file is not known)"
        ),
        "{text}"
    );
    assert!(
        lines[2].ends_with(
            "rebuilt with the defaults of this lanectl, which can differ from the daemon's"
        ),
        "{text}"
    );
}

// -- the daemon starts without naming its program -----------------------------

/// Program files that cannot say which program runs.
struct Nameless;

impl ProgramFiles for Nameless {
    async fn mark(&self, _shown: &str) -> Mark {
        Mark::Missing
    }

    async fn here(&self) -> Result<ProgramSeen, ProgramError> {
        Err(ProgramError::Here("planted by the test".into()))
    }
}

#[test]
fn a_daemon_that_cannot_name_its_program_still_boots_with_a_mark_that_says_so() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let input = RunInput::default();

    let boot = runtime.block_on(boot(&input, Placed::Private, &Nameless));

    assert_eq!(boot.program.mark, Mark::Unread);
    assert_eq!(boot.input, Input::Recorded(input));
    assert_eq!(boot.version, env!("CARGO_PKG_VERSION"));
}

// -- the JSON of status -------------------------------------------------------

fn daemon_json(record: Record, from: SettingsFrom) -> serde_json::Value {
    let text = to_json(&status_outcome(record, from)).unwrap().unwrap();
    serde_json::from_str::<serde_json::Value>(&text).unwrap()["daemon"].clone()
}

#[test]
fn the_json_of_a_running_daemon_has_its_program_and_every_setting_that_differs() {
    let json = daemon_json(
        found(
            ProgramMatch::Replaced,
            Caller::Another,
            read(vec![
                change("timing.guard_tick", Some(5), Some(2)),
                change("timing.poll_interval", None, Some(3)),
            ]),
        ),
        SettingsFrom::Daemon {
            rebuilt_by: Caller::Another,
        },
    );
    assert_eq!(
        json["program"],
        json!({"version": "0.1.0", "path": SHOWN, "match": "replaced", "caller": "another"})
    );
    assert_eq!(
        json["settings"],
        json!({
            "from": "daemon",
            "rebuilt_by": "another",
            "defaults_may_differ": true,
            "differs": [
                {
                    "key": "timing.guard_tick",
                    "daemon": 5.0,
                    "here": 2.0,
                    "daemon_text": "5s",
                    "here_text": "2s",
                },
                {
                    "key": "timing.poll_interval",
                    "daemon": null,
                    "here": 3.0,
                    "here_text": "3s",
                },
            ]
        })
    );
}

#[test]
fn the_json_lists_every_difference_and_not_ten() {
    let changes = (0..13)
        .map(|n| change(&format!("timing.key_{n:02}"), Some(1), Some(2)))
        .collect();
    let json = daemon_json(
        found(ProgramMatch::Same, Caller::SameFile, read(changes)),
        same_file(),
    );
    assert_eq!(json["settings"]["differs"].as_array().unwrap().len(), 13);
}

#[test]
fn the_json_says_which_program_match_each_value_is() {
    for (matched, name) in [
        (ProgramMatch::Same, "same"),
        (ProgramMatch::Replaced, "replaced"),
        (ProgramMatch::Gone, "gone"),
        (ProgramMatch::Unknown, "unknown"),
    ] {
        let json = daemon_json(
            found(matched, Caller::SameFile, read(Vec::new())),
            same_file(),
        );
        assert_eq!(json["program"]["match"], name);
        assert_eq!(json["program"]["caller"], "same_file");
        assert_eq!(json["settings"]["differs"], json!([]));
    }
}

#[test]
fn the_json_says_why_the_settings_are_this_calls() {
    assert_eq!(
        daemon_json(Record::None, SettingsFrom::ThisCall(Why::NoRecord)),
        json!({"state": "running", "pid": 4242, "started_at_micros": 10_000_000,
               "beat_at_micros": 100_000_000,
               "settings": {"from": "this_call", "why": "no_record"}})
    );
    let withheld = daemon_json(
        found(
            ProgramMatch::Same,
            Caller::SameFile,
            RecordedSettings::Withheld(Withheld::NotOwner),
        ),
        SettingsFrom::ThisCall(Why::Withheld(Withheld::NotOwner)),
    );
    assert_eq!(
        withheld["settings"],
        json!({"from": "this_call", "why": "withheld", "reason": "not_owner"})
    );
    let why = Arc::new(Unreadable::Settings(SettingsError::Invalid {
        key: "guard.mode".to_owned(),
        reason: "not a mode".to_owned(),
    }));
    let unreadable = daemon_json(
        found(
            ProgramMatch::Same,
            Caller::SameFile,
            RecordedSettings::Unreadable(Arc::clone(&why)),
        ),
        SettingsFrom::ThisCall(Why::Unreadable(why)),
    );
    assert_eq!(
        unreadable["settings"],
        json!({"from": "this_call", "why": "unreadable",
               "error": ["setting guard.mode is invalid: not a mode"]})
    );
}

// -- config show --daemon -----------------------------------------------------

fn line(key: &str, secs: u64) -> ConfigLine {
    ConfigLine {
        key: key.to_owned(),
        value: ConfigValue::Span(Span::from_secs(secs)),
        layer: None,
    }
}

#[test]
fn config_show_daemon_prints_the_lines_of_config_show() {
    let lines = vec![
        line("timing.guard_tick", 5),
        line("timing.poll_interval", 2),
    ];
    let daemons = CliOutcome::ConfigShowDaemon(DaemonConfig::Lines(lines.clone()));
    let plain = CliOutcome::ConfigShow(lines);
    assert_eq!(stdout_text(&daemons), stdout_text(&plain));
    assert_eq!(
        stdout_text(&daemons),
        "timing.guard_tick = 5s\ntiming.poll_interval = 2s\n"
    );
    assert_eq!(
        to_json(&daemons).unwrap(),
        to_json(&plain).unwrap(),
        "the same form as config show --json"
    );
    assert_eq!(exit_code(&Ok(daemons)), 0);
}

#[test]
fn config_show_daemon_with_no_record_says_so_prints_no_setting_and_exits_0() {
    let outcome = CliOutcome::ConfigShowDaemon(DaemonConfig::NoRecord);
    let text = stdout_text(&outcome);
    assert!(text.starts_with("no record:"), "{text}");
    assert!(!text.contains(" = "), "no line of a setting: {text}");
    assert_eq!(stderr_text(&outcome), "");
    assert_eq!(exit_code(&Ok(outcome)), 0);
    let outcome = CliOutcome::ConfigShowDaemon(DaemonConfig::NoRecord);
    let json: serde_json::Value =
        serde_json::from_str(&to_json(&outcome).unwrap().unwrap()).unwrap();
    assert_eq!(
        json,
        json!({"outcome": "config_unavailable", "why": "no_record"})
    );
}

#[test]
fn config_show_daemon_says_why_a_daemon_did_not_record_its_settings() {
    for (reason, name) in [
        (Withheld::NotOwner, "not_owner"),
        (Withheld::CouldNotTighten, "could_not_tighten"),
    ] {
        let outcome = CliOutcome::ConfigShowDaemon(DaemonConfig::Withheld(reason));
        let text = stdout_text(&outcome);
        assert!(
            text.starts_with("no record: the daemon did not record its settings: "),
            "{text}"
        );
        assert!(!text.contains(" = "), "{text}");
        let json: serde_json::Value =
            serde_json::from_str(&to_json(&outcome).unwrap().unwrap()).unwrap();
        assert_eq!(
            json,
            json!({"outcome": "config_unavailable", "why": "withheld", "reason": name})
        );
        assert_eq!(exit_code(&Ok(outcome)), 0);
    }
}

#[test]
fn config_show_daemon_gives_the_error_of_a_record_that_could_not_be_read() {
    let why = Unreadable::Settings(SettingsError::Invalid {
        key: "guard.mode".to_owned(),
        reason: "not a mode".to_owned(),
    });
    let outcome = CliOutcome::ConfigShowDaemon(DaemonConfig::Unreadable(why));
    assert_eq!(
        stdout_text(&outcome),
        "the daemon's record could not be read: setting guard.mode is invalid: not a mode\n"
    );
    let json: serde_json::Value =
        serde_json::from_str(&to_json(&outcome).unwrap().unwrap()).unwrap();
    assert_eq!(json["why"], "unreadable");
    assert_eq!(
        json["error"],
        json!(["setting guard.mode is invalid: not a mode"])
    );
    assert!(json.get("settings").is_none());
    assert_eq!(exit_code(&Ok(outcome)), 0);
}
