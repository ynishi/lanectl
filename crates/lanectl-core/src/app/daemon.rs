//! `daemon`: the process that runs for as long as lanectl is on, records that
//! it runs, frees the slots of holders that are gone without waiting for a
//! command, and watches for builds that run outside a lease.
//!
//! ```text
//!   start   own process ──> write: DaemonStarted, DaemonBeat::start
//!                │ cannot be read ──> DaemonError::OwnProcessUnreadable, nothing written
//!
//!   run     select! ┬─ signal watcher: Signals::next() ──> stop flag (tokio::sync::watch) ──> never completes
//!                   └─ join! ┬─ the slow loop:
//!                            │    loop { one round;
//!                            │           select! { biased;
//!                            │             stop flag changed ──> break
//!                            │             Clock::sleep(timing.daemon_tick) ──> next turn } }
//!                            └─ the guard loop (mode shadow: first drop the suspected
//!                               sightings an earlier run left, so they are confirmed again):
//!                                 loop { guard_tick;
//!                                        select! { biased;
//!                                          stop flag changed ──> break
//!                                          Clock::sleep(timing.guard_tick) ──> next turn } }
//!
//!   round   reclaimed() ─> write: reclaim (empty scope) + put_daemon_beat(beat.round(now))
//!                │ a failure ──> tracing::warn!, the beat stays as it was, the loop goes on
//!   guard   guard_tick: see the `guard` module
//!                │ a failure ──> tracing::warn!, the loop goes on
//!
//!   stop    write: DaemonStopped, the final beat ──> Ok(DaemonEnd::Finished)
//! ```
//!
//! # Invariants
//!
//! - The first round of each loop runs once at the start, right after the
//!   start is recorded and before the first sleep, so a slot whose holder died
//!   before the daemon started is not held for a whole tick. Then a round runs
//!   after every tick of its loop (`timing.daemon_tick`, `timing.guard_tick`).
//!   The round comes first in the loop, so a stop signal that arrived before
//!   the loop began does not skip the first round: it runs once (it is short)
//!   and the loop ends at the first sleep.
//! - The two loops are one `join!`: neither waits for the other, so a slow
//!   reclaim does not delay a round of the guard, and the daemon ends when both
//!   have ended. With the guard `off` its loop makes one round, which ends what
//!   was still followed, and then waits for the stop flag without sleeping.
//! - The only futures that are ever dropped are the sleep between two rounds,
//!   the wait on the stop flag, and the signal watcher. A round that has
//!   started always runs to its end: it is awaited in the body of the loop,
//!   outside the `select!` that races the sleep against the stop flag, so a
//!   signal that arrives during a round is taken at the next turn of the loop
//!   and never cuts a round short.
//! - One signal, whichever it is, ends the daemon. The signal watcher sets the
//!   stop flag and then never completes, so a second signal makes nothing else
//!   happen.
//! - A round reclaims with the same three steps (see the `reclaim` module) and
//!   the same `Queue::reap` as `status`, `release` and the waiting poll, so
//!   what the daemon frees is what the next command would have freed. It adds
//!   no rule of its own about who is alive.
//! - The beat moves only when a round finished: its reclaim and the new beat
//!   are one write, so a round that failed leaves the beat of the round
//!   before.
//! - Whether a daemon may start is not decided here. The caller holds the
//!   instance lock of the state directory
//!   ([`infra::instance_lock`](crate::infra::instance_lock)) while this runs;
//!   the beat written here is a record of the daemon, not a lock.
//! - Time, sleeping, signals and processes come only from ports, and no task
//!   is spawned.
//!
//! # Errors
//!
//! [`DaemonError::OwnProcessUnreadable`]: the process table could not say what
//! this process is. A daemon that cannot name itself cannot be told from a dead
//! one by `status`, so it does not start and writes nothing.
//! [`DaemonError::Store`]: the write of the start or of the stop failed. A
//! round that fails, of either loop, is not an error: it is a warning, and the
//! daemon tries again at the next tick.

use std::convert::Infallible;

use tokio::sync::watch;

use super::context::App;
use super::error::DaemonError;
use super::own::Own;
use super::ports::{Clock, ProcessTable, Signals, Store, StoreError};
use super::reclaim::Scope;
use crate::domain::guard::GuardMode;
use crate::domain::ids::OwnerName;
use crate::domain::watch::{DaemonBeat, WatchEvent};

/// The name the daemon records itself under.
const DAEMON_NAME: &str = "lanectl-daemon";

