//! Putting the adapters together: the one place that knows which adapter
//! answers which port.
//!
//! ```text
//!   assemble(settings, locations)
//!       state dir ──create if missing──> <state dir>/lanectl.db ──store_sqlite::open──> StoreHandle + StoreDriver
//!       TokioClock  UuidIds  SysinfoProcesses  LocalRunner  TokioSignals::install()  FsWorkspaces  SysinfoProbe  FsCleaner  NixStopper
//!       GitWorktrees (the `git` of worktrees.git, each read under timing.probe_timeout)
//!       ──> Assembled { ports: LocalPorts, driver: StoreDriver }
//!
//!   the command:  App::new(assembled.ports, settings) ── use case ── assembled.driver.shutdown().await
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
//!   process), and the store's thread is started here.
//! - The store is closed only by [`StoreDriver::shutdown`], which the caller
//!   awaits after its use case.
//!
//! # Errors
//!
//! [`AssembleError::StateDir`]: the directory could not be created (a file in
//! its place, no permission); fix the path or set `LANECTL_STATE_DIR`. [`AssembleError::Store`]: the database could not be opened or
//! migrated. [`AssembleError::Signals`]: the signal handlers could not be
//! registered.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

use super::cleaner_fs::FsCleaner;
use super::clock_tokio::TokioClock;
use super::config_toml::{Environment, Locations};
use super::id_uuid::UuidIds;
use super::probe_sysinfo::SysinfoProbe;
use super::process_sysinfo::SysinfoProcesses;
use super::runner_local::LocalRunner;
#[cfg(target_os = "macos")]
use super::service_launchd::{self, LaunchdService};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::service_run::ProcessCommands;
#[cfg(target_os = "linux")]
use super::service_systemd::{self, SystemdService};
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
use super::service_unsupported::UnsupportedService;
use super::signals_tokio::{SignalsError, TokioSignals};
use super::stopper_nix::NixStopper;
use super::store_sqlite::{self, StoreDriver, StoreHandle};
use super::workspace_fs::FsWorkspaces;
use super::worktrees_git::GitWorktrees;
use crate::app::Ports;
use crate::app::ports::StoreError;
use crate::app::settings::Settings;

/// The service manager of this platform.
#[cfg(target_os = "macos")]
pub type LocalService = LaunchdService<ProcessCommands, TokioClock>;

/// The service manager of this platform.
#[cfg(target_os = "linux")]
pub type LocalService = SystemdService<ProcessCommands>;

/// The service manager of this platform.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub type LocalService = UnsupportedService;

/// The ports of a command that runs on this machine.
pub type LocalPorts = Ports<
    StoreHandle,
    TokioClock,
    UuidIds,
    SysinfoProcesses,
    LocalRunner,
    TokioSignals,
    FsWorkspaces,
    SysinfoProbe,
    FsCleaner,
    NixStopper,
    GitWorktrees,
>;

/// The service manager of this platform, for the user of this process: the
/// one choice in the crate that depends on the platform. `env` places the
/// definition (the home directory). Nothing is read or written until a call.
#[cfg(target_os = "macos")]
pub fn local_service(env: &Environment) -> LocalService {
    LaunchdService::new(
        service_launchd::launch_agents_dir(env),
        nix::unistd::getuid().as_raw(),
        ProcessCommands,
        TokioClock,
    )
}

/// The service manager of this platform, for the user of this process: the
/// one choice in the crate that depends on the platform. `env` places the
/// definition (the home directory). Nothing is read or written until a call.
#[cfg(target_os = "linux")]
pub fn local_service(env: &Environment) -> LocalService {
    SystemdService::new(service_systemd::user_unit_dir(env), ProcessCommands)
}

/// The service manager of this platform, for the user of this process: the
/// one choice in the crate that depends on the platform. `env` places the
/// definition (the home directory). Nothing is read or written until a call.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn local_service(_env: &Environment) -> LocalService {
    UnsupportedService
}

/// The file name of the store inside the state directory.
pub const STORE_FILE: &str = "lanectl.db";

/// What [`assemble`] made.
#[derive(Debug)]
pub struct Assembled {
    /// One adapter per port, for [`App::new`](crate::app::App::new).
    pub ports: LocalPorts,
    /// The store's thread; shut it down when the use case is done.
    pub driver: StoreDriver,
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

/// Creates `dir` and its parents on the blocking pool.
async fn create_dir(dir: PathBuf) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking)"
        std::fs::create_dir_all(dir)
    })
    .await
    .map_err(io::Error::other)?
}

/// Builds every adapter for `settings`, with the store in the state directory
/// of `locations`.
///
/// # Errors
///
/// [`AssembleError`] when the state directory, the store or the signal
/// handlers cannot be set up.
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
    let busy = settings.timing().store_busy_timeout();
    let (store, driver) = store_sqlite::open(&dir.join(STORE_FILE), busy)
        .await
        .map_err(AssembleError::Store)?;
    Ok(Assembled {
        ports: Ports {
            store,
            clock: TokioClock,
            ids: UuidIds,
            processes: SysinfoProcesses::new().with_zombie_limit(settings.timing().probe_timeout()),
            runner: LocalRunner,
            signals,
            workspaces: FsWorkspaces,
            probe: SysinfoProbe::default(),
            cleaner: FsCleaner,
            stopper: NixStopper,
            trees: GitWorktrees::new(
                settings.trees().git().to_path_buf(),
                settings.timing().probe_timeout(),
            ),
        },
        driver,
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
        let live = assembled
            .ports
            .store
            .read(|tx| tx.live_jobs())
            .await
            .unwrap();
        assert!(live.is_empty());
        assembled.driver.shutdown().await.unwrap();
        assert!(tokio::fs::try_exists(dir.join(STORE_FILE)).await.unwrap());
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
}
