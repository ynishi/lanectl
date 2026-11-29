//! A `run` called from inside the slot of another: telling that it is, and
//! running its command in that slot.
//!
//! ```text
//!   nesting:  ProcessTable::list ── classify_listing        (the guard's own classification)
//!             Store::read: reclaim.preview ──> the reaped Queue
//!             Covers::of(queue).above_where(chain of this process, leases of the class wanted)
//!                                                         ──> Nesting::of(.., queue, class wanted)
//!                 Inside { lease, holder }   ──> run_nested: spawn, watch, return the child's end
//!                 Outside                    ──> the line, as before
//!                 Unknown(why)               ──> say it and warn ──> the line, as before
//!
//!   run_nested:  Runner::spawn ──┬─ Err ──> RunReport::NotStarted
//!                                └─ child: select { child.wait, Signals::next, Clock::sleep(until the kill) }
//!                                      child ended ──> RunReport::Ran(exit)
//!                                      1st signal ──> forward it, start the grace period
//!                                      2nd signal / grace over ──> kill
//! ```
//!
//! # Invariants
//!
//! - Which holder is nearest above this process is the walk of [`Covers`]
//!   alone, the one the guard judges by, here reading only the leases of the
//!   class wanted (a lease of another class above is passed over, and a
//!   cleaning nearer than the lease wanted wins); whether that makes this call
//!   nested is
//!   [`Nesting::of`] alone. This module reads the process table and the store
//!   once each, outside any write, and matches on neither answer to decide
//!   anything.
//! - The queue is read once, before any write of the call. Between that read
//!   and the start of the command the lease may end (its holder died); the
//!   command is then below a process that no lease covers, which the guard
//!   sees as it sees a `run` whose own process was killed.
//! - A nested command takes no slot, makes no job and no lease, and records
//!   nothing: the lease above it is the record. Its child is below this
//!   process, which is below the holder of that lease, so the guard covers it
//!   by ancestry.
//! - What the command did is the report: the child's own end, or that it could
//!   not be started. A signal is passed on once and the child is killed when
//!   the grace period is over or a second signal comes, as in a `run` that
//!   holds a slot of its own.
//! - A process list that cannot be read, a process that cannot be read and a
//!   process missing from the list are [`Nesting::Unknown`], with the reason,
//!   and a warning is logged; the call then waits for its own slot.

use super::context::App;
use super::error::RunError;
use super::guard::classify_listing;
use super::own::Own;
use super::ports::{Clock, ProcessTable, Runner, RunningChild, Signals, Store, StoreError};
use super::report::RunReport;
use super::run::Launch;
use super::stop_child::Grace;
use crate::domain::guard::{Covers, Nesting, NestingUnknown};
use crate::domain::ids::ResourceClass;

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    G: Signals,
{
    /// Whether this process is inside the slot of a lease of class `wanted`.
    pub(super) async fn nesting(
        &self,
        own: Own,
        wanted: &ResourceClass,
    ) -> Result<Nesting, StoreError> {
        let listing = self.ports.processes.list().await;
        let reclaim = self.reclaimed().await?;
        let (queue, _) = self.ports.store.read(move |tx| reclaim.preview(tx)).await?;
        let above = match (&listing, own) {
            (Err(error), _) => {
                tracing::warn!(
                    ?error,
                    "the process table could not be listed; it is not known whether this run is inside a slot"
                );
                Err(NestingUnknown::ListUnreadable)
            }
            (Ok(_), Own::Unreadable) => Err(NestingUnknown::SelfUnreadable),
            (Ok(processes), Own::Read(identity)) => {
                let classified = classify_listing(&self.settings, processes);
                if classified.class(&identity).is_none() {
                    Err(NestingUnknown::SelfNotListed)
                } else {
                    let covers = Covers::of(&queue, queue.cleaning_holders());
                    Ok(covers.above_where(
                        &classified,
                        &identity,
                        Nesting::lease_of_class(&queue, wanted),
                    ))
                }
            }
        };
        Ok(Nesting::of(above, &queue, wanted))
    }

    /// Runs the command of a `run` that is inside a slot: no slot, no job, no
    /// record. The report is how the command ended.
    pub(super) async fn run_nested(&self, launch: &Launch) -> Result<RunReport, RunError> {
        let spawned = self
            .ports
            .runner
            .spawn(&launch.command, &launch.location, &launch.env)
            .await;
        let child = match spawned {
            Ok(child) => child,
            Err(source) => {
                return Ok(RunReport::NotStarted {
                    failure: source.spawn_failure(),
                    source,
                });
            }
        };
        let mut grace = Grace::Idle;
        loop {
            grace = self.kill_when_due(grace, &child);
            tokio::select! {
                biased;
                exit = child.wait() => {
                    return match exit {
                        Ok(exit) => Ok(RunReport::Ran(exit)),
                        Err(error) => {
                            self.kill_quietly(&child);
                            Err(RunError::Wait(error))
                        }
                    };
                }
                signal = self.ports.signals.next() => grace = self.pass_on(grace, &child, signal),
                () = self.sleep_until_due(grace.due(None)) => {}
            }
        }
    }
}
