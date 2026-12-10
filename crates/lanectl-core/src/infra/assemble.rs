//! Putting the adapters together: the one place that knows which adapter
//! answers which port.
//!
//! ```text
//!   assemble(settings, locations)   the daemon's: the one command that has a store
//!       state dir ──create if missing, and the parents it lacks, mode 0700──> StoreDir (nothing read yet)
//!       TokioClock  UuidIds  SysinfoProcesses  LocalRunner  TokioSignals::install()  FsWorkspaces  NixStopper
//!       MachineProbe    (SysinfoProbe and PressureProbe for Probe, DiskLedgerFs for DiskLedgerProbe, built with the guarded
//!                        directories: the home, the directory of the settings file and the state directory)
//!       MachineCleaner  (FsCleaner for Cleaner, OutputClockReader and CleanTools, ContainerEngineCli for ContainerEngine)
//!       GitWorktrees (the `git` of worktrees.git, each read under timing.probe_timeout)
//!       FsPrograms (the program files, for `status` and for the daemon's record of its program)
//!       ──> Assembled { ports: LocalPorts, files: FsPrograms }
//!
//!   the daemon, holding the lock of the state directory:
//!       into_daemon(assembled.ports)
//!         placement: the directory, state.json, history/     (a line in the log says what was found)
//!                              private ─────────> Placed::Private
//!                              loose ──tighten──> Placed::Private | Placed::CouldNotTighten
//!                              not the user's ──> Placed::NotOwner
//!         FileStore::open(state dir)          the files read into memory; a store of version 1
//!                                             upgraded first (store_files::v1)
//!         ──> DaemonPorts
//!
//!   assemble_client(settings, locations)     every other command: the ports with NoStore; no state dir, no store
//!       ──> ClientPorts ── App::new(..).through(the daemon)
//!
//!   local_service(env)    the service manager of the platform, on its own: it needs no store
//!       macOS  LaunchdService  $HOME/Library/LaunchAgents, the user's id, ProcessCommands, TokioClock
//!       Linux  SystemdService  $XDG_CONFIG_HOME/systemd/user, ProcessCommands
//!       other  UnsupportedService
//! ```
//!
//! # Invariants
//!
//! - The command calls this and [`local_service`] and nothing else to build its
//!   ports, so the choice of adapters is written once.
//! - The service manager is not one of the [`LocalPorts`]: `service install`,
//!   `uninstall` and `status` neither create the state directory nor open the
//!   store, so they work when the store is locked or damaged.
//! - The real command runner, which can start `launchctl` and `systemctl`, is
//!   made in [`local_service`] and nowhere else.
//! - [`assemble`] must run inside a tokio runtime with the I/O, timer and signal
//!   drivers enabled: the signal handlers are registered here (see
//!   [`signals_tokio`](super::signals_tokio) for what that changes for the
//!   process).
//! - The files of the store are read by [`into_daemon`] only, which the daemon
//!   calls once it holds the lock of the state directory, so one process at a
//!   time has them.
//! - What lanectl makes new is private to the user from the start: the state
//!   directory, and any parent of it that was not there, are made with the mode
//!   0700, and the files of the store with 0600 (by the store). The daemon, the
//!   one caller of [`assemble`], makes every place there that is the user's and
//!   loose private, once, and a line in the log says so. A place that belongs
//!   to another user is never changed. Another command opens no store and
//!   never changes a mode.
//!
//! # Errors
//!
//! [`AssembleError::StateDir`]: the directory could not be created (a file in
//! its place, no permission); fix the path or set `LANECTL_STATE_DIR`.
//! [`AssembleError::Store`]: the files of the store could not be read.
//! [`AssembleError::Signals`]: the signal handlers could not be registered.

use core::num::NonZeroU16;
use std::io;
use std::path::PathBuf;

use thiserror::Error;

