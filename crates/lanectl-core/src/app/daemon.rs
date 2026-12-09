//! `daemon`: the process that runs for as long as lanectl is on, records that
//! it runs, frees the slots of holders that are gone without waiting for a
//! command, watches for builds that run outside a lease, and watches the
//! resources of the machine.
//!
//! ```text
//!   start   (daemon_start) own process ──> write: DaemonStarted, the push cursor,
//!                DaemonRun (from the Boot), DaemonBeat::start ──> Started
//!                │ cannot be read ──> DaemonError::OwnProcessUnreadable, nothing written
//!
//!   (daemon_until_stopped takes the Started: run, then stop)
//!
//!   run     select! ┬─ signal watcher: Signals::next() ──> stop flag (tokio::sync::watch) ──> never completes
//!                   └─ join! ┬─ the slow loop (first drop the shortages and probe failings
//!                            │  an earlier run left unreported, so their hold counts again):
//!                            │    loop { reclaim round ─> keep_round (the idle keeps whose place went
//!                            │             unused are removed, each with a WorkspaceUnkept)
//!                            │             ─> orders given back by the reaction loop (cut short) ─> PendingAlerts
//!                            │             ─> health_check ─> PendingAlerts: offer(each alert's order),
//!                            │                 settle(whether each alarm still alerts)
//!                            │             ─> schedule_round ─> RoundOrders::of(pending, due) ─> the order
//!                            │                 of the highest rank (an alert, or else one schedule):
//!                            │               an alert:    "running" is None and the channel is empty ──> sent
//!                            │                            "running" is a lower tier and the alert is critical
//!                            │                              ──> Preemption::decide ──> the running order is cut
//!                            │                                  short, the alert goes on a later round
//!                            │                            otherwise it waits (it is never dropped for being busy)
//!                            │               a schedule:  "running" is set, or try_send on the mpsc (capacity 1) is full
//!                            │                              ──> ReactionSkipped(Busy)  (once per due moment)
//!                            │           select! { biased;
//!                            │             stop flag changed ──> break (the sender of the mpsc is dropped)
//!                            │             Clock::sleep(timing.daemon_tick) ──> next turn } }
//!                            ├─ the guard loop (mode shadow or enforce: first drop the suspected
//!                            │  sightings an earlier run left, so they are confirmed again):
//!                            │    loop { guard_tick;
//!                            │           select! { biased;
//!                            │             stop flag changed ──> break
//!                            │             Clock::sleep(timing.guard_tick) ──> next turn } }
//!                            ├─ the reaction loop: see the `reaction` module
//!                            │    recv an order ─> "running" (a tokio::sync::watch) := Some(the order, its
//!                            │       number, the handle that cuts it short), at once
//!                            │    ─> run its commands in turn through the Runner (a stop passes SIGTERM
//!                            │       on, and kills after timing.signal_grace; a cut short order is waited for)
//!                            │    ─> a cut short alert's order is given back ─> "running" := None
//!                            │    ends when the channel is closed and empty
//!                            └─ the push loop: see the `push` module
//!                                 loop { round: the events after the push cursor, the commands of the rules
//!                                          that name their kinds, in turn, through the Runner;
//!                                        select! { biased;
//!                                          stop flag changed ──> break
//!                                          Clock::sleep(notify.every) ──> next turn } }
//!
//!   round   reclaimed() ─> write: reclaim (empty scope) + put_daemon_beat(beat.round(now))
//!                │ a failure ──> tracing::warn!, the beat stays as it was, the loop goes on
//!   health  health_check (health_tick's orders, and the state of each alarm): see the `health` module
//!                (each read is given up after timing.probe_timeout)
//!                │ a failure ──> tracing::warn!, no order is made, the loop goes on
//!   keeps   keep_round: see the `keep_round` module
//!                │ a failure ──> tracing::warn!, nothing is removed, the loop goes on
//!   guard   guard_tick: see the `guard` module
//!                │ a failure ──> tracing::warn!, the loop goes on
//!
//!   stop    write: DaemonStopped, the final beat ──> Ok(DaemonEnd::Finished)
//!                                                    Ok(DaemonEnd::Abandoned) when a cleaning was given up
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
//!   and the loop ends at the first sleep. The health check is part of the
//!   slow round and keeps to its tick: it has no timing of its own.
//! - The four loops are one `join!`: none waits for another, so a slow
//!   reclaim does not delay a round of the guard, a command that a reaction
//!   runs for minutes delays neither, a command of a push rule delays none of
//!   the three, and the daemon ends when all have ended.
//!   With the guard `off` its loop makes one round, which ends what was still
//!   followed, and then waits for the stop flag without sleeping.
//! - The only futures that are ever dropped are the sleep between two rounds,
//!   the wait on the stop flag, the signal watcher, the wait for the next
//!   order, a read of a resource that `timing.probe_timeout` gave up (the
//!   [`Probe`] port allows it, and it only reads), the sleep between two rounds
//!   of the push loop, and, while a reaction or push command runs, the waits
//!   beside the command (the stop flag and the grace period). A round of the
//!   push loop that has started runs to its end, but a stop that is seen starts
//!   no further command of it, and leaves the cursor where it was (see the `push`
//!   module). The command itself is awaited to its end: a stop passes a signal
//!   on, and the end of the grace period kills it, but nothing abandons it, so
//!   what it did is recorded. The one thing that is abandoned is a cleaning
//!   that outlasts `timing.signal_grace` after a stop, which it was told to
//!   cancel when the stop came and so had that long to close: its future is dropped,
//!   its last step does not run, a tool it was running is killed by the drop of
//!   its handle, and [`DaemonEnd::Abandoned`] is returned (see the `reaction`
//!   module). A round that has started always runs to its end:
//!   it is awaited in the body of the loop, outside the `select!` that races
//!   the sleep against the stop flag, so a signal that arrives during a round
//!   is taken at the next turn of the loop and never cuts a round short. Since
//!   no read can last past `timing.probe_timeout`, no round lasts for ever
//!   either: a read that never returns delays the round, the reclaim of the
//!   next one and the end of the daemon by at most that long for each resource
//!   that is watched, and no more.
//! - At most one order runs at a time. The slow loop sends one only when
//!   nothing runs and the channel is empty, so there is never more than one in
//!   the reaction loop. The slow loop only passes on the orders that
//!   `health_check` returned (the alerts) and the ones of the schedules that are
//!   due; it makes none, and which goes next is [`RoundOrders::of`]'s: the one
//!   of the highest rank, an alert's before any schedule's, and of the
//!   schedules the one due longest; the others wait for the next round,
//!   unsaid.
//! - An alert's order is not dropped because the loop is busy: it waits in the
//!   [`PendingAlerts`] (the newest for each alarm) until it is sent, and goes
//!   in the order of the ranks, every critical alert before every warning. It
//!   leaves them only when its alarm is found cleared (a shortage that is over
//!   is not answered; a round that could not read the resource says nothing,
//!   so the order stays), or when the daemon stops (recorded as skipped for the
//!   shutdown). Only a schedule is skipped for finding the loop busy: it
//!   stays due and is said to be blocked once for that due moment; one that was
//!   passed on is offered again no sooner than [`ScheduleRounds::RETRY_AFTER`].
//!   What the slow loop remembers of all that is a local of the loop and is
//!   lost when the daemon ends.
//! - A critical alert's order that waits while a schedule's or a warning's
//!   order runs cuts the running one short ([`Preemption::decide`]); the cut
//!   names the number of the order it was decided for, and the running order's
//!   own handle checks it, so a cut that arrives after the order ended stops
//!   nothing. The order that was cut is waited for to its end, so every hold it
//!   has is let go of, and is given back: an alert's order goes back to the
//!   waiting ones (unless a newer one of the alarm is there), a schedule's
//!   waits for its next period. The critical order is sent in a later round,
//!   when the loop is free (the cut is asked once per round, and asking again
//!   is harmless).
//! - The daemon ends only after the reaction loop has: a running command has
//!   been given the grace period and then killed, and an order that was still
//!   in the channel at the stop is recorded as skipped for the shutdown and
//!   not run. A stop is stronger than a preemption: it gives a cleaning the
//!   grace period and then drops it, whether or not a preemption came first.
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
//! - What the daemon started with is recorded once, in the write of the start
//!   (the event, the record and the first beat are one write), and never again
//!   while it runs: the program does not change in the daemon's memory. The
//!   record names the daemon by the same holder and start time as the beat
//!   ([`DaemonRun::of_beat`]). The start is recorded before the caller's
//!   server answers anything, so every answer of `status` has a beat.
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
//! this process is. A daemon that cannot name itself cannot write its beat,
//! so it does not start and writes nothing.
//! [`DaemonError::Store`]: the write of the start or of the stop failed. A
//! round that fails, of either loop, is not an error: it is a warning, and the
//! daemon tries again at the next tick.

