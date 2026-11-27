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
//! - A heavy process inside no leased workspace is flagged, and stopped when
//!   the policy says so (guard).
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
