//! A cleaner that finds what a test plants and records every call, without
//! touching a file system.
//!
//! A directory the test did not plant is `Absent`. `remove` and `measure` can be
//! made to fail, and `remove` can be held at a gate so that a cleaning stays
//! unfinished until the test lets it go.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{Cleaner, CleanerError};
use lanectl_core::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Form, MarkerState, TagState,
};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};

use super::process::Gate;

type Dir = (WorkspaceKey, ArtifactDir);

#[derive(Default)]
struct State {
    planted: BTreeMap<(WorkspaceKey, RecipeName, ArtifactDir), ArtifactCandidate>,
    sizes: BTreeMap<Dir, u64>,
    measure_fails: BTreeSet<Dir>,
    remove_fails: BTreeSet<Dir>,
    gate: Option<Gate>,
    inspected: Vec<WorkspaceKey>,
    measured: Vec<Dir>,
    removed: Vec<Dir>,
    started_removing: Vec<Dir>,
}

/// The cleaner the use cases run on in a test.
#[derive(Clone, Default)]
pub struct ScriptedCleaner(Arc<Mutex<State>>);

impl ScriptedCleaner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// `<workspace>/<dir>` of the recipe is a plain directory with its marker
    /// and, when the rule asks, a valid tag, holding `bytes`: what a build
    /// leaves behind.
    pub fn plant_output(&self, workspace: &str, recipe: &str, dir: &str, bytes: u64) {
        self.plant(
            workspace,
            recipe,
            dir,
            MarkerState::Found,
            Form::Plain,
            TagState::NotAsked,
        );
        self.state()
            .sizes
            .insert((key(workspace), directory(dir)), bytes);
    }

    /// `<workspace>/<dir>` of the recipe is what the arguments say.
    pub fn plant(
        &self,
        workspace: &str,
        recipe: &str,
        dir: &str,
        marker: MarkerState,
        form: Form,
        tag: TagState,
    ) {
        let recipe = RecipeName::new(recipe).unwrap();
        let candidate = ArtifactCandidate {
            rule: (recipe.clone(), directory(dir)),
            marker,
            form,
            tag,
        };
        self.state()
            .planted
            .insert((key(workspace), recipe, directory(dir)), candidate);
    }

    /// Measuring `<workspace>/<dir>` fails.
    pub fn fail_measuring(&self, workspace: &str, dir: &str) {
        self.state()
            .measure_fails
            .insert((key(workspace), directory(dir)));
    }

    /// Removing `<workspace>/<dir>` fails.
    pub fn fail_removing(&self, workspace: &str, dir: &str) {
        self.state()
            .remove_fails
            .insert((key(workspace), directory(dir)));
    }

    /// Makes every removal wait at the returned gate, so that a cleaning stays
    /// unfinished.
    pub fn hold_removals(&self) -> Gate {
        let gate = Gate::default();
        self.state().gate = Some(gate.clone());
        gate
    }

    /// The workspaces asked about, in order.
    pub fn inspected(&self) -> Vec<WorkspaceKey> {
        self.state().inspected.clone()
    }

    /// Every directory measured, in order.
    pub fn measured(&self) -> Vec<(String, String)> {
        names(&self.state().measured)
    }

    /// Every directory whose removal was asked for, in order, whether or not it
    /// has ended.
    pub fn removal_calls(&self) -> Vec<(String, String)> {
        names(&self.state().started_removing)
    }

    /// Every directory whose removal ended well, in order.
    pub fn removed(&self) -> Vec<(String, String)> {
        names(&self.state().removed)
    }
}

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn directory(raw: &str) -> ArtifactDir {
    ArtifactDir::new(raw).unwrap()
}

fn names(dirs: &[Dir]) -> Vec<(String, String)> {
    dirs.iter()
        .map(|(workspace, dir)| (workspace.to_string(), dir.to_string()))
        .collect()
}

fn planted_failure() -> Box<dyn std::error::Error + Send + Sync> {
    "planted by the test".into()
}

impl Cleaner for ScriptedCleaner {
    fn inspect(
        &self,
        workspace: &WorkspaceKey,
        rules: &[(RecipeName, ArtifactRule)],
    ) -> impl Future<Output = Vec<ArtifactCandidate>> + Send {
        let mut state = self.state();
        state.inspected.push(workspace.clone());
        let found: Vec<ArtifactCandidate> = rules
            .iter()
            .map(|(recipe, rule)| {
                let at = (workspace.clone(), recipe.clone(), rule.dir().clone());
                state
                    .planted
                    .get(&at)
                    .cloned()
                    .unwrap_or_else(|| ArtifactCandidate {
                        rule: (recipe.clone(), rule.dir().clone()),
                        marker: MarkerState::Missing,
                        form: Form::Absent,
                        tag: TagState::NotAsked,
                    })
            })
            .collect();
        std::future::ready(found)
    }

    fn measure(
        &self,
        workspace: &WorkspaceKey,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<u64, CleanerError>> + Send {
        let mut state = self.state();
        let at = (workspace.clone(), dir.clone());
        state.measured.push(at.clone());
        let result = if state.measure_fails.contains(&at) {
            Err(CleanerError::Measure(planted_failure()))
        } else {
            Ok(state.sizes.get(&at).copied().unwrap_or(0))
        };
        std::future::ready(result)
    }

    fn remove(
        &self,
        workspace: &WorkspaceKey,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<(), CleanerError>> + Send {
        let at = (workspace.clone(), dir.clone());
        let (gate, fails) = {
            let mut state = self.state();
            state.started_removing.push(at.clone());
            (state.gate.clone(), state.remove_fails.contains(&at))
        };
        let this = self.clone();
        async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
            if fails {
                return Err(CleanerError::Remove(planted_failure()));
            }
            this.state().removed.push(at);
            Ok(())
        }
    }
}
