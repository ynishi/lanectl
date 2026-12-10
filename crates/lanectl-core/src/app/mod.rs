//! The use cases: read what they need, decide with [`crate::domain`], record
//! the outcome.
//!
//! What a use case needs from the outside world is a port: a trait declared
//! here, by its consumer, and implemented in [`crate::infra`]. Code here calls
//! ports, never the file system, a process or the environment directly.
//!
//! # Flow
//!
//! Running a job takes the slot, runs the command, gives the slot back and
//! records each step, in one call, so that a forgotten release cannot happen:
//!
//! ```text
//! run ──> store: queue the job ──> wait for a slot (queue, lease rules)
//!     ──> lane: run the command
//!     ──> store: finish the job, release the lease, record the events
//! ```
//!
//! The daemon reads the same store on two cadences: a short one for the guard
//! (process table against leases), and a long one for lease liveness, resource
//! probes and artifact cleanup. [`App::daemon`] runs both as loops of one
//! process, with a third that runs what an alert asks for and a fourth that
//! runs the commands of the push rules for the events it records. At every
//! `timing.daemon_tick` it frees the slots of holders that are gone, with the
//! same reclaim a command runs, and then checks the resources the settings
//! name ([`App::health_tick`]); at every `timing.guard_tick` the guard
//! ([`App::guard_tick`]) reads the process table, records the builds that no
//! lease covers, counts the builds below each lease and, in the mode `enforce`,
//! asks the builds that stay outside a lease to stop. The commands an alert
//! asks for run in the reaction loop, one order at a time, so a command that
//! runs long delays neither check. An alert's order that finds the loop busy
//! waits for it and is not dropped, and the order of a critical alert cuts
//! short a schedule's or a warning's that is running.
//!
//! # Use cases
//!
//! Each is a method of [`App`], which holds the [`ports`] and the [`Settings`],
//! except `config_show`, which needs the settings alone, and the three service
//! use cases, which are functions of a [`ports::ServiceManager`] alone: they
//! need no store, so a command that registers the daemon does not open one.
//!
//! ```text
//!   run        take a slot, run a command in it, give the slot back      ──> RunReport
//!   acquire    take a slot for work the caller runs itself               ──> AcquireReport
//!   release    give back a manual lease                                  ──> ReleaseDecision
//!   heartbeat  say that the holder of a lease is alive                   ──> HeartbeatDecision
//!   status     lanes, leases about to be reclaimed, the line, the daemon
//!              that answers (and the program it started as), the keeps in
//!              force                                                      ──> StatusReport
//!   history    the jobs that have not ended and the newest that did, with how
//!              long each waited and ran                                   ──> HistoryReport
//!   log        the newest events of jobs and of the daemon, as one list    ──> LogReport
//!   log_watch_event  the one event of the daemon at a `seq`, whatever its time ──> Option<WatchLine>
//!   inbox      the notes written for an owner about places it worked in
//!              that were removed (and mark them read, unless asked not to) ──> InboxReport
//!   unread     how many notes an owner has not read                         ──> u64
//!   wait       follow other jobs (one, a lease's, an owner's) until they
//!              end, taking no slot and writing nothing                     ──> WatchReport
//!   daemon     run until a signal; free the slots of holders that are gone,
//!              record the builds outside a lease (and, in the mode
//!              enforce, ask them to stop), watch the resources
//!              and run what their alerts ask for                         ──> DaemonEnd
//!   guard_tick one round of the guard (the daemon's short loop)          ──> ()
//!   health_tick one round of the health check (part of the slow loop)    ──> [ReactionOrder]
//!   clean      the reclaim of space (space::clean): build the need from the
//!              free space and `[space]` at a pressure, and reclaim it in the
//!              order of deletion (space::SpacePorts), a claimed place only
//!              while the run of its claim is held; or say what it would
//!              take (a dry run), or survey every occupant in its band;
//!              records SpaceRemoved, SpaceReclaimed and NeedUnmet         ──> CleanReport
//!   free_space the points of the free space of the watched disks that the
//!              health round kept, within a length of now, and the largest
//!              falls among them (`lanectl disk`)                          ──> FreeSpaceReport
//!   remove_worktrees  remove the git worktrees of the projects in the settings
//!              that are no longer used, holding each while it is removed (or
//!              say what would be removed); a worktree that holds another work
//!              tree, has a change, a process, a keep or a lease is left alone ──> WorktreeReport
//!   keep       say that the build output of a place stays, until a time,
//!              until it goes unused for a span, or until it is taken back   ──> Declaration
//!   keep_round remove the idle keeps whose place went unused for their
//!              span (part of the slow loop)                               ──> [DeclaredKeep]
//!   unkeep     take back the owner's own word, and say which keeps still
//!              name the place                                               ──> UnkeepReport
//!   config_show  the effective settings and their layers                 ──> [ConfigLine]
//!   service_install    (manager, request, mode) register the daemon with the user's
//!                      service manager and start it (or say what it would do) ──> InstallReport
//!   service_uninstall  (manager, mode) stop it and remove the registration,
//!                      by the plan that --print shows                       ──> UninstallReport
//!   service_status     (manager, request) installed? running? is the
//!                      definition current?                                  ──> ServiceState
//!
//!   shared:    reclaim (read ─> observe ─> write)      waiting (enter the line, poll, stop)
//! ```
//!
//! # Invariants
//!
//! - A use case calls a decision of the domain, matches the value it returns
//!   and stores what the transition returned. It does not decide whether an
//!   owner is alive, whether a slot can be given, whether a lease may be
//!   released or which lease to reclaim; those are answered by the queue.
//! - Every write that starts something (`run`, `acquire`, `release`,
//!   `heartbeat`) first reclaims the slots and places of owners that are gone,
//!   with the same [`Queue::reap`](crate::domain::queue::Queue::reap) that
//!   `status` shows.
//! - Time, ids, processes, resource readings, signals and sleeping come only
//!   from ports. `tokio::select!`, `tokio::join!` and the channels of
//!   `tokio::sync` (`watch`, `mpsc`) are the pieces of the runtime used here;
//!   no task is spawned.
//! - The result of the work is an `Ok` report; an `Err` is lanectl's own
//!   failure ([`RunError`] and the other errors).
//!
//! # Errors
//!
//! One enum per use case ([`RunError`], [`AcquireError`], [`ReleaseError`],
//! [`HeartbeatError`], [`StatusError`], [`DaemonError`], [`GuardError`],
//! [`HealthError`], [`CleanError`], [`FreeSpaceError`], [`KeepError`], [`UnkeepError`], [`KeepRoundError`], [`InboxError`]), keeping the failure of the port or the
//! domain value that caused it as its source. The service use cases have nothing
//! to fail with but the port, so they return its [`ports::ServiceError`]. A
//! warning that a store failure did not stop a command is logged through
//! `tracing`, never swallowed.

