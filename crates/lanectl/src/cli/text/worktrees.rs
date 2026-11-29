//! The words of `worktrees`: one line for each worktree of each project, with
//! the reason in plain words.
//!
//! ```text
//!   project webapp (/abs/path/to/repo), mode dry_run
//!     would remove /abs/wt/feature-a (branch feat/a)
//!     kept /abs/wt/feature-b: a keep of "agent-7" covers it
//!     kept /abs/wt/feature-c: 2 commits are on no remote
//!     kept /abs/wt/feature-d: made too recently, kept until 2026-11-29T10:31:00Z
//!     kept /abs/wt/feature-e: 1 process has its working directory inside it
//!     kept /abs/wt/feature-f: another work tree is inside it
//!   would remove 1 worktree
//! ```
//!
//! # Invariants
//!
//! - Every reason is one sentence in words the settings use, and every time is
//!   UTC with a `Z`, as the other commands write it.
//! - A worktree some of whose processes could not be placed says how many
//!   (`; 3 processes could not be placed`), only when it is not zero.
//! - The last line says what would be removed and what was removed, and says
//!   so only when there is some; a run that has nothing to remove says
//!   `nothing to remove`.

use lanectl::app::{ProjectOutcome, ProjectReport, WorktreeEntry, WorktreeReport, WorktreeVerdict};
use lanectl::domain::cleanup::{KeepLookup, KeepRef, Keeps};
use lanectl::domain::queue::InUse;
use lanectl::domain::worktree::{Doubt, InsideDoubt, Shield, UnmetTerm, WhyKept};

use super::utc;

/// The text of a report.
pub(super) fn worktrees_text(report: &WorktreeReport) -> String {
    if report.projects.is_empty() {
        return "no project is written under [worktrees.projects]\n".to_owned();
    }
    let mut text = String::new();
    let (mut would, mut removed) = (0usize, 0usize);
    for project in &report.projects {
        text.push_str(&format!(
            "project {} ({}), mode {}\n",
            project.project,
            project.repo,
            project.mode.name()
        ));
        match &project.outcome {
            ProjectOutcome::Off => text.push_str("  not looked at: the mode is off\n"),
            ProjectOutcome::Unreadable(words) => {
                text.push_str(&format!("  its worktrees could not be listed: {words}\n"));
            }
            ProjectOutcome::SameRepo(earlier) => text.push_str(&format!(
                "  the same repository as project {earlier}: not looked at again\n"
            )),
            ProjectOutcome::Listed(entries) => {
                for entry in entries {
                    match entry.verdict {
                        WorktreeVerdict::WouldRemove => would += 1,
                        WorktreeVerdict::Removed => removed += 1,
                        WorktreeVerdict::Kept(_) | WorktreeVerdict::Refused(_) => {}
                    }
                    text.push_str(&entry_line(entry, project));
                    text.push('\n');
                }
            }
        }
    }
    let mut said = false;
    if would > 0 {
        text.push_str(&format!("would remove {would} {}\n", worktrees(would)));
        said = true;
    }
    if removed > 0 {
        text.push_str(&format!("removed {removed} {}\n", worktrees(removed)));
        said = true;
    }
    if !said {
        text.push_str("nothing to remove\n");
    }
    text
}

fn worktrees(count: usize) -> &'static str {
    if count == 1 { "worktree" } else { "worktrees" }
}

fn processes(count: impl Into<u64>) -> String {
    let count = count.into();
    if count == 1 {
        "1 process".to_owned()
    } else {
        format!("{count} processes")
    }
}

fn commits(count: u32) -> String {
    if count == 1 {
        "1 commit".to_owned()
    } else {
        format!("{count} commits")
    }
}

/// One worktree as a line.
fn entry_line(entry: &WorktreeEntry, project: &ProjectReport) -> String {
    let branch = entry
        .branch
        .as_ref()
        .map_or_else(String::new, |branch| format!(" (branch {branch})"));
    let mut line = match &entry.verdict {
        WorktreeVerdict::WouldRemove => format!("  would remove {}{branch}", entry.shown),
        WorktreeVerdict::Removed => format!("  removed {}{branch}", entry.shown),
        WorktreeVerdict::Kept(why) => {
            format!("  kept {}: {}", entry.shown, why_text(why, &project.keeps))
        }
        WorktreeVerdict::Refused(said) => format!("  kept {}: {said}", entry.shown),
    };
    if entry.unplaced > 0 {
        line.push_str(&format!(
            "; {} could not be placed",
            processes(entry.unplaced)
        ));
    }
    line
}

