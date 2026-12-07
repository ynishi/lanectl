//! The reaction loop of the daemon: runs what an alert or a schedule asked for
//! (commands, and the cleaning of a disk alert or of every volume), one order
//! at a time, apart from every check.
//!
//! ```text
//!   mpsc (capacity 1) ──recv──> order           ReactionOrder::plan() says what is asked
//!        running := true                       before any await, so the slow loop sees it
//!        whole? (a schedule: once, under the schedule's `when`, for all its reactions)
//!            ask like a step below, of the record of the schedule; Skip ──> leave the whole order
//!        for each reaction of the order, in turn:
//!            stop flag set? ──> record ReactionSkipped(ShuttingDown), leave the rest
//!            asks? (an alert's reaction with terms; none ──> no fact is read, go on)
//!                read   the queue (Reclaim::preview, nothing written) and the record the question names
//!                       builds_now(no recipe, no holder) ──> Quietness::of ──> Conditioned::admit
//!                write  the next record, and ReactionSkipped when the notice says to
//!                Skip ──> next reaction          Run ──> go on
//!            deadline := the reaction's Limit from now (none ──> never)
//!            Command: Runner::spawn (env = the daemon's + [health.env])
//!                                     ──┬─ Err ──> ReactionRan { NotStarted }
//!                                     └─ child: wait ──> ReactionRan { Completed(exit) }
//!                                       stop flag set, or the deadline comes, while it runs
//!                                          ──> pass_on(Terminate), then kill after timing.signal_grace
//!                                          (the deadline: ReactionTimedOut first)
//!            Census:  App::census (a walk that only reads; what it found is written in one transaction at
//!                     its end); a time limit lets it finish, a stop gives it timing.signal_grace
//!            Clean:   App::clean over the scope of the order, with a CleanCancel
//!                     select! { clean ends ──> go on
//!                               deadline comes ──> raise the cancel, ReactionTimedOut once the clean
//!                                  has returned, and wait for it as before
//!                               stop flag set ──> raise the cancel (the cleaning closes: between two
//!                                  directories, or its tool is asked to end), then timing.signal_grace passed
//!                                  ──> drop the clean, record ReactionAbandoned, leave the rest }
//!        running := false
//!   the channel is closed and empty ──> the loop ends: Finished, or Abandoned if a clean was given up
//! ```
//!
//! # Invariants
//!
//! - Nothing in the slow loop or the guard loop awaits a command: the reaction
//!   loop is a future of its own, so a command that runs for minutes delays no
//!   round of the guard and no check.
//! - The "running" flag is set the moment an order is taken, with no await
//!   between taking it and setting it, and cleared only after the order is
//!   over. An order that comes while it is set is skipped by the slow loop and
//!   is never kept for later: a shortage that is over by then must not be
//!   answered.
//! - A command of the daemon, whether a reaction's or a push rule's (the `push`
//!   module), is started by `run_command` and waited for by `await_reaction`,
//!   which take the environment added to the command and the deadline as
//!   arguments and answer a `CommandEnd`: not started, ended (with the `Cut`
//!   that says whether the time limit, a stop or nothing cut the run short), or
//!   end unknown. When the time limit and the stop pass SIGTERM on, and when the
//!   grace period ends in a kill, is decided there and nowhere else. A reaction
//!   records a `Cut::Deadline` as [`ReactionTimedOut`](WatchEvent::ReactionTimedOut)
//!   and nothing for a `Cut::Stop`, as it always did.
//! - The commands of an order run in turn, each after the one before has ended.
//!   A command that fails or exits non-zero does not stop the ones after it:
//!   each is recorded with how it ended ([`WatchEvent::ReactionRan`]).
//! - A stop reaches a running command as the first signal reaches a child of
//!   `run` ([`stop_child`](super::stop_child)): it is passed on gracefully
//!   (SIGTERM, whichever signal ended the daemon), and the child is killed when
//!   `timing.signal_grace` has passed. The commands of the order that have not
//!   started are not run, and that is recorded once as
//!   [`ReactionSkipped`](WatchEvent::ReactionSkipped) with
//!   [`SkipReason::ShuttingDown`].
//! - A command runs as the user lanectl runs as, in the directory the daemon
//!   was started in (the runner's `.`), with the daemon's environment and the
//!   variables of `[health.env]` laid over it (a variable of the same name is
//!   replaced), and no recipe's. A `PATH` written there is also the `PATH` the
//!   program is looked up in. It comes only from the user's own settings file,
//!   never from a repository. The variables do not reach what a `clean`
//!   reaction runs: the tools of a cleaning are the cleanup settings' and start
//!   in the environment of the daemon.
//! - A reaction without terms is run without reading any fact, as it always
//!   was, and so is one that has only a time limit. One that asks is asked of
//!   [`Conditioned::admit`] and nothing else: this loop reads the facts it
//!   needs (the queue as `status` sees it, whether a build runs anywhere
//!   through the one function a sweep uses, the record the question names),
//!   writes what `admit` returns and does what it says. It decides nothing
//!   about quietness, the interval or what is worth saying, and which questions
//!   an order asks is [`ReactionOrder::plan`]'s: this loop follows the plan and
//!   does not look at what kind of order it is.
//! - A schedule is asked once, for all its reactions, and asked even when its
//!   condition is `always`, because the answer moves its record (the time it
//!   was last started). If it runs, every reaction in its list runs in turn,
//!   each with the schedule's time limit, whether the one before succeeded or
//!   not; if it does not, none does and the record stays, so it is due again
//!   at the next round it is handed on in.
//! - The records of reactions are written by this loop and by nothing else:
//!   the round of the health check reads the records of the schedules (to know
//!   when one is due) and never writes one, so no row has two writers. The time
//!   of a start is written before the program is started, so a program that
//!   cannot start still keeps to its interval.
//! - A time limit stops a command the way a stop does (SIGTERM, then a kill
//!   after `timing.signal_grace`), so a command blocks the loop for at most the
//!   limit and the grace period. It is recorded as
//!   [`ReactionTimedOut`](WatchEvent::ReactionTimedOut), and how the command
//!   ended as the [`ReactionRan`](WatchEvent::ReactionRan) that follows. A
//!   cleaning whose limit comes is cancelled, as a stop cancels it, and waited
//!   for, never dropped: the cancel takes effect between two directories and
//!   in the budget of a tool, so a removal that has started runs until it
//!   returns, and no limit works while it does. Only a stop gives a cleaning up.
//! - A fact that cannot be read, or a record that cannot be written, leaves the
//!   reaction unrun: not knowing is not "quiet", and a reaction that cannot keep
//!   its interval is not run. A warning says which of the two it was, and a
//!   `ReactionSkipped` with [`SkipReason::Unchecked`] is recorded each time (it
//!   is not held to "said once", since the record that would remember it may be
//!   the thing that failed). If that write fails too, only the warning is left.
//! - A command whose end cannot be learned is killed and not recorded as run:
//!   a [`RunOutcome`] says how a command ended, and here nothing is known.
//! - A cleaning is run as `lanectl clean` is, with the scope of the volume that
//!   ran short and no `--dry-run`; what it does is still limited by
//!   `cleanup.mode`, which is `dry_run` unless the user wrote otherwise. A
//!   cleaning that the daemon's stop finds running is told to cancel (the
//!   [`CleanCancel`] it was given is raised) and waited for for
//!   `timing.signal_grace`, as a command is. The cleaning closes by itself when
//!   it can: it stops between two directories, or asks the tool it runs to end
//!   and kills it after `timing.signal_grace`, ends its hold and returns. If it
//!   is still running when the grace period is over (a directory removal that
//!   hangs, or a tool that ignores the request for as long as the grace
//!   period, since the tool's own kill falls due just after the daemon's wait
//!   is over), its future is dropped (the last step of `clean`, which would
//!   end its hold, does not run; the hold ends when its holder is gone or at its
//!   time limit), [`ReactionAbandoned`](WatchEvent::ReactionAbandoned) is
//!   recorded, and the loop reports that the daemon ended
//!   [`DaemonEnd::Abandoned`]. A removal already started on its thread goes on
//!   until the process ends, and the handle of a tool that still runs KILLS its
//!   process group when it is dropped (see the clean tools port): a tool that
//!   ignored the request to end is not left running without the hold. The kill
//!   is one system call and is not waited for.
//! - A record that cannot be written is a warning; the loop goes on.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::PathBuf;

