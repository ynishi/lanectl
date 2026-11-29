//! The JSON of `worktrees`: the same content as the text, from typed values.
//!
//! ```text
//!   { "outcome": "worktrees",
//!     "projects": [ { "project": "webapp", "repo": "/abs/repo", "mode": "dry_run",
//!                     "state": "listed" | "off" | "unreadable" | "same_repo",
//!                     "worktrees": [ { "path": .., "branch": .., "verdict": "would_remove" | "removed" | "kept" | "refused",
//!                                      "reason": .., "unplaced": n } ] } ],
//!     "cancelled": true }                                  (only when a signal cancelled it)
//! ```

use lanectl::app::{
    CleanEnd, ProjectOutcome, ProjectReport, WorktreeEntry, WorktreeReport, WorktreeVerdict,
};
use lanectl::domain::cleanup::Keeps;
use lanectl::domain::queue::InUse;
use lanectl::domain::worktree::{Doubt, Fact, InsideDoubt, Shield, UnmetTerm, WhyKept};
use serde::Serialize;

use super::keep::KeepDto;

/// What a doubt was about, as a tag.
#[derive(Debug, Serialize)]
#[serde(tag = "doubt", rename_all = "snake_case")]
pub(super) enum DoubtDto {
    Key,
    Store,
    Own,
    Keep { keep: KeepDto },
    KeepsUnclear,
    ProcessTable,
    ProcessOwners,
    ProcessesUnplaced { count: usize },
    Inner,
    InnerTimedOut,
    InnerCancelled,
    HoldShort,
    InsideChanged,
    Fact { fact: &'static str },
}

impl DoubtDto {
    fn of(doubt: &Doubt, keeps: &Keeps) -> Self {
        match doubt {
            Doubt::Key => Self::Key,
            Doubt::Store => Self::Store,
            Doubt::Own => Self::Own,
            Doubt::Keep(reference) => Self::Keep {
                keep: KeepDto::named(reference, keeps),
            },
            Doubt::KeepsUnclear => Self::KeepsUnclear,
            Doubt::Processes(InsideDoubt::Listing) => Self::ProcessTable,
            Doubt::Processes(InsideDoubt::Owners) => Self::ProcessOwners,
            Doubt::Processes(InsideDoubt::Unplaced(own)) => {
                Self::ProcessesUnplaced { count: own.len() }
            }
            Doubt::Inner => Self::Inner,
            Doubt::InnerTimedOut => Self::InnerTimedOut,
            Doubt::InnerCancelled => Self::InnerCancelled,
            Doubt::HoldShort => Self::HoldShort,
            Doubt::InsideChanged => Self::InsideChanged,
            Doubt::Fact(fact) => Self::Fact {
                fact: fact_name(*fact),
            },
        }
    }
}

fn fact_name(fact: Fact) -> &'static str {
    match fact {
        Fact::Born => "born",
        Fact::Changes => "changes",
        Fact::Unpushed => "unpushed",
        Fact::Unreferenced => "unreferenced",
        Fact::Merged => "merged",
        Fact::Operation => "operation",
        Fact::Submodules => "submodules",
        Fact::LastTouch => "last_touch",
    }
}