use super::clean_tools::ToolChild;
use super::cleaner_fs::FsCleaner;
use super::clock_tokio::TokioClock;
use super::config_toml::{Environment, Locations};
use super::container_engine::ContainerEngineCli;
use super::disk_ledger_fs::{DiskLedgerFs, GuardedDirs};
use super::id_uuid::UuidIds;
use super::placement::{self, Placed};
use super::probe_pressure::PressureProbe;
use super::probe_sysinfo::SysinfoProbe;
use super::process_sysinfo::SysinfoProcesses;
use super::program_fs::FsPrograms;
use super::runner_local::LocalRunner;
#[cfg(lanectl_platform = "macos")]
use super::service_launchd::{self, LaunchdService};
#[cfg(lanectl_platform)]
use super::service_run::ProcessCommands;
#[cfg(lanectl_platform = "linux")]
use super::service_systemd::{self, SystemdService};
#[cfg(not(lanectl_platform))]
use super::service_unsupported::UnsupportedService;
use super::signals_tokio::{SignalsError, TokioSignals};
use super::stopper_nix::NixStopper;
use super::store_files::{FileStore, HISTORY_DIR, STATE_FILE};
use super::store_none::NoStore;
use super::workspace_fs::FsWorkspaces;
use super::worktrees_git::GitWorktrees;
use crate::app::Ports;
use crate::app::ports::{
    CleanTools, Cleaner, CleanerError, ContainerEngine, DiskLedgerProbe, OutputClockReader, Probe,
    ProbeError, RunnerError, StoreError,
};
use crate::app::settings::Settings;
use crate::domain::census::{CensusRoot, DirPath, Protection, Snapshot};
use crate::domain::cleanup::{
    ArtifactCandidate, ArtifactDir, ArtifactRule, Boundaries, BoundaryAnswer, EntryRefusal,
    ItemOutcome, Keep, KeepRelation, ListRequest, ListedName, OutputSeen, PlaceDir, PlaceRecipe,
    Places, RemovalItem, ToolProgram, VolumeAnswer,
};
use crate::domain::health::{Bytes, Reading, VolumeName};
use crate::domain::holding::{
    Busy, GuardedDir, HoldingRoot, LastWritten, RootPlace, Volumes, WholeRemoval,
};
use crate::domain::ids::{HoldingName, RecipeName, WorkspaceKey};
use crate::domain::job::CommandLine;
use crate::domain::time::Timestamp;
use crate::domain::worktree::Read;

/// The service manager of this platform.
#[cfg(lanectl_platform = "macos")]
pub type LocalService = LaunchdService<ProcessCommands, TokioClock>;

/// The service manager of this platform.
#[cfg(lanectl_platform = "linux")]
pub type LocalService = SystemdService<ProcessCommands>;

/// The service manager of this platform.
#[cfg(not(lanectl_platform))]
pub type LocalService = UnsupportedService;

/// Where the store of the daemon is, before it is read: the state directory,
/// made already. [`into_daemon`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreDir(pub PathBuf);

/// The ports of the daemon before it holds the lock of its state directory:
/// the store is not read yet.
pub type LocalPorts = Ports<
    StoreDir,
    TokioClock,
    UuidIds,
    SysinfoProcesses,
    LocalRunner,
    TokioSignals,
    FsWorkspaces,
    MachineProbe,
    MachineCleaner,
    NixStopper,
    GitWorktrees,
>;

/// What reads the machine: the disk, memory and swap, the stage of the memory
/// pressure, and the file system for the ledger. [`Probe`] is answered by the
/// adapter of the disk, memory and swap and, for the pressure, by the adapter
/// of the operating system's own stage; [`DiskLedgerProbe`] by the walk of the
/// file system, each as it is alone.
#[derive(Debug, Clone, Default)]
pub struct MachineProbe {
    /// Answers [`Probe`] but for the memory pressure.
    pub sysinfo: SysinfoProbe,
    /// Answers [`Probe::memory_pressure`]: the stage the operating system itself
    /// reports.
    pub pressure: PressureProbe,
    /// Answers [`DiskLedgerProbe`].
    pub ledger: DiskLedgerFs,
    /// The directories no root of a work copy may be or contain (the home, and
    /// the settings and the state of lanectl), which [`DiskLedgerProbe::root_place`]
    /// tells a root apart from.
    pub guarded: GuardedDirs,
}

impl Probe for MachineProbe {
    async fn disk_free(&self, path: &std::path::Path) -> Result<Reading, ProbeError> {
        self.sysinfo.disk_free(path).await
    }

    async fn memory_available(&self) -> Result<Reading, ProbeError> {
        self.sysinfo.memory_available().await
    }

