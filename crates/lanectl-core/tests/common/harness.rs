//! The fake ports put together into an `App`, and the requests tests make.

use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::{PartialLane, PartialSettings, SourcedSettings};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, AcquireRequest, App, Boot, DaemonEnd, DaemonError, Ports,
    RunRequest, Settings, StatusError, StatusReport, WaitMode,
};
use lanectl_core::domain::ids::{LaneName, LeaseId, OwnerName, ResourceClass};
use lanectl_core::domain::job::CommandLine;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::{DaemonBeat, Mark, ProgramSeen};

use super::cleaner::ScriptedCleaner;
use super::clock::ManualClock;
use super::holding::{ScriptedEngine, ScriptedLedger};
use super::ids::FixedIds;
use super::probe::ScriptedProbe;
use super::process::ScriptedProcessTable;
use super::program::{HERE, HERE_MARK, ScriptedPrograms};
use super::runner::ScriptedRunner;
use super::signals::ScriptedSignals;
use super::stopper::ScriptedStopper;
use super::store::MemoryStore;
use super::workspace::ScriptedWorkspaces;
use super::worktrees::ScriptedWorktrees;

/// The app a test runs, over the fakes.
pub type TestApp = App<
    MemoryStore,
    ManualClock,
    FixedIds,
    ScriptedProcessTable,
    ScriptedRunner,
    ScriptedSignals,
    ScriptedWorkspaces,
    ScriptedProbe,
    ScriptedCleaner,
    ScriptedStopper,
    ScriptedWorktrees,
>;

/// When the fake clock starts.
pub const START: Timestamp = Timestamp::from_micros(1_000_000_000_000);

/// A time well before [`START`], for processes that were already running.
pub const EARLIER: Timestamp = Timestamp::from_micros(500_000_000_000);

/// The process of the beat [`Harness::status`] plants when no daemon wrote one.
pub const DAEMON_PID: u32 = 1;

/// A length of time in seconds.
pub fn secs(n: u64) -> Span {
    Span::from_secs(n)
}

/// An owner name.
pub fn owner(name: &str) -> OwnerName {
    OwnerName::new(name).unwrap()
}

/// The settings with one edit made in the command-line layer, with the layer
/// each value came from: what a process of the tests runs with.
pub fn settings(edit: impl FnOnce(&mut PartialSettings)) -> SourcedSettings {
    sourced(edit)
}

/// The settings with one edit made in the command-line layer, with the layer
/// each value came from.
pub fn sourced(edit: impl FnOnce(&mut PartialSettings)) -> SourcedSettings {
    let mut args = PartialSettings::default();
    edit(&mut args);
    Settings::layered(PartialSettings::default(), PartialSettings::default(), args).unwrap()
}

/// The built-in defaults, with their layers.
pub fn defaults() -> SourcedSettings {
    sourced(|_| {})
}

/// The settings with the capacity of the `build` class on the `local` lane set.
pub fn settings_with_capacity(slots: u32) -> SourcedSettings {
    settings(|args| {
        args.lanes.insert(
            LaneName::new("local").unwrap(),
            PartialLane {
                kind: None,
                capacities: [(ResourceClass::new("build").unwrap(), slots)].into(),
                bursts: [].into(),
            },
        );
    })
}

/// The settings with the capacity and the burst of the `build` class on the
/// `local` lane set.
pub fn settings_with_burst(slots: u32, burst: u32) -> SourcedSettings {
    settings(|args| {
        args.lanes.insert(
            LaneName::new("local").unwrap(),
            PartialLane {
                kind: None,
                capacities: [(ResourceClass::new("build").unwrap(), slots)].into(),
                bursts: [(ResourceClass::new("build").unwrap(), burst)].into(),
            },
        );
    })
}

/// One lanectl process: its app, and handles to the fakes under it.
pub struct Harness {
    /// The use cases.
    pub app: TestApp,
    /// The store, shared with every process of the test.
    pub store: MemoryStore,
    /// The clock, shared with every process of the test.
    pub clock: ManualClock,
    /// The ids, shared with every process of the test.
    pub ids: FixedIds,
    /// This process's view of the process table.
    pub processes: ScriptedProcessTable,
    /// The runner of this process.
    pub runner: ScriptedRunner,
    /// The signals this process receives.
    pub signals: ScriptedSignals,
    /// The workspace inspector, shared with every process of the test.
    pub workspaces: ScriptedWorkspaces,
    /// The probe of this process.
    pub probe: ScriptedProbe,
    /// The cleaner, shared with every process of the test.
    pub cleaner: ScriptedCleaner,
    /// The disk of the ledger, which the probe of this process answers for.
    pub ledger: ScriptedLedger,
    /// The container engine, which the cleaner answers for.
    pub engine: ScriptedEngine,
    /// The stopper of this process.
    pub stopper: ScriptedStopper,
    /// The worktrees port, shared with every process of the test.
    pub trees: ScriptedWorktrees,
    /// The program files `status` asks about, shared with every process of the
    /// test; the program that asks is the one at [`HERE`].
    pub programs: ScriptedPrograms,
    settings: SourcedSettings,
}

impl Harness {
    /// A process with the default settings.
    pub fn new() -> Self {
        Self::with_settings(settings(|_| {}))
    }

    /// A process with these settings; lanectl itself is process 100.
    pub fn with_settings(settings: SourcedSettings) -> Self {
        let clock = ManualClock::new(START);
        Self::build(
            MemoryStore::default(),
            clock.clone(),
            FixedIds::default(),
            ScriptedWorkspaces::default(),
            ScriptedCleaner::with_clock(clock),
            ScriptedWorktrees::default(),
            100,
            settings,
        )
    }

