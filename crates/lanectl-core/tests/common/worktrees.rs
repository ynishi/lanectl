//! A worktrees port that answers from what a test plants: a listing for a
//! repository, the facts of each worktree (one answer for each look, so a fact
//! can change between the first look and the second), what git ignores in
//! each (likewise one answer for each look; nothing unless planted), what git refuses to
//! remove, and a hook that runs when a worktree is removed.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use lanectl_core::app::ports::{Listing, RemoveError, Worktrees, WorktreesError};
use lanectl_core::domain::ids::WorkspaceKey;
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::worktree::{
    BranchName, BranchRef, Changes, IgnoredEntry, Listed, Marker, Merged, Read, RepoPath,
    WorktreeFacts, WorktreeSeen,
};

use super::harness::EARLIER;
use super::process::Gate;

#[derive(Default)]
struct State {
    listings: BTreeMap<String, Result<Listing, String>>,
    facts: BTreeMap<WorkspaceKey, Vec<WorktreeFacts>>,
    asked: Vec<(WorkspaceKey, Option<BranchName>)>,
    ignored: BTreeMap<WorkspaceKey, Vec<Read<Vec<IgnoredEntry>>>>,
    ignored_asked: Vec<WorkspaceKey>,
    after_facts: Vec<(usize, Box<dyn FnOnce() + Send>)>,
    removed: Vec<WorkspaceKey>,
    refused: BTreeMap<WorkspaceKey, String>,
    on_remove: Vec<Box<dyn FnOnce() + Send>>,
    list_questions: Vec<String>,
    gate: Option<Gate>,
}

/// The worktrees port a use-case test runs on.
#[derive(Clone, Default)]
pub struct ScriptedWorktrees(Arc<Mutex<State>>);

/// The facts of a worktree that nothing keeps: made long ago, clean, with
/// every commit on a remote and on a branch, merged, with no operation, no
/// submodule and nothing touched for a long time.
pub fn settled() -> WorktreeFacts {
    WorktreeFacts {
        born: Read::Got(EARLIER),
        changes: Read::Got(Changes::Clean),
        unpushed: Read::Got(0),
        unreferenced: Read::Got(0),
        merged: Read::Got(Merged::Yes),
        operation: Read::Got(None),
        submodules: Read::Got(false),
        commit_at: Read::Got(EARLIER),
        head_at: Read::Got(EARLIER),
        reflog_at: Read::Got(Some(EARLIER)),
    }
}

/// An entry git ignores, with the markers found beside it.
pub fn ignored_entry(path: &str, beside: &[Marker]) -> IgnoredEntry {
    IgnoredEntry {
        path: path.to_owned(),
        beside: beside.to_vec(),
    }
}

/// A worktree of a repository, on a branch.
pub fn worktree(path: &str, branch: &str) -> WorktreeSeen {
    WorktreeSeen {
        key: WorkspaceKey::new(path).unwrap(),
        shown: path.to_owned(),
        head: "0123abc".to_owned(),
        branch: BranchRef::Branch(BranchName::new(branch).unwrap()),
        main: false,
        locked: false,
        prunable: false,
    }
}

/// The main checkout of a repository, on a branch.
pub fn main_checkout(path: &str, branch: &str) -> WorktreeSeen {
    WorktreeSeen {
        main: true,
        ..worktree(path, branch)
    }
}

impl ScriptedWorktrees {
    /// What listing `repo` gives: the directory the worktrees share (what two
    /// projects naming one repository have in common) and the worktrees.
    pub fn plant_listing(&self, repo: &str, common: &str, worktrees: Vec<WorktreeSeen>) {
        self.plant_listed(
            repo,
            common,
            worktrees.into_iter().map(Listed::Keyed).collect(),
        );
    }

    /// As [`plant_listing`](Self::plant_listing), with entries that may have
    /// no key.
    pub fn plant_listed(&self, repo: &str, common: &str, worktrees: Vec<Listed>) {
        self.0.lock().unwrap().listings.insert(
            repo.to_owned(),
            Ok(Listing {
                repo: WorkspaceKey::new(common).unwrap(),
                entries: worktrees,
            }),
        );
    }

    /// Listing `repo` fails.
    pub fn plant_list_failure(&self, repo: &str) {
        self.0
            .lock()
            .unwrap()
            .listings
            .insert(repo.to_owned(), Err("planted by the test".to_owned()));
    }

    /// The facts of `worktree`, one answer for each look at it in order, the
    /// last one for every look after them. A worktree nothing is planted for
    /// has [`settled`] facts.
    pub fn plant_facts(&self, worktree: &str, answers: Vec<WorktreeFacts>) {
        self.0
            .lock()
            .unwrap()
            .facts
            .insert(WorkspaceKey::new(worktree).unwrap(), answers);
    }

    /// What git ignores in `worktree`, one answer for each look at it in
    /// order, the last one for every look after them. A worktree nothing is
    /// planted for ignores nothing (`Read::Got` of an empty list).
    pub fn plant_ignored(&self, worktree: &str, answers: Vec<Read<Vec<IgnoredEntry>>>) {
        self.0
            .lock()
            .unwrap()
            .ignored
            .insert(WorkspaceKey::new(worktree).unwrap(), answers);
    }