use tokio::sync::{mpsc, watch};

use super::clean::CleanRequest;
use super::clean_cancel::CleanCancel;
use super::context::App;
use super::daemon::DaemonEnd;
use super::ports::{
    CleanTools, Cleaner, Clock, ContainerEngine, DiskLedgerProbe, OutputClockReader, Probe,
    ProcessTable, Runner, RunnerError, RunningChild, Store, StoreError, WorkspaceFinder,
    WorkspaceInspector, WorkspaceLocation, Worktrees,
};
use super::stop_child::Grace;
use super::worktrees::WorktreeRequest;
use crate::domain::cleanup::CleanScope;
use crate::domain::health::{
    Admission, Conditioned, Episode, Notice, Quietness, Reaction, ReactionKey, ReactionOrder,
    ReactionOwner, ReactionWhat, SkipReason, When,
};
use crate::domain::ids::EnvName;
use crate::domain::job::{ChildExit, CommandLine, RunOutcome, Signal, SpawnFailure};
use crate::domain::queue::Deadline;
use crate::domain::time::Timestamp;
use crate::domain::watch::WatchEvent;
use crate::domain::worktree::ProjectName;

/// How a reaction's command ended, and whether its time limit is what stopped
/// it.
struct Ended {
    /// How it ended; `None` when that is not known.
    outcome: Option<RunOutcome>,
    /// Whether the time limit came before it ended.
    timed_out: bool,
}

