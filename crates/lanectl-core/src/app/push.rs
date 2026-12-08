//! The push loop of the daemon: runs the commands of the push rules
//! (`[[notify.push]]`) for the events of the daemon, in the order the events
//! were recorded, apart from every other loop.
//!
//! ```text
//!   start    in the write of the daemon's start: CursorAtStart::of(rules?, stored cursor, seq of daemon_started)
//!              no rule ──────────────> remove the cursor (none is stored while no rule is written)
//!              rules, no cursor ─────> put it at daemon_started
//!              rules, a cursor ──────> keep it (what was recorded while no daemon ran is pushed)
//!            (start_push_cursor; what the other loops record before the first round is after the cursor)
//!   round    push_cursor ── none (the start could not write it) ──> write: newest_watch_seq ─ put_push_cursor
//!            read: watch_events_after(cursor, 100), oldest first
//!            for each event:
//!                PushRules::for_event(&event)        every rule that names its kind, in the order written
//!                for each rule:
//!                    stop flag set? ──> Interrupted: the round ends, the cursor is not moved, nothing is recorded
//!                    run_command(rule.argv, env = LANECTL_PUSH_SEQ, LANECTL_PUSH_KIND, LANECTL_PUSH_EXE,
//!                                deadline = rule.timeout from now)
//!                        NotStarted ─ EndUnknown ─ ended by the time limit ─ ended with a status other than 0
//!                                          ──> PushOutcome::Failed(why) ──> record PushFailed { seq, rule, why }, go on
//!                        ended by a stop (Cut::Stop), whatever the status ──> PushOutcome::Interrupted
//!                        ended with status 0 ──> PushOutcome::Delivered
//!                after the last rule of an event that had one: write the cursor := its seq
//!            after the last event: write the cursor := its seq
//!   loop     round; a round that read ROUND_EVENTS (100) starts the next at once (unless the stop flag is set);
//!            a shorter one: select! { biased; stop flag changed ──> end; Clock::sleep(notify.every) ──> next round }
//! ```
//!
//! # Invariants
//!
//! - With no rule written the loop does nothing: it reads no event, writes no
//!   cursor and sleeps for nothing, and waits for the stop flag, as the guard
//!   loop does with the guard off. Such a daemon removes the cursor
//!   ([`CursorAtStart::Remove`]) in the write of its start.
//! - **A cursor is stored only when the daemon that started last had rules.**
//!   So a daemon that has rules and finds no cursor begins at its own start,
//!   and does not push what was recorded while no rule was written, however
//!   long that was, whether or not the daemon before it got to write its stop.
//! - Only the daemon's start decides what the cursor is at the start, and it
//!   does so by one function, [`CursorAtStart::of`]; the round makes a cursor
//!   at the newest event only when the start could not write one.
//! - A round that read as many events as it may starts the next one at once, so
//!   a backlog is not drained at a hundred events for each `notify.every`; a
//!   shorter round sleeps. A stop is seen between the rounds too.
//! - If the record of a failed push ([`WatchEvent::PushFailed`]) cannot be
//!   written, that is a warning and the cursor goes on all the same: trying the
//!   event again would run the command a second time, which is worse than a
//!   failure that is only in the log.
//! - The loop is one of the loops of the daemon's `join!` and waits for none of
//!   them, and none waits for it: a command that runs for its whole time limit
//!   delays no round of the others. No task is spawned.
//! - Only this loop moves the cursor, and it moves it only forward, to the
//!   `seq` of an event whose rules have all been dealt with ([`PushOutcome`] is
//!   `Delivered` or `Failed` for each). An event that has no rule is dealt with
//!   at once. A failure is not tried again, and is recorded as
//!   [`WatchEvent::PushFailed`], which no rule can name
//!   ([`WatchKind::push_standing`](crate::domain::watch::WatchKind::push_standing)),
//!   so a failed push cannot make another.
//! - A stop is not a failure. A command that a stop cut short, whatever its end
//!   was, is [`PushOutcome::Interrupted`]: whether it delivered is not known, so
//!   the cursor stays where it was, nothing is recorded, no other command is
//!   started, and the next daemon delivers the event again (a rule that had
//!   delivered it runs twice). A stop that is seen before a command starts is the
//!   same.
//! - A round that has started runs to its end: it is awaited in the body of the
//!   loop, outside the `select!` that races the sleep against the stop flag. The
//!   only futures that are dropped are that sleep and the wait on the flag. The
//!   command itself is awaited to its end ([`App::run_command`](super::reaction)
//!   passes SIGTERM on at a stop or at the time limit, and kills after
//!   `timing.signal_grace`).
//! - A command runs as the daemon does, in the directory the daemon was started
//!   in, with the daemon's environment and the three variables
//!   `LANECTL_PUSH_SEQ` (the `seq` of the event), `LANECTL_PUSH_KIND` (its kind's
//!   name) and `LANECTL_PUSH_EXE` (the path the daemon was started as, which a
//!   command may call as `"$LANECTL_PUSH_EXE" log --watch-seq "$LANECTL_PUSH_SEQ"
//!   --json` to read the event and its addressees). The last is given only when
//!   the daemon could name its program file ([`PushExe::Named`]: an absolute
//!   path); otherwise it is not set. Nothing about the event is passed on in any
//!   other way.
//! - Which rules an event has is [`PushRules::for_event`]'s; this loop does not
//!   look at the kind of an event.
//! - A store that fails is a warning: the round ends, and the next one reads
//!   from the cursor again.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tokio::sync::watch;

