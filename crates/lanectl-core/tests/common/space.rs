//! The fake of what the reclaim of space walks, asks git and removes: the
//! places a test plants are what every walk finds, every work tree is clean,
//! and a removal is recorded and answered as the test says (removed, unless
//! it planted another outcome), after a gate the test may hold it at.

use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::space::{Found, GitFacts, Remove, Walked, Walker};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::space::{
    Allowance, Deletable, GitState, IgnoredEntries, Kind, Location, RemovalOutcome, Scope,
};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::worktree::{Changes, Read};

use super::process::Gate;

#[derive(Default)]
struct State {
    found: Vec<Found>,
    walks: usize,
    outcomes: BTreeMap<String, RemovalOutcome>,
    removed: Vec<String>,
    gate: Option<Gate>,
}

/// The space a test plants, shared by every clone.
#[derive(Clone, Default)]
pub struct ScriptedSpace(Arc<Mutex<State>>);

impl ScriptedSpace {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// Plants a place every walk finds: allowed, with no denied place in it.
    pub fn plant(&self, path: &str, kind: Kind, size: u64, touched: Timestamp) {
        self.state().found.push(Found {
            location: Location::new(path).unwrap(),
            kind,
            size: Bytes::new(size),
            touched,
            allowance: Allowance::Within,
            holds_denied: false,
        });
    }

    /// The removal of `path` comes to `outcome`.
    pub fn answer(&self, path: &str, outcome: RemovalOutcome) {
        self.state().outcomes.insert(path.to_owned(), outcome);
    }

    /// Every removal from now on waits at the gate returned until it is
    /// opened; a removal is recorded once it has passed.
    pub fn hold_removals(&self) -> Gate {
        let gate = Gate::default();
        self.state().gate = Some(gate.clone());
        gate
    }

    /// The places removed, in order.
    pub fn removed(&self) -> Vec<String> {
        self.state().removed.clone()
    }

    /// How many walks were made.
    pub fn walks(&self) -> usize {
        self.state().walks
    }
}

impl Walker for ScriptedSpace {
    fn walk(&self, _scope: &Scope) -> impl Future<Output = Walked> + Send {
        let mut state = self.state();
        state.walks += 1;
        let walked = Walked {
            found: state.found.clone(),
            unreadable: Vec::new(),
        };
        ready(walked)
    }
}

impl GitFacts for ScriptedSpace {
    fn git_state(&self, _at: &Location) -> impl Future<Output = GitState> + Send {
        ready(GitState {
            changes: Read::Got(Changes::Clean),
            unpushed: Read::Got(0),
            stash: Read::Got(false),
            ignored: Read::Got(IgnoredEntries::default()),
        })
    }
}

impl Remove for ScriptedSpace {
    fn remove(&self, target: &Deletable) -> impl Future<Output = RemovalOutcome> + Send {
        let path = target.location().to_string();
        let space = self.clone();
        async move {
            let gate = space.state().gate.clone();
            if let Some(gate) = gate {
                gate.pass().await;
            }
            let mut state = space.state();
            let outcome = state
                .outcomes
                .get(&path)
                .copied()
                .unwrap_or(RemovalOutcome::Removed);
            state.removed.push(path);
            outcome
        }
    }
}
