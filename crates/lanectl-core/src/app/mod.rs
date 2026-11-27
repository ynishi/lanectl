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
//! probes and artifact cleanup.
