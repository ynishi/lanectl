//! Build/Test lane manager for local coding agents
//!
//! The umbrella crate: the one name users depend on, and the
//! `lanectl` command (`src/main.rs`, behind the default `cli`
//! feature). The code lives in `lanectl-core`; this crate re-exports
//! it. A library user writes `default-features = false` to leave out what only
//! the command needs. Its doc is the front page of the project's
//! documentation.
//!
//! Several coding agents working on one machine start heavy builds and test
//! runs at the same time, and they compete for CPU, memory and disk. The
//! faster and more accurate the agents become, the more their work waits on
//! Build/Test, whose time and resources do not shrink with a better model.
//! lanectl treats Build/Test as a managed resource: jobs wait in a queue for a
//! slot on a lane, a lease records who holds the slot and expires when its
//! holder dies, a guard flags heavy builds that run without a slot, and every
//! change of state is recorded as a timestamped event, so waiting time and
//! running time can be measured apart.
//!
//! # Glossary
//!
//! - **Job**: one Build/Test request — a command, the workspace it runs in, the
//!   resource class it needs and its priority.
//! - **Resource class**: a kind of slot (`build`, `server`, or one a user
//!   defines), with a capacity per lane.
//! - **Lane**: a place a job runs — this machine, a remote host over ssh, a CI
//!   runner, or a managed execution environment.
//! - **Lease**: the fact that a job holds a slot on a lane: its holder, when it
//!   started, its last heartbeat and its expiry.
//! - **Owner**: the agent session that asked for a job, identified by name and
//!   by what tells whether it is still alive.
//! - **Workspace**: the directory a job runs in, usually a git worktree. It is
//!   claimed by an owner or unclaimed, and it is managed by the agent's
//!   harness, by lanectl, or by neither.
//! - **Artifact**: output inside a workspace that a build can regenerate.
//! - **Guard**: the check that finds heavy processes holding no lease.
//!
//! # Map
//!
//! - [`domain`]: the model above and its rules.
//! - [`app`]: the use cases and the ports they need.
//! - [`infra`]: the adapters — storage, the process table, resource probes,
//!   the service manager, lanes, and the harnesses that report workspaces.
//!
//! # Layers
//!
//! ```text
//! lanectl (lib, and the command with `cli`) ──> lanectl-core
//!
//! lanectl-core:   infra ──> app ──> domain
//! ```
//!
//! `lanectl` holds the command and nothing else of its own; everything the
//! command does is a call into `lanectl-core`. Inside the core, `domain` is the
//! model and is pure, `app` runs the use cases through ports, and `infra`
//! implements the ports for each platform and each kind of lane.
//!
//! # Security
//!
//! lanectl runs as the user who installed it, and acts only on that user's
//! processes and directories. What a harness hook sends (a session id, a
//! working directory) is a claim, not a proof: it decides which workspace is
//! kept, never what is run. A lane that sends work off the machine (a CI
//! runner, a managed environment) is off until the user turns that lane on.
//!
//! # Compatibility
//!
//! Before 1.0, a minor version may change the command line, the configuration
//! and the stored state.
//!
//! # Limitations
//!
//! - lanectl does not create or remove the worktrees an agent's harness
//!   manages. It takes reports of them and never deletes them; a workspace with
//!   no report loses only its artifacts.
//! - A harness that removes its own worktree by mistake is outside lanectl's
//!   reach.
//! - Incremental compiles while an agent is still writing code are not what
//!   the queue is for; it is for the build and test run at the end of a change.
#![warn(missing_docs)]

pub use lanectl_core::*;
