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
//!
//! A sweep that removes is answered item by item: `remove_item` removes every
//! entry unless the test scripted an outcome for it (`script_item`), records
//! every call (`item_calls`) and can run a hook while the nth item is being
//! removed (`during_item`, for a clock that moves meanwhile); `list_contents`
//! answers what the test scripted (`script_listing`), an empty directory
//! otherwise.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{
    CleanTools, Cleaner, CleanerError, ContainerEngine, OutputClockReader, Runner, RunnerError,
    WorkspaceLocation,
};
use lanectl_core::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Boundaries, BoundaryAnswer, DirState,
    EntryRefusal, Form, FoundPlace, ItemOutcome, ListRequest, ListedName, MarkerState, OutputSeen,
    PlaceDir, PlaceRecipe, Places, PlainDir, RemovalItem, TagState, ToolProgram,
};
use lanectl_core::domain::holding::{Busy, Volumes, WholeRemoval};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::protected::Protection;
use lanectl_core::domain::worktree::Read;

use super::clock::ManualClock;
use super::holding::ScriptedEngine;
use super::process::Gate;
use super::runner::{
    ChildHandle, ChildScript, ScriptedChild, ScriptedRunner, Spawned, StartFailure,
};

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
    /// What each `remove_whole` was given, in order, and the roots it removed.
    whole_calls: Vec<WholeCall>,
    whole_removed: Vec<String>,
    whole_fails: BTreeSet<String>,
    clock_reads: Vec<(WorkspaceKey, Vec<(PlaceDir, ArtifactDir)>)>,
    /// The tools of the cleaning start as children of this runner, on the
    /// clock of the test.
    tools: Option<ScriptedRunner>,
    boundary_questions: Vec<(WorkspaceKey, PlaceDir)>,
    /// The output directories each boundary question was given.
    boundary_outputs: Vec<Vec<ArtifactDir>>,
    /// What runs once, while the nth boundary question (counting from 1) is
    /// being answered: what happens during a look that takes time.
    boundary_hooks: Vec<(usize, Box<dyn FnOnce() + Send>)>,
    /// What the container engine answers, which `Harness::engine` hands out.
    engine: ScriptedEngine,
    /// What `remove_item` answers for an entry (as text), unless it is not
    /// scripted: then the entry is removed.
    item_outcomes: BTreeMap<String, ItemOutcome>,
    /// Every item `remove_item` was given, in order, as the directory and the
    /// entry.
    item_calls: Vec<(String, String)>,
    /// What runs once, while the nth item (counting from 1) is being removed:
    /// what happens during a removal that takes time.
    item_hooks: Vec<(usize, Box<dyn FnOnce() + Send>)>,
    /// What `list_contents` answers; with nothing scripted, an empty directory.
    listing: Option<Result<Vec<ListedName>, EntryRefusal>>,
    /// Every directory `list_contents` was asked for, in order.
    list_calls: Vec<String>,
}

/// What `remove_whole` was given: the allowance, as its accessors say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeCall {
    /// The holding.
    pub holding: String,
    /// The root that was to be removed, as its key.
    pub root: String,
    /// What it took when it was walked.
    pub size: u64,
    /// How many processes that could not be placed were not counted inside it.
    pub unplaced: u32,
}

/// The cleaner the use cases run on in a test.
#[derive(Clone, Default)]
pub struct ScriptedCleaner(Arc<Mutex<State>>);