/// What cut a child's run short: the first thing that made
/// [`await_reaction`](App::await_reaction) pass SIGTERM on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cut {
    /// Nothing: the child ended on its own.
    None,
    /// Its time limit came.
    Deadline,
    /// The daemon was told to stop.
    Stop,
}

/// How a child ended, and what cut its run short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Awaited {
    pub(super) exit: ChildExit,
    pub(super) cut: Cut,
}

/// How a command that the daemon runs came to an end: the one answer both the
/// reactions and the push rules are given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandEnd {
    /// It could not be started.
    NotStarted(SpawnFailure),
    /// It ended; the cut says whether a time limit or a stop was why.
    Ended(Awaited),
    /// How it ended could not be learned; it was killed.
    EndUnknown,
}

impl From<CommandEnd> for Ended {
    /// A reaction records a time limit that cut it (a stop is recorded as the
    /// skipped rest of the order, not here).
    fn from(end: CommandEnd) -> Self {
        match end {
            CommandEnd::NotStarted(failure) => Self {
                outcome: Some(RunOutcome::NotStarted(failure)),
                timed_out: false,
            },
            CommandEnd::Ended(awaited) => Self {
                outcome: Some(RunOutcome::Completed(awaited.exit)),
                timed_out: awaited.cut == Cut::Deadline,
            },
            CommandEnd::EndUnknown => Self {
                outcome: None,
                timed_out: false,
            },
        }
    }
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe + DiskLedgerProbe,
    L: Cleaner + OutputClockReader + CleanTools + ContainerEngine,
    T: Worktrees,
{
    /// Takes the orders as they come and runs each to its end, until the
    /// channel is closed and empty. `running` is true while an order is
    /// taken or runs; `stopped` turns true when the daemon is told to stop.
    /// It says whether a cleaning was given up on the way.
    pub(super) async fn reaction_loop(
        &self,
        mut orders: mpsc::Receiver<ReactionOrder>,
        running: watch::Sender<bool>,
        mut stopped: watch::Receiver<bool>,
        daemon_started_at: Timestamp,
    ) -> DaemonEnd {
        let mut end = DaemonEnd::Finished;
        while let Some(order) = orders.recv().await {
            running.send_replace(true);
            if self
                .run_order(&order, daemon_started_at, &mut stopped)
                .await
                == DaemonEnd::Abandoned
            {
                end = DaemonEnd::Abandoned;
            }
            running.send_replace(false);
        }
        end
    }

    /// Runs the reactions of one order in turn, recording how each ended.
    /// `Abandoned` when a cleaning was given up, and then the rest of the order
    /// is not run.
    async fn run_order(
        &self,
        order: &ReactionOrder,
        daemon_started_at: Timestamp,
        stopped: &mut watch::Receiver<bool>,
    ) -> DaemonEnd {
        let owner = order.owner();
        let plan = order.plan();
        let episode = Episode {
            short_since: order.since(),
            daemon_started_at,
        };
        let location = WorkspaceLocation::new(PathBuf::from("."));
        if let Some(whole) = &plan.whole {
            if *stopped.borrow() {
                self.record_shutting_down(&owner).await;
                return DaemonEnd::Finished;
            }
            if !self.admitted(&owner, whole, &episode).await {
                return DaemonEnd::Finished;
            }
            if *stopped.borrow() {
                self.record_shutting_down(&owner).await;
                return DaemonEnd::Finished;
            }
        }
        for step in plan.steps {
            if *stopped.borrow() {
                self.record_shutting_down(&owner).await;
                return DaemonEnd::Finished;
            }
            if let Some(asks) = &step.asks {
                if !self.admitted(&owner, asks, &episode).await {
                    continue;
                }
                // The look at the facts can take time (a process table that
                // cannot be told is looked at again): a stop that came
                // meanwhile is not answered by starting the reaction.
                if *stopped.borrow() {
                    self.record_shutting_down(&owner).await;
                    return DaemonEnd::Finished;
                }
            }
            let deadline = step.limit.deadline(self.ports.clock.now());
            let what = ReactionWhat::of(&step.what);
            match step.what {
                Reaction::Command(line) => {
                    let env = self.settings.health().env();
                    let ended: Ended = self
                        .run_command(line, &location, env, stopped, deadline)
                        .await
                        .into();
                    if ended.timed_out {
                        self.record_watch(WatchEvent::ReactionTimedOut {
                            at: self.ports.clock.now(),
                            owner: owner.clone(),
                            what,
                        })
                        .await;
                    }
                    if let Some(outcome) = ended.outcome {
                        self.record_watch(WatchEvent::ReactionRan {
                            at: self.ports.clock.now(),
                            owner: owner.clone(),
                            command: line.clone(),
                            outcome,
                        })
                        .await;
                    }
                }
                Reaction::Clean(scope) => {
                    if self.run_clean(&owner, what, scope, stopped, deadline).await
                        == DaemonEnd::Abandoned
                    {
                        return DaemonEnd::Abandoned;
                    }
                }
                Reaction::Worktrees(project) => {
                    let project = project.cloned();
                    if self
                        .run_worktrees(&owner, what, project, stopped, deadline)
                        .await
                        == DaemonEnd::Abandoned
                    {
                        return DaemonEnd::Abandoned;
                    }
                }
                Reaction::Census => {
                    if self.run_census(&owner, what, stopped, deadline).await
                        == DaemonEnd::Abandoned
                    {
                        return DaemonEnd::Abandoned;
                    }
                }
            }
        }
        DaemonEnd::Finished
    }

    /// Records that an order was left because the daemon is stopping.
    async fn record_shutting_down(&self, owner: &ReactionOwner) {
        self.record_watch(WatchEvent::ReactionSkipped {
            at: self.ports.clock.now(),
            owner: owner.clone(),
            reason: SkipReason::ShuttingDown,
        })
        .await;
    }

    /// Whether a reaction that asks runs now. Reads what
    /// [`Conditioned::admit`] needs: the queue as `status` sees it (reaped in
    /// memory, nothing written), whether a build runs anywhere (every recipe
    /// counts, and no holder is the asker's own, because the reactions of an
    /// order run one at a time and none of ours is running), and the record
    /// that `asks` names. Then writes the record `admit` returns, and the event
    /// when it says to say one, in one transaction. A fact that cannot be read
    /// or a record that cannot be written means "no": a warning is logged.
    async fn admitted(
        &self,
        owner: &ReactionOwner,
        asks: &Conditioned<ReactionKey>,
        episode: &Episode,
    ) -> bool {
        let key = asks.what.clone();
        let read_key = key.clone();
        let facts = async {
            let (reclaim, stored) = self
                .reclaimed_reading(move |tx| tx.reaction_run(&read_key))
                .await?;
            let queue = self
                .ports
                .store
                .read(move |tx| reclaim.preview(tx).map(|(queue, _)| queue))
                .await?;
            Ok::<_, StoreError>((queue, stored.unwrap_or_default()))
        };
        let (queue, record) = match facts.await {
            Ok(facts) => facts,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "the facts for a reaction's terms could not be read; it is not run"
                );
                self.record_unchecked(owner).await;
                return false;
            }
        };
        // Only a reaction that asks for a quiet machine looks at the process
        // table: `admit` does not ask an `always` one about quietness, and the
        // look may be made again and waited for when it cannot be told.
        let quietness = match asks.terms.when {
            When::Quiet => Quietness::of(&queue, self.builds_now(&[], &[]).await),
            When::Always => Quietness::Quiet,
        };
        let now = self.ports.clock.now();
        let admitted = asks.admit(&record, episode, now, &quietness);
        let notice = admitted.notice;
        let next = admitted.record;
        if next != record || matches!(notice, Notice::Say(_)) {
            let said_for = owner.clone();
            let written = self
                .ports
                .store
                .write(move |tx| {
                    tx.put_reaction_run(&key, &next)?;
                    if let Notice::Say(reason) = notice {
                        tx.append_watch_event(&WatchEvent::ReactionSkipped {
                            at: now,
                            owner: said_for,
                            reason,
                        })?;
                    }
                    Ok(())
                })
                .await;
            if let Err(error) = written {
                tracing::warn!(
                    ?error,
                    "the record of a reaction could not be written; it is not run"
                );
                self.record_unchecked(owner).await;
                return false;
            }
        }
        admitted.admission == Admission::Run
    }

    /// Records that a reaction was not run because its terms could not be
    /// checked ([`SkipReason::Unchecked`]). It is recorded at every time it
    /// happens: when the record cannot be written there is nowhere to remember
    /// that it was said. If this write fails too, it is a warning and no more.
    async fn record_unchecked(&self, owner: &ReactionOwner) {
        self.record_watch(WatchEvent::ReactionSkipped {
            at: self.ports.clock.now(),
            owner: owner.clone(),
            reason: SkipReason::Unchecked,
        })
        .await;
    }

    /// Runs a cleaning of `scope` and waits for it, unless the daemon is
    /// stopped and `timing.signal_grace` passes first: then the cleaning is
    /// given up. A cleaning whose `deadline` comes is cancelled and then
    /// waited for like any other: it is not given up, because a hold that
    /// nobody ends must not be left behind in a daemon that goes on running.
    async fn run_clean(
        &self,
        owner: &ReactionOwner,
        what: ReactionWhat,
        scope: CleanScope,
        stopped: &mut watch::Receiver<bool>,
        deadline: Deadline,
    ) -> DaemonEnd {
        let finished = self
            .run_until_done(owner, what, stopped, deadline, |cancel| {
                self.clean(CleanRequest {
                    scope,
                    dry_run: false,
                    cancel,
                })
            })
            .await;
        match finished {
            Some(Ok(report)) => {
                tracing::debug!(mode = ?report.mode, "a cleaning of a reaction ended");
                DaemonEnd::Finished
            }
            Some(Err(error)) => {
                tracing::warn!(?error, "a cleaning of a disk alert failed");
                DaemonEnd::Finished
            }
            None => {
                tracing::warn!(
                    "a cleaning was still running when the daemon stopped; it was given up"
                );
                DaemonEnd::Abandoned
            }
        }
    }

    /// Runs a removal of worktrees and waits for it, as [`run_clean`](Self::run_clean)
    /// does a cleaning: a time limit cancels it and the wait goes on (the worktree
    /// being removed is finished, and no other is started), and only a run that is
    /// still going when the daemon's stop has been waited for is given up.
    async fn run_worktrees(
        &self,
        owner: &ReactionOwner,
        what: ReactionWhat,
        project: Option<ProjectName>,
        stopped: &mut watch::Receiver<bool>,
        deadline: Deadline,
    ) -> DaemonEnd {
        let finished = self
            .run_until_done(owner, what, stopped, deadline, |cancel| {
                self.remove_worktrees(WorktreeRequest {
                    project,
                    dry_run: false,
                    cancel,
                })
            })
            .await;
        match finished {
            Some(Ok(report)) => {
                tracing::debug!(
                    projects = report.projects.len(),
                    "a removal of worktrees of a reaction ended"
                );
                DaemonEnd::Finished
            }
            Some(Err(error)) => {
                tracing::warn!(?error, "a removal of worktrees of a schedule failed");
                DaemonEnd::Finished
            }
            None => {
                tracing::warn!(
                    "a removal of worktrees was still running when the daemon stopped; it was given up"
                );
                DaemonEnd::Abandoned
            }
        }
    }

    /// Takes a census and waits for it, as [`run_clean`](Self::run_clean) does a
    /// cleaning. A census has nothing to cancel in the middle: its walk only
    /// reads, and what it found is written in one transaction at its end, so a
    /// time limit that comes lets it finish, and one that is still going when the
    /// daemon's stop has been waited for is given up without leaving anything
    /// behind.
    async fn run_census(
        &self,
        owner: &ReactionOwner,
        what: ReactionWhat,
        stopped: &mut watch::Receiver<bool>,
        deadline: Deadline,
    ) -> DaemonEnd {
        let finished = self
            .run_until_done(owner, what, stopped, deadline, |_cancel| self.census())
            .await;
        match finished {
            Some(Ok(report)) => {
                tracing::debug!(recorded = report.recorded, "a census of a reaction ended");
                DaemonEnd::Finished
            }
            Some(Err(error)) => {
                tracing::warn!(?error, "a census of a schedule or a disk alert failed");
                DaemonEnd::Finished
            }
            None => {
                tracing::warn!(
                    "a census was still running when the daemon stopped; it was given up"
                );
                DaemonEnd::Abandoned
            }
        }
    }
}

