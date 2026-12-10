//! The fake of what the reclaim of space walks, asks git and removes: the
//! places a test plants are what every walk finds, git tracks no file in any
//! of them and none holds a work tree, a planted place is there until it is
//! removed, nothing found is kept between reclaims, and a removal is recorded
//! and answered as the test says (removed, unless it planted another outcome),
//! after a gate the test may hold it at.

use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::space::{Discovery, Found, FoundCache, GitFacts, Remove, Walked, Walker};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::space::{Deletable, Kind, Location, RemovalOutcome, Scope};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::worktree::Read;

use super::process::Gate;

#[derive(Default)]
struct State {
    found: Vec<Found>,
    sizes: BTreeMap<Location, Bytes>,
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

    /// Plants a resource every walk finds, with no denied place and no work
    /// tree in it, that a survey with sizes measures at `size`.
    pub fn plant(&self, path: &str, kind: Kind, size: u64, touched: Timestamp) {
        let location = Location::new(path).unwrap();
        let mut state = self.state();
        state.sizes.insert(location.clone(), Bytes::new(size));
        state.found.push(Found {
            location,
            kind,
            touched,
            holds_denied: false,
            holds_work_tree: false,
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

    fn present(&self, places: Vec<Location>) -> impl Future<Output = Vec<bool>> + Send {
        let state = self.state();
        let there = places
            .iter()
            .map(|place| !state.removed.contains(&place.to_string()))
            .collect();
        ready(there)
    }

    fn work_tree_below(&self, _at: &Location) -> impl Future<Output = Read<bool>> + Send {
        ready(Read::Got(false))
    }

    fn measure(
        &self,
        _scope: &Scope,
        places: Vec<Location>,
    ) -> impl Future<Output = Vec<Read<Bytes>>> + Send {
        let state = self.state();
        let sizes = places
            .iter()
            .map(|place| match state.sizes.get(place) {
                Some(size) => Read::Got(*size),
                None => Read::Failed,
            })
            .collect();
        ready(sizes)
    }
}

impl FoundCache for ScriptedSpace {
    fn load(&self) -> impl Future<Output = Option<Discovery>> + Send {
        ready(None)
    }

    fn save(&self, _discovery: &Discovery) -> impl Future<Output = ()> + Send {
        ready(())
    }
}

impl GitFacts for ScriptedSpace {
    fn tracked(&self, _at: &Location) -> impl Future<Output = Read<u32>> + Send {
        ready(Read::Got(0))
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
