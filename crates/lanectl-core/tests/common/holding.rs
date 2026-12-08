//! The fakes of the ledger's ports: a disk that answers from tables the test
//! sets, and a container engine that says which volumes are in use. Both record
//! what they were asked, so a test can say that something was never asked.
//!
//! A size, a time or a busy that the test did not script fails when it is read,
//! as a disk that would not say; a keep that the test did not place is apart
//! from every root. The census walk answers with the survey the test scripted,
//! stamped with the time it was asked at, and a state for each directory that
//! was reported (present unless the test says otherwise).
//!
//! `ScriptedLedger` is the disk side: the probe of the harness hands it out
//! (`Harness::ledger`). `ScriptedEngine` is the engine side: the cleaner of the
//! harness hands it out (`Harness::engine`), because the engine is bound on the
//! same port as the tools that remove.

use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::num::NonZeroU16;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{ContainerEngine, DiskLedgerProbe};
use lanectl_core::domain::census::{
    CensusRoot, DirPath, DirState, HeldSize, Placement, Protection, Snapshot, TopDir, Withheld,
};
use lanectl_core::domain::cleanup::{Keep, KeepRelation, ToolProgram};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::holding::{
    Busy, ContainerVolume, HoldingRoot, LastWritten, RootPlace, Volumes,
};
use lanectl_core::domain::ids::{HoldingName, WorkspaceKey};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::worktree::Read;

/// One gibibyte, for sizes written as `3 * GIB`.
pub const GIB: u64 = 1024 * 1024 * 1024;

/// A directory path of the census.
pub fn dir(raw: &str) -> DirPath {
    DirPath::new(raw).unwrap()
}

/// A listed directory under no root of the ledger.
pub fn outside(path: &str, bytes: u64, parent: Option<&str>) -> TopDir {
    TopDir {
        dir: dir(path),
        size: Bytes::new(bytes),
        placement: Placement::Outside,
        parent: parent.map(dir),
    }
}

/// A listed directory the adapter placed in the root of this holding.
pub fn held_dir(path: &str, bytes: u64, holding: &str, parent: Option<&str>) -> TopDir {
    TopDir {
        dir: dir(path),
        size: Bytes::new(bytes),
        placement: Placement::Held(HoldingName::new(holding).unwrap()),
        parent: parent.map(dir),
    }
}

/// What the census walk finds, as the test scripts it.
#[derive(Debug, Clone, Default)]
pub struct Survey {
    /// The largest directories, each placed and with its parent.
    pub top: Vec<TopDir>,
    /// The size of the root of each holding.
    pub held: Vec<HeldSize>,
    /// The directories that could not be read.
    pub unreadable: Vec<DirPath>,
    /// The directories the walk did not look at, or not at all of, and why.
    pub withheld: Vec<Withheld>,
    /// What each directory that was reported is found to be now; one not listed
    /// is present.
    pub states: Vec<(DirPath, DirState)>,
}

/// What a walk was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurveyAsked {
    /// The roots of the walk.
    pub scan: Vec<String>,
    /// What the walk was told to keep out of.
    pub protection: Protection,
    /// The name and the root of each holding.
    pub holdings: Vec<(String, String)>,
    /// How many directories were asked for.
    pub top: u16,
    /// The directories already reported.
    pub reported: Vec<String>,
}

#[derive(Default)]
struct LedgerState {
    sizes: BTreeMap<String, Read<Bytes>>,
    written: BTreeMap<String, Read<LastWritten>>,
    relations: BTreeMap<(String, String), KeepRelation>,
    places: BTreeMap<String, RootPlace>,
    survey: Survey,
    measured: Vec<String>,
    written_asked: Vec<String>,
    keep_questions: Vec<(String, Vec<String>)>,
    place_questions: Vec<(String, Vec<String>)>,
    place_workspaces: Vec<Vec<String>>,
    surveys: Vec<SurveyAsked>,
}

/// The disk of the ledger in a test.
#[derive(Clone, Default)]
pub struct ScriptedLedger(Arc<Mutex<LedgerState>>);

