//! The settings of the removal of worktrees: the `git` to run and the
//! projects whose worktrees may be removed.
//!
//! ```text
//!   [worktrees]
//!   git = "/usr/bin/git"          the git program (absolute); on macOS `/usr/bin/git` is a stub that
//!                                 offers to install the developer tools when they are not installed
//!   [worktrees.projects.<name>]
//!   repo        = "/abs/repo"     required, absolute
//!   mode        = "dry_run"       off | dry_run | on
//!   grace       = 900             seconds, longer than zero
//!   pushed      = true
//!   merged      = false
//!   idle        = 86400           seconds, longer than zero; not looked at unless written
//!   main_branch = "main"          what `merged` compares with; the main checkout's branch unless written
//! ```
//!
//! # Invariants
//!
//! - Nothing is removed by default: there is no project unless the file writes
//!   one, and a project's mode is `dry_run` unless written, so
//!   `lanectl worktrees` only says what it would remove until a project is
//!   written with `mode = "on"`. These settings are read from the settings
//!   file only (no environment variable, no command-line layer), and merged by
//!   name and by field: a layer that writes one field of a project leaves the
//!   others as they were.
//! - `git` and every `repo` are absolute paths. Two projects do not name the
//!   same repo text; two spellings that reach one repository are found when
//!   the removal runs (the later project is not run).
//! - The terms are checked by [`RemovalTerms::new`]: `grace` and `idle` are
//!   longer than zero and the terms ask for something besides the grace. A
//!   refusal names the key: `grace`, `idle`, or the project's table when no
//!   term is asked for.
//! - A project's name is checked by the one function that checks the name of a
//!   gauge, in the file reader.
//! - A schedule that names a project (`{ do = "worktrees", project = "x" }`)
//!   needs that project to be in the settings: the refusal names the key of the
//!   entry's `project` (see the health settings).
//! - `config show` lists `worktrees.git` (only when some layer wrote a
//!   `[worktrees]` key or a project, so a file with none reads as it did) and,
//!   for each project, `repo`, `mode`, `grace`, `pushed`, `merged`, and `idle`
//!   and `main_branch` when written.
//!
//! # Errors
//!
//! [`SettingsError::Invalid`] naming the key that is wrong.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::key::{ProjectField, WORKTREES_GIT, worktrees_project, worktrees_project_field};
use super::layered::{Stack, add, invalid};
use super::partial::PartialProject;
use super::{ConfigValue, SettingEntry, SettingsError};
use crate::domain::cleanup::CleanMode;
use crate::domain::time::Span;
use crate::domain::worktree::{
    BranchName, InvalidTerms, Project, ProjectName, RemovalTerms, RepoPath,
};

/// The git program when no layer writes one.
const DEFAULT_GIT: &str = "/usr/bin/git";

/// How long a worktree is left alone after it was made, when no layer says.
const DEFAULT_GRACE_SECS: u64 = 900;

/// What the removal of worktrees runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreesSettings {
    git: PathBuf,
    projects: Vec<Project>,
}

impl WorktreesSettings {
    /// The git program (an absolute path).
    pub fn git(&self) -> &Path {
        &self.git
    }

    /// The projects, in the order of their names. Empty when none was written.
    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// The project of that name.
    pub fn project(&self, name: &ProjectName) -> Option<&Project> {
        self.projects.iter().find(|project| project.name == *name)
    }

    /// The names of the projects.
    pub fn names(&self) -> BTreeSet<ProjectName> {
        self.projects.iter().map(|p| p.name.clone()).collect()
    }
}

/// The names of the projects that any layer wrote a table for.
fn written_projects(stack: &Stack<'_>) -> BTreeSet<ProjectName> {
    stack
        .partials()
        .flat_map(|p| p.trees.projects.keys().cloned())
        .collect()
}

/// What a layer wrote of the project `name`.
fn table<'a>(
    partial: &'a super::PartialSettings,
    name: &ProjectName,
) -> Option<&'a PartialProject> {
    partial.trees.projects.get(name)
}

/// An absolute path, or the refusal naming `key`.
fn absolute(path: &Path, key: &str) -> Result<(), SettingsError> {
    if path.is_absolute() && path.to_str().is_some() {
        Ok(())
    } else {
        Err(invalid(
            key.to_owned(),
            format!("{} is not an absolute path", path.display()),
        ))
    }
}

