//! A probe whose readings a test sets, and that records what it was asked.
//!
//! A reading stays what the test set until the test sets another, so a test
//! moves a resource by setting it and then moving the clock. A kind the test
//! did not script fails when it is read, as a machine that would not say; a
//! kind that was scripted to fail does too, and one that was scripted to hang
//! never returns (its future stays pending until it is dropped). Every read,
//! successful or not, is counted, so a test can say that a resource nobody
//! watches was never read.

use std::collections::BTreeMap;
use std::future::Future;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{DiskLedgerProbe, Probe, ProbeError};
use lanectl_core::domain::census::{CensusRoot, DirPath, Protection, Snapshot};
use lanectl_core::domain::cleanup::{Keep, KeepRelation, VolumeAnswer};
use lanectl_core::domain::health::{Bytes, GaugeKind, PressureLevel, Reading, VolumeName};
use lanectl_core::domain::holding::{HoldingRoot, LastWritten, RootPlace};
use lanectl_core::domain::ids::{HoldingName, WorkspaceKey};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::worktree::Read;

use super::holding::ScriptedLedger;

/// The total memory a read gives when the test set none: more than any test
/// puts available.
const DEFAULT_MEMORY_TOTAL: u64 = 1 << 50;

/// What the probe answers for one kind.
#[derive(Clone)]
enum Answer {
    /// Nothing was scripted: the read fails.
    Unscripted,
    /// The read gives this many bytes (and, for the disk, this volume).
    Reads { volume: String, bytes: u64 },
    /// The read fails.
    Fails,
    /// The read never returns, as a mount that does not answer.
    Hangs,
}

struct State {
    disk: Answer,
    /// What a disk read at one path gives, for a test of more than one disk;
    /// a path with no answer here is answered by `disk`.
    disk_at: BTreeMap<PathBuf, Answer>,
    memory: Answer,
    /// All the memory there is, which a read of memory gives with what is
    /// available.
    memory_total: u64,
    swap: Answer,
    /// Whether the memory pressure reads, fails or hangs; the stage it reads
    /// as is `pressure_level`.
    pressure: Answer,
    pressure_level: PressureLevel,
    calls: Vec<GaugeKind>,
    disk_paths: Vec<PathBuf>,
    volumes: BTreeMap<WorkspaceKey, VolumeAnswer>,
    volume_asked: Vec<(WorkspaceKey, VolumeName)>,
    /// What the disk of the ledger answers, which `Harness::ledger` hands out.
    ledger: ScriptedLedger,
}

/// The probe the use cases run on in a test.
#[derive(Clone)]
pub struct ScriptedProbe(Arc<Mutex<State>>);

impl Default for ScriptedProbe {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            disk: Answer::Unscripted,
            disk_at: BTreeMap::new(),
            memory: Answer::Unscripted,
            memory_total: DEFAULT_MEMORY_TOTAL,
            swap: Answer::Unscripted,
            pressure: Answer::Unscripted,
            pressure_level: PressureLevel::Normal,
            calls: Vec::new(),
            disk_paths: Vec::new(),
            volumes: BTreeMap::new(),
            volume_asked: Vec::new(),
            ledger: ScriptedLedger::default(),
        })))
    }
}

impl ScriptedProbe {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// The disk of the ledger this probe answers for: what the roots of the
    /// ledger take, and the census walk.
    pub fn ledger(&self) -> ScriptedLedger {
        self.state().ledger.clone()
    }

    /// The disk reads as `free` bytes free on the volume `/`, from now on.
    pub fn set_disk_free(&self, free: u64) {
        self.state().disk = Answer::Reads {
            volume: "/".to_owned(),
            bytes: free,
        };
    }

    /// The disk read at `path` gives `free` bytes free on the volume `volume`,
    /// from now on, whatever the other disks read.
    pub fn set_disk_free_at(&self, path: &str, volume: &str, free: u64) {
        self.state().disk_at.insert(
            PathBuf::from(path),
            Answer::Reads {
                volume: volume.to_owned(),
                bytes: free,
            },
        );
    }

    /// The memory reads as `bytes` available, from now on, of the total that
    /// was last set (a large one, when none was).
    pub fn set_memory_available(&self, bytes: u64) {
        self.state().memory = Answer::Reads {
            volume: String::new(),
            bytes,
        };
    }

    /// The memory reads as `available` bytes available of `total` in all, from
    /// now on.
    pub fn set_memory(&self, available: u64, total: u64) {
        let mut state = self.state();
        state.memory = Answer::Reads {
            volume: String::new(),
            bytes: available,
        };
        state.memory_total = total;
    }

    /// The swap reads as `bytes` in use, from now on.
    pub fn set_swap_used(&self, bytes: u64) {
        self.state().swap = Answer::Reads {
            volume: String::new(),
            bytes,
        };
    }

    /// The memory pressure reads as `level`, from now on.
    pub fn set_pressure(&self, level: PressureLevel) {
        let mut state = self.state();
        state.pressure = Answer::Reads {
            volume: String::new(),
            bytes: 0,
        };
        state.pressure_level = level;
    }

    /// Reading `kind` fails, from now on.
    pub fn fail(&self, kind: GaugeKind) {
        let mut state = self.state();
        match kind {
            GaugeKind::DiskFree => state.disk = Answer::Fails,
            GaugeKind::MemoryAvailable => state.memory = Answer::Fails,
            GaugeKind::SwapUsed => state.swap = Answer::Fails,
            GaugeKind::MemoryPressure => state.pressure = Answer::Fails,
            // The probe reads no process: the process table fails instead.
            GaugeKind::ProcessMemory => {}
        }
    }