    /// The worktrees `ignored` was asked about, in order.
    pub fn ignored_questions(&self) -> Vec<WorkspaceKey> {
        self.0.lock().unwrap().ignored_asked.clone()
    }

    /// Runs `hook` right after the `nth` call of `facts` (counting from 1, over
    /// every worktree) has answered: what happens between a look and the next.
    pub fn after_facts(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.0
            .lock()
            .unwrap()
            .after_facts
            .push((nth, Box::new(hook)));
    }

    /// Git refuses to remove `worktree`, with these words.
    pub fn plant_refusal(&self, worktree: &str, said: &str) {
        self.0
            .lock()
            .unwrap()
            .refused
            .insert(WorkspaceKey::new(worktree).unwrap(), said.to_owned());
    }

    /// Runs `hook` when the next worktree is removed, while the removal is
    /// going on.
    pub fn on_remove(&self, hook: impl FnOnce() + Send + 'static) {
        self.0.lock().unwrap().on_remove.push(Box::new(hook));
    }

    /// Makes every removal wait at the returned gate (a removal that is still
    /// going on while the run is cancelled or its time limit comes).
    pub fn hold_removals(&self) -> Gate {
        let gate = Gate::default();
        self.0.lock().unwrap().gate = Some(gate.clone());
        gate
    }

    /// The worktrees removed, in order.
    pub fn removed(&self) -> Vec<WorkspaceKey> {
        self.0.lock().unwrap().removed.clone()
    }

    /// The worktrees `facts` was asked about, with the branch `merged` was
    /// to be compared with, in order.
    pub fn fact_questions(&self) -> Vec<(WorkspaceKey, Option<BranchName>)> {
        self.0.lock().unwrap().asked.clone()
    }

    /// The repositories `list` was asked for, in order.
    pub fn list_questions(&self) -> Vec<String> {
        self.0.lock().unwrap().list_questions.clone()
    }
}

impl Worktrees for ScriptedWorktrees {
    fn list(
        &self,
        repo: &RepoPath,
    ) -> impl Future<Output = Result<Listing, WorktreesError>> + Send {
        let mut state = self.0.lock().unwrap();
        state.list_questions.push(repo.as_str().to_owned());
        let answer = match state.listings.get(repo.as_str()) {
            Some(Ok(listing)) => Ok(listing.clone()),
            Some(Err(why)) => Err(WorktreesError::List {
                repo: repo.clone(),
                source: why.clone().into(),
            }),
            None => Err(WorktreesError::List {
                repo: repo.clone(),
                source: "nothing is planted for this repository".into(),
            }),
        };
        std::future::ready(answer)
    }

    fn facts(
        &self,
        _repo: &RepoPath,
        seen: &WorktreeSeen,
        main: Option<&BranchName>,
    ) -> impl Future<Output = WorktreeFacts> + Send {
        let mut state = self.0.lock().unwrap();
        state.asked.push((seen.key.clone(), main.cloned()));
        let nth = state
            .asked
            .iter()
            .filter(|(key, _)| *key == seen.key)
            .count();
        let answer = state
            .facts
            .get(&seen.key)
            .and_then(|answers| answers.get(nth - 1).or_else(|| answers.last()))
            .cloned()
            .unwrap_or_else(settled);
        let asked = state.asked.len();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.after_facts)
            .into_iter()
            .partition(|(at, _)| *at == asked);
        state.after_facts = later;
        drop(state);
        for (_, hook) in due {
            hook();
        }
        std::future::ready(answer)
    }

    fn ignored(
        &self,
        _repo: &RepoPath,
        seen: &WorktreeSeen,
    ) -> impl Future<Output = Read<Vec<IgnoredEntry>>> + Send {
        let mut state = self.0.lock().unwrap();
        state.ignored_asked.push(seen.key.clone());
        let nth = state
            .ignored_asked
            .iter()
            .filter(|key| **key == seen.key)
            .count();
        let answer = state
            .ignored
            .get(&seen.key)
            .and_then(|answers| answers.get(nth - 1).or_else(|| answers.last()))
            .cloned()
            .unwrap_or(Read::Got(Vec::new()));
        drop(state);
        std::future::ready(answer)
    }

    fn remove(
        &self,
        _repo: &RepoPath,
        seen: &WorktreeSeen,
    ) -> impl Future<Output = Result<(), RemoveError>> + Send {
        let mut state = self.0.lock().unwrap();
        let hooks = std::mem::take(&mut state.on_remove);
        let refused = state.refused.get(&seen.key).cloned();
        let gate = state.gate.clone();
        drop(state);
        for hook in hooks {
            hook();
        }
        let (key, shown) = (seen.key.clone(), seen.shown.clone());
        let log = self.0.clone();
        async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
            match refused {
                Some(said) => Err(RemoveError::Refused { path: shown, said }),
                None => {
                    log.lock().unwrap().removed.push(key);
                    Ok(())
                }
            }
        }
    }
}

/// A timestamp in seconds after the epoch, for the times a test plants.
pub fn at_secs(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}
