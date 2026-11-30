//! The push rules of the settings as the command line shows them in `config
//! show`, and the event of a push that failed in `log`.

use lanectl::app::ConfigLine;
use lanectl::app::LogReport;
use lanectl::app::settings::ConfigValue;
use lanectl::domain::history::LogKind;
use lanectl::domain::history::{LogLine, WatchLine};
use lanectl::domain::ids::PushName;
use lanectl::domain::inbox::{PushRule, PushedKind};
use lanectl::domain::job::{ChildExit, CommandLine, SpawnFailure};
use lanectl::domain::time::Span;
use lanectl::domain::watch::{PushFailure, Seq, WatchEvent};
use serde_json::json;

use super::dto::to_json;
use super::exit::CliOutcome;
use super::testkit;
use super::text::stdout_text;

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn tell_agents() -> PushRule {
    PushRule::new(
        PushName::new("tell-agents").unwrap(),
        vec![
            PushedKind::new(LogKind::parse("worktree_removed").unwrap()).unwrap(),
            PushedKind::new(LogKind::parse("workspace_kept").unwrap()).unwrap(),
        ],
        CommandLine::new("/abs/path/notify", vec!["--quiet".to_owned()]),
        Span::from_secs(20),
    )
    .unwrap()
}

#[test]
fn config_show_writes_a_push_rule_as_the_file_does() {
    let outcome = CliOutcome::ConfigShow(vec![ConfigLine {
        key: "notify.push".into(),
        value: ConfigValue::Pushes(vec![tell_agents()]),
        layer: None,
    }]);

    assert_eq!(
        stdout_text(&outcome),
        "notify.push = [{ name = \"tell-agents\", \
         kinds = [\"worktree_removed\", \"workspace_kept\"], \
         argv = [\"/abs/path/notify\", \"--quiet\"], timeout = 20 }]\n"
    );
    assert_eq!(
        json_of(&outcome)["settings"][0]["value"],
        json!([{
            "name": "tell-agents",
            "kinds": ["worktree_removed", "workspace_kept"],
            "argv": ["/abs/path/notify", "--quiet"],
            "timeout": 20.0,
        }])
    );
}

#[test]
fn config_show_writes_the_two_lengths() {
    let outcome = CliOutcome::ConfigShow(vec![
        ConfigLine {
            key: "notify.every".into(),
            value: ConfigValue::Span(Span::from_secs(5)),
            layer: None,
        },
        ConfigLine {
            key: "notify.lookback".into(),
            value: ConfigValue::Span(Span::from_secs(604_800)),
            layer: None,
        },
    ]);

    assert_eq!(
        stdout_text(&outcome),
        "notify.every = 5s\nnotify.lookback = 604800s\n"
    );
}

#[test]
fn log_names_the_rule_and_the_event_of_a_push_that_failed_in_text_and_in_json() {
    let failed = WatchEvent::PushFailed {
        at: testkit::at(30),
        seq: Seq::new(7),
        rule: PushName::new("tell-agents").unwrap(),
        why: PushFailure::NotStarted(SpawnFailure::NotFound),
    };
    let report = LogReport {
        lines: vec![LogLine::Watch(WatchLine::new(Seq::new(8), failed))],
    };
    let outcome = CliOutcome::Log(report);

    let text = stdout_text(&outcome);
    assert!(text.contains("push_failed"), "{text}");
    assert!(text.contains("tell-agents: event 7, not started"), "{text}");
    let json = json_of(&outcome);
    assert_eq!(json["lines"][0]["kind"], "push_failed");
    assert_eq!(json["lines"][0]["seq"], 8);
    assert_eq!(json["lines"][0]["to"], json!([]));
    let _ = ChildExit::Exited(0);
}
