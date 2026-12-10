//! A workspace inspector that answers with a fixed workspace, or with the
//! directory it is asked about, and with the overlaps a test plants.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lanectl_core::app::CleanCancel;
use lanectl_core::app::ports::{
    Located, WorkspaceError, WorkspaceFinder, WorkspaceInspector, WorkspaceLocation,
};
use lanectl_core::domain::cleanup::{
    ArtifactDir, Discovery, Keep, KeepPath, KeepRelation, RootWalk, ScanDir, TargetMatch,
    TargetRule, WalkedRoots, WorkspaceGroup,
};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::domain::protected::Protection;
use lanectl_core::domain::recipe::Recipes;
use lanectl_core::domain::time::Span;
use lanectl_core::domain::worktree::Inner;

#[derive(Default)]
struct State {
    detected: Vec<RecipeName>,
    asked: Vec<Option<PathBuf>>,
    overlaps: BTreeMap<WorkspaceKey, Vec<WorkspaceKey>>,
    overlap_questions: Vec<(WorkspaceKey, Vec<WorkspaceKey>)>,
    relations: BTreeMap<(WorkspaceKey, KeepPath), KeepRelation>,
    keep_questions: Vec<(WorkspaceKey, Vec<KeepPath>)>,
    keep_hooks: Vec<(usize, Box<dyn FnOnce() + Send>)>,
    links: Vec<(PathBuf, PathBuf)>,
    unreadable: Vec<PathBuf>,
    resolve_questions: Vec<PathBuf>,
    discovery: Discovery,
    find_questions: Vec<(Vec<ScanDir>, Vec<ArtifactDir>)>,
    inner_answers: BTreeMap<WorkspaceKey, Vec<Inner>>,
    inner_questions: Vec<WorkspaceKey>,
    inner_limits: Vec<Span>,
    inner_hooks: Vec<(usize, Box<dyn FnOnce() + Send>)>,
    inside_script: BTreeMap<WorkspaceKey, Vec<Vec<WorkspaceKey>>>,
    inside_asked: BTreeMap<WorkspaceKey, usize>,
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

    /// How the keep at `keep` stands to `workspace`, as the adapter would read
    /// the paths. A keep nothing is planted for is `Apart`.
    pub fn plant_keep_relation(&self, workspace: &str, keep: &str, relation: KeepRelation) {
        self.0.lock().unwrap().relations.insert(
            (
                WorkspaceKey::new(workspace).unwrap(),
                KeepPath::new(keep).unwrap(),
            ),
            relation,
        );
    }

    /// Runs `hook` right after the `nth` call of `keep_relation` (counting
    /// from 1) has answered: what happens between the first look at the keeps
    /// and the next.
    pub fn after_keep_question(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.0
            .lock()
            .unwrap()
            .keep_hooks
            .push((nth, Box::new(hook)));
    }

    /// What each call of `keep_relation` was asked: the workspace and the
    /// paths of the keeps it was given, in order.
    pub fn keep_questions(&self) -> Vec<(WorkspaceKey, Vec<KeepPath>)> {
        self.0.lock().unwrap().keep_questions.clone()
    }

    /// A link: a place written under `from` is the same place written under
    /// `to`, as `resolve_dir` of the adapter finds it. The first link planted
    /// whose `from` is a prefix of the place is the one used.
    pub fn plant_link(&self, from: &str, to: &str) {
        self.0
            .lock()
            .unwrap()
            .links
            .push((PathBuf::from(from), PathBuf::from(to)));
    }

    /// A place that `resolve_dir` cannot read (a loop of links, no permission):
    /// asking for it, or for a place under it, fails.
    pub fn plant_unreadable(&self, place: &str) {
        self.0.lock().unwrap().unreadable.push(PathBuf::from(place));
    }

    /// The places `resolve_dir` was asked for, in order.
    pub fn resolve_questions(&self) -> Vec<PathBuf> {
        self.0.lock().unwrap().resolve_questions.clone()
    }

