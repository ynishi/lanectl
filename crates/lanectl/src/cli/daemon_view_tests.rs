//! What `status` and `config show --daemon` say of what the daemon started with:
//! the program and the settings under the daemon line, in text and in JSON.

use lanectl::app::ConfigLine;
use lanectl::app::ports::{ProgramError, ProgramFiles};
use lanectl::app::settings::ConfigValue;
use lanectl::app::{DaemonStatus, ProgramCheck, Record};
use lanectl::domain::time::Span;
use lanectl::domain::watch::{DaemonRun, Mark, ProgramMatch, ProgramSeen};
use serde_json::json;

use super::commands::boot;
use super::dto::to_json;
use super::exit::{CliOutcome, DaemonConfig, exit_code};
use super::explain::stderr_text;
use super::testkit;
use super::text::stdout_text;

const SHOWN: &str = "/abs/path/bin/lanectl";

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

fn found(matched: ProgramMatch) -> Record {
    Record::Found {
        run: Box::new(run()),
        program: ProgramCheck { matched },
    }
}

/// The text of a `status` whose daemon left `record`.
fn status_text(record: Record) -> String {
    stdout_text(&status_outcome(record))
}

fn status_outcome(record: Record) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.daemon = DaemonStatus {
        beat: testkit::beat(100),
        record,
    };
    CliOutcome::status(&report)
}

fn daemon_lines(text: &str) -> Vec<&str> {
    text.lines()
        .skip_while(|line| !line.starts_with("daemon:"))
        .take_while(|line| !line.starts_with("guard:"))
        .collect()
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
        let text = status_text(found(matched));
        let lines = daemon_lines(&text);
        assert_eq!(
            lines[1],
            format!("  program: 0.1.0, {SHOWN}, {said}"),
            "{text}"
        );
    }
}

#[test]
fn a_daemon_that_left_no_record_has_no_program_line() {
    let text = status_text(Record::None);
    let lines = daemon_lines(&text);
    assert_eq!(
        lines,
        [
            "daemon: running (pid 4242), last round 1970-01-01T00:01:40Z",
            "  settings: the daemon's"
        ]
    );
}

// -- the settings line --------------------------------------------------------

#[test]
fn the_settings_line_says_they_are_the_daemons() {
    let text = status_text(found(ProgramMatch::Same));
    let lines = daemon_lines(&text);
    assert_eq!(lines[2], "  settings: the daemon's");
    assert_eq!(lines.len(), 3, "{text}");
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

    let boot = runtime.block_on(boot(&Nameless));

    assert_eq!(boot.program.mark, Mark::Unread);
    assert_eq!(boot.version, env!("CARGO_PKG_VERSION"));
}

// -- the JSON of status -------------------------------------------------------

fn daemon_json(record: Record) -> serde_json::Value {
    let text = to_json(&status_outcome(record)).unwrap().unwrap();
    serde_json::from_str::<serde_json::Value>(&text).unwrap()["daemon"].clone()
}

#[test]
fn the_json_of_a_running_daemon_has_its_program_and_where_its_settings_came_from() {
    let json = daemon_json(found(ProgramMatch::Replaced));
    assert_eq!(
        json["program"],
        json!({"version": "0.1.0", "path": SHOWN, "match": "replaced"})
    );
    assert_eq!(json["settings"], json!({"from": "daemon"}));
}

#[test]
fn the_json_says_which_program_match_each_value_is() {
    for (matched, name) in [
        (ProgramMatch::Same, "same"),
        (ProgramMatch::Replaced, "replaced"),
        (ProgramMatch::Gone, "gone"),
        (ProgramMatch::Unknown, "unknown"),
    ] {
        let json = daemon_json(found(matched));
        assert_eq!(json["program"]["match"], name);
    }
}

#[test]
fn the_json_of_a_daemon_that_left_no_record_has_no_program() {
    assert_eq!(
        daemon_json(Record::None),
        json!({"state": "running", "pid": 4242, "started_at_micros": 10_000_000,
               "beat_at_micros": 100_000_000,
               "settings": {"from": "daemon"}})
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