use std::convert::Infallible;

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, watch};

use super::context::App;
use super::error::DaemonError;
use super::health::HealthRound;
use super::order_stop::RunningOrder;
use super::own::Own;
use super::ports::{
    CleanTools, Cleaner, Clock, ContainerEngine, DiskLedgerProbe, OutputClockReader, Probe,
    ProcessStopper, ProcessTable, Runner, Signals, Store, StoreError, WorkspaceFinder,
    WorkspaceInspector, Worktrees,
};
use super::push::start_push_cursor;
use super::reclaim::Scope;
use crate::domain::health::{
    Handed, Notice, OrderRank, PendingAlerts, Preempt, Preemption, ReactionOrder, ReactionOwner,
    RoundOrders, ScheduleRounds, ScheduledOrder, SkipReason,
};
use crate::domain::ids::OwnerName;
use crate::domain::inbox::PushExe;
use crate::domain::watch::{DaemonBeat, DaemonRun, ProgramSeen, WatchEvent};

/// The name the daemon records itself under.
const DAEMON_NAME: &str = "lanectl-daemon";

/// What the daemon records about itself when it starts, which the caller read
/// once from the process and hands over as values: the version of the program,
/// and the program and what its file looks like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    /// The version of the program.
    pub version: String,
    /// The program, and what its file looked like.
    pub program: ProgramSeen,
}