impl ScriptedCleaner {
    /// A cleaner whose tools run as children that end on `clock`.
    pub fn with_clock(clock: ManualClock) -> Self {
        let cleaner = Self::default();
        cleaner.state().tools = Some(ScriptedRunner::new(clock));
        cleaner
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// The container engine this cleaner answers for.
    pub fn engine(&self) -> ScriptedEngine {
        self.state().engine.clone()
    }

    fn tools(&self) -> ScriptedRunner {
        self.state()
            .tools
            .clone()
            .expect("the cleaner of this test has no clock: make it with `with_clock`")
    }

    /// The next tool that is started is a child that behaves like `script`.
    pub fn script_tool(&self, script: ChildScript) {
        self.tools().script_child(script);
    }

    /// The next tool that is started cannot be started.
    pub fn script_tool_failure(&self, failure: StartFailure) {
        self.tools().script_failure(failure);
    }

    /// Every tool started, with the command and where it was started.
    pub fn tools_started(&self) -> Vec<Spawned> {
        self.tools().spawned()
    }

    /// Every child a tool became, in order, to look at what it was sent.
    pub fn tool_children(&self) -> Vec<ChildHandle> {
        self.tools().children()
    }

    /// The workspaces and places a boundary was asked of, in order.
    pub fn boundary_questions(&self) -> Vec<(WorkspaceKey, PlaceDir)> {
        self.state().boundary_questions.clone()
    }

    /// The names of the output directories each boundary question was given,
    /// in order.
    pub fn boundary_outputs(&self) -> Vec<Vec<String>> {
        self.state()
            .boundary_outputs
            .iter()
            .map(|dirs| dirs.iter().map(ToString::to_string).collect())
            .collect()
    }

    /// Runs `hook` once, while the `nth` boundary question (counting from 1,
    /// over the life of the cleaner) is being answered: the look takes time, and
    /// this is what happens meanwhile.
    pub fn during_boundary_question(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.state().boundary_hooks.push((nth, Box::new(hook)));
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
            state: match form {
                Form::Plain => DirState::Plain(PlainDir {
                    marker,
                    tag,
                    boundary: BoundaryAnswer::Free,
                }),
                Form::Redirected => DirState::Redirected,
                Form::Elsewhere => DirState::Elsewhere,
                Form::Absent => DirState::Absent,
                Form::Unreadable => DirState::Unreadable,
            },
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

    /// Removing the root `root` whole fails.
    pub fn fail_removing_whole(&self, root: &str) {
        self.state().whole_fails.insert(root.to_owned());
    }

    /// Every allowance `remove_whole` was given, in order, whether or not the
    /// removal ended well.
    pub fn whole_calls(&self) -> Vec<WholeCall> {
        self.state().whole_calls.clone()
    }

    /// Every root removed whole, in order.
    pub fn removed_whole(&self) -> Vec<String> {
        self.state().whole_removed.clone()
    }

    /// `remove_item` answers `outcome` for the entry `entry`, whatever the
    /// directory.
    pub fn script_item(&self, entry: &str, outcome: ItemOutcome) {
        self.state().item_outcomes.insert(entry.to_owned(), outcome);
    }

    /// Every item `remove_item` was given, in order: the directory and the
    /// entry.
    pub fn item_calls(&self) -> Vec<(String, String)> {
        self.state().item_calls.clone()
    }

    /// `hook` runs once while the `nth` item (counting from 1) is being
    /// removed.
    pub fn during_item(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.state().item_hooks.push((nth, Box::new(hook)));
    }

    /// `list_contents` answers this, once or as often as it is asked.
    pub fn script_listing(&self, answer: Result<Vec<ListedName>, EntryRefusal>) {
        self.state().listing = Some(answer);
    }

    /// Every directory `list_contents` was asked for, in order.
    pub fn list_calls(&self) -> Vec<String> {
        self.state().list_calls.clone()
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
        _protection: &Protection,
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
                            state: DirState::Absent,
                        });
                if let DirState::Plain(plain) = &mut candidate.state {
                    let path = format!("{}/{}", path_of(workspace, place), rule.dir());
                    plain.boundary = boundary_in(&path, boundaries);
                }
                candidate
            })
            .collect();
        std::future::ready(found)
    }

    fn holds_boundary(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        boundaries: &Boundaries,
        outputs: &[ArtifactDir],
    ) -> impl Future<Output = BoundaryAnswer> + Send {
        let due = {
            let mut state = self.state();
            state
                .boundary_questions
                .push((workspace.clone(), place.clone()));
            state.boundary_outputs.push(outputs.to_vec());
            let asked = state.boundary_questions.len();
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.boundary_hooks)
                .into_iter()
                .partition(|(nth, _)| *nth == asked);
            state.boundary_hooks = later;
            due
        };
        for (_, hook) in due {
            hook();
        }
        std::future::ready(boundary_in(&path_of(workspace, place), boundaries))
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

    fn remove_whole(
        &self,
        removal: WholeRemoval,
    ) -> impl Future<Output = Result<(), CleanerError>> + Send {
        let root = removal.root_key().to_string();
        let mut state = self.state();
        state.whole_calls.push(WholeCall {
            holding: removal.holding().to_string(),
            root: root.clone(),
            size: removal.size().get(),
            unplaced: removal.unplaced(),
        });
        let result = if state.whole_fails.contains(&root) {
            Err(CleanerError::Remove(planted_failure()))
        } else {
            state.whole_removed.push(root);
            Ok(())
        };
        std::future::ready(result)
    }

    fn list_contents(
        &self,
        request: &ListRequest,
    ) -> impl Future<Output = Result<Vec<ListedName>, EntryRefusal>> + Send {
        let mut state = self.state();
        state.list_calls.push(request.frees().to_string());
        let answer = state.listing.clone().unwrap_or_else(|| Ok(Vec::new()));
        std::future::ready(answer)
    }

    fn remove_item(&self, item: RemovalItem) -> impl Future<Output = ItemOutcome> + Send {
        let (due, outcome) = {
            let mut state = self.state();
            state
                .item_calls
                .push((item.frees().to_string(), item.entry().to_string()));
            let asked = state.item_calls.len();
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.item_hooks)
                .into_iter()
                .partition(|(nth, _)| *nth == asked);
            state.item_hooks = later;
            let outcome = state
                .item_outcomes
                .get(item.entry().as_str())
                .cloned()
                .unwrap_or(ItemOutcome::Removed { kept_mounts: 0 });
            (due, outcome)
        };
        for (_, hook) in due {
            hook();
        }
        std::future::ready(outcome)
    }
}

impl ContainerEngine for ScriptedCleaner {
    fn volumes_in_use(
        &self,
        engine: &ToolProgram,
        volumes: &Volumes,
    ) -> impl Future<Output = Read<Busy>> + Send {
        let answer = self.engine().volumes_in_use_now(engine, volumes);
        std::future::ready(answer)
    }
}

impl CleanTools for ScriptedCleaner {
    type Child = ScriptedChild;

    fn start(
        &self,
        command: &CommandLine,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
    ) -> impl Future<Output = Result<ScriptedChild, RunnerError>> + Send {
        let location = WorkspaceLocation::new(path_of(workspace, place).into());
        let (runner, command) = (self.tools(), command.clone());
        async move {
            runner
                .spawn(&command, &location, &std::collections::BTreeMap::new())
                .await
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
