//! Stopping a child that lanectl started: pass a signal on, give the child the
//! grace period, then kill it. Shared by `run`, whose child a signal reaches
//! through lanectl, by the daemon, whose reaction command a stop reaches, and by
//! `clean`, whose tool is stopped when its budget is over or the cleaning is
//! cancelled. It works on any [`RunningChild`], whichever port started it.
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
//! - The moment the grace period ends is told by one function,
//!   [`Grace::due`], which `run`, the reaction commands and the clean tools
//!   all ask (`run` with its next heartbeat beside it); the two that have
//!   nothing else due wait for it with [`App::sleep_until_due`]. `run` makes the
//!   sleep it asks of the clock itself, in the same place as before it shared
//!   this, so what the clock is asked for does not change.

use super::context::App;
use super::ports::{Clock, RunningChild};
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

    /// The first moment something is due: when the child is killed, while the
    /// grace period runs, and `also`, a moment of the caller's own (the next
    /// heartbeat of `run`). `None` when neither is. This is the one place the
    /// moment of the kill is turned into the moment to wake up at.
    pub(super) fn due(self, also: Option<Timestamp>) -> Option<Timestamp> {
        match (self.kill_at(), also) {
            (Some(kill_at), Some(also)) => Some(kill_at.min(also)),
            (kill_at, also) => kill_at.or(also),
        }
    }
}

impl<S, C: Clock, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// Passes `signal` on as the first signal, which starts the grace period,
    /// or kills the child when a signal was already passed on.
    pub(super) fn pass_on(&self, grace: Grace, child: &impl RunningChild, signal: Signal) -> Grace {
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
    pub(super) fn kill_when_due(&self, grace: Grace, child: &impl RunningChild) -> Grace {
        if grace.kill_due(self.ports.clock.now()) {
            self.kill_quietly(child);
            Grace::Killed
        } else {
            grace
        }
    }

    /// Sends SIGKILL to the child's process group; a failure is a warning.
    pub(super) fn kill_quietly(&self, child: &impl RunningChild) {
        if let Err(error) = child.kill() {
            tracing::warn!(?error, "the child could not be killed");
        }
    }

    /// Waits until `due` (what [`Grace::due`] said), and for ever when nothing
    /// is due. A caller races it against what else may happen and asks again
    /// after each turn.
    pub(super) async fn sleep_until_due(&self, due: Option<Timestamp>) {
        match due {
            Some(at) => {
                let nap = at.since(self.ports.clock.now());
                self.ports.clock.sleep(nap).await;
            }
            None => std::future::pending::<()>().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(micros: i64) -> Timestamp {
        Timestamp::from_micros(micros)
    }

    #[test]
    fn the_moment_to_wake_at_is_the_kill_or_the_callers_own_whichever_comes_first() {
        let forwarded = Grace::Forwarded { kill_at: at(50) };
        assert_eq!(forwarded.due(None), Some(at(50)));
        assert_eq!(forwarded.due(Some(at(20))), Some(at(20)));
        assert_eq!(forwarded.due(Some(at(80))), Some(at(50)));
        for grace in [Grace::Idle, Grace::Killed] {
            assert_eq!(grace.due(None), None, "{grace:?}");
            assert_eq!(grace.due(Some(at(7))), Some(at(7)), "{grace:?}");
        }
        assert_eq!(forwarded.kill_at(), Some(at(50)));
        assert!(forwarded.kill_due(at(50)) && !forwarded.kill_due(at(49)));
    }
}