/// How `daemon` ended when lanectl itself did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonEnd {
    /// A signal told it to stop, and it did, with the stop recorded. A later
    /// step adds a second way to end, so a caller matches this and does not
    /// assume it is the only one.
    Finished,
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G: Signals, W> App<S, C, I, P, R, G, W> {
    /// Runs the daemon until the first signal: records that it started, frees
    /// the slots of holders that are gone once at the start and then at every
    /// `timing.daemon_tick`, and records that it stopped.
    ///
    /// The caller must make sure that no other daemon runs for the same store
    /// before it calls this.
    ///
    /// # Errors
    ///
    /// [`DaemonError`] when the process cannot be read, or the store fails
    /// when the start or the stop is recorded.
    pub async fn daemon(&self) -> Result<DaemonEnd, DaemonError> {
        let beat = self.start_daemon().await?;
        let beat = self.run_daemon(beat).await;
        self.stop_daemon(&beat).await?;
        Ok(DaemonEnd::Finished)
    }

    /// Records the start and returns the beat it wrote.
    async fn start_daemon(&self) -> Result<DaemonBeat, DaemonError> {
        let Own::Read(process) = self.own_process().await else {
            return Err(DaemonError::OwnProcessUnreadable);
        };
        let name = OwnerName::new(DAEMON_NAME)?;
        let now = self.ports.clock.now();
        let beat = DaemonBeat::start(name, process, now);
        let written = beat.clone();
        self.ports
            .store
            .write(move |tx| {
                tx.append_watch_event(&WatchEvent::DaemonStarted { at: now })?;
                tx.put_daemon_beat(&written)
            })
            .await?;
        Ok(beat)
    }

    /// Runs the loops until the first signal, and returns the last beat.
    async fn run_daemon(&self, beat: DaemonBeat) -> DaemonBeat {
        let (stop, stopped) = watch::channel(false);
        let signalled = async {
            let signal = self.ports.signals.next().await;
            tracing::debug!(?signal, "the daemon was told to stop");
            stop.send_replace(true);
            std::future::pending::<Infallible>().await
        };
        let loops = async {
            let (beat, ()) = tokio::join!(
                self.slow_loop(beat, stopped.clone()),
                self.guard_loop(stopped.clone())
            );
            beat
        };
        tokio::select! {
            beat = loops => beat,
            never = signalled => match never {},
        }
    }

    /// Runs a round of the guard at once, then at every guard tick, until the
    /// stop flag is set. The sleep is the only thing the flag cuts short; a
    /// round is awaited whole. With the guard off, one round ends what is
    /// still followed and the loop then only waits for the flag.
    async fn guard_loop(&self, mut stopped: watch::Receiver<bool>) {
        let tick = self.settings.timing().guard_tick();
        let off = self.settings.guard().mode() == GuardMode::Off;
        if !off && let Err(error) = self.guard_forget_suspected().await {
            tracing::warn!(
                ?error,
                "the suspected builds of an earlier run could not be dropped"
            );
        }
        loop {
            if let Err(error) = self.guard_tick().await {
                tracing::warn!(?error, "a round of the guard failed; it goes on");
            }
            if off {
                // Nothing to repeat: the mode does not change while it runs.
                let _ = stopped.changed().await;
                return;
            }
            tokio::select! {
                biased;
                _ = stopped.changed() => return,
                () = self.ports.clock.sleep(tick) => {}
            }
        }
    }

    /// Runs a round at once, then at every tick, until the stop flag is set.
    /// The sleep is the only thing the flag cuts short; a round is awaited
    /// whole.
    async fn slow_loop(
        &self,
        mut beat: DaemonBeat,
        mut stopped: watch::Receiver<bool>,
    ) -> DaemonBeat {
        let tick = self.settings.timing().daemon_tick();
        loop {
            beat = self.round(beat).await;
            tokio::select! {
                biased;
                _ = stopped.changed() => return beat,
                () = self.ports.clock.sleep(tick) => {}
            }
        }
    }

    /// One round. A failure is a warning and leaves the beat as it was.
    async fn round(&self, beat: DaemonBeat) -> DaemonBeat {
        match self.collect(&beat).await {
            Ok(next) => next,
            Err(error) => {
                tracing::warn!(?error, "a round of the daemon failed; it goes on");
                beat
            }
        }
    }

    /// Reclaims the slots of owners that are gone and records the round, in
    /// one write.
    async fn collect(&self, beat: &DaemonBeat) -> Result<DaemonBeat, StoreError> {
        let reclaim = self.reclaimed().await?;
        let before = beat.clone();
        self.ports
            .store
            .write(move |tx| {
                let now = reclaim.now;
                reclaim.apply(tx, Scope::default())?;
                let next = before.round(now);
                tx.put_daemon_beat(&next)?;
                Ok(next)
            })
            .await
    }

    /// Records the stop, with the final beat.
    async fn stop_daemon(&self, beat: &DaemonBeat) -> Result<(), DaemonError> {
        let now = self.ports.clock.now();
        let last = beat.clone();
        self.ports
            .store
            .write(move |tx| {
                tx.append_watch_event(&WatchEvent::DaemonStopped { at: now })?;
                tx.put_daemon_beat(&last)
            })
            .await?;
        Ok(())
    }
}