use super::context::App;
use super::order_stop::OrderStop;
use super::ports::{
    CleanTools, Cleaner, Clock, OutputClockReader, Probe, ProcessTable, Runner, Store, StoreError,
    StoreTx, WorkspaceFinder, WorkspaceInspector, WorkspaceLocation, Worktrees,
};
use super::reaction::{Awaited, CommandEnd, Cut};
use crate::domain::health::Limit;
use crate::domain::ids::EnvName;
use crate::domain::inbox::{CursorAtStart, PushExe, PushOutcome, PushRule, PushRules};
use crate::domain::job::{ChildExit, SpawnFailure};
use crate::domain::watch::{PushFailure, Seq, WatchEvent};

/// How many events one round reads at most.
pub const ROUND_EVENTS: usize = 100;

/// The variable that holds the `seq` of the event.
const VAR_SEQ: &str = "LANECTL_PUSH_SEQ";
/// The variable that holds the name of the kind of the event.
const VAR_KIND: &str = "LANECTL_PUSH_KIND";
/// The variable that holds the path the daemon was started as.
const VAR_EXE: &str = "LANECTL_PUSH_EXE";

/// How a round ended.
enum Round {
    /// Every event it read was dealt with, and there were fewer than the most
    /// a round reads.
    Done,
    /// Every event it read was dealt with, and there were as many as a round
    /// reads at most, so there may be more.
    Full,
    /// A stop was seen, so the round was left; the cursor stayed.
    Interrupted,
}