/// Why a worktree was kept, as a tag. A reason that names a keep carries it.
#[derive(Debug, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub(super) enum ReasonDto {
    MainCheckout,
    Prunable,
    Locked,
    HoldsWorkTree { count: u32 },
    Unreferenced { commits: u32 },
    Operation { operation: &'static str },
    Submodules,
    Dirty,
    Kept { keep: KeepDto },
    KeptInside { keep: KeepDto },
    ProcessInside { count: u32 },
    InUse { why: &'static str },
    Unknown { about: DoubtDto },
    Fresh { until_micros: i64 },
    Unpushed { commits: u32 },
    Unmerged,
    Active { until_micros: i64 },
}

impl ReasonDto {
    fn of(why: &WhyKept, keeps: &Keeps) -> Self {
        match why {
            WhyKept::Shield(shield) => match shield {
                Shield::MainCheckout => Self::MainCheckout,
                Shield::Prunable => Self::Prunable,
                Shield::Locked => Self::Locked,
                Shield::HoldsWorkTree { count } => Self::HoldsWorkTree { count: *count },
                Shield::Unreferenced { commits } => Self::Unreferenced { commits: *commits },
                Shield::Operation(kind) => Self::Operation {
                    operation: kind.name(),
                },
                Shield::Submodules => Self::Submodules,
                Shield::Dirty => Self::Dirty,
                Shield::Kept(reference) => Self::Kept {
                    keep: KeepDto::named(reference, keeps),
                },
                Shield::KeptInside(reference) => Self::KeptInside {
                    keep: KeepDto::named(reference, keeps),
                },
                Shield::ProcessInside { count } => Self::ProcessInside { count: *count },
                Shield::InUse(in_use) => Self::InUse {
                    why: match in_use {
                        InUse::Leased => "leased",
                        InUse::Waiting => "waiting",
                        InUse::AlreadyHeld => "already_held",
                    },
                },
                Shield::Unknown(doubt) => Self::Unknown {
                    about: DoubtDto::of(doubt, keeps),
                },
            },
            WhyKept::Term(UnmetTerm::Fresh { until }) => Self::Fresh {
                until_micros: until.as_micros(),
            },
            WhyKept::Term(UnmetTerm::Unpushed { commits }) => Self::Unpushed { commits: *commits },
            WhyKept::Term(UnmetTerm::Unmerged) => Self::Unmerged,
            WhyKept::Term(UnmetTerm::Active { until }) => Self::Active {
                until_micros: until.as_micros(),
            },
        }
    }
}

/// What every worktree says of itself.
#[derive(Debug, Serialize)]
pub(super) struct SeenDto {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    /// Processes that could not be placed and were not counted; only when not
    /// zero.
    #[serde(skip_serializing_if = "is_zero")]
    unplaced: u32,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl From<&WorktreeEntry> for SeenDto {
    fn from(entry: &WorktreeEntry) -> Self {
        Self {
            path: entry.shown.clone(),
            branch: entry.branch.as_ref().map(ToString::to_string),
            unplaced: entry.unplaced,
        }
    }
}

/// One worktree, by what became of it; a variant has only its own fields.
#[derive(Debug, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub(super) enum WorktreeDto {
    WouldRemove {
        #[serde(flatten)]
        seen: SeenDto,
    },
    Removed {
        #[serde(flatten)]
        seen: SeenDto,
    },
    Kept {
        #[serde(flatten)]
        seen: SeenDto,
        #[serde(flatten)]
        reason: ReasonDto,
    },
    Refused {
        #[serde(flatten)]
        seen: SeenDto,
        /// What git said.
        git_said: String,
    },
}

impl WorktreeDto {
    fn of(entry: &WorktreeEntry, project: &ProjectReport) -> Self {
        let seen = SeenDto::from(entry);
        match &entry.verdict {
            WorktreeVerdict::WouldRemove => Self::WouldRemove { seen },
            WorktreeVerdict::Removed => Self::Removed { seen },
            WorktreeVerdict::Kept(why) => Self::Kept {
                seen,
                reason: ReasonDto::of(why, &project.keeps),
            },
            WorktreeVerdict::Refused(said) => Self::Refused {
                seen,
                git_said: said.clone(),
            },
        }
    }
}

/// What every project says of itself.
#[derive(Debug, Serialize)]
pub(super) struct HeadDto {
    project: String,
    repo: String,
    mode: &'static str,
}

/// One project, by what became of it; a variant has only its own fields.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum ProjectDto {
    Off {
        #[serde(flatten)]
        head: HeadDto,
    },
    Unreadable {
        #[serde(flatten)]
        head: HeadDto,
        /// Why the listing failed.
        unreadable: String,
    },
    SameRepo {
        #[serde(flatten)]
        head: HeadDto,
        /// The project whose repository this one names too.
        same_as: String,
    },
    Listed {
        #[serde(flatten)]
        head: HeadDto,
        worktrees: Vec<WorktreeDto>,
    },
}

impl From<&ProjectReport> for ProjectDto {
    fn from(report: &ProjectReport) -> Self {
        let head = HeadDto {
            project: report.project.to_string(),
            repo: report.repo.to_string(),
            mode: report.mode.name(),
        };
        match &report.outcome {
            ProjectOutcome::Off => Self::Off { head },
            ProjectOutcome::Unreadable(words) => Self::Unreadable {
                head,
                unreadable: words.clone(),
            },
            ProjectOutcome::SameRepo(earlier) => Self::SameRepo {
                head,
                same_as: earlier.to_string(),
            },
            ProjectOutcome::Listed(entries) => Self::Listed {
                head,
                worktrees: entries
                    .iter()
                    .map(|entry| WorktreeDto::of(entry, report))
                    .collect(),
            },
        }
    }
}