impl ScriptedLedger {
    fn state(&self) -> MutexGuard<'_, LedgerState> {
        self.0.lock().unwrap()
    }

    /// The root takes `bytes`, from now on.
    pub fn set_size(&self, root: &str, bytes: u64) {
        self.state()
            .sizes
            .insert(root.to_owned(), Read::Got(Bytes::new(bytes)));
    }

    /// The size of the root cannot be read, from now on.
    pub fn fail_size(&self, root: &str) {
        self.state().sizes.insert(root.to_owned(), Read::Failed);
    }

    /// Something below the root was last written at `at`.
    pub fn set_last_written(&self, root: &str, at: Timestamp) {
        self.state()
            .written
            .insert(root.to_owned(), Read::Got(LastWritten::At(at)));
    }

    /// Nothing below the root has a time.
    pub fn set_nothing_written(&self, root: &str) {
        self.state()
            .written
            .insert(root.to_owned(), Read::Got(LastWritten::Empty));
    }

    /// The time of the last write below the root cannot be read.
    pub fn fail_last_written(&self, root: &str) {
        self.state().written.insert(root.to_owned(), Read::Failed);
    }

    /// The keep at `keep` stands this way to the root.
    pub fn plant_keep_relation(&self, root: &str, keep: &str, relation: KeepRelation) {
        self.state()
            .relations
            .insert((root.to_owned(), keep.to_owned()), relation);
    }

    /// The root stands this way, from now on: as the adapter would find it
    /// after making the paths canonical. A root nothing was said of is of a
    /// place that could not be told.
    pub fn set_place(&self, root: &str, place: RootPlace) {
        self.state().places.insert(root.to_owned(), place);
    }

    /// What the census walk finds, from now on.
    pub fn script_survey(&self, survey: Survey) {
        self.state().survey = survey;
    }

    /// Every question about where a root stands: the root, and the names of
    /// the other holdings it was asked against.
    pub fn place_questions(&self) -> Vec<(String, Vec<String>)> {
        self.state().place_questions.clone()
    }

    /// The workspaces each question about where a root stands was asked
    /// against, in the order of `place_questions`.
    pub fn place_workspaces(&self) -> Vec<Vec<String>> {
        self.state().place_workspaces.clone()
    }

    /// Every root a size was asked of, in order.
    pub fn measured(&self) -> Vec<String> {
        self.state().measured.clone()
    }

    /// Every root the time of the last write was asked of, in order.
    pub fn last_written_asked(&self) -> Vec<String> {
        self.state().written_asked.clone()
    }

    /// Every question about keeps: the root, and the paths of the keeps.
    pub fn keep_questions(&self) -> Vec<(String, Vec<String>)> {
        self.state().keep_questions.clone()
    }

    /// Every walk asked for so far.
    pub fn surveys(&self) -> Vec<SurveyAsked> {
        self.state().surveys.clone()
    }

    /// How many calls of any kind the disk was asked.
    pub fn calls(&self) -> usize {
        let state = self.state();
        state.measured.len()
            + state.written_asked.len()
            + state.keep_questions.len()
            + state.place_questions.len()
            + state.surveys.len()
    }

    /// What a size asked now gives (and the question is recorded).
    pub fn measure_now(&self, root: &HoldingRoot) -> Read<Bytes> {
        let mut state = self.state();
        state.measured.push(root.as_str().to_owned());
        state
            .sizes
            .get(root.as_str())
            .copied()
            .unwrap_or(Read::Failed)
    }

    /// What the time of the last write asked now gives.
    pub fn last_written_now(&self, root: &HoldingRoot) -> Read<LastWritten> {
        let mut state = self.state();
        state.written_asked.push(root.as_str().to_owned());
        state
            .written
            .get(root.as_str())
            .copied()
            .unwrap_or(Read::Failed)
    }

    /// What the keeps asked about a root give now.
    pub fn keep_relation_now(&self, root: &HoldingRoot, keeps: &[Keep]) -> Vec<KeepRelation> {
        let mut state = self.state();
        state.keep_questions.push((
            root.as_str().to_owned(),
            keeps
                .iter()
                .map(|keep| keep.path().as_str().to_owned())
                .collect(),
        ));
        keeps
            .iter()
            .map(|keep| {
                state
                    .relations
                    .get(&(root.as_str().to_owned(), keep.path().as_str().to_owned()))
                    .copied()
                    .unwrap_or(KeepRelation::Apart)
            })
            .collect()
    }

    /// Where a root stands now (and the question is recorded).
    pub fn root_place_now(
        &self,
        root: &HoldingRoot,
        others: &[(HoldingName, HoldingRoot)],
        workspaces: &[WorkspaceKey],
    ) -> RootPlace {
        let mut state = self.state();
        state.place_questions.push((
            root.as_str().to_owned(),
            others
                .iter()
                .map(|(name, _)| name.as_str().to_owned())
                .collect(),
        ));
        state.place_workspaces.push(
            workspaces
                .iter()
                .map(|key| key.as_str().to_owned())
                .collect(),
        );
        state
            .places
            .get(root.as_str())
            .cloned()
            .unwrap_or(RootPlace::Unknown)
    }

    /// What a walk asked now gives.
    pub fn survey_now(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        holdings: &[(HoldingName, HoldingRoot)],
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> Snapshot {
        let mut state = self.state();
        state.surveys.push(SurveyAsked {
            scan: scan.iter().map(|root| root.as_str().to_owned()).collect(),
            protection: protection.clone(),
            holdings: holdings
                .iter()
                .map(|(name, root)| (name.as_str().to_owned(), root.as_str().to_owned()))
                .collect(),
            top: top.get(),
            reported: reported.iter().map(|dir| dir.as_str().to_owned()).collect(),
        });
        let survey = state.survey.clone();
        Snapshot {
            at,
            held: survey.held,
            top: survey.top,
            unreadable: survey.unreadable,
            withheld: survey.withheld,
            reported: reported
                .iter()
                .map(|dir| {
                    let found = survey
                        .states
                        .iter()
                        .find(|(listed, _)| listed == dir)
                        .map_or(DirState::Present, |(_, found)| *found);
                    (dir.clone(), found)
                })
                .collect(),
        }
    }
}