    /// What the walk of the roots finds: these work trees, and these
    /// directories it could not read.
    pub fn plant_discovery(&self, found: &[&str], unreadable: &[&str]) {
        self.0.lock().unwrap().discovery = Discovery {
            found: found
                .iter()
                .map(|raw| WorkspaceKey::new(*raw).unwrap())
                .collect(),
            unreadable: unreadable
                .iter()
                .map(|raw| ScanDir::new(*raw).unwrap())
                .collect(),
            roots: WalkedRoots::NotWalked,
        };
    }

    /// What each call of `find` was asked: the roots and the directory names
    /// to skip, in order.
    pub fn find_questions(&self) -> Vec<(Vec<ScanDir>, Vec<ArtifactDir>)> {
        self.0.lock().unwrap().find_questions.clone()
    }

    /// What `holds_work_tree` answers for `root`, one answer for each call in
    /// order, the last one for every call after them. A root nothing is
    /// planted for has no other work tree inside.
    pub fn plant_inner(&self, root: &str, answers: &[Inner]) {
        self.0
            .lock()
            .unwrap()
            .inner_answers
            .insert(WorkspaceKey::new(root).unwrap(), answers.to_vec());
    }

    /// The roots `holds_work_tree` was asked about, in order.
    pub fn inner_questions(&self) -> Vec<WorkspaceKey> {
        self.0.lock().unwrap().inner_questions.clone()
    }

    /// What `inside` answers for `outer`, one answer for each call in order,
    /// the last for every call after them (a workspace first used inside it
    /// between two reads).
    pub fn plant_inside(&self, outer: &str, answers: &[&[&str]]) {
        let script = answers
            .iter()
            .map(|keys| {
                keys.iter()
                    .map(|raw| WorkspaceKey::new(*raw).unwrap())
                    .collect()
            })
            .collect();
        self.0
            .lock()
            .unwrap()
            .inside_script
            .insert(WorkspaceKey::new(outer).unwrap(), script);
    }

    /// The time limits `holds_work_tree` was given, in order.
    pub fn inner_limits(&self) -> Vec<Span> {
        self.0.lock().unwrap().inner_limits.clone()
    }

