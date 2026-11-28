//! A cleaner that finds what a test plants and records every call, without
//! touching a file system.
//!
//! A directory the test did not plant is `Absent`. `remove` and `measure` can be
//! made to fail, and `remove` can be held at a gate so that a cleaning stays
//! unfinished until the test lets it go.
//!
//! The places of a workspace are the workspace itself with every recipe the
//! cleaning gave, unless the test plants places for it (`plant_places`), and a
//! place can be planted as one that could not be read (`plant_unreadable_place`).
//! Where a boundary is in a directory is answered by comparing paths as text, the
//! way the adapter does, so a test that gives a keep inside the workspace sees
//! the directory that holds it skipped and the search not go into it. The time
//! the output of a workspace was last written is what the test scripts
//! (`script_output_times`); with nothing scripted there is no output.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{Cleaner, CleanerError, OutputClockReader};
use lanectl_core::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Boundaries, BoundaryAnswer, Form, FoundPlace,
    MarkerState, OutputSeen, PlaceDir, PlaceRecipe, Places, TagState,
};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};

use super::process::Gate;

type Dir = (WorkspaceKey, PlaceDir, ArtifactDir);

/// What a test planted as the places of one workspace.
#[derive(Default)]
struct Planted {
    found: Vec<(PlaceDir, RecipeName)>,
    unreadable: Vec<PlaceDir>,
}

#[derive(Default)]
struct State {
    planted: BTreeMap<(WorkspaceKey, PlaceDir, RecipeName, ArtifactDir), ArtifactCandidate>,
    places: BTreeMap<WorkspaceKey, Planted>,
    sizes: BTreeMap<Dir, u64>,
    measure_fails: BTreeSet<Dir>,
    remove_fails: BTreeSet<Dir>,
    gate: Option<Gate>,
    times: BTreeMap<WorkspaceKey, Vec<OutputSeen>>,
    searched: Vec<(WorkspaceKey, Boundaries)>,
    inspected: Vec<(WorkspaceKey, PlaceDir)>,
    inspected_boundaries: Vec<Boundaries>,
    measured: Vec<Dir>,
    removed: Vec<Dir>,
    started_removing: Vec<Dir>,
    clock_reads: Vec<(WorkspaceKey, Vec<(PlaceDir, ArtifactDir)>)>,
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
        self.plant_output_at(workspace, "", recipe, dir, bytes);
    }

    /// The same, beside a marker file at `place` of the workspace.
    pub fn plant_output_at(
        &self,
        workspace: &str,
        place: &str,
        recipe: &str,
        dir: &str,
        bytes: u64,
    ) {
        self.plant_at(
            workspace,
            place,
            recipe,
            dir,
            MarkerState::Found,
            Form::Plain,
            TagState::NotAsked,
        );
        self.state()
            .sizes
            .insert((key(workspace), at(place), directory(dir)), bytes);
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
        self.plant_at(workspace, "", recipe, dir, marker, form, tag);
    }

    /// `<workspace>/<place>/<dir>` of the recipe is what the arguments say.
    #[allow(clippy::too_many_arguments, reason = "a test plants what it names")]
    pub fn plant_at(
        &self,
        workspace: &str,
        place: &str,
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
            boundary: BoundaryAnswer::Free,
        };
        self.state().planted.insert(
            (key(workspace), at(place), recipe, directory(dir)),
            candidate,
        );
    }

    /// The recipes of the workspace are found at these places (and nowhere
    /// else): each is `(place, recipe)`. A place of `""` is the workspace.
    pub fn plant_places(&self, workspace: &str, found: &[(&str, &str)]) {
        let found = found
            .iter()
            .map(|(place, recipe)| (at(place), RecipeName::new(*recipe).unwrap()))
            .collect();
        self.state().places.entry(key(workspace)).or_default().found = found;
    }

    /// The search of the workspace could not read this place.
    pub fn plant_unreadable_place(&self, workspace: &str, place: &str) {
        self.state()
            .places
            .entry(key(workspace))
            .or_default()
            .unreadable
            .push(at(place));
    }

    /// What reading the time of the output of the workspace says, one answer
    /// for each read in order; the last one is said again for every read after.
    pub fn script_output_times(&self, workspace: &str, answers: &[OutputSeen]) {
        self.state().times.insert(key(workspace), answers.to_vec());
    }

    /// Measuring `<workspace>/<dir>` fails.
    pub fn fail_measuring(&self, workspace: &str, dir: &str) {
        self.state()
            .measure_fails
            .insert((key(workspace), PlaceDir::root(), directory(dir)));
    }

    /// Removing `<workspace>/<dir>` fails.
    pub fn fail_removing(&self, workspace: &str, dir: &str) {
        self.state()
            .remove_fails
            .insert((key(workspace), PlaceDir::root(), directory(dir)));
    }

    /// Removing `<workspace>/<place>/<dir>` fails.
    pub fn fail_removing_at(&self, workspace: &str, place: &str, dir: &str) {
        self.state()
            .remove_fails
            .insert((key(workspace), at(place), directory(dir)));
    }

    /// Makes every removal wait at the returned gate, so that a cleaning stays
    /// unfinished.
    pub fn hold_removals(&self) -> Gate {
        let gate = Gate::default();
        self.state().gate = Some(gate.clone());
        gate
    }

    /// The workspaces asked about, in order (one entry for each place asked).
    pub fn inspected(&self) -> Vec<WorkspaceKey> {
        self.state()
            .inspected
            .iter()
            .map(|(workspace, _)| workspace.clone())
            .collect()
    }

    /// The workspaces and places asked about, in order.
    pub fn inspected_at(&self) -> Vec<(WorkspaceKey, PlaceDir)> {
        self.state().inspected.clone()
    }

    /// The boundaries each `inspect` was given, in order.
    pub fn inspect_boundaries(&self) -> Vec<Boundaries> {
        self.state().inspected_boundaries.clone()
    }

    /// The workspaces searched for places and the boundaries given, in order.
    pub fn searched(&self) -> Vec<(WorkspaceKey, Boundaries)> {
        self.state().searched.clone()
    }

    /// The workspaces whose output time was read, with the outputs asked, in
    /// order.
    pub fn clock_reads(&self) -> Vec<(WorkspaceKey, Vec<(PlaceDir, ArtifactDir)>)> {
        self.state().clock_reads.clone()
    }

    /// Every directory measured, in order, as the workspace and the path of
    /// the directory from it (`target`, `crates/a/target`).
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

