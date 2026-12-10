//! Adapters: the ports of [`crate::app`] implemented with real I/O (files,
//! processes, git, the network, the clock).
//!
//! The outside world's formats and errors are translated here, at the edge,
//! so that nothing past this layer sees them. An adapter that grows large
//! moves to a crate of its own.
//!
//! The outside worlds lanectl meets are: the store (the daemon's state in its
//! memory, kept in JSON files of the state directory), the process table and the resource probes
//! of each platform, the service manager that keeps the daemon running
//! (launchd, systemd), the local runner of commands (the only kind of lane),
//! the git program that lists and removes worktrees, and the file system.
//!
//! ```text
//!   command ── Environment::from_process()
//!           ── Locations::resolve(env)
//!           ── read_input(env, locations) ──> RunInput ── layers_from_input ──> Layers { file, env } ──> Settings::layered(.., args)
//!           ── assemble(settings, locations) ──> Assembled { ports, files }      (the daemon)
//!           ── into_daemon(ports), holding the lock ── App::new(ports, settings).<use case>
//!           ── assemble_client(settings, locations) ──> ClientPorts           (every other command)
//!
//!   service ── Environment::from_process() ── local_service(env) ──> the ServiceManager
//!           ── a function of app::service (no store, no App)
//!
//!   port                 adapter                 translates
//!   Store / StoreTx      store_files (Isle)      the daemon's: the state in memory <-> state.json and the
//!                                                JSON Lines of the history; a store of version 1 upgraded once
//!                        store_none              a client of the daemon: no store
//!   Clock                clock_tokio             SystemTime, tokio timer <-> Timestamp, Span
//!   IdSource             id_uuid                 UUID v7 -> JobId, LeaseId
//!   ProcessTable         process_sysinfo         sysinfo -> ProcessIdentity, OwnerObservation
//!   Probe                probe_sysinfo           statfs of the disk, sysinfo memory, swap -> Reading
//!                        probe_pressure          the sysctl of macOS, PSI of Linux -> PressureLevel (the only place their numbers are read)
//!                        command_output          one program's output under a time limit (process_zombies and probe_pressure call it)
//!   Runner/RunningChild  runner_local            exit status, spawn errors -> ChildExit, RunnerError
//!   Signals              signals_tokio           SIGINT/SIGTERM/SIGHUP -> Signal
//!   ProcessStopper       stopper_nix             StopKind -> SIGTERM/SIGKILL for one process; start time checked first
//!   WorkspaceInspector   workspace_fs            directory -> WorkspaceKey, detected recipes, overlapping workspaces
//!   DiskLedgerProbe      disk_ledger_fs          the census walk -> Snapshot
//!   Worktrees            worktrees_git           the `git` of the settings, a few of its files -> Listed, WorktreeFacts; `worktree remove` without force
//!   Walker / Remove      space_fs                a Scope -> the resources of the disk it allows, from its starts (Found: kind by name
//!                                                and a marker of the same listing, age by a few looks; nothing measured);
//!                                                a look again, a work tree below, the blocks for a survey that asks;
//!                                                a Deletable -> removed by remove_at (RemovalOutcome); nothing followed, no other device crossed
//!   FoundCache           space_cache_fs          what the last walk found <-> <state dir>/space-found.json (written by rename)
//!                        remove_at               a name below a directory -> removed by file descriptor, no link followed,
//!                                                no other device crossed (ItemOutcome); space_fs calls it
//!   GitFacts             space_git               a resource directory -> how many files in it git tracks (ls-files) with worktrees_git
//!   SpaceIds             id_uuid                 UUID v7 -> SelectionId, RemovalId, ClaimId
//!   ProgramFiles         program_fs              an executable's size and time -> Mark (Read | Missing | Unread); the running program -> ProgramSeen
//!   (the state places)   placement               owner, user and mode -> Placement (Private | Loose | NotOwner); tightening the loose ones for a daemon
//!   ServiceManager       service_launchd        ServiceSpec -> a LaunchAgent plist, launchctl; the answer of `launchctl print` -> ServiceRun (macOS)
//!                        service_systemd         ServiceSpec -> a `--user` unit, systemctl --user; the answer of `systemctl show` -> ServiceRun (Linux)
//!                        service_unsupported     any other platform: every call is `ServiceError::Unsupported`
//!                        service_run             the plan's steps, files and the command runner both of the above use
//!                        tree_names              the names the walks agree on: what makes a directory a work tree, what no walk enters
//!   (settings layers)    config_toml             TOML, LANECTL_* -> PartialSettings
//!   (one daemon)         instance_lock           flock on <state dir>/daemon.lock -> InstanceLock
//!   (finding the daemon) daemon_addr             the server's bound address <-> <state dir>/daemon.addr (written by rename)
//! ```
//!
//! # Invariants
//!
//! - Nothing in an adapter blocks the async runtime. The store, and a one-off
//!   blocking read (the process table, a directory), run on tokio's blocking
//!   pool. The architecture rule
//!   `no-sync-io` holds every file here; a blocking file-system call on the
//!   blocking pool is marked where it is made.
//! - Only [`assemble()`] chooses which adapter answers which port.
//!
//! # Errors
//!
//! Each adapter returns the error type of its port, declared in
//! [`crate::app::ports`], with the library's error kept as the source.
//! [`ConfigReadError`] and [`AssembleError`] are this layer's own, for the
//! two steps the command takes before any use case runs.

pub mod assemble;
pub mod clock_tokio;
mod command_output;
pub mod config_toml;
pub mod daemon_addr;
pub mod disk_ledger_fs;
mod error_json;
pub mod id_uuid;
pub mod instance_lock;
pub mod placement;
pub mod platform;
pub mod probe_pressure;
pub mod probe_sysinfo;
pub mod process_sysinfo;
mod process_zombies;
pub mod program_fs;
mod remove_at;
pub mod runner_local;
pub mod service_launchd;
pub mod service_run;
pub mod service_systemd;
pub mod service_unsupported;
pub mod signals_tokio;
pub mod space_cache_fs;
pub mod space_fs;
pub mod space_git;
pub mod stopper_nix;
pub mod store_files;
pub mod store_none;
mod tree_names;
pub mod workspace_fs;
pub mod worktrees_git;

pub use assemble::{
    AssembleError, Assembled, ClientPorts, DaemonPorts, LocalPorts, LocalService, StoreDir,
    assemble, assemble_client, into_daemon, local_service,
};
pub use config_toml::{
    ConfigFile, ConfigOrigin, ConfigReadError, Environment, Layers, LocationError, Locations,
    layers_from_input, read_input, read_layers,
};
pub use daemon_addr::DaemonAddrError;
pub use instance_lock::{InstanceLock, InstanceLockError};
pub use placement::{Placed, Placement, Tightened};
pub use program_fs::FsPrograms;