/// The outcome of a finished command, as the rule's push: the one place a
/// [`CommandEnd`] becomes a [`PushOutcome`].
fn outcome_of(end: CommandEnd) -> PushOutcome {
    match end {
        CommandEnd::NotStarted(failure) => PushOutcome::Failed(PushFailure::NotStarted(failure)),
        CommandEnd::EndUnknown => PushOutcome::Failed(PushFailure::EndUnknown),
        CommandEnd::Ended(Awaited { cut: Cut::Stop, .. }) => PushOutcome::Interrupted,
        CommandEnd::Ended(Awaited {
            exit,
            cut: Cut::Deadline,
        }) => PushOutcome::Failed(PushFailure::TimedOut(exit)),
        CommandEnd::Ended(Awaited {
            exit: ChildExit::Exited(0),
            cut: Cut::None,
        }) => PushOutcome::Delivered,
        CommandEnd::Ended(Awaited {
            exit,
            cut: Cut::None,
        }) => PushOutcome::Failed(PushFailure::Failed(exit)),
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
    /// Runs a round at once, then after every `notify.every`, until the stop
    /// flag is set. The sleep is the only thing the flag cuts short; a round is
    /// awaited whole (but for the commands it does not start once a stop is
    /// seen). A round that read as many events as it may starts the next at
    /// once; only a shorter one sleeps. `exe` is how the daemon names its
    /// program.
    pub(super) async fn push_loop(&self, mut stopped: watch::Receiver<bool>, exe: &PushExe) {
        if self.settings.notify().push().all().is_empty() {
            // No rule, nothing to push: the loop reads nothing and sleeps for
            // nothing, and only waits for the stop. (The cursor was put at the
            // start by `start_push_cursor`.)
            let _ = stopped.changed().await;
            return;
        }
        let every = self.settings.notify().every();
        loop {
            match self.push_round(&mut stopped, exe).await {
                Ok(Round::Interrupted) => return,
                Ok(Round::Done) => {}
                Ok(Round::Full) => {
                    // A round that read as many as it may leaves more behind:
                    // the next starts at once, unless a stop came meanwhile.
                    if *stopped.borrow() {
                        return;
                    }
                    continue;
                }
                Err(error) => {
                    tracing::warn!(?error, "a round of the push loop failed; it goes on");
                }
            }
            tokio::select! {
                biased;
                _ = stopped.changed() => return,
                () = self.ports.clock.sleep(every) => {}
            }
        }
    }

    /// The place the push loop has got to; made at the newest event when there
    /// is none, so that the events of the past are not delivered.
    async fn push_cursor(&self) -> Result<Seq, StoreError> {
        if let Some(cursor) = self.ports.store.read(|tx| tx.push_cursor()).await? {
            return Ok(cursor);
        }
        self.ports
            .store
            .write(|tx| {
                if let Some(cursor) = tx.push_cursor()? {
                    return Ok(cursor);
                }
                let newest = tx.newest_watch_seq()?;
                tx.put_push_cursor(newest)?;
                Ok(newest)
            })
            .await
    }

    /// Moves the cursor to `seq`.
    async fn save_push_cursor(&self, seq: Seq) -> Result<(), StoreError> {
        self.ports
            .store
            .write(move |tx| tx.put_push_cursor(seq))
            .await
    }

    /// One round: the events after the cursor, up to [`ROUND_EVENTS`], each
    /// with the commands of its rules.
    async fn push_round(
        &self,
        stopped: &mut watch::Receiver<bool>,
        exe: &PushExe,
    ) -> Result<Round, StoreError> {
        let cursor = self.push_cursor().await?;
        let events = self
            .ports
            .store
            .read(move |tx| tx.watch_events_after(cursor, ROUND_EVENTS))
            .await?;
        let read = events.len();
        let rules = self.settings.notify().push();
        // The newest event dealt with that no command was run for, which the
        // cursor is not moved to yet.
        let mut unsaved: Option<Seq> = None;
        for (seq, event) in events {
            let mut ran = false;
            for rule in rules.for_event(&event) {
                ran = true;
                match self.push_one(rule, seq, &event, stopped, exe).await {
                    PushOutcome::Delivered => {}
                    PushOutcome::Failed(why) => {
                        self.record_watch(WatchEvent::PushFailed {
                            at: self.ports.clock.now(),
                            seq,
                            rule: rule.name().clone(),
                            why,
                        })
                        .await;
                    }
                    PushOutcome::Interrupted => return Ok(Round::Interrupted),
                }
            }
            if ran {
                self.save_push_cursor(seq).await?;
                unsaved = None;
            } else {
                unsaved = Some(seq);
            }
        }
        if let Some(seq) = unsaved {
            self.save_push_cursor(seq).await?;
        }
        Ok(if read == ROUND_EVENTS {
            Round::Full
        } else {
            Round::Done
        })
    }

    /// Runs the command of `rule` for `event`. A stop that is seen before the
    /// command starts is [`PushOutcome::Interrupted`] and starts nothing.
    async fn push_one(
        &self,
        rule: &PushRule,
        seq: Seq,
        event: &WatchEvent,
        stopped: &mut watch::Receiver<bool>,
        exe: &PushExe,
    ) -> PushOutcome {
        if *stopped.borrow() {
            return PushOutcome::Interrupted;
        }
        let env = match push_env(seq, event, exe) {
            Ok(env) => env,
            Err(error) => {
                tracing::warn!(?error, "the variables of a push command could not be made");
                return PushOutcome::Failed(PushFailure::NotStarted(SpawnFailure::Other));
            }
        };
        let location = WorkspaceLocation::new(PathBuf::from("."));
        let deadline = Limit::Within(rule.timeout()).deadline(self.ports.clock.now());
        // No order preempts a push command: only the daemon's stop reaches it.
        let mut stop = OrderStop::shutdown_only(stopped.clone());
        let end = self
            .run_command(rule.argv(), &location, &env, &mut stop, deadline)
            .await;
        outcome_of(end)
    }
}

/// What a daemon does to the push cursor when it starts, in the write of its
/// start, as [`CursorAtStart::of`] decides it. The other loops run beside the
/// push loop from the first moment, so an event they record before its first
/// round is after the cursor and is pushed, while the events of the past are
/// not.
pub(super) fn start_push_cursor(
    tx: &mut dyn StoreTx,
    rules: &PushRules,
    started: Seq,
) -> Result<(), StoreError> {
    let stored = tx.push_cursor()?;
    match CursorAtStart::of(!rules.all().is_empty(), stored, started) {
        CursorAtStart::Remove => tx.delete_push_cursor(),
        CursorAtStart::PutAt(seq) => tx.put_push_cursor(seq),
        CursorAtStart::Keep => Ok(()),
    }
}

/// The variables a push command is given besides the daemon's environment.
/// `LANECTL_PUSH_EXE` is there only when the daemon could name its program.
fn push_env(
    seq: Seq,
    event: &WatchEvent,
    exe: &PushExe,
) -> Result<BTreeMap<EnvName, String>, crate::domain::ids::InvalidName> {
    let mut env = BTreeMap::from([
        (EnvName::new(VAR_SEQ)?, seq.to_string()),
        (EnvName::new(VAR_KIND)?, event.kind().name().to_owned()),
    ]);
    if let PushExe::Named(path) = exe {
        env.insert(EnvName::new(VAR_EXE)?, path.clone());
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ended(exit: ChildExit, cut: Cut) -> CommandEnd {
        CommandEnd::Ended(Awaited { exit, cut })
    }

    #[test]
    fn the_program_is_given_to_a_command_only_when_the_daemon_could_name_it() {
        let event = WatchEvent::DaemonStopped {
            at: crate::domain::time::Timestamp::from_micros(0),
        };
        let names = |exe: &PushExe| -> Vec<String> {
            push_env(Seq::new(1), &event, exe)
                .unwrap()
                .keys()
                .map(ToString::to_string)
                .collect()
        };
        assert_eq!(
            names(&PushExe::Named("/abs/path/lanectl".to_owned())),
            ["LANECTL_PUSH_EXE", "LANECTL_PUSH_KIND", "LANECTL_PUSH_SEQ"]
        );
        assert_eq!(
            names(&PushExe::Unnamed),
            ["LANECTL_PUSH_KIND", "LANECTL_PUSH_SEQ"]
        );
    }

    #[test]
    fn a_command_that_ended_with_zero_by_itself_delivered() {
        assert_eq!(
            outcome_of(ended(ChildExit::Exited(0), Cut::None)),
            PushOutcome::Delivered
        );
    }

    #[test]
    fn a_command_that_ended_with_another_status_failed() {
        assert_eq!(
            outcome_of(ended(ChildExit::Exited(3), Cut::None)),
            PushOutcome::Failed(PushFailure::Failed(ChildExit::Exited(3)))
        );
    }

    #[test]
    fn a_command_cut_by_its_time_limit_failed_whatever_its_status() {
        assert_eq!(
            outcome_of(ended(ChildExit::Exited(0), Cut::Deadline)),
            PushOutcome::Failed(PushFailure::TimedOut(ChildExit::Exited(0)))
        );
    }

    #[test]
    fn a_command_cut_by_a_stop_is_interrupted_whatever_its_status() {
        for exit in [ChildExit::Exited(0), ChildExit::Exited(1)] {
            assert_eq!(outcome_of(ended(exit, Cut::Stop)), PushOutcome::Interrupted);
        }
    }

    #[test]
    fn a_command_that_did_not_start_or_whose_end_is_unknown_failed() {
        assert_eq!(
            outcome_of(CommandEnd::NotStarted(SpawnFailure::NotFound)),
            PushOutcome::Failed(PushFailure::NotStarted(SpawnFailure::NotFound))
        );
        assert_eq!(
            outcome_of(CommandEnd::EndUnknown),
            PushOutcome::Failed(PushFailure::EndUnknown)
        );
    }
}
