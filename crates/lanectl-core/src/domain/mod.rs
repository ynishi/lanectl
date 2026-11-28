//! The rules and types of the problem, in its own words.
//!
//! Pure: nothing here touches the file system, a process, the environment, the
//! network, the clock or a random source. A value that comes from outside
//! (a file's contents, the current time) is passed in by the caller.
//! A value with rules is a type, not a `String`: an enum for a closed set,
//! a newtype that checks its input for anything else.
//!
//! # Invariants
//!
//! Each rule has one owner, the concept named after it.
//!
//! - The running leases on a lane never exceed the capacity of their resource
//!   class (lane).
//! - Slots are granted by priority, then in order of arrival (queue).
//! - A lease expires when its owner is dead or its heartbeat is overdue.
//!   An owner is dead when its process id and its start time no longer match a
//!   live process, so a reused process id does not keep a lease alive (lease).
//! - A waiting job whose owner is dead leaves the queue (queue, using the
//!   lease's test of death).
//! - A lease held past its limit raises a notice; it is not cut short (lease).
//! - A heavy process that no lease covers, by the lease holder's processes or
//!   for a lease with no process by its workspace, is flagged after it has been
//!   seen so for a set time; nothing is stopped yet (guard).
//! - Every change of a job's state is an event with its time: queued, started,
//!   finished, expired (job).
//! - Artifacts of a workspace with no lease may be removed; those of a
//!   workspace with a lease are kept (workspace).
//! - An unclaimed workspace loses only its artifacts (workspace).
//! - A workspace itself is removed only when lanectl manages it, nobody claims
//!   it, its grace period is over, it has no uncommitted change, and every
//!   branch and stash is on a remote. A workspace the harness manages is never
//!   removed (workspace).
//! - A lane that sends work off the machine is used only after the user turns
//!   it on (lane).
//! - A provisioned host is released when it has been idle past its limit or
//!   has reached its cost limit (host).
//! - A job is placed only on a lane that meets its requirements; when none
//!   does, it waits and says why (queue, using the lane's capabilities).
//! - What the daemon does is a watch event, not a job event, and whether it
//!   runs is the owner's test of life applied to the process that wrote its
//!   beat (watch).
//!
//! # Where each decision lives
//!
//! A decision has one entry point; callers match on the value it returns and do
//! not rebuild the decision from the data behind it.
//!
//! ```text
//!   owner   Owner::assess ──────────────> OwnerState
//!   lease   ActiveLease::liveness ──────> Liveness
//!   job     Job::waiter_liveness ───────> WaiterLiveness
//!   lane    Lane::room, Lane::usable
//!   queue   Queue::reap ────────────────> Reaped            (uses the three above)
//!           Queue::place ───────────────> Placement         (uses Lane::room, Lane::usable)
//!           Queue::enqueue / keep_waiting / Waiter::try_grant / Waiter::cancel
//!           Queue::attach_child / heartbeat / finish_run / release
//!   recipe  Recipes::resolve ───────────> ResolvedRecipe
//!   guard   classify_all ───────────────> Classified        (uses recipe)
//!           judge ──────────────────────> Verdict           (uses Queue::workspaces_in_use)
//!           lease_loads / LeaseLoad::observe
//!           Sighting::step ─────────────> Step { next, event }
//!   watch   DaemonBeat::state ──────────> DaemonState       (uses owner)
//!   restore the way back from stored fields (crate-private)
//! ```
//!
//! Every transition changes a job and its lease together and returns the new
//! values with their [`event::Event`]s. Nothing here generates an id, reads a
//! clock or serializes a value: ids and times come in as arguments, and storing
//! is the job of the adapters that use these types.

pub mod event;
pub mod guard;
pub mod ids;
pub mod job;
pub mod lane;
pub mod lease;
pub mod owner;
pub mod queue;
pub mod recipe;
pub(crate) mod restore;
pub mod time;
pub mod watch;

pub use restore::RestoreError;

#[cfg(test)]
mod testkit;