    async fn swap_used(&self) -> Result<Reading, ProbeError> {
        self.sysinfo.swap_used().await
    }

    async fn memory_pressure(&self) -> Result<Reading, ProbeError> {
        self.pressure.read().await
    }

    async fn same_volume(&self, workspace: &WorkspaceKey, volume: &VolumeName) -> VolumeAnswer {
        self.sysinfo.same_volume(workspace, volume).await
    }
}

impl DiskLedgerProbe for MachineProbe {
    async fn root_place(
        &self,
        root: &HoldingRoot,
        others: &[(HoldingName, HoldingRoot)],
        workspaces: &[WorkspaceKey],
    ) -> RootPlace {
        self.ledger
            .root_place_with(root, others, workspaces, &self.guarded)
            .await
    }

    async fn measure(&self, root: &HoldingRoot) -> Read<Bytes> {
        self.ledger.measure(root).await
    }

    async fn last_written(&self, root: &HoldingRoot) -> Read<LastWritten> {
        self.ledger.last_written(root).await
    }

    async fn keep_relation(&self, root: &HoldingRoot, keeps: &[Keep]) -> Vec<KeepRelation> {
        self.ledger.keep_relation(root, keeps).await
    }

    async fn survey(
        &self,
        scan: &[CensusRoot],
        protection: &Protection,
        holdings: &[(HoldingName, HoldingRoot)],
        top: NonZeroU16,
        reported: &[DirPath],
        at: Timestamp,
    ) -> Snapshot {
        self.ledger
            .survey(scan, protection, holdings, top, reported, at)
            .await
    }
}

/// What looks at and removes what a cleaning removes: the build output of a
/// workspace (the file system), the tools that remove it (a child of this
/// process), and the container engine that says which volumes are in use. Each
/// port is answered by the adapter that is the port's own.
#[derive(Debug, Clone, Copy, Default)]
pub struct MachineCleaner {
    /// Answers [`Cleaner`], [`OutputClockReader`] and [`CleanTools`].
    pub files: FsCleaner,
    /// Answers [`ContainerEngine`].
    pub engine: ContainerEngineCli,
}

impl Cleaner for MachineCleaner {
    async fn places(
        &self,
        workspace: &WorkspaceKey,
        recipes: &[PlaceRecipe],
        boundaries: &Boundaries,
        protection: &Protection,
    ) -> Places {
        self.files
            .places(workspace, recipes, boundaries, protection)
            .await
    }

    async fn inspect(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        rules: &[(RecipeName, ArtifactRule)],
        boundaries: &Boundaries,
    ) -> Vec<ArtifactCandidate> {
        self.files
            .inspect(workspace, place, rules, boundaries)
            .await
    }

    async fn holds_boundary(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        boundaries: &Boundaries,
        outputs: &[ArtifactDir],
    ) -> BoundaryAnswer {
        self.files
            .holds_boundary(workspace, place, boundaries, outputs)
            .await
    }

    async fn measure(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> Result<u64, CleanerError> {
        self.files.measure(workspace, place, dir).await
    }

    async fn remove(
        &self,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
        dir: &ArtifactDir,
    ) -> Result<(), CleanerError> {
        self.files.remove(workspace, place, dir).await
    }

    async fn remove_whole(&self, removal: WholeRemoval) -> Result<(), CleanerError> {
        self.files.remove_whole(removal).await
    }

    async fn list_contents(&self, request: &ListRequest) -> Result<Vec<ListedName>, EntryRefusal> {
        self.files.list_contents(request).await
    }

    async fn remove_item(&self, item: RemovalItem) -> ItemOutcome {
        self.files.remove_item(item).await
    }
}

impl OutputClockReader for MachineCleaner {
    async fn written(
        &self,
        workspace: &WorkspaceKey,
        outputs: &[(PlaceDir, ArtifactDir)],
    ) -> OutputSeen {
        self.files.written(workspace, outputs).await
    }
}

impl CleanTools for MachineCleaner {
    type Child = ToolChild;