mod acquire;
mod clean_cancel;
mod config_show;
mod context;
mod daemon;
mod error;
mod free_space;
mod guard;
mod health;
mod health_status;
mod heartbeat;
mod history;
mod hold;
mod inbox;
mod inside;
mod jobs_read;
mod keep;
mod keep_round;
mod nested;
mod order_stop;
mod own;
pub mod ports;
mod push;
mod reaction;
mod reclaim;
mod release;
mod report;
mod run;
mod run_child;
mod run_input;
mod run_records;
mod schedule_round;
mod serve;
mod service;
pub mod settings;
mod signal_number;
pub mod space;
mod status;
mod stop_child;
mod waiting;
mod watch;
mod worktrees;

pub use acquire::{AcquireHolder, AcquireRequest, WaitMode};
pub use clean_cancel::{CancelSwitch, CleanCancel, CleanEnd};
pub use config_show::{ConfigLine, config_show};
pub use context::{App, Ports};
pub use daemon::{Boot, DaemonEnd, Started};
pub use error::{
    AcquireError, CleanError, DaemonError, FreeSpaceError, GuardError, HealthError, HeartbeatError,
    HistoryError, InboxError, KeepError, KeepRoundError, LogError, ReleaseError, RunError,
    StatusError, UnkeepError, WatchError, WorktreeError,
};
pub use free_space::{FreeSpaceReport, FreeSpaceRequest};
pub use guard::KEPT_CLEARED_SIGHTINGS;
pub use health_status::{HealthStatus, ScheduleStatus, ScheduleView, WatchedStatus};
pub use history::{HistoryReport, HistoryRequest, HistoryRow, LogReport, LogRequest};
pub use inbox::{ALL_LIMIT, InboxMode, InboxReport, InboxRequest};
pub use keep::{KeepPathError, KeepRequest, UnkeepReport, UnkeepRequest};
pub use push::ROUND_EVENTS;
pub use report::{AcquireReport, RunReport, Untracked, WaitEnd, WaiterGone};
pub use run::RunRequest;
pub use run_input::{FileInput, RunInput};
pub use serve::KeptRun;
pub use service::{
    InstallReport, ServiceMode, ServiceRequest, UninstallReport, service_install, service_status,
    service_uninstall,
};
pub use settings::{Layer, Settings, SourcedSettings};
pub use signal_number::{signal_name, signal_number};
pub use space::{CleanOutcome, CleanReport, CleanRequest, CleanRun};
pub use status::{
    DaemonStatus, ExpiringLease, GuardStatus, LaneStatus, LastReclaim, LoadStatus, ProgramCheck,
    RECENTLY_CLEARED, Record, StatusReport, WaitingEntry,
};
pub use watch::{WatchReport, WatchRequest};
pub use worktrees::{
    ProjectOutcome, ProjectReport, WorktreeEntry, WorktreeReport, WorktreeRequest, WorktreeVerdict,
};