    /// Runs `hook` during the `nth` call of `holds_work_tree` (counting from 1,
    /// over every root): what a walk that takes long does to the world.
    pub fn during_walk(&self, nth: usize, hook: impl FnOnce() + Send + 'static) {
        self.0
            .lock()
            .unwrap()
            .inner_hooks
            .push((nth, Box::new(hook)));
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

impl WorkspaceFinder for ScriptedWorkspaces {
    /// What was planted, with each root asked for reported as walked, unless
    /// it was planted as a directory that could not be read: then it is
    /// reported as one the walk could not go through. A root here is written
    /// as its canonical path already.
    fn find(
        &self,
        roots: &[ScanDir],
        skip: &[ArtifactDir],
        _protection: &Protection,
    ) -> impl Future<Output = Discovery> + Send {
        let mut state = self.0.lock().unwrap();
        state.find_questions.push((roots.to_vec(), skip.to_vec()));
        let walked = roots
            .iter()
            .map(|root| {
                let canonical = WorkspaceKey::new(root.as_str()).unwrap();
                if state.discovery.unreadable.contains(root) {
                    RootWalk::Unreadable {
                        written: root.clone(),
                        canonical: Some(canonical),
                    }
                } else {
                    RootWalk::Walked {
                        written: root.clone(),
                        canonical,
                    }
                }
            })
            .collect();
        let found = Discovery {
            roots: WalkedRoots::Walked(walked),
            ..state.discovery.clone()
        };
        std::future::ready(found)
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

    fn keep_relation(
        &self,
        workspace: &WorkspaceKey,
        keeps: &[Keep],
    ) -> impl Future<Output = Vec<KeepRelation>> + Send {
        let mut state = self.0.lock().unwrap();
        state.keep_questions.push((
            workspace.clone(),
            keeps.iter().map(|k| k.path().clone()).collect(),
        ));
        let relations = keeps
            .iter()
            .map(|keep| {
                state
                    .relations
                    .get(&(workspace.clone(), keep.path().clone()))
                    .copied()
                    .unwrap_or(KeepRelation::Apart)
            })
            .collect();
        let asked = state.keep_questions.len();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.keep_hooks)
            .into_iter()
            .partition(|(nth, _)| *nth == asked);
        state.keep_hooks = later;
        drop(state);
        for (_, hook) in due {
            hook();
        }
        std::future::ready(relations)
    }

    /// The rule whose directory holds the workspace by path components, the
    /// deepest one when several do, as the adapter answers it; and that it
    /// could not tell when a rule's directory is at or under a place planted
    /// as unreadable (`plant_unreadable`), as the adapter does for a directory
    /// that cannot be read.
    fn target_match(
        &self,
        workspace: &WorkspaceKey,
        rules: &[TargetRule],
    ) -> impl Future<Output = TargetMatch> + Send {
        let unreadable = {
            let state = self.0.lock().unwrap();
            rules.iter().any(|rule| {
                state
                    .unreadable
                    .iter()
                    .any(|place| Path::new(rule.under.as_str()).starts_with(place))
            })
        };
        if unreadable {
            return std::future::ready(TargetMatch::Unknown);
        }
        let at = Path::new(workspace.as_str());
        let best = rules
            .iter()
            .filter(|rule| at.starts_with(rule.under.as_str()))
            .max_by_key(|rule| Path::new(rule.under.as_str()).components().count());
        std::future::ready(best.map_or(TargetMatch::None, |rule| TargetMatch::Rule(rule.clone())))
    }

    /// The keys among `candidates` strictly inside `outer`, by path
    /// components, as the adapter answers it.
    fn inside(
        &self,
        outer: &WorkspaceKey,
        candidates: &[WorkspaceKey],
    ) -> impl Future<Output = Vec<WorkspaceKey>> + Send {
        let mut state = self.0.lock().unwrap();
        // A script planted for `outer` answers instead, one answer for each
        // call, the last for every call after them.
        let asked = state.inside_asked.entry(outer.clone()).or_insert(0);
        *asked += 1;
        let nth = *asked;
        if let Some(script) = state.inside_script.get(outer) {
            let planted = script.get(nth - 1).or_else(|| script.last()).cloned();
            if let Some(planted) = planted {
                return std::future::ready(planted);
            }
        }
        let at = Path::new(outer.as_str());
        let found = candidates
            .iter()
            .filter(|key| {
                let other = Path::new(key.as_str());
                other != at && other.starts_with(at)
            })
            .cloned()
            .collect();
        std::future::ready(found)
    }

    fn holds_work_tree(
        &self,
        root: &WorkspaceKey,
        limit: Span,
        _cancel: &CleanCancel,
    ) -> impl Future<Output = Inner> + Send {
        let mut state = self.0.lock().unwrap();
        state.inner_limits.push(limit);
        state.inner_questions.push(root.clone());
        let nth = state.inner_questions.len();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut state.inner_hooks)
            .into_iter()
            .partition(|(at, _)| *at == nth);
        state.inner_hooks = later;
        let asked = state
            .inner_questions
            .iter()
            .filter(|asked| *asked == root)
            .count();
        let answer = state
            .inner_answers
            .get(root)
            .and_then(|answers| answers.get(asked - 1).or_else(|| answers.last()))
            .copied()
            .unwrap_or(Inner::None);
        drop(state);
        // What the walk costs: the hook runs while it goes on.
        for (_, hook) in due {
            hook();
        }
        std::future::ready(answer)
    }

    /// A place is as written, except under a link planted by the test, which
    /// is replaced by where it leads; a place under an unreadable one fails.
    fn resolve_dir(
        &self,
        dir: &Path,
    ) -> impl Future<Output = Result<PathBuf, WorkspaceError>> + Send {
        let mut state = self.0.lock().unwrap();
        state.resolve_questions.push(dir.to_path_buf());
        let result = if state.unreadable.iter().any(|place| dir.starts_with(place)) {
            Err(WorkspaceError::Locate("planted by the test".into()))
        } else {
            let led = state
                .links
                .iter()
                .find_map(|(from, to)| dir.strip_prefix(from).ok().map(|rest| to.join(rest)));
            Ok(led.unwrap_or_else(|| dir.to_path_buf()))
        };
        std::future::ready(result)
    }
}