    /// Another lanectl process over the same store, clock and ids, with a
    /// process table, runner and signals of its own. It is process `pid`.
    pub fn another_process(&self, pid: u32) -> Self {
        self.another_process_with(pid, self.settings.clone())
    }

    /// Another lanectl process, as [`Self::another_process`], that runs with
    /// these settings instead: a setting changed between two runs of the
    /// daemon.
    pub fn another_process_with(&self, pid: u32, settings: SourcedSettings) -> Self {
        Self::build(
            self.store.clone(),
            self.clock.clone(),
            self.ids.clone(),
            self.workspaces.clone(),
            self.cleaner.clone(),
            self.trees.clone(),
            pid,
            settings,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one fake of each port that is shared between processes, and the process itself"
    )]
    fn build(
        store: MemoryStore,
        clock: ManualClock,
        ids: FixedIds,
        workspaces: ScriptedWorkspaces,
        cleaner: ScriptedCleaner,
        worktrees: ScriptedWorktrees,
        pid: u32,
        settings: SourcedSettings,
    ) -> Self {
        let processes = ScriptedProcessTable::default();
        processes.set_current(pid, EARLIER);
        let runner = ScriptedRunner::new(clock.clone());
        let signals = ScriptedSignals::new(clock.clone());
        let probe = ScriptedProbe::default();
        let ledger = probe.ledger();
        let engine = cleaner.engine();
        let stopper = ScriptedStopper::default();
        stopper.watch(&store);
        let ports = Ports {
            store: store.clone(),
            clock: clock.clone(),
            ids: ids.clone(),
            processes: processes.clone(),
            runner: runner.clone(),
            signals: signals.clone(),
            workspaces: workspaces.clone(),
            probe: probe.clone(),
            cleaner: cleaner.clone(),
            stopper: stopper.clone(),
            trees: worktrees.clone(),
        };
        Self {
            app: App::new(ports, settings.clone()),
            store,
            clock,
            ids,
            processes,
            runner,
            signals,
            workspaces,
            ledger,
            engine,
            probe,
            cleaner,
            stopper,
            trees: worktrees,
            programs: ScriptedPrograms::default(),
            settings,
        }
    }

    /// What a daemon of the tests starts with: this program.
    pub fn boot(&self) -> Boot {
        Boot {
            version: "0.1.0".to_owned(),
            program: ProgramSeen {
                shown: HERE.to_owned(),
                mark: Mark::Read(HERE_MARK.to_owned()),
            },
        }
    }

    /// Runs the daemon, started with [`Self::boot`].
    pub async fn daemon(&self) -> Result<DaemonEnd, DaemonError> {
        self.app.daemon(self.boot()).await
    }

    /// Runs the daemon started with `boot`.
    pub async fn daemon_with(&self, boot: Boot) -> Result<DaemonEnd, DaemonError> {
        self.app.daemon(boot).await
    }

    /// `status` as the daemon answers it, with the settings of this process.
    /// The daemon that answers has always recorded its start, so a store with
    /// no beat is given one first ([`DAEMON_PID`], started at [`EARLIER`],
    /// beating now), as a daemon that started without a round would leave.
    pub async fn status(&self) -> Result<StatusReport, StatusError> {
        if self.store.daemon_beat().is_none() {
            self.store.plant_daemon_beat(DaemonBeat::start(
                owner("lanectl-daemon"),
                ProcessIdentity::new(DAEMON_PID, EARLIER),
                self.clock.now(),
            ));
        }
        self.app.status(&self.programs).await
    }

    /// Takes a slot for `name` held by heartbeats within `ttl` seconds, without
    /// waiting, and returns the lease.
    pub async fn occupy(&self, name: &str, ttl: u64) -> LeaseId {
        let request = acquire_request(
            name,
            AcquireHolder::Heartbeat { ttl: secs(ttl) },
            WaitMode::No,
        );
        match self.app.acquire(request).await.unwrap() {
            AcquireReport::Granted { lease } => lease,
            other => panic!("the slot was not free: {other:?}"),
        }
    }
}

/// A `run` of `program` with `args`, under the owner name `agent`.
pub fn run_request(program: &str, args: &[&str]) -> RunRequest {
    RunRequest {
        command: CommandLine::new(program, args.iter().map(|a| (*a).to_owned()).collect()),
        owner: owner("agent"),
        workspace: None,
        recipes: Vec::new(),
        class: None,
        priority: None,
        wait_timeout: None,
        max_hold: None,
    }
}

/// An `acquire` under `name`.
pub fn acquire_request(name: &str, holder: AcquireHolder, wait: WaitMode) -> AcquireRequest {
    AcquireRequest {
        owner: owner(name),
        what: "manual work".to_owned(),
        workspace: None,
        recipes: Vec::new(),
        class: None,
        priority: None,
        holder,
        wait,
    }
}

/// Starts `request` on the manual clock until it first sleeps, then drops it:
/// the job stays in the line with nobody polling for it, as if its process had
/// stopped. The clock is left in the automatic mode.
pub async fn leave_waiting(harness: &Harness, request: RunRequest) {
    harness.clock.set_auto(false);
    tokio::select! {
        biased;
        _ = harness.app.run(request) => panic!("the run did not wait"),
        () = harness.clock.until_sleeping() => {}
    }
    harness.clock.set_auto(true);
}