/// The JSON of `worktrees`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum WorktreesDto {
    Worktrees {
        projects: Vec<ProjectDto>,
        /// Only there when a signal cancelled the run.
        #[serde(skip_serializing_if = "Option::is_none")]
        cancelled: Option<bool>,
    },
}

impl From<&WorktreeReport> for WorktreesDto {
    fn from(report: &WorktreeReport) -> Self {
        Self::Worktrees {
            projects: report.projects.iter().map(ProjectDto::from).collect(),
            cancelled: match report.end {
                CleanEnd::Finished => None,
                CleanEnd::Cancelled => Some(true),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::domain::cleanup::CleanMode;
    use lanectl::domain::worktree::{BranchName, ProjectName, RepoPath};
    use serde_json::{Value, json};

    fn project(outcome: ProjectOutcome) -> ProjectReport {
        ProjectReport {
            project: ProjectName::new("webapp").unwrap(),
            repo: RepoPath::new("/abs/repo").unwrap(),
            mode: CleanMode::DryRun,
            outcome,
            keeps: Keeps::default(),
        }
    }

    fn entry(verdict: WorktreeVerdict, unplaced: u32) -> WorktreeEntry {
        WorktreeEntry {
            shown: "/abs/wt/a".to_owned(),
            branch: Some(BranchName::new("feat/a").unwrap()),
            verdict,
            unplaced,
        }
    }

    fn json_of(report: &ProjectReport) -> Value {
        serde_json::to_value(ProjectDto::from(report)).unwrap()
    }

    #[test]
    fn a_project_is_one_variant_tagged_by_its_state_with_only_its_own_fields() {
        let head = |state: &str| json!({"state": state, "project": "webapp", "repo": "/abs/repo", "mode": "dry_run"});
        let with = |state: &str, extra: Value| {
            let mut value = head(state);
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            value
        };
        assert_eq!(json_of(&project(ProjectOutcome::Off)), head("off"));
        assert_eq!(
            json_of(&project(ProjectOutcome::Unreadable("git failed".into()))),
            with("unreadable", json!({"unreadable": "git failed"}))
        );
        assert_eq!(
            json_of(&project(ProjectOutcome::SameRepo(
                ProjectName::new("first").unwrap()
            ))),
            with("same_repo", json!({"same_as": "first"}))
        );
        assert_eq!(
            json_of(&project(ProjectOutcome::Listed(Vec::new()))),
            with("listed", json!({"worktrees": []}))
        );
    }

    #[test]
    fn a_worktree_is_one_variant_tagged_by_its_verdict_with_only_its_own_fields() {
        let listed = |verdict: WorktreeVerdict, unplaced: u32| {
            let value = json_of(&project(ProjectOutcome::Listed(vec![entry(
                verdict, unplaced,
            )])));
            value["worktrees"][0].clone()
        };
        assert_eq!(
            listed(WorktreeVerdict::WouldRemove, 0),
            json!({"verdict": "would_remove", "path": "/abs/wt/a", "branch": "feat/a"})
        );
        assert_eq!(
            listed(WorktreeVerdict::Removed, 2),
            json!({"verdict": "removed", "path": "/abs/wt/a", "branch": "feat/a", "unplaced": 2})
        );
        assert_eq!(
            listed(
                WorktreeVerdict::Refused("contains modified files".into()),
                0
            ),
            json!({"verdict": "refused", "path": "/abs/wt/a", "branch": "feat/a",
                   "git_said": "contains modified files"})
        );
        assert_eq!(
            listed(WorktreeVerdict::Kept(WhyKept::Shield(Shield::Dirty)), 0),
            json!({"verdict": "kept", "path": "/abs/wt/a", "branch": "feat/a", "reason": "dirty"})
        );
        assert_eq!(
            listed(
                WorktreeVerdict::Kept(WhyKept::Term(UnmetTerm::Unpushed { commits: 3 })),
                0
            ),
            json!({"verdict": "kept", "path": "/abs/wt/a", "branch": "feat/a",
                   "reason": "unpushed", "commits": 3})
        );
    }
}