    async fn start(
        &self,
        command: &CommandLine,
        workspace: &WorkspaceKey,
        place: &PlaceDir,
    ) -> Result<ToolChild, RunnerError> {
        self.files.start(command, workspace, place).await
    }
}

impl ContainerEngine for MachineCleaner {
    async fn volumes_in_use(&self, engine: &ToolProgram, volumes: &Volumes) -> Read<Busy> {
        self.engine.volumes_in_use(engine, volumes).await
    }
}

/// The service manager of this platform, for the user of this process: the
/// choice of the adapter that depends on the platform (the platforms are
/// declared in [`platform`](super::platform)). `env` places the definition (the
/// home directory). Nothing is read or written until a call.
#[cfg(lanectl_platform = "macos")]
pub fn local_service(env: &Environment) -> LocalService {
    LaunchdService::new(
        service_launchd::launch_agents_dir(env),
        nix::unistd::getuid().as_raw(),
        ProcessCommands,
        TokioClock,
    )
}

/// The service manager of this platform, for the user of this process: the
/// choice of the adapter that depends on the platform (the platforms are
/// declared in [`platform`](super::platform)). `env` places the definition (the
/// home directory). Nothing is read or written until a call.
#[cfg(lanectl_platform = "linux")]
pub fn local_service(env: &Environment) -> LocalService {
    SystemdService::new(service_systemd::user_unit_dir(env), ProcessCommands)
}

/// The service manager of this platform, for the user of this process: the
/// choice of the adapter that depends on the platform (the platforms are
/// declared in [`platform`](super::platform)). `env` places the definition (the
/// home directory). Nothing is read or written until a call.
#[cfg(not(lanectl_platform))]
pub fn local_service(_env: &Environment) -> LocalService {
    UnsupportedService
}

/// What [`assemble`] made.
#[derive(Debug)]
pub struct Assembled {
    /// One adapter per port; [`into_daemon`] reads the store.
    pub ports: LocalPorts,
    /// The program files, for the daemon's `status` and for its record of its
    /// program.
    pub files: FsPrograms,
}

/// Why the adapters could not be put together.
#[derive(Debug, Error)]
pub enum AssembleError {
    /// The state directory could not be created.
    #[error("the state directory {path} could not be created")]
    StateDir {
        /// The directory.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
    /// The store could not be opened.
    #[error("the store could not be opened")]
    Store(#[source] StoreError),
    /// The signal handlers could not be registered.
    #[error("the signal handlers could not be registered")]
    Signals(#[source] SignalsError),
}

/// Creates `dir` and the parents it lacks, each private to the user (0700), on
/// the blocking pool. A directory that is there is left as it is.
async fn create_dir(dir: PathBuf) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        use std::os::unix::fs::DirBuilderExt as _;
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking)"
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(placement::DIR_MODE)
            .create(dir)
    })
    .await
    .map_err(io::Error::other)?
}

/// Looks at the state directory and the files of the store that are there,
/// and makes the loose ones private; see [`placement`] for what is decided. A
/// place that cannot be looked at is a failure to make it private. Blocking.
fn place(dir: &std::path::Path) -> Placed {
    let me = nix::unistd::geteuid().as_raw();
    let wanted = [
        (dir.to_path_buf(), placement::Kind::Dir),
        (dir.join(STATE_FILE), placement::Kind::File),
        (dir.join(HISTORY_DIR), placement::Kind::Dir),
    ];
    let mut items = Vec::new();
    for (path, kind) in wanted {
        match placement::look(&path, kind, me) {
            Ok(Some(item)) => items.push(item),
            Ok(None) => {}
            Err(source) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %source,
                    "could not look at the state directory or the store"
                );
                return Placed::CouldNotTighten;
            }
        }
    }
    placement::settle(&items, placement::set_mode)
}

/// The directories no work copy may be or contain: the home of the user (when
/// `HOME` is an absolute path), the directory of the settings file and the
/// state directory of `locations`, each when it is an absolute path.
fn guarded_dirs(locations: &Locations) -> GuardedDirs {
    let mut guarded = GuardedDirs::default();
    if let Some(home) = Environment::from_process()
        .path("HOME")
        .filter(|home| home.is_absolute())
    {
        guarded = guarded.with(GuardedDir::Home, home);
    }
    // A place given as a relative path (a settings file named alone has an
    // empty parent) cannot be made canonical, and would make where every root
    // stands unknown: only an absolute one is guarded.
    if let Some(config) = locations
        .config_file
        .path
        .parent()
        .filter(|config| config.is_absolute())
    {
        guarded = guarded.with(GuardedDir::Config, config.to_path_buf());
    }
    if locations.state_dir.is_absolute() {
        guarded = guarded.with(GuardedDir::State, locations.state_dir.clone());
    }
    guarded
}

