//! The settings of the removal of worktrees (`[worktrees]`,
//! `[worktrees.projects.<name>]`) and the schedule step that runs it: what the
//! file may write, the defaults, the merge by name and by field, what is
//! refused naming its key, and how it shows in `config show`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::error::Error;
use std::path::{Path, PathBuf};

use lanectl_core::app::settings::{
    ConfigValue, Layer, PartialProject, PartialSettings, SettingsError,
};
use lanectl_core::app::{Settings, SourcedSettings, config_show};
use lanectl_core::domain::cleanup::CleanMode;
use lanectl_core::domain::health::ScheduledReaction;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::worktree::{BranchName, ProjectName};
use lanectl_core::infra::{ConfigFile, Environment, Locations, read_layers};

fn secs(n: u64) -> Span {
    Span::from_secs(n)
}

fn name(raw: &str) -> ProjectName {
    ProjectName::new(raw).unwrap()
}

fn file_at(path: &Path) -> Locations {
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

const WEBAPP: &str = "[worktrees.projects.webapp]\nrepo = \"/repos/webapp\"\n";

#[tokio::test]
async fn a_project_with_only_a_repo_has_the_defaults_and_removes_nothing() {
    let sourced = settings_of(WEBAPP).await.unwrap();
    let worktrees = sourced.settings().trees();
    assert_eq!(worktrees.git(), Path::new("/usr/bin/git"));
    let project = worktrees.project(&name("webapp")).unwrap();
    assert_eq!(project.repo.as_str(), "/repos/webapp");
    assert_eq!(project.mode, CleanMode::DryRun);
    assert_eq!(project.terms.grace(), secs(900));
    assert!(project.terms.pushed());
    assert!(!project.terms.merged());
    assert_eq!(project.terms.idle(), None);
    assert_eq!(project.main_branch, None);
}

#[tokio::test]
async fn a_file_with_no_worktrees_has_no_project_and_shows_no_worktrees_key() {
    let sourced = settings_of("[timing]\ndaemon_tick = 30\n").await.unwrap();
    assert!(sourced.settings().trees().projects().is_empty());
    assert_eq!(sourced.settings().trees().git(), Path::new("/usr/bin/git"));
    assert!(
        sourced
            .entries()
            .iter()
            .all(|entry| !entry.key.starts_with("worktrees")),
        "an existing settings file lists what it listed"
    );
}

#[tokio::test]
async fn every_field_the_file_writes_is_read() {
    let text = "[worktrees]\ngit = \"/opt/git/bin/git\"\n\
        [worktrees.projects.webapp]\nrepo = \"/repos/webapp\"\nmode = \"on\"\ngrace = 60\n\
        pushed = false\nmerged = true\nidle = 86400\nmain_branch = \"trunk\"\n";
    let sourced = settings_of(text).await.unwrap();
    let worktrees = sourced.settings().trees();
    assert_eq!(worktrees.git(), Path::new("/opt/git/bin/git"));
    let project = worktrees.project(&name("webapp")).unwrap();
    assert_eq!(project.mode, CleanMode::On);
    assert_eq!(project.terms.grace(), secs(60));
    assert!(!project.terms.pushed());
    assert!(project.terms.merged());
    assert_eq!(project.terms.idle(), Some(secs(86_400)));
    assert_eq!(project.main_branch, Some(BranchName::new("trunk").unwrap()));
}

#[tokio::test]
async fn config_show_lists_the_git_and_every_field_of_every_project() {
    let text = "[worktrees.projects.webapp]\nrepo = \"/repos/webapp\"\nidle = 3600\n\
        main_branch = \"main\"\n[worktrees.projects.b]\nrepo = \"/repos/b\"\n";
    let sourced = settings_of(text).await.unwrap();
    let lines = config_show(&sourced, true);
    let find = |key: &str| {
        lines
            .iter()
            .find(|line| line.key == key)
            .map(|l| l.value.clone())
    };
    assert_eq!(
        find("worktrees.git"),
        Some(ConfigValue::Path(PathBuf::from("/usr/bin/git")))
    );
    assert_eq!(
        find("worktrees.projects.webapp.repo"),
        Some(ConfigValue::Path(PathBuf::from("/repos/webapp")))
    );
    assert_eq!(
        find("worktrees.projects.webapp.mode"),
        Some(ConfigValue::CleanMode(CleanMode::DryRun))
    );
    assert_eq!(
        find("worktrees.projects.webapp.grace"),
        Some(ConfigValue::Span(secs(900)))
    );
    assert_eq!(
        find("worktrees.projects.webapp.pushed"),
        Some(ConfigValue::Bool(true))
    );
    assert_eq!(
        find("worktrees.projects.webapp.merged"),
        Some(ConfigValue::Bool(false))
    );
    assert_eq!(
        find("worktrees.projects.webapp.idle"),
        Some(ConfigValue::Span(secs(3600)))
    );
    assert_eq!(
        find("worktrees.projects.webapp.main_branch"),
        Some(ConfigValue::Text("main".into()))
    );
    // `idle` and `main_branch` are listed only when written.
    assert_eq!(find("worktrees.projects.b.idle"), None);
    assert_eq!(find("worktrees.projects.b.main_branch"), None);
    assert!(find("worktrees.projects.b.repo").is_some());
}

#[tokio::test]
async fn layers_are_merged_by_project_and_by_field() {
    let file = read_file(
        "[worktrees.projects.a]\nrepo = \"/repos/a\"\ngrace = 60\n\
         [worktrees.projects.b]\nrepo = \"/repos/b\"\n",
    )
    .await
    .unwrap();
    let mut args = PartialSettings::default();
    args.trees.projects.insert(
        name("a"),
        PartialProject {
            mode: Some(CleanMode::On),
            ..PartialProject::default()
        },
    );
    let sourced = Settings::layered(file, PartialSettings::default(), args).unwrap();
    let a = sourced.settings().trees().project(&name("a")).unwrap();
    assert_eq!(a.mode, CleanMode::On, "the field the later layer wrote");
    assert_eq!(a.terms.grace(), secs(60), "the field it did not write");
    assert_eq!(a.repo.as_str(), "/repos/a");
    let b = sourced.settings().trees().project(&name("b")).unwrap();
    assert_eq!(b.mode, CleanMode::DryRun, "the other project is as it was");
    assert_eq!(
        sourced.layer_of("worktrees.projects.a.mode"),
        Some(Layer::Args)
    );
    assert_eq!(
        sourced.layer_of("worktrees.projects.a.grace"),
        Some(Layer::File)
    );
    assert_eq!(
        sourced.layer_of("worktrees.projects.b.mode"),
        Some(Layer::Default)
    );
}

#[tokio::test]
async fn what_is_refused_names_its_key() {
    let cases: [(&str, &str); 9] = [
        (
            "[worktrees.projects.a]\nmode = \"on\"\n",
            "worktrees.projects.a.repo",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"repo\"\n",
            "worktrees.projects.a.repo",
        ),
        (
            "[worktrees]\ngit = \"git\"\n[worktrees.projects.a]\nrepo = \"/r\"\n",
            "worktrees.git",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\n[worktrees.projects.b]\nrepo = \"/r\"\n",
            "worktrees.projects.b.repo",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\ngrace = 0\n",
            "worktrees.projects.a.grace",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\nidle = 0\n",
            "worktrees.projects.a.idle",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\npushed = false\n",
            "worktrees.projects.a",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\n[[health.schedule]]\nname = \"s\"\n\
             every = 60\ntimeout = 60\nrun = [{ do = \"worktrees\", project = \"b\" }]\n",
            "health.schedule[0].run[0].project",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\nmerged = true\nidle = 0\n",
            "worktrees.projects.a.idle",
        ),
    ];
    for (text, key) in cases {
        assert_eq!(refused_key(text).await, key, "{text}");
    }
}

#[tokio::test]
async fn what_the_file_reader_refuses_names_its_key() {
    let cases: [(&str, &str); 6] = [
        (
            "[worktrees.projects.\"a b\"]\nrepo = \"/r\"\n",
            "worktrees.projects.a b",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\nmain_branch = \"a..b\"\n",
            "worktrees.projects.a.main_branch",
        ),
        (
            "[worktrees.projects.a]\nrepo = \"/r\"\nmode = \"always\"\n",
            "worktrees.projects.a.mode",
        ),
        (
            "[health.disk]\nbelow = \"10GiB\"\nrecover_above = \"12GiB\"\n\
             on_alert = [{ do = \"worktrees\" }]\n",
            "health.disk.on_alert[0].do",
        ),
        (
            "[health.swap]\nabove = \"4GiB\"\nrecover_below = \"2GiB\"\n\
             on_alert = [{ do = \"worktrees\" }]\n",
            "health.swap.on_alert[0].do",
        ),
        (
            "[[health.schedule]]\nname = \"s\"\nevery = 60\ntimeout = 60\n\
             run = [{ do = \"clean\", project = \"a\" }]\n",
            "health.schedule[0].run[0].project",
        ),
    ];
    for (text, key) in cases {
        let refused = read_file(text).await.unwrap_err();
        assert!(refused.contains(key), "{text}: {refused}");
    }
}

#[tokio::test]
async fn a_schedule_runs_the_worktrees_of_every_project_or_of_one() {
    let text = format!(
        "{WEBAPP}[[health.schedule]]\nname = \"trees\"\nevery = 300\ntimeout = 120\n\
         when = \"quiet\"\nrun = [{{ do = \"worktrees\" }}, {{ do = \"worktrees\", project = \"webapp\" }}]\n"
    );
    let sourced = settings_of(&text).await.unwrap();
    let schedules = sourced.settings().health().schedules();
    assert_eq!(
        schedules[0].run(),
        [
            ScheduledReaction::Worktrees(None),
            ScheduledReaction::Worktrees(Some(name("webapp"))),
        ]
    );
}

#[tokio::test]
async fn a_name_a_gauge_cannot_have_is_not_a_project_name() {
    for bad in ["a b", "a.b", "", "caf\u{e9}"] {
        assert!(ProjectName::new(bad).is_err(), "{bad:?}");
    }
}
