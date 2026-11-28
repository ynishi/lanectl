//! A stopper that signals nothing: it records whom it was asked to stop and
//! answers as the test says.
//!
//! The answer is `Asked` unless the test sets another, for everyone or for one
//! process. A stopper made to fail answers with an error, as one that cannot
//! read a process. Each call also records what the store held for that
//! process at the moment it was called, so a test can say that the decision
//! was stored before anything was sent.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{ProcessStopper, StopError};
use lanectl_core::domain::guard::{SightingState, StopKind, StopOutcome};
use lanectl_core::domain::owner::ProcessIdentity;

use super::store::MemoryStore;

/// One call: whom, how, and the state of its sighting in the store then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub process: ProcessIdentity,
    pub kind: StopKind,
    pub stored: Option<SightingState>,
}

struct State {
    during: Option<Box<dyn FnOnce() + Send>>,
    calls: Vec<Call>,
    answer: StopOutcome,
    answers: HashMap<ProcessIdentity, StopOutcome>,
    failing: bool,
    watching: Option<MemoryStore>,
}

/// The stopper the use cases run on in a test.
#[derive(Clone)]
pub struct ScriptedStopper(Arc<Mutex<State>>);

impl Default for ScriptedStopper {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            during: None,
            calls: Vec::new(),
            answer: StopOutcome::Asked,
            answers: HashMap::new(),
            failing: false,
            watching: None,
        })))
    }
}

impl ScriptedStopper {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// Answers `outcome` to everyone the test did not name, from now on.
    pub fn answer(&self, outcome: StopOutcome) {
        self.state().answer = outcome;
    }

    /// Answers `outcome` for this process, from now on.
    pub fn answer_for(&self, process: ProcessIdentity, outcome: StopOutcome) {
        self.state().answers.insert(process, outcome);
    }

    /// Fails every call from now on, or stops failing.
    pub fn fail(&self, failing: bool) {
        self.state().failing = failing;
    }

    /// Runs `hook` once, during the next call and before it answers: what
    /// happens to the store while a request is being sent.
    pub fn during_the_next_call(&self, hook: impl FnOnce() + Send + 'static) {
        self.state().during = Some(Box::new(hook));
    }

    /// Records, at each call, the state of the sighting in `store`.
    pub fn watch(&self, store: &MemoryStore) {
        self.state().watching = Some(store.clone());
    }

    /// Every call, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    /// Whom it was asked to stop and how, in order.
    pub fn asked(&self) -> Vec<(ProcessIdentity, StopKind)> {
        self.state()
            .calls
            .iter()
            .map(|call| (call.process, call.kind))
            .collect()
    }
}

impl ProcessStopper for ScriptedStopper {
    fn stop(
        &self,
        process: ProcessIdentity,
        kind: StopKind,
    ) -> impl Future<Output = Result<StopOutcome, StopError>> + Send {
        let hook = self.state().during.take();
        let result = {
            let mut state = self.state();
            let stored = state.watching.as_ref().and_then(|store| {
                store
                    .sightings()
                    .iter()
                    .filter(|sighting| sighting.is_live() && sighting.process() == process)
                    .map(lanectl_core::domain::guard::Sighting::state)
                    .next_back()
            });
            state.calls.push(Call {
                process,
                kind,
                stored,
            });
            if state.failing {
                Err(StopError::Unreadable("scripted".into()))
            } else {
                Ok(state.answers.get(&process).copied().unwrap_or(state.answer))
            }
        };
        // The store is read for the record of the call before the hook runs.
        if let Some(hook) = hook {
            hook();
        }
        async move { result }
    }
}