/// Puts the `worktrees` keys of the layers together.
pub(super) fn merge_worktrees(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<WorktreesSettings, SettingsError> {
    let git = stack.pick(PathBuf::from(DEFAULT_GIT), |p| p.trees.git.clone());
    absolute(&git.value, WORKTREES_GIT)?;
    // Like a rule's table, the key is there only when a layer wrote the
    // section: with no `[worktrees]` written, `config show` reads as it did
    // before worktrees.
    if stack
        .partials()
        .any(|p| p.trees.git.is_some() || !p.trees.projects.is_empty())
    {
        add(
            entries,
            WORKTREES_GIT.into(),
            ConfigValue::Path(git.value.clone()),
            git.layer,
        );
    }
    let mut projects: Vec<Project> = Vec::new();
    // The repo text of each project, with the key it was written at: two
    // projects naming one text are refused.
    let mut repos: BTreeMap<String, String> = BTreeMap::new();
    for name in written_projects(stack) {
        let project = merge_project(stack, entries, &name)?;
        let repo_key = worktrees_project_field(&name, ProjectField::Repo);
        if let Some(first) = repos.get(project.repo.as_str()) {
            return Err(invalid(
                repo_key,
                format!(
                    "{:?} is the repo of {first} too; two projects cannot name the same repo",
                    project.repo.as_str()
                ),
            ));
        }
        repos.insert(project.repo.as_str().to_owned(), worktrees_project(&name));
        projects.push(project);
    }
    Ok(WorktreesSettings {
        git: git.value,
        projects,
    })
}

/// One project: its fields picked across the layers, checked and listed.
fn merge_project(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
    name: &ProjectName,
) -> Result<Project, SettingsError> {
    let key = |field| worktrees_project_field(name, field);
    let repo = stack.pick_opt(None, |p| table(p, name).and_then(|t| t.repo.clone()));
    let Some(repo_path) = repo.value.clone() else {
        return Err(invalid(
            key(ProjectField::Repo),
            "a project needs the repo whose worktrees it removes",
        ));
    };
    absolute(&repo_path, &key(ProjectField::Repo))?;
    let repo_text = repo_path
        .to_str()
        .ok_or_else(|| invalid(key(ProjectField::Repo), "the path is not UTF-8 text"))?;
    let repo_checked = RepoPath::new(repo_text)
        .map_err(|error| invalid(key(ProjectField::Repo), error.to_string()))?;
    let mode = stack.pick(CleanMode::DryRun, |p| table(p, name).and_then(|t| t.mode));
    let grace = stack.pick(Span::from_secs(DEFAULT_GRACE_SECS), |p| {
        table(p, name).and_then(|t| t.grace)
    });
    let pushed = stack.pick(true, |p| table(p, name).and_then(|t| t.pushed));
    let merged = stack.pick(false, |p| table(p, name).and_then(|t| t.merged));
    let idle = stack.pick_opt(None, |p| table(p, name).and_then(|t| t.idle));
    let main_branch: crate::app::settings::Sourced<Option<BranchName>> =
        stack.pick_opt(None, |p| table(p, name).and_then(|t| t.main_branch.clone()));
    let terms = RemovalTerms::new(grace.value, idle.value, pushed.value, merged.value).map_err(
        |error| {
            let at = match error {
                InvalidTerms::NoGrace => key(ProjectField::Grace),
                InvalidTerms::NoIdle => key(ProjectField::Idle),
                InvalidTerms::NoTerm => worktrees_project(name),
            };
            invalid(at, error.to_string())
        },
    )?;
    add(
        entries,
        key(ProjectField::Repo),
        ConfigValue::Path(repo_path),
        repo.layer,
    );
    add(
        entries,
        key(ProjectField::Mode),
        ConfigValue::CleanMode(mode.value),
        mode.layer,
    );
    add(
        entries,
        key(ProjectField::Grace),
        ConfigValue::Span(grace.value),
        grace.layer,
    );
    add(
        entries,
        key(ProjectField::Pushed),
        ConfigValue::Bool(pushed.value),
        pushed.layer,
    );
    add(
        entries,
        key(ProjectField::Merged),
        ConfigValue::Bool(merged.value),
        merged.layer,
    );
    if let Some(span) = idle.value {
        add(
            entries,
            key(ProjectField::Idle),
            ConfigValue::Span(span),
            idle.layer,
        );
    }
    if let Some(branch) = &main_branch.value {
        add(
            entries,
            key(ProjectField::MainBranch),
            ConfigValue::Text(branch.as_str().to_owned()),
            main_branch.layer,
        );
    }
    Ok(Project {
        name: name.clone(),
        repo: repo_checked,
        mode: mode.value,
        terms,
        main_branch: main_branch.value,
    })
}