impl<S, C, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe,
    L: Cleaner + OutputClockReader + CleanTools,
    T: Worktrees,
{
    /// Runs the work `start` begins, given the cancel it must watch, and waits
    /// for it: a `deadline` that comes raises the cancel and the wait goes on
    /// (`ReactionTimedOut` is recorded once it has ended), and a stop of the
    /// daemon raises it too and gives the work `timing.signal_grace` to close
    /// before it is given up (`ReactionAbandoned` is recorded). `None` when
    /// the work was given up.
    async fn run_until_done<Out, F>(
        &self,
        owner: &ReactionOwner,
        what: ReactionWhat,
        stopped: &mut watch::Receiver<bool>,
        deadline: Deadline,
        start: impl FnOnce(CleanCancel) -> F,
    ) -> Option<Out>
    where
        F: std::future::Future<Output = Out>,
    {
        let grace = self.settings.timing().signal_grace();
        let timed_out = Cell::new(false);
        let finished = {
            let (switch, cancel) = CleanCancel::new();
            let clean = start(cancel);
            tokio::pin!(clean);
            let given_up = async {
                loop {
                    let stop = async {
                        while !*stopped.borrow() {
                            if stopped.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    };
                    let limit = if timed_out.get() {
                        None
                    } else {
                        deadline.moment()
                    };
                    tokio::select! {
                        biased;
                        () = stop => break,
                        () = self.sleep_until_due(limit), if !timed_out.get() => {
                            // The limit cancels the cleaning, as a stop does,
                            // and the wait goes on.
                            timed_out.set(true);
                            switch.raise();
                        }
                    }
                }
                // The stop cancels the cleaning, which then closes by itself:
                // it stops between two directories, or asks a tool to end,
                // releases its hold and returns. Only a cleaning that is still
                // running when the grace period is over is given up.
                switch.raise();
                self.ports.clock.sleep(grace).await;
            };
            tokio::select! {
                biased;
                done = &mut clean => Some(done),
                () = given_up => None,
            }
        };
        if timed_out.get() {
            self.record_watch(WatchEvent::ReactionTimedOut {
                at: self.ports.clock.now(),
                owner: owner.clone(),
                what,
            })
            .await;
        }
        if finished.is_none() {
            self.record_watch(WatchEvent::ReactionAbandoned {
                at: self.ports.clock.now(),
                owner: owner.clone(),
            })
            .await;
        }
        finished
    }

    /// Starts `line` with `env` added to the environment, and waits for it, for
    /// no longer than `deadline` allows: the one way the daemon runs a command,
    /// for a reaction and for a push rule. See [`CommandEnd`] for what it
    /// answers.
    pub(super) async fn run_command(
        &self,
        line: &CommandLine,
        location: &WorkspaceLocation,
        env: &BTreeMap<EnvName, String>,
        stopped: &mut watch::Receiver<bool>,
        deadline: Deadline,
    ) -> CommandEnd {
        let child = match self.ports.runner.spawn(line, location, env).await {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    program = line.program(),
                    "a command of the daemon could not be started"
                );
                return CommandEnd::NotStarted(error.spawn_failure());
            }
        };
        match self.await_reaction(&child, stopped, deadline).await {
            Ok(awaited) => CommandEnd::Ended(awaited),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    program = line.program(),
                    "the end of a command of the daemon could not be learned; it was killed"
                );
                self.kill_quietly(&child);
                CommandEnd::EndUnknown
            }
        }
    }

    /// Waits for the child to end. A stop, or the end of `deadline`, passes
    /// SIGTERM on at once, and the grace period that follows ends in a kill:
    /// whichever comes first starts it, and the [`Cut`] says which that was.
    async fn await_reaction(
        &self,
        child: &R::Child,
        stopped: &mut watch::Receiver<bool>,
        deadline: Deadline,
    ) -> Result<Awaited, RunnerError> {
        let mut grace = Grace::Idle;
        let mut cut = Cut::None;
        loop {
            // A stop that came before the child started is seen here; one that
            // comes while it runs is seen by the select below.
            if matches!(grace, Grace::Idle) && *stopped.borrow() {
                cut = Cut::Stop;
                grace = self.pass_on(grace, child, Signal::Terminate);
            }
            if matches!(grace, Grace::Idle) && deadline.is_over(self.ports.clock.now()) {
                cut = Cut::Deadline;
                grace = self.pass_on(grace, child, Signal::Terminate);
            }
            grace = self.kill_when_due(grace, child);
            let may_stop = matches!(grace, Grace::Idle);
            let limit = if may_stop { deadline.moment() } else { None };
            let until_due = self.sleep_until_due(grace.due(limit));
            tokio::select! {
                biased;
                exit = child.wait() => return exit.map(|exit| Awaited { exit, cut }),
                _ = stopped.changed(), if may_stop => {
                    cut = Cut::Stop;
                    grace = self.pass_on(grace, child, Signal::Terminate);
                }
                () = until_due => {}
            }
        }
    }

    /// Appends one event to the record of the daemon; a failure is a warning.
    pub(super) async fn record_watch(&self, event: WatchEvent) {
        let written = self
            .ports
            .store
            .write(move |tx| tx.append_watch_event(&event))
            .await;
        if let Err(error) = written {
            tracing::warn!(?error, "an event of the daemon could not be recorded");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ended(cut: Cut) -> CommandEnd {
        CommandEnd::Ended(Awaited {
            exit: ChildExit::Exited(0),
            cut,
        })
    }

    #[test]
    fn a_reaction_records_a_time_limit_as_one_and_a_stop_and_no_cut_as_none() {
        let timed_out = |cut| Ended::from(ended(cut)).timed_out;
        assert!(timed_out(Cut::Deadline));
        assert!(!timed_out(Cut::Stop));
        assert!(!timed_out(Cut::None));
    }

    #[test]
    fn a_reaction_keeps_how_a_command_ended_whatever_cut_it() {
        for cut in [Cut::None, Cut::Deadline, Cut::Stop] {
            assert_eq!(
                Ended::from(ended(cut)).outcome,
                Some(RunOutcome::Completed(ChildExit::Exited(0)))
            );
        }
    }

    #[test]
    fn a_command_that_did_not_start_or_whose_end_is_unknown_is_not_timed_out() {
        let not_started = Ended::from(CommandEnd::NotStarted(SpawnFailure::NotFound));
        assert_eq!(
            not_started.outcome,
            Some(RunOutcome::NotStarted(SpawnFailure::NotFound))
        );
        assert!(!not_started.timed_out);
        let unknown = Ended::from(CommandEnd::EndUnknown);
        assert_eq!(unknown.outcome, None);
        assert!(!unknown.timed_out);
    }
}
