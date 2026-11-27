//! A workspace inspector that answers with a fixed workspace.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lanectl_core::app::ports::{Located, WorkspaceError, WorkspaceInspector, WorkspaceLocation};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::domain::recipe::Recipes;

#[derive(Default)]
struct State {
    detected: Vec<RecipeName>,
    asked: Vec<Option<PathBuf>>,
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
}

impl WorkspaceInspector for ScriptedWorkspaces {
    fn locate(
        &self,
        dir: Option<&Path>,
        _recipes: &Recipes,
    ) -> impl Future<Output = Result<Located, WorkspaceError>> + Send {
        let mut state = self.0.lock().unwrap();
        state.asked.push(dir.map(Path::to_path_buf));
        let located = Located {
            key: WorkspaceKey::new("/work/main").unwrap(),
            location: WorkspaceLocation::new(PathBuf::from("/work/main")),
            detected: state.detected.clone(),
        };
        std::future::ready(Ok(located))
    }
}