fn at(raw: &str) -> PlaceDir {
    PlaceDir::new(raw).unwrap()
}

fn directory(raw: &str) -> ArtifactDir {
    ArtifactDir::new(raw).unwrap()
}

fn names(dirs: &[Dir]) -> Vec<(String, String)> {
    dirs.iter()
        .map(|(workspace, place, dir)| (workspace.to_string(), place.path_to(dir)))
        .collect()
}

fn planted_failure() -> Box<dyn std::error::Error + Send + Sync> {
    "planted by the test".into()
}

/// Whether a boundary is `path` or lies below it, compared as text by path
/// components, as the adapter does.
fn boundary_in(path: &str, boundaries: &Boundaries) -> BoundaryAnswer {
    if boundaries
        .paths()
        .any(|boundary| Path::new(boundary).starts_with(path))
    {
        BoundaryAnswer::Holds
    } else {
        BoundaryAnswer::Free
    }
}

/// `<workspace>/<place>` as text.
fn path_of(workspace: &WorkspaceKey, place: &PlaceDir) -> String {
    if place.is_root() {
        workspace.to_string()
    } else {
        format!("{workspace}/{place}")
    }
}

impl Cleaner for ScriptedCleaner {
    fn places(
        &self,
        workspace: &WorkspaceKey,
        recipes: &[PlaceRecipe],
        boundaries: &Boundaries,
    ) -> impl Future<Output = Places> + Send {
        let mut state = self.state();
        state.searched.push((workspace.clone(), boundaries.clone()));
        let places = match state.places.get(workspace) {
            None => Places {
                found: recipes
                    .iter()
                    .map(|recipe| FoundPlace {
                        dir: PlaceDir::root(),
                        recipe: recipe.clone(),
                    })
                    .collect(),
                unreadable: Vec::new(),
            },
            Some(planted) => Places {
                found: planted
                    .found
                    .iter()
                    .filter(|(place, _)| {
                        // The search does not go into a boundary.
                        place.is_root()
                            || !boundaries.paths().any(|boundary| {
                                Path::new(&path_of(workspace, place)) == Path::new(boundary)
                            })
                    })
                    .filter_map(|(place, name)| {
                        recipes
                            .iter()
                            .find(|recipe| recipe.name == *name)
                            .map(|recipe| FoundPlace {
                                dir: place.clone(),
                                recipe: recipe.clone(),
                            })
                    })
                    .collect(),
                unreadable: planted.unreadable.clone(),
            },
        };
        std::future::ready(places)
    }

    fn inspect(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        rules: &[(RecipeName, ArtifactRule)],
        boundaries: &Boundaries,
    ) -> impl Future<Output = Vec<ArtifactCandidate>> + Send {
        let mut state = self.state();
        state.inspected.push((workspace.clone(), place.clone()));
        state.inspected_boundaries.push(boundaries.clone());
        let found: Vec<ArtifactCandidate> = rules
            .iter()
            .map(|(recipe, rule)| {
                let at = (
                    workspace.clone(),
                    place.clone(),
                    recipe.clone(),
                    rule.dir().clone(),
                );
                let mut candidate =
                    state
                        .planted
                        .get(&at)
                        .cloned()
                        .unwrap_or_else(|| ArtifactCandidate {
                            rule: (recipe.clone(), rule.dir().clone()),
                            marker: MarkerState::Missing,
                            form: Form::Absent,
                            tag: TagState::NotAsked,
                            boundary: BoundaryAnswer::Free,
                        });
                if candidate.form == Form::Plain {
                    let path = format!("{}/{}", path_of(workspace, place), rule.dir());
                    candidate.boundary = boundary_in(&path, boundaries);
                }
                candidate
            })
            .collect();
        std::future::ready(found)
    }

    fn measure(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<u64, CleanerError>> + Send {
        let mut state = self.state();
        let at = (workspace.clone(), place.clone(), dir.clone());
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
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> impl Future<Output = Result<(), CleanerError>> + Send {
        let at = (workspace.clone(), place.clone(), dir.clone());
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

impl OutputClockReader for ScriptedCleaner {
    fn written(
        &self,
        workspace: &WorkspaceKey,
        outputs: &[(PlaceDir, ArtifactDir)],
    ) -> impl Future<Output = OutputSeen> + Send {
        let mut state = self.state();
        state
            .clock_reads
            .push((workspace.clone(), outputs.to_vec()));
        let read_before = state
            .clock_reads
            .iter()
            .filter(|(read, _)| read == workspace)
            .count()
            - 1;
        let seen = state
            .times
            .get(workspace)
            .map_or(OutputSeen::NoOutput, |script| {
                script
                    .get(read_before)
                    .or_else(|| script.last())
                    .copied()
                    .unwrap_or(OutputSeen::NoOutput)
            });
        std::future::ready(seen)
    }
}
