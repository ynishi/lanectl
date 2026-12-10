//! The fake of the census walk: a disk that answers with the survey the test
//! scripted, stamped with the time it was asked at, and a state for each
//! directory that was reported (present unless the test says otherwise). It
//! records what it was asked, so a test can say that the disk was never walked.
//!
//! `ScriptedLedger` is a part of the probe of the harness, which hands it out
//! (`Harness::ledger`).

use std::future::{Future, ready};
use std::num::NonZeroU16;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::DiskLedgerProbe;
use lanectl_core::domain::census::{
    CensusRoot, DirPath, DirState, Protection, Snapshot, TopDir, Withheld,
};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::time::Timestamp;

/// One gibibyte, for sizes written as `3 * GIB`.
pub const GIB: u64 = 1024 * 1024 * 1024;

/// A directory path of the census.
pub fn dir(raw: &str) -> DirPath {
    DirPath::new(raw).unwrap()
}

/// A listed directory of `bytes`, in the listed directory `parent`.
pub fn outside(path: &str, bytes: u64, parent: Option<&str>) -> TopDir {
    TopDir {
        dir: dir(path),
        size: Bytes::new(bytes),
        parent: parent.map(dir),
    }
}

/// What the census walk finds, as the test scripts it.
#[derive(Debug, Clone, Default)]
pub struct Survey {
    /// The largest directories, each with its parent.
    pub top: Vec<TopDir>,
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
    /// How many directories were asked for.
    pub top: u16,
    /// The directories already reported.
    pub reported: Vec<String>,
}

#[derive(Default)]
struct LedgerState {
    survey: Survey,
    surveys: Vec<SurveyAsked>,
}

/// The disk of the census in a test.
#[derive(Clone, Default)]
pub struct ScriptedLedger(Arc<Mutex<LedgerState>>);

impl ScriptedLedger {
    fn state(&self) -> MutexGuard<'_, LedgerState> {
        self.0.lock().unwrap()
    }

    /// What the census walk finds, from now on.
    pub fn script_survey(&self, survey: Survey) {
        self.state().survey = survey;
    }

    /// Every walk asked for so far.
    pub fn surveys(&self) -> Vec<SurveyAsked> {
        self.state().surveys.clone()
    }

    /// How many calls of any kind the disk was asked.
    pub fn calls(&self) -> usize {
        self.state().surveys.len()
    }

    /// What a walk asked now gives.
    pub fn survey_now(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> Snapshot {
        let mut state = self.state();
        state.surveys.push(SurveyAsked {
            scan: scan.iter().map(|root| root.as_str().to_owned()).collect(),
            protection: protection.clone(),
            top: top.get(),
            reported: reported.iter().map(|dir| dir.as_str().to_owned()).collect(),
        });
        let survey = state.survey.clone();
        Snapshot {
            at,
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
    fn survey(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> impl Future<Output = Snapshot> + Send {
        let snapshot = self.survey_now(scan, protection, top, reported, at);
        ready(snapshot)
    }
}
