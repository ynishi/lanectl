//! A workspace inspector that answers with a fixed workspace, or with the
//! directory it is asked about, and with the overlaps a test plants.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lanectl_core::app::ports::{Located, WorkspaceError, WorkspaceInspector, WorkspaceLocation};
use lanectl_core::domain::cleanup::WorkspaceGroup;
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::domain::recipe::Recipes;

#[derive(Default)]
struct State {
    detected: Vec<RecipeName>,
    asked: Vec<Option<PathBuf>>,
    overlaps: BTreeMap<WorkspaceKey, Vec<WorkspaceKey>>,
    overlap_questions: Vec<(WorkspaceKey, Vec<WorkspaceKey>)>,
}

/// The workspace inspector the use cases run on in a test.
#[derive(Clone, Default)]
pub struct ScriptedWorkspaces(Arc<Mutex<State>>);

impl ScriptedWorkspaces {
    /// The recipes whose marker files exist in the workspace.
    pub fn detect(&self, names: &[&str]) {
        self.0.lock().unwrap().detected = names
            .iter()
            .map(|name| RecipeName::new(*name).unwrap())
            .collect();
    }

    /// The directories asked for so far.
    pub fn asked(&self) -> Vec<Option<PathBuf>> {
        self.0.lock().unwrap().asked.clone()
    }

    /// What each call of `overlapping` was asked: the target and the known
    /// workspaces it was given, in order.
    pub fn overlap_questions(&self) -> Vec<(WorkspaceKey, Vec<WorkspaceKey>)> {
        self.0.lock().unwrap().overlap_questions.clone()
    }

    /// The workspaces that overlap `target`, as the adapter would find them
    /// among the known ones: they are in the group of `target` when it is
    /// asked about, whatever the list of known workspaces says.
    pub fn plant_overlap(&self, target: &str, overlapping: &[&str]) {
        let keys = overlapping
            .iter()
            .map(|raw| WorkspaceKey::new(*raw).unwrap())
            .collect();
        self.0
            .lock()
            .unwrap()
            .overlaps
            .insert(WorkspaceKey::new(target).unwrap(), keys);
    }
}

impl WorkspaceInspector for ScriptedWorkspaces {
    /// A directory that is asked for is its own workspace; the current
    /// directory is `/work/main`.
    fn locate(
        &self,
        dir: Option<&Path>,
        _recipes: &Recipes,
    ) -> impl Future<Output = Result<Located, WorkspaceError>> + Send {
        let mut state = self.0.lock().unwrap();
        state.asked.push(dir.map(Path::to_path_buf));
        let place = dir.map_or_else(|| PathBuf::from("/work/main"), Path::to_path_buf);
        let located = Located {
            key: WorkspaceKey::new(place.to_string_lossy().into_owned()).unwrap(),
            location: WorkspaceLocation::new(place),
            detected: state.detected.clone(),
        };
        std::future::ready(Ok(located))
    }

    fn overlapping(
        &self,
        target: &WorkspaceKey,
        known: &[WorkspaceKey],
    ) -> impl Future<Output = WorkspaceGroup> + Send {
        let mut state = self.0.lock().unwrap();
        state
            .overlap_questions
            .push((target.clone(), known.to_vec()));
        let overlapping = state.overlaps.get(target).cloned().unwrap_or_default();
        drop(state);
        std::future::ready(WorkspaceGroup::new(target.clone(), overlapping))
    }
}