    /// Reading `kind` never returns, from now on: the future stays pending
    /// until it is dropped.
    pub fn hang(&self, kind: GaugeKind) {
        let mut state = self.state();
        match kind {
            GaugeKind::DiskFree => state.disk = Answer::Hangs,
            GaugeKind::MemoryAvailable => state.memory = Answer::Hangs,
            GaugeKind::SwapUsed => state.swap = Answer::Hangs,
            GaugeKind::MemoryPressure => state.pressure = Answer::Hangs,
            // The probe reads no process: the process table's gate holds it.
            GaugeKind::ProcessMemory => {}
        }
    }

    /// The kind of every read asked for so far, in order.
    pub fn calls(&self) -> Vec<GaugeKind> {
        self.state().calls.clone()
    }

    /// The path of every disk read asked for so far, in order.
    pub fn disk_paths(&self) -> Vec<PathBuf> {
        self.state().disk_paths.clone()
    }

    /// The workspace is, or is not, on the volume the test asks about; a
    /// workspace nothing was said about is on an unknown volume.
    pub fn set_volume_of(&self, workspace: &str, answer: VolumeAnswer) {
        self.state()
            .volumes
            .insert(WorkspaceKey::new(workspace).unwrap(), answer);
    }

    /// Every question about a workspace's volume asked so far, in order.
    pub fn volume_questions(&self) -> Vec<(WorkspaceKey, VolumeName)> {
        self.state().volume_asked.clone()
    }
}

fn failure() -> Box<dyn std::error::Error + Send + Sync> {
    "planted by the test".into()
}

/// The future of a read: ready with `result`, or never ready when it hangs.
async fn answer(result: Option<Result<Reading, ProbeError>>) -> Result<Reading, ProbeError> {
    match result {
        Some(result) => result,
        None => std::future::pending().await,
    }
}

impl Probe for ScriptedProbe {
    fn disk_free(&self, path: &Path) -> impl Future<Output = Result<Reading, ProbeError>> + Send {
        let mut state = self.state();
        state.calls.push(GaugeKind::DiskFree);
        state.disk_paths.push(path.to_path_buf());
        let scripted = state.disk_at.get(path).unwrap_or(&state.disk).clone();
        let result = match &scripted {
            Answer::Reads { volume, bytes } => Some(Ok(Reading::DiskFree {
                volume: VolumeName::new(volume.clone()).unwrap(),
                free: Bytes::new(*bytes),
            })),
            Answer::Unscripted | Answer::Fails => Some(Err(ProbeError::Disk {
                path: path.to_path_buf(),
                source: failure(),
            })),
            Answer::Hangs => None,
        };
        answer(result)
    }

    fn memory_available(&self) -> impl Future<Output = Result<Reading, ProbeError>> + Send {
        let mut state = self.state();
        state.calls.push(GaugeKind::MemoryAvailable);
        let result = match &state.memory {
            Answer::Reads { bytes, .. } => Some(Ok(Reading::MemoryAvailable {
                available: Bytes::new(*bytes),
                total: Bytes::new(state.memory_total),
            })),
            Answer::Unscripted | Answer::Fails => Some(Err(ProbeError::Memory(failure()))),
            Answer::Hangs => None,
        };
        answer(result)
    }

    fn swap_used(&self) -> impl Future<Output = Result<Reading, ProbeError>> + Send {
        let mut state = self.state();
        state.calls.push(GaugeKind::SwapUsed);
        let result = match &state.swap {
            Answer::Reads { bytes, .. } => Some(Ok(Reading::SwapUsed(Bytes::new(*bytes)))),
            Answer::Unscripted | Answer::Fails => Some(Err(ProbeError::Swap(failure()))),
            Answer::Hangs => None,
        };
        answer(result)
    }

    fn memory_pressure(&self) -> impl Future<Output = Result<Reading, ProbeError>> + Send {
        let mut state = self.state();
        state.calls.push(GaugeKind::MemoryPressure);
        let result = match &state.pressure {
            Answer::Reads { .. } => Some(Ok(Reading::MemoryPressure(state.pressure_level))),
            Answer::Unscripted | Answer::Fails => Some(Err(ProbeError::Pressure(failure()))),
            Answer::Hangs => None,
        };
        answer(result)
    }

    fn same_volume(
        &self,
        workspace: &WorkspaceKey,
        volume: &VolumeName,
    ) -> impl Future<Output = VolumeAnswer> + Send {
        let mut state = self.state();
        state.volume_asked.push((workspace.clone(), volume.clone()));
        let found = state
            .volumes
            .get(workspace)
            .copied()
            .unwrap_or(VolumeAnswer::Unknown);
        std::future::ready(found)
    }
}

impl DiskLedgerProbe for ScriptedProbe {
    fn root_place(
        &self,
        root: &HoldingRoot,
        others: &[(HoldingName, HoldingRoot)],
        workspaces: &[WorkspaceKey],
    ) -> impl Future<Output = RootPlace> + Send {
        let ledger = self.ledger();
        std::future::ready(ledger.root_place_now(root, others, workspaces))
    }

    fn measure(&self, root: &HoldingRoot) -> impl Future<Output = Read<Bytes>> + Send {
        let ledger = self.ledger();
        std::future::ready(ledger.measure_now(root))
    }

    fn last_written(&self, root: &HoldingRoot) -> impl Future<Output = Read<LastWritten>> + Send {
        let ledger = self.ledger();
        std::future::ready(ledger.last_written_now(root))
    }

    fn keep_relation(
        &self,
        root: &HoldingRoot,
        keeps: &[Keep],
    ) -> impl Future<Output = Vec<KeepRelation>> + Send {
        let ledger = self.ledger();
        std::future::ready(ledger.keep_relation_now(root, keeps))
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
        let ledger = self.ledger();
        let snapshot = ledger.survey_now(scan, protection, holdings, top, reported, at);
        std::future::ready(snapshot)
    }
}
