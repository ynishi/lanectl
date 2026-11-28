//! Stopping a child that lanectl started: pass a signal on, give the child the
//! grace period, then kill it. Shared by `run`, whose child a signal reaches
//! through lanectl, and by the daemon, whose reaction command a stop reaches.
//!
//! ```text
//!   Idle ──pass_on(signal)──> Forwarded { kill_at = now + timing.signal_grace } ──kill_when_due──> Killed
//!     │                            │
//!     │                            └──pass_on again (a second signal)──> Killed
//!     └── (nothing was sent)
//! ```
//!
//! # Invariants
//!
//! - The first signal is passed to the child's process group once and starts
//!   the grace period; a second one, or the end of the grace period, kills the
//!   group. The deadline is a [`Timestamp`] made when the first signal was
//!   passed, so it does not move when another branch of a `select!` wins.
//! - A signal or a kill that cannot be sent is a warning, never an error: the
//!   caller goes on waiting for the child, and the grace period still runs.
//! - This module decides how far a child has been stopped. What wakes the
//!   caller up, a heartbeat or the end of a reaction, is the caller's.

use super::context::App;
use super::ports::{Clock, Runner, RunningChild};
use crate::domain::job::Signal;
use crate::domain::time::Timestamp;

/// What the signals so far have done to a child.
#[derive(Debug, Clone, Copy)]
pub(super) enum Grace {
    /// No signal was passed on.
    Idle,
    /// A signal was passed on; the child is killed at `kill_at`.
    Forwarded { kill_at: Timestamp },
    /// The child was sent SIGKILL.
    Killed,
}

impl Grace {
    /// When the child is killed, while the grace period runs.
    pub(super) fn kill_at(self) -> Option<Timestamp> {
        match self {
            Self::Forwarded { kill_at } => Some(kill_at),
            Self::Idle | Self::Killed => None,
        }
    }

    /// Whether the grace period is over at `now`.
    pub(super) fn kill_due(self, now: Timestamp) -> bool {
        matches!(self, Self::Forwarded { kill_at } if now >= kill_at)
    }
}

impl<S, C: Clock, I, P, R: Runner, G, W, H, L, K> App<S, C, I, P, R, G, W, H, L, K> {
    /// Passes `signal` on as the first signal, which starts the grace period,
    /// or kills the child when a signal was already passed on.
    pub(super) fn pass_on(&self, grace: Grace, child: &R::Child, signal: Signal) -> Grace {
        match grace {
            Grace::Idle => {
                if let Err(error) = child.signal(signal) {
                    tracing::warn!(
                        ?error,
                        ?signal,
                        "the signal could not be passed to the child"
                    );
                }
                let kill_at = self
                    .ports
                    .clock
                    .now()
                    .saturating_add(self.settings.timing().signal_grace());
                Grace::Forwarded { kill_at }
            }
            Grace::Forwarded { .. } => {
                self.kill_quietly(child);
                Grace::Killed
            }
            Grace::Killed => Grace::Killed,
        }
    }

    /// Kills the child when its grace period is over.
    pub(super) fn kill_when_due(&self, grace: Grace, child: &R::Child) -> Grace {
        if grace.kill_due(self.ports.clock.now()) {
            self.kill_quietly(child);
            Grace::Killed
        } else {
            grace
        }
    }

    /// Sends SIGKILL to the child's process group; a failure is a warning.
    pub(super) fn kill_quietly(&self, child: &R::Child) {
        if let Err(error) = child.kill() {
            tracing::warn!(?error, "the child could not be killed");
        }
    }
}
