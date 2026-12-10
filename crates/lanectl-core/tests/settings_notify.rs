//! The settings of telling owners and pushing events (`[notify]` and
//! `[[notify.push]]`): what the file may write, what is refused naming its key
//! (`notify.lookback` among them: it went with the inbox), and how it shows in
//! `config show`.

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
use lanectl_core::domain::time::Span;
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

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

/// The key the file reader names when it refuses the text.
async fn unread_key(text: &str) -> String {
    read_file(text).await.expect_err("the file was read")
}

const RULE: &str = "[[notify.push]]\n\
    name = \"tell-agents\"\n\
    kinds = [\"space_removed\"]\n\
    argv = [\"/abs/path/to/notify-agent\", \"--quiet\"]\n\
    timeout = 20\n";

// ── what is written ────────────────────────────────────────────────────────

#[tokio::test]
async fn without_a_table_the_loop_runs_every_five_seconds_and_pushes_nothing() {
    let sourced = settings_of("").await.unwrap();

    let notify = sourced.settings().notify();
    assert_eq!(notify.every(), secs(5));
    assert!(notify.push().all().is_empty());
    assert_eq!(sourced.layer_of("notify.lookback"), None);
    assert_eq!(sourced.layer_of("notify.every"), Some(Layer::Default));
    assert_eq!(
        sourced.layer_of("notify.push"),
        None,
        "listed only when written"
    );
}

#[tokio::test]
async fn the_file_writes_the_interval_and_the_rules() {
    let text = format!("[notify]\nevery = 0.5\n{RULE}");
    let sourced = settings_of(&text).await.unwrap();

    let notify = sourced.settings().notify();
    assert_eq!(notify.every(), Span::from_micros(500_000));
    let rules = notify.push().all();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name().as_str(), "tell-agents");
    assert_eq!(rules[0].kinds()[0].log_kind().name(), "space_removed");
    assert_eq!(rules[0].argv().program(), "/abs/path/to/notify-agent");
    assert_eq!(rules[0].argv().args(), ["--quiet"]);
    assert_eq!(rules[0].timeout(), secs(20));
    assert_eq!(sourced.layer_of("notify.every"), Some(Layer::File));
    assert_eq!(sourced.layer_of("notify.push"), Some(Layer::File));
}

#[tokio::test]
async fn the_time_limit_is_thirty_seconds_unless_written_and_the_rules_keep_their_order() {
    let sourced = settings_of(
        "[[notify.push]]\nname = \"b\"\nkinds = [\"space_reclaimed\", \"space_removed\"]\nargv = [\"/abs/b\"]\n\
         [[notify.push]]\nname = \"a\"\nkinds = [\"space_removed\"]\nargv = [\"/abs/a\"]\n",
    )
    .await
    .unwrap();

    let rules = sourced.settings().notify().push().all();
    let names: Vec<&str> = rules.iter().map(|rule| rule.name().as_str()).collect();
    assert_eq!(names, ["b", "a"], "as written, not sorted");
    assert_eq!(rules[0].timeout(), secs(30));
    assert_eq!(rules[0].kinds().len(), 2);
}

#[tokio::test]
async fn config_show_lists_the_interval_and_the_rules() {
    let text = format!("[notify]\nevery = 2\n{RULE}");
    let sourced = settings_of(&text).await.unwrap();

    let lines = config_show(&sourced, true);
    let find = |key: &str| {
        lines
            .iter()
            .find(|line| line.key == key)
            .unwrap_or_else(|| panic!("{key} is not shown"))
    };
    assert!(lines.iter().all(|line| line.key != "notify.lookback"));
    assert_eq!(find("notify.every").value, ConfigValue::Span(secs(2)));
    let ConfigValue::Pushes(rules) = &find("notify.push").value else {
        panic!("not the rules: {:?}", find("notify.push"));
    };
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name().as_str(), "tell-agents");
}

// ── what is refused ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_length_of_zero_is_refused_naming_its_key() {
    assert_eq!(refused_key("[notify]\nevery = 0\n").await, "notify.every");
    assert_eq!(
        refused_key(&RULE.replace("timeout = 20", "timeout = 0")).await,
        "notify.push[0].timeout"
    );
}

#[tokio::test]
async fn a_rule_that_lacks_a_field_is_refused_naming_its_key() {
    let without = |line: &str| RULE.replace(line, "");
    assert!(
        unread_key(&without("name = \"tell-agents\"\n"))
            .await
            .contains("notify.push[0].name")
    );
    assert!(
        unread_key(&without("kinds = [\"space_removed\"]\n"))
            .await
            .contains("notify.push[0].kinds")
    );
    assert!(
        unread_key(&without(
            "argv = [\"/abs/path/to/notify-agent\", \"--quiet\"]\n"
        ))
        .await
        .contains("notify.push[0].argv")
    );
}

#[tokio::test]
async fn a_name_that_an_earlier_entry_has_is_refused_naming_the_later_entry() {
    let text = format!("{RULE}{RULE}");
    assert_eq!(refused_key(&text).await, "notify.push[1].name");
}

#[tokio::test]
async fn a_rule_with_no_kind_is_refused() {
    let text = RULE.replace("[\"space_removed\"]", "[]");
    assert_eq!(refused_key(&text).await, "notify.push[0].kinds");
}

#[tokio::test]
async fn a_kind_that_is_unknown_a_job_kind_or_cannot_be_pushed_is_refused_naming_kinds() {
    let kinds = |kind: &str| RULE.replace("space_removed", kind);
    // The kinds of the keeps and of the removal of worktrees are gone with
    // them: a rule that names one is refused as one that names no kind.
    for unknown in ["no_such_kind", "worktree_removed", "workspace_kept"] {
        assert!(
            unread_key(&kinds(unknown))
                .await
                .contains("notify.push[0].kinds"),
            "{unknown}"
        );
    }
    for refused in [
        "job_queued",
        "daemon_started",
        "daemon_stopped",
        "push_failed",
    ] {
        assert_eq!(
            refused_key(&kinds(refused)).await,
            "notify.push[0].kinds",
            "{refused}"
        );
    }
}

#[tokio::test]
async fn a_program_that_is_not_an_absolute_path_is_refused() {
    let text = RULE.replace("/abs/path/to/notify-agent", "notify-agent");
    assert_eq!(refused_key(&text).await, "notify.push[0].argv");
    let empty = RULE.replace(
        "argv = [\"/abs/path/to/notify-agent\", \"--quiet\"]",
        "argv = []",
    );
    assert_eq!(refused_key(&empty).await, "notify.push[0].argv");
}

#[tokio::test]
async fn a_key_the_table_does_not_have_is_refused() {
    assert!(
        unread_key("[notify]\nsometimes = 1\n")
            .await
            .contains("sometimes")
    );
    let text = format!("{RULE}stdin = true\n");
    assert!(unread_key(&text).await.contains("stdin"));
}

#[tokio::test]
async fn the_lookback_of_the_inbox_is_refused_as_removed() {
    let said = read_file("[notify]\nlookback = 3600\n")
        .await
        .expect_err("the file was read");
    assert!(said.contains("notify.lookback: was removed"), "{said}");
    assert!(said.contains("nothing replaced it"), "{said}");
}