impl DiskLedgerProbe for ScriptedLedger {
    fn root_place(
        &self,
        root: &HoldingRoot,
        others: &[(HoldingName, HoldingRoot)],
        workspaces: &[WorkspaceKey],
    ) -> impl Future<Output = RootPlace> + Send {
        ready(self.root_place_now(root, others, workspaces))
    }

    fn measure(&self, root: &HoldingRoot) -> impl Future<Output = Read<Bytes>> + Send {
        ready(self.measure_now(root))
    }

    fn last_written(&self, root: &HoldingRoot) -> impl Future<Output = Read<LastWritten>> + Send {
        ready(self.last_written_now(root))
    }

    fn keep_relation(
        &self,
        root: &HoldingRoot,
        keeps: &[Keep],
    ) -> impl Future<Output = Vec<KeepRelation>> + Send {
        ready(self.keep_relation_now(root, keeps))
    }

    fn survey(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        holdings: &[(HoldingName, HoldingRoot)],
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> impl Future<Output = Snapshot> + Send {
        let snapshot = self.survey_now(scan, protection, holdings, top, reported, at);
        ready(snapshot)
    }
}

/// What the engine answers.
#[derive(Clone)]
enum Said {
    /// Nothing was scripted, or it was scripted to fail.
    Fails,
    /// These volumes are in use (none: all idle).
    InUse(Vec<String>),
}

struct EngineState {
    said: Said,
    asked: Vec<(String, Vec<String>)>,
}

impl Default for EngineState {
    fn default() -> Self {
        Self {
            said: Said::Fails,
            asked: Vec::new(),
        }
    }
}

/// The container engine in a test.
#[derive(Clone, Default)]
pub struct ScriptedEngine(Arc<Mutex<EngineState>>);

impl ScriptedEngine {
    fn state(&self) -> MutexGuard<'_, EngineState> {
        self.0.lock().unwrap()
    }

    /// These of the volumes asked about are in use, from now on.
    pub fn set_in_use(&self, volumes: &[&str]) {
        self.state().said = Said::InUse(volumes.iter().map(|v| (*v).to_owned()).collect());
    }

    /// No volume is in use, from now on.
    pub fn set_idle(&self) {
        self.set_in_use(&[]);
    }

    /// The engine cannot be asked, from now on.
    pub fn fail(&self) {
        self.state().said = Said::Fails;
    }

    /// Every question asked so far: the engine, and the volumes.
    pub fn asked(&self) -> Vec<(String, Vec<String>)> {
        self.state().asked.clone()
    }

    /// How many times the engine was asked.
    pub fn calls(&self) -> usize {
        self.state().asked.len()
    }

    /// What the engine says now of these volumes (and the question is recorded).
    pub fn volumes_in_use_now(&self, engine: &ToolProgram, volumes: &Volumes) -> Read<Busy> {
        let mut state = self.state();
        state.asked.push((
            engine.as_str().to_owned(),
            volumes
                .iter()
                .map(|volume| volume.as_str().to_owned())
                .collect(),
        ));
        match &state.said {
            Said::Fails => Read::Failed,
            Said::InUse(names) => {
                let used: Vec<ContainerVolume> = volumes
                    .iter()
                    .filter(|volume| names.iter().any(|name| name == volume.as_str()))
                    .cloned()
                    .collect();
                if used.is_empty() {
                    Read::Got(Busy::Idle)
                } else {
                    Read::Got(Busy::InUse(used))
                }
            }
        }
    }
}

impl ContainerEngine for ScriptedEngine {
    fn volumes_in_use(
        &self,
        engine: &ToolProgram,
        volumes: &Volumes,
    ) -> impl Future<Output = Read<Busy>> + Send {
        ready(self.volumes_in_use_now(engine, volumes))
    }
}