/// Builds every adapter for `settings`, with the store in the state directory
/// of `locations`, made here when it is not there. The store is read by
/// [`into_daemon`].
///
/// # Errors
///
/// [`AssembleError`] when the state directory or the signal handlers cannot be
/// set up.
pub async fn assemble(
    settings: &Settings,
    locations: &Locations,
) -> Result<Assembled, AssembleError> {
    let dir = locations.state_dir.clone();
    create_dir(dir.clone())
        .await
        .map_err(|source| AssembleError::StateDir {
            path: dir.clone(),
            source,
        })?;
    let signals = TokioSignals::install().map_err(AssembleError::Signals)?;
    Ok(Assembled {
        files: FsPrograms,
        ports: Ports {
            store: StoreDir(dir),
            clock: TokioClock,
            ids: UuidIds,
            processes: SysinfoProcesses::new().with_zombie_limit(settings.timing().probe_timeout()),
            runner: LocalRunner,
            signals,
            workspaces: FsWorkspaces,
            probe: MachineProbe {
                guarded: guarded_dirs(locations),
                ..MachineProbe::default()
            },
            cleaner: MachineCleaner::default(),
            stopper: NixStopper,
            trees: GitWorktrees::new(
                settings.trees().git().to_path_buf(),
                settings.timing().probe_timeout(),
            ),
        },
    })
}

/// The ports of a command that is a client of the daemon (`run`, `acquire`):
/// no store, everything else as a local command has it.
pub type ClientPorts = Ports<
    NoStore,
    TokioClock,
    UuidIds,
    SysinfoProcesses,
    LocalRunner,
    TokioSignals,
    FsWorkspaces,
    MachineProbe,
    MachineCleaner,
    NixStopper,
    GitWorktrees,
>;

/// The ports of the daemon: its store ([`FileStore`]), everything else as a
/// local command has it.
pub type DaemonPorts = Ports<
    FileStore,
    TokioClock,
    UuidIds,
    SysinfoProcesses,
    LocalRunner,
    TokioSignals,
    FsWorkspaces,
    MachineProbe,
    MachineCleaner,
    NixStopper,
    GitWorktrees,
>;

/// Builds the ports of a command that is a client of the daemon: the signal
/// handlers and the adapters that read this machine, and no store, so the
/// state directory is neither created nor opened.
///
/// # Errors
///
/// [`AssembleError::Signals`] when the signal handlers cannot be registered.
pub fn assemble_client(
    settings: &Settings,
    locations: &Locations,
) -> Result<ClientPorts, AssembleError> {
    let signals = TokioSignals::install().map_err(AssembleError::Signals)?;
    Ok(Ports {
        store: NoStore,
        clock: TokioClock,
        ids: UuidIds,
        processes: SysinfoProcesses::new().with_zombie_limit(settings.timing().probe_timeout()),
        runner: LocalRunner,
        signals,
        workspaces: FsWorkspaces,
        probe: MachineProbe {
            guarded: guarded_dirs(locations),
            ..MachineProbe::default()
        },
        cleaner: MachineCleaner::default(),
        stopper: NixStopper,
        trees: GitWorktrees::new(
            settings.trees().git().to_path_buf(),
            settings.timing().probe_timeout(),
        ),
    })
}

/// Reads the store of the daemon, on the blocking pool: the places are made
/// private and the files read into memory.
async fn open_store(dir: PathBuf) -> Result<FileStore, StoreError> {
    let task = tokio::task::spawn_blocking(move || {
        place(&dir);
        FileStore::open(&dir)
    });
    task.await
        .map_err(|error| StoreError::Open(Box::new(error)))?
}

