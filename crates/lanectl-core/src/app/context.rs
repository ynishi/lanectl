//! The ports and settings the use cases run on, bundled.
//!
//! [`App`] owns one value of each port and the [`Settings`]; each use case is a
//! method of it. A method asks only for the ports it uses (`release` needs no
//! runner), because it is defined in an `impl` block that bounds just those.
//!
//! ```text
//!   Ports { store, clock, ids, processes, runner, signals, workspaces, probe, space, stopper, trees }
//!        │
//!        ▼
//!   App::new(ports, settings) ──> run  acquire  release  heartbeat
//!                                 status  daemon  guard_tick  health_tick  clean  remove_worktrees
//!                                 (config_show and the service use cases take what they
//!                                  need alone: settings, or the service manager)
//! ```
//!
//! # Invariants
//!
//! - An `App` holds no state of its own beyond its ports and settings: what a
//!   use case knows about jobs and leases it reads from the store each time.
//!   The daemon's store keeps the whole state in its memory
//!   (`infra::store_files`), so the daemon's `App` is the one that decides on
//!   them; an `App` of a command that is the daemon's client is given the
//!   daemon as [`Lanes`] ([`App::through`]) and asks it for slots and holds.
//! - The service manager is not one of the ports: it needs no store, so a
//!   command that registers the daemon must not have to open one.

use std::sync::Arc;

use super::ports::Lanes;
use super::settings::{Settings, SourcedSettings};

/// One value of each port a use case may need.
#[derive(Debug)]
pub struct Ports<S, C, I, P, R, G, W, H, L, K, T> {
    /// The durable record.
    pub store: S,
    /// Time and sleeping.
    pub clock: C,
    /// Fresh ids.
    pub ids: I,
    /// The process table.
    pub processes: P,
    /// Starts commands.
    pub runner: R,
    /// Signals received.
    pub signals: G,
    /// Locates workspaces.
    pub workspaces: W,
    /// Reads disk, memory, swap and the memory pressure.
    pub probe: H,
    /// What the reclaim of space walks, keeps what it found in, asks git and
    /// removes with ([`Walker`](super::space::Walker),
    /// [`FoundCache`](super::space::FoundCache),
    /// [`GitFacts`](super::space::GitFacts), [`Remove`](super::space::Remove)).
    pub space: L,
    /// Asks a process to stop.
    pub stopper: K,
    /// Lists, reads and removes the git worktrees of a project.
    pub trees: T,
}

/// The use cases, over a set of ports and the settings they run with.
#[derive(Debug)]
pub struct App<S, C, I, P, R, G, W, H, L, K, T> {
    pub(super) ports: Ports<S, C, I, P, R, G, W, H, L, K, T>,
    pub(super) settings: SourcedSettings,
    /// The daemon, for a command that is its client: the slots are asked of
    /// it. `None` for the daemon itself, which decides on its own store.
    pub(super) lanes: Option<Arc<dyn Lanes>>,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// An `App` that runs on `ports` with `settings`. The settings are held with
    /// the layers they came from, so that the one value is what the use cases
    /// run with and what `status` compares a daemon's settings with.
    pub fn new(ports: Ports<S, C, I, P, R, G, W, H, L, K, T>, settings: SourcedSettings) -> Self {
        Self {
            ports,
            settings,
            lanes: None,
        }
    }

    /// This `App` as a client of the daemon: the slots it needs are asked of
    /// `lanes`, and its store is not read for them.
    #[must_use]
    pub fn through(self, lanes: Arc<dyn Lanes>) -> Self {
        Self {
            lanes: Some(lanes),
            ..self
        }
    }

    /// The ports.
    pub fn ports(&self) -> &Ports<S, C, I, P, R, G, W, H, L, K, T> {
        &self.ports
    }

    /// The settings.
    pub fn settings(&self) -> &Settings {
        self.settings.settings()
    }

    /// The settings with the layers they came from.
    pub fn sourced(&self) -> &SourcedSettings {
        &self.settings
    }
}