/// A daemon whose start is recorded, and what its loops go on with: the beat
/// it wrote and the program its push loop names. Made only by
/// [`App::daemon_start`].
#[derive(Debug)]
pub struct Started {
    beat: DaemonBeat,
    exe: PushExe,
}

/// What the slow loop holds of the road to the reaction loop: the channel the
/// orders go through, what it knows of the order that runs, the way an order
/// that was cut short comes back, and the orders that wait and the schedules it
/// has handed on.
struct Road {
    /// The orders the reaction loop takes, one at a time.
    orders: mpsc::Sender<ReactionOrder>,
    /// The order the reaction loop runs, with the handle that cuts it short;
    /// `None` between two orders.
    running: watch::Receiver<Option<RunningOrder>>,
    /// The alerts' orders that a preemption cut short, given back.
    returned: mpsc::UnboundedReceiver<ReactionOrder>,
    /// The orders of alerts that no reaction loop has taken yet.
    pending: PendingAlerts,
    /// What is remembered of the schedules the loop handed on or could not.
    schedules: ScheduleRounds,
}

/// How `daemon` ended when lanectl itself did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum DaemonEnd {
    /// A signal told it to stop, and it did, with the stop recorded. Whatever
    /// it had running ended first.
    Finished,
    /// A signal told it to stop, and the stop is recorded, but a cleaning that
    /// was running was given up when `timing.signal_grace` passed: its
    /// removal may still be running on a thread that the end of the process
    /// stops, and its hold on the workspace ends by itself, when its holder is
    /// gone or at its time limit. The command ends the process at once, and
    /// does not wait for that thread.
    Abandoned,
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe + DiskLedgerProbe,
    L: Cleaner + OutputClockReader + CleanTools + ContainerEngine,
    K: ProcessStopper,
    T: Worktrees,
{
    /// Runs the daemon until the first signal: [`App::daemon_start`], then
    /// [`App::daemon_until_stopped`].
    ///
    /// The caller must make sure that no other daemon runs for the same store
    /// before it calls this.
    ///
    /// # Errors
    ///
    /// [`DaemonError`] when the process cannot be read, or the store fails
    /// when the start or the stop is recorded.
    pub async fn daemon(&self, boot: Boot) -> Result<DaemonEnd, DaemonError> {
        let started = self.daemon_start(boot).await?;
        self.daemon_until_stopped(started).await
    }

    /// Records that the daemon started: the event, the push cursor, the record
    /// of what it started as and its first beat, in one write. Returns what
    /// [`App::daemon_until_stopped`] goes on with. A caller that answers
    /// requests (`status` reads the beat) calls this before it answers any.
    ///
    /// The caller must make sure that no other daemon runs for the same store
    /// before it calls this.
    ///
    /// # Errors
    ///
    /// [`DaemonError`] when the process cannot be read (nothing is written),
    /// or the store fails.
    pub async fn daemon_start(&self, boot: Boot) -> Result<Started, DaemonError> {
        let Own::Read(process) = self.own_process().await else {
            return Err(DaemonError::OwnProcessUnreadable);
        };
        // The push loop tells the commands it runs which program this daemon
        // is, as the record of its start shows it.
        let exe = PushExe::of(&boot.program);
        let name = OwnerName::new(DAEMON_NAME)?;
        let now = self.ports.clock.now();
        let beat = DaemonBeat::start(name, process, now);
        let written = beat.clone();
        let run = DaemonRun::of_beat(&beat, boot.version, boot.program);
        let rules = self.settings.notify().push().clone();
        self.ports
            .store
            .write(move |tx| {
                let started = tx.append_watch_event(&WatchEvent::DaemonStarted { at: now })?;
                start_push_cursor(tx, &rules, started)?;
                tx.put_daemon_run(&run)?;
                tx.put_daemon_beat(&written)
            })
            .await?;
        Ok(Started { beat, exe })
    }

    /// Runs the loops of a daemon that [`App::daemon_start`] started, until
    /// the first signal, and records that it stopped.
    ///
    /// # Errors
    ///
    /// [`DaemonError`] when the store fails when the stop is recorded.
    pub async fn daemon_until_stopped(&self, started: Started) -> Result<DaemonEnd, DaemonError> {
        let Started { beat, exe } = started;
        let (beat, end) = self.run_loops(beat, &exe).await;
        self.stop_daemon(&beat).await?;
        Ok(end)
    }

    /// Runs the loops until the first signal, and returns the last beat and
    /// how the reaction loop ended.
    async fn run_loops(&self, beat: DaemonBeat, exe: &PushExe) -> (DaemonBeat, DaemonEnd) {
        let (stop, stopped) = watch::channel(false);
        let signalled = async {
            let signal = self.ports.signals.next().await;
            tracing::debug!(?signal, "the daemon was told to stop");
            stop.send_replace(true);
            std::future::pending::<Infallible>().await
        };
        // Orders go from the slow loop to the reaction loop through a channel
        // that holds one; the reaction loop says through `running` which order
        // it has taken and not yet finished, with the handle that cuts it
        // short, and gives an alert's order that was cut short back through
        // `returned`.
        let (orders, taken) = mpsc::channel(1);
        let (running_tx, running) = watch::channel(None);
        let (returned_tx, returned) = mpsc::unbounded_channel();
        let started_at = beat.started_at();
        let road = Road {
            orders,
            running,
            returned,
            pending: PendingAlerts::new(),
            schedules: ScheduleRounds::new(),
        };
        let loops = async {
            let (beat, (), end, ()) = tokio::join!(
                self.slow_loop(beat, stopped.clone(), road),
                self.guard_loop(stopped.clone()),
                self.reaction_loop(taken, running_tx, returned_tx, stopped.clone(), started_at),
                self.push_loop(stopped.clone(), exe)
            );
            (beat, end)
        };
        tokio::select! {
            ended = loops => ended,
            never = signalled => match never {},
        }
    }

    /// Runs a round of the guard at once, then at every guard tick, until the
    /// stop flag is set. The sleep is the only thing the flag cuts short; a
    /// round is awaited whole. With the guard off, one round ends what is
    /// still followed and the loop then only waits for the flag.
    async fn guard_loop(&self, mut stopped: watch::Receiver<bool>) {
        let tick = self.settings.timing().guard_tick();
        let off = self.settings.guard().mode().active().is_none();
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
    /// A round reclaims, removes the idle keeps that lapsed, then checks the
    /// resources and hands the orders the check made to the reaction loop. The
    /// sleep is the only thing the flag cuts short; a round is awaited whole.
    /// The orders of alerts that were still waiting at the stop are recorded as
    /// skipped for the shutdown. The sender of `orders` is dropped when the
    /// loop ends, which tells the reaction loop that no order will come.
    async fn slow_loop(
        &self,
        mut beat: DaemonBeat,
        mut stopped: watch::Receiver<bool>,
        mut road: Road,
    ) -> DaemonBeat {
        let tick = self.settings.timing().daemon_tick();
        if let Err(error) = self.health_forget_unreported().await {
            tracing::warn!(
                ?error,
                "the unreported shortages of an earlier run could not be dropped"
            );
        }
        loop {
            beat = self.round(beat).await;
            self.lapse_keeps().await;
            self.health_round(&mut road).await;
            tokio::select! {
                biased;
                _ = stopped.changed() => break,
                () = self.ports.clock.sleep(tick) => {}
            }
        }
        // An order that was cut short and given back since the last round
        // waits as well: it is recorded as skipped for the shutdown too.
        while let Ok(order) = road.returned.try_recv() {
            road.pending.return_preempted(order);
        }
        self.skip_waiting_for_shutdown(&mut road.pending).await;
        beat
    }

    /// One round of the health check, and what becomes of its orders. The
    /// orders of the alerts are kept in `road.pending` (the newest of an alarm,
    /// none for an alarm that is over); the one of the highest rank, of those
    /// and of the schedules that are due, is handed on in the order
    /// [`RoundOrders::of`] says. A failure is a warning.
    async fn health_round(&self, road: &mut Road) {
        // What was cut short comes back first, so that what this round found
        // is the newer and replaces it, and what is over is dropped below.
        while let Ok(order) = road.returned.try_recv() {
            road.pending.return_preempted(order);
        }
        let checked = match self.health_check().await {
            Ok(checked) => checked,
            Err(error) => {
                // The schedules do not depend on the rules: they are still
                // looked at. Nothing is known of the alarms, so no order
                // that waits is dropped.
                tracing::warn!(?error, "a round of the health check failed; it goes on");
                HealthRound::default()
            }
        };
        for order in checked.orders {
            road.pending.offer(order);
        }
        road.pending.settle(&checked.statuses);
        let due = match self.schedule_round(&mut road.schedules).await {
            Ok(due) => due,
            Err(error) => {
                tracing::warn!(?error, "the schedules could not be looked at; none is run");
                Vec::new()
            }
        };
        let round = RoundOrders::of(&road.pending, due);
        if !round.held.is_empty() {
            tracing::debug!(held = ?round.held, "schedules wait for the next round: a more pressing order goes first");
        }
        match round.next {
            Handed::Nothing => {}
            Handed::Alert(rank) => self.hand_alert(road, &rank).await,
            Handed::Schedule(order) => self.hand_schedule(order, road).await,
        }
    }

    /// Hands the waiting alert of the highest rank to the reaction loop when it
    /// is free (nothing runs and the channel is empty), and otherwise keeps it:
    /// an alert's order is not dropped for finding the loop busy. When a
    /// critical alert waits and the order that runs is of a lower tier, the
    /// running order is cut short ([`Preemption::decide`]); it comes back and
    /// the alert is handed on in a later round, when the loop is free.
    async fn hand_alert(&self, road: &mut Road, rank: &OrderRank) {
        let running = road.running.borrow().clone();
        if let Some(running) = running {
            let running_rank = OrderRank::of(&running.owner);
            let decided = Preemption::decide((running.seq, &running_rank), rank);
            if let (Preempt::Cut { seq }, Some(by)) = (decided, rank.alarm()) {
                running.stop.preempt(seq, by.clone());
            }
            return;
        }
        match road.orders.try_reserve() {
            Ok(permit) => {
                if let Some(order) = road.pending.take_next() {
                    permit.send(order);
                }
            }
            // The order that was handed on has not been taken yet: next round.
            Err(TrySendError::Full(())) => {}
            Err(TrySendError::Closed(())) => {
                if let Some(order) = road.pending.take_next() {
                    self.record_watch(WatchEvent::ReactionSkipped {
                        at: self.ports.clock.now(),
                        owner: order.owner(),
                        reason: SkipReason::ShuttingDown,
                    })
                    .await;
                }
            }
        }
    }

    /// Hands a schedule's order to the reaction loop, or records why it did
    /// not take it. A schedule that was handed on is remembered by
    /// `road.schedules`; one that could not be because the loop is busy is said
    /// so once for its due moment and stays due.
    async fn hand_schedule(&self, order: ScheduledOrder, road: &mut Road) {
        let name = order.name().clone();
        let since = order.since();
        let refused = if road.running.borrow().is_some() {
            Some(SkipReason::Busy)
        } else {
            match road.orders.try_send(ReactionOrder::from(order)) {
                Ok(()) => None,
                Err(TrySendError::Full(_)) => Some(SkipReason::Busy),
                Err(TrySendError::Closed(_)) => Some(SkipReason::ShuttingDown),
            }
        };
        let at = self.ports.clock.now();
        let Some(reason) = refused else {
            road.schedules.sent(&name, since, at);
            return;
        };
        let said = match reason {
            SkipReason::Busy => match road.schedules.busy(&name, since) {
                Notice::Say(_) => Some(WatchEvent::schedule_busy(at, name)),
                Notice::Silent => None,
            },
            reason => Some(WatchEvent::ReactionSkipped {
                at,
                owner: ReactionOwner::Schedule(name),
                reason,
            }),
        };
        if let Some(event) = said {
            self.record_watch(event).await;
        }
    }

    /// Records that the orders of alerts that were still waiting when the
    /// daemon was told to stop were not run, and drops them.
    async fn skip_waiting_for_shutdown(&self, pending: &mut PendingAlerts) {
        while let Some(order) = pending.take_next() {
            self.record_watch(WatchEvent::ReactionSkipped {
                at: self.ports.clock.now(),
                owner: order.owner(),
                reason: SkipReason::ShuttingDown,
            })
            .await;
        }
    }

    /// One keep round: removes the idle keeps whose place went unused for
    /// their span. A failure is a warning, and the keeps stay until the next
    /// round.
    async fn lapse_keeps(&self) {
        match self.keep_round().await {
            Ok(removed) => {
                if !removed.is_empty() {
                    tracing::debug!(count = removed.len(), "idle keeps lapsed and were removed");
                }
            }
            Err(error) => tracing::warn!(?error, "the keep round failed; it goes on"),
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
