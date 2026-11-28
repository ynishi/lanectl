//! The ports and settings the use cases run on, bundled.
//!
//! [`App`] owns one value of each port and the [`Settings`]; each use case is a
//! method of it. A method asks only for the ports it uses (`release` needs no
//! runner), because it is defined in an `impl` block that bounds just those.
//!
//! ```text
//!   Ports { store, clock, ids, processes, runner, signals, workspaces }
//!        │
//!        ▼
//!   App::new(ports, settings) ──> run  acquire  release  heartbeat
//!                                 status  daemon
//!                                 (config_show takes settings alone)
//! ```
//!
//! # Invariants
//!
//! - An `App` holds no state of its own beyond its ports and settings: what a
//!   use case knows about jobs and leases it reads from the store each time, so
//!   two `App`s over one store, in two processes, agree.

use super::settings::Settings;

/// One value of each port a use case may need.
#[derive(Debug)]
pub struct Ports<S, C, I, P, R, G, W> {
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
}

/// The use cases, over a set of ports and the settings they run with.
#[derive(Debug)]
pub struct App<S, C, I, P, R, G, W> {
    pub(super) ports: Ports<S, C, I, P, R, G, W>,
    pub(super) settings: Settings,
}

impl<S, C, I, P, R, G, W> App<S, C, I, P, R, G, W> {
    /// An `App` that runs on `ports` with `settings`.
    pub fn new(ports: Ports<S, C, I, P, R, G, W>, settings: Settings) -> Self {
        Self { ports, settings }
    }

    /// The ports.
    pub fn ports(&self) -> &Ports<S, C, I, P, R, G, W> {
        &self.ports
    }

    /// The settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }
}