/// Why a worktree was kept, in words.
fn why_text(why: &WhyKept, keeps: &Keeps) -> String {
    match why {
        WhyKept::Shield(shield) => shield_text(shield, keeps),
        WhyKept::Term(UnmetTerm::Fresh { until }) => {
            format!("made too recently, kept until {}", utc(*until))
        }
        WhyKept::Term(UnmetTerm::Unpushed { commits: count }) => {
            format!("{} are on no remote", commits(*count))
        }
        WhyKept::Term(UnmetTerm::Unmerged) => "it is not merged into the main branch".to_owned(),
        WhyKept::Term(UnmetTerm::Active { until }) => {
            format!("touched too recently, kept until {}", utc(*until))
        }
    }
}

/// A keep, in words: `how` says whether it covers the worktree or lies inside it.
fn keep_text(reference: &KeepRef, keeps: &Keeps, how: &str) -> String {
    match keeps.find(reference) {
        KeepLookup::Found(keep) => match keep.owner() {
            Some(owner) => format!("a keep of \"{owner}\" {how} it"),
            None => format!("a keep in the settings ({}) {how} it", keep.path()),
        },
        KeepLookup::Unlisted(KeepRef::Settings(path)) => {
            format!("a keep in the settings ({path}) {how} it")
        }
        KeepLookup::Unlisted(KeepRef::Declared(id)) => format!("the keep {id} {how} it"),
    }
}

fn shield_text(shield: &Shield, keeps: &Keeps) -> String {
    match shield {
        Shield::MainCheckout => "it is the main checkout".to_owned(),
        Shield::Prunable => "git says it can be pruned".to_owned(),
        Shield::Locked => "git says it is locked".to_owned(),
        Shield::HoldsWorkTree { count: 1 } => "another work tree is inside it".to_owned(),
        Shield::HoldsWorkTree { count } => format!("{count} other work trees are inside it"),
        Shield::Unreferenced { commits: count } => format!(
            "{} are on no branch, tag or remote and would be lost",
            commits(*count)
        ),
        Shield::Operation(kind) => format!("a {} is in progress", kind.name()),
        Shield::Submodules => "it has submodules".to_owned(),
        Shield::Dirty => "it has changes or files git does not track".to_owned(),
        Shield::Kept(reference) => keep_text(reference, keeps, "covers"),
        Shield::KeptInside(reference) => keep_text(reference, keeps, "lies inside"),
        Shield::ProcessInside { count } => format!(
            "{} {} their working directory inside it",
            processes(*count),
            if *count == 1 { "has" } else { "have" }
        ),
        Shield::InUse(InUse::Leased) => "a job holds a slot in it".to_owned(),
        Shield::InUse(InUse::Waiting) => "a job waits to run in it".to_owned(),
        Shield::InUse(InUse::AlreadyHeld) => "another cleaning holds it".to_owned(),
        Shield::Unknown(doubt) => format!("could not be read: {}", doubt_text(doubt)),
    }
}

fn doubt_text(doubt: &Doubt) -> String {
    match doubt {
        Doubt::Key => "its path could not be made a key".to_owned(),
        Doubt::Store => "the store could not be read".to_owned(),
        Doubt::Own => "the process lanectl runs as could not be read".to_owned(),
        Doubt::Keep(_) => "whether a keep covers it".to_owned(),
        Doubt::KeepsUnclear => "what the keeps say of it".to_owned(),
        Doubt::Processes(InsideDoubt::Listing) => {
            "the process table could not be listed".to_owned()
        }
        Doubt::Processes(InsideDoubt::Owners) => {
            "whose processes are whose could not be told".to_owned()
        }
        Doubt::Processes(InsideDoubt::Unplaced(own)) => {
            format!(
                "{} of yours could not be placed",
                processes(own.len() as u64)
            )
        }
        Doubt::Inner => "not every directory in it could be looked into".to_owned(),
        Doubt::InnerTimedOut => "the look for another work tree in it ran out of time".to_owned(),
        Doubt::InnerCancelled => "the look for another work tree in it was cancelled".to_owned(),
        Doubt::HoldShort => "the hold would run out before the removal could finish".to_owned(),
        Doubt::InsideChanged => {
            "a workspace inside it was first used while it was being held".to_owned()
        }
        Doubt::Fact(fact) => fact.words().to_owned(),
    }
}