/// The ports of the daemon, from the ports [`assemble`] made: the store is
/// read into memory, once, here. Call it holding the lock of the state
/// directory.
///
/// # Errors
///
/// [`StoreError`] when the store cannot be read.
pub async fn into_daemon(ports: LocalPorts) -> Result<DaemonPorts, StoreError> {
    let Ports {
        store,
        clock,
        ids,
        processes,
        runner,
        signals,
        workspaces,
        probe,
        cleaner,
        stopper,
        trees,
    } = ports;
    Ok(Ports {
        store: open_store(store.0).await?,
        clock,
        ids,
        processes,
        runner,
        signals,
        workspaces,
        probe,
        cleaner,
        stopper,
        trees,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ports::Store;
    use crate::app::settings::PartialSettings;

    fn settings() -> Settings {
        Settings::layered(
            PartialSettings::default(),
            PartialSettings::default(),
            PartialSettings::default(),
        )
        .unwrap()
        .into_settings()
    }

    fn locations_in(root: &std::path::Path, state_dir: PathBuf) -> Locations {
        Locations {
            config_file: crate::infra::config_toml::ConfigFile {
                path: root.join("config.toml"),
                required: false,
            },
            state_dir,
        }
    }

    #[tokio::test]
    async fn the_store_is_made_in_a_state_directory_that_did_not_exist() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("nested").join("state");
        let locations = locations_in(root.path(), dir.clone());
        let assembled = assemble(&settings(), &locations).await.unwrap();
        let ports = into_daemon(assembled.ports).await.unwrap();
        let live = ports.store.read(|tx| tx.live_jobs()).await.unwrap();
        assert!(live.is_empty());
        ports
            .store
            .write(|tx| tx.put_push_cursor(crate::domain::watch::Seq::new(1)))
            .await
            .unwrap();
        assert!(tokio::fs::try_exists(dir.join(STATE_FILE)).await.unwrap());
    }

    #[tokio::test]
    async fn a_state_directory_that_cannot_be_made_is_reported_with_its_path() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("a-file");
        tokio::fs::write(&file, "").await.unwrap();
        let dir = file.join("state");
        let result = assemble(&settings(), &locations_in(root.path(), dir.clone())).await;
        assert!(
            matches!(&result, Err(AssembleError::StateDir { path, .. }) if *path == dir),
            "{result:?}"
        );
    }

    async fn mode_of(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        tokio::fs::metadata(path)
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    async fn set_mode_of(path: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .await
            .unwrap();
    }

    /// A state directory of mode 0755 with a state file of mode 0644 in it.
    async fn loose_state(root: &std::path::Path) -> (PathBuf, PathBuf) {
        let dir = root.join("state");
        tokio::fs::create_dir(&dir).await.unwrap();
        set_mode_of(&dir, 0o755).await;
        let state = dir.join(STATE_FILE);
        tokio::fs::write(
            &state,
            r#"{"version":2,"last_seq":0,"jobs":[],"leases":[],"small":{}}"#,
        )
        .await
        .unwrap();
        set_mode_of(&state, 0o644).await;
        (dir, state)
    }

    #[tokio::test]
    async fn a_state_directory_and_a_store_that_are_made_new_are_private() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("parent").join("state");
        let locations = locations_in(root.path(), dir.clone());
        let assembled = assemble(&settings(), &locations).await.unwrap();
        let ports = into_daemon(assembled.ports).await.unwrap();
        ports
            .store
            .write(|tx| tx.put_push_cursor(crate::domain::watch::Seq::new(1)))
            .await
            .unwrap();
        assert_eq!(mode_of(&dir).await, 0o700);
        assert_eq!(mode_of(&dir.join("..")).await, 0o700, "the parent");
        assert_eq!(mode_of(&dir.join(STATE_FILE)).await, 0o600);
    }

    #[tokio::test]
    async fn a_daemon_makes_a_loose_state_directory_and_store_private() {
        let root = tempfile::tempdir().unwrap();
        let (dir, state) = loose_state(root.path()).await;
        let locations = locations_in(root.path(), dir.clone());
        let assembled = assemble(&settings(), &locations).await.unwrap();
        into_daemon(assembled.ports).await.unwrap();
        assert_eq!(mode_of(&dir).await, 0o700);
        assert_eq!(mode_of(&state).await, 0o600);
    }

    #[tokio::test]
    async fn a_place_it_made_private_is_found_private() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("state");
        tokio::fs::create_dir(&dir).await.unwrap();
        set_mode_of(&dir, 0o700).await;
        assert_eq!(place(&dir), Placed::Private);
    }
}
