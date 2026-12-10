//! What the use cases need from the outside world, as traits they own.
//!
//! A port is declared here, by the code that consumes it, and implemented in
//! [`crate::infra`]. A use case never reads a file, a process table, a clock or
//! a signal itself; it asks a port, so a test can answer from memory and move
//! time by hand.
//!
//! ```text
//!   use case ──> Store / StoreTx      the durable record (transaction per call)
//!            ──> Clock                now, and sleeping
//!            ──> IdSource             fresh job and lease ids
//!            ──> ProcessTable         who is alive, what runs, where (outside any transaction)
//!            ──> ProcessStopper       asks one process to stop (outside any transaction; the mode enforce)
//!            ──> ProgramFiles         what an executable looks like, and which one this process runs (an argument of `status`, not a part of the `App`)
//!            ──> Probe                disk, memory, swap and memory pressure readings (outside any transaction)
//!            ──> DiskLedgerProbe      the census walk (outside any transaction)
//!            ──> Runner / RunningChild   the command a `run` starts
//!            ──> Signals              signals lanectl receives
//!            ──> WaitNotices          what a call says while it waits, or when it runs inside a slot (a plain method: no future)
//!            ──> WorkspaceInspector   where a command runs, which recipes fit, which workspaces overlap
//!            ──> Walker, GitFacts, Remove   the reclaim of space: walk the scope for resources, which files in one
//!                                     git tracks, remove a resource (declared in crate::app::space, one field of the Ports)
//!            ──> Worktrees            the git worktrees of a project: list, facts, remove (never forced)
//!            ──> ServiceManager       registers the daemon with launchd or systemd, as a plan that can be printed
//!            ──> Lanes                the daemon, which a command that is its client asks for a slot
//!                                     (a value the `App` is given, not one of the `Ports`)
//!            ··> later                traits for stages that come after the first
//! ```
//!
//! # Invariants
//!
//! - A method that waits is `async` and returns a `Send` future, so a use case
//!   that awaits it can move between threads of a multi-threaded runtime. The
//!   methods are written `fn f(&self) -> impl Future<Output = _> + Send` and
//!   not as `async fn`, because a public trait cannot promise `Send` through an
//!   `async fn`.
//! - An `async` method does not block the thread that polls it. An adapter that
//!   has to block (a process listing, a directory walk) moves that work to a
//!   thread meant for it and awaits the result.
//! - Dropping a future that a port returned loses nothing the caller still
//!   needs; each port's doc says what that means for it. The use cases rely on
//!   this because they race a port's future against another with `select!`.
//! - Every error a port returns is a type declared here and carries its cause
//!   as a boxed source, so the application never names the library behind an
//!   adapter.
//!
//! # Errors
//!
//! Each port has its own error type, one variant per kind of operation that can
//! fail, so a message says which step failed and the source says why.

mod clock;
mod holding;
mod ids;
mod lanes;
mod later;
mod notices;
mod probe;
mod process;
mod program;
mod runner;
mod service;
mod signals;
mod stopper;
mod store;
mod workspace;
mod worktrees;

pub use clock::Clock;
pub use holding::DiskLedgerProbe;
pub use ids::IdSource;
pub use lanes::{Answer, Lanes, LanesError, LineAnswer, LineAsk, LineWait};
pub use later::{HarnessEvents, Notifier, RemoteLane};
pub use notices::{Silent, WaitNote, WaitNotices};
pub use probe::{Probe, ProbeError};
pub use process::{IdentifyError, ListError, ProcessTable};
pub use program::{ProgramError, ProgramFiles};
pub use runner::{Runner, RunnerError, RunningChild};
pub use service::{
    Absent, Before, CONFIG_HOME_VARIABLE, DAEMON_ARGUMENT, Definition, DefinitionFormat, Differs,
    FailureNote, FileAction, Installed, Invocation, LOG_FILE, Next, PathNow, Presence, ProgramExit,
    Registered, SETTINGS_FILE_VARIABLE, STATE_DIR_VARIABLE, ServiceError, ServiceFacts,
    ServiceManager, ServicePlan, ServiceRun, ServiceSpec, ServiceState, ServiceStep, SpecError,
    StateReader, UninstallPlan, Uninstalled,
};
pub use signals::Signals;
pub use stopper::{ProcessStopper, StopError};
pub use store::{CensusState, Store, StoreError, StoreTx, Which};
pub use workspace::{Located, WorkspaceError, WorkspaceInspector, WorkspaceLocation};
pub use worktrees::{Listing, RemoveError, Worktrees, WorktreesError};

/// The cause an adapter keeps inside a port's error.
///
/// It is boxed so that the application never names the library the adapter
/// uses, and it is `Send + Sync` so an error can cross threads.
pub type SourceError = Box<dyn std::error::Error + Send + Sync>;
