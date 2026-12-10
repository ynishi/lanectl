//! The push loop of the daemon: which events it runs a command for and in what
//! order, what the command is given, what becomes of a command that fails or
//! runs out of time, what a stop does to a command that is running, and that no
//! other loop waits for it.
//!
//! The daemon runs on a clock the test moves, and the commands are scripted
//! children; nothing starts a process.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

#[allow(
    dead_code,
    unused_imports,
    reason = "each test crate uses a different part of the shared fakes"
)]
mod common;

use std::collections::BTreeMap;

use common::runner::{StartFailure, signaled};
use common::{ChildScript, Harness, START, secs, settings};
use lanectl_core::app::DaemonEnd;
use lanectl_core::app::ports::Store as _;
use lanectl_core::app::settings::PartialPush;
use lanectl_core::domain::guard::GuardMode;
use lanectl_core::domain::history::LogKind;
use lanectl_core::domain::ids::PushName;
use lanectl_core::domain::job::{ChildExit, Signal, SpawnFailure};
use lanectl_core::domain::space::{Band, Kind, RemovalOutcome};
use lanectl_core::domain::time::Span;
use lanectl_core::domain::watch::{PushFailure, Seq, WatchEvent};

/// How long the push loop sleeps in these tests: a length no other loop of the
/// daemon sleeps.
const EVERY: Span = Span::from_secs(7);
const TICK: Span = Span::from_secs(10);
const GRACE: Span = Span::from_secs(5);

fn rule(name: &str, kinds: &[&str], timeout: u64) -> PartialPush {
    PartialPush {
        name: PushName::new(name).unwrap(),
        kinds: kinds
            .iter()
            .map(|kind| LogKind::parse(kind).unwrap())
            .collect(),
        argv: vec![format!("/abs/path/{name}"), "--tell".to_owned()],
        timeout: Some(secs(timeout)),
    }
}

/// A daemon with these push rules (none for an empty list), the guard off, on
/// a clock the test moves.
fn pushing(rules: Vec<PartialPush>) -> Harness {
    let h = Harness::with_settings(pushing_settings(rules));
    h.clock.set_auto(false);
    h
}

fn pushing_settings(rules: Vec<PartialPush>) -> lanectl_core::app::SourcedSettings {
    settings(|args| {
        args.guard.mode = Some(GuardMode::Off);
        args.timing.daemon_tick = Some(TICK);
        args.timing.signal_grace = Some(GRACE);
        args.notify.every = Some(EVERY);
        args.notify.push = (!rules.is_empty()).then_some(rules);
    })
}

fn removed(path: &str) -> WatchEvent {
    WatchEvent::SpaceRemoved {
        at: START,
        location: path.to_owned(),
        kind: Kind::CargoTarget,
        band: Band::Stale,
        freed: None,
        outcome: RemovalOutcome::Removed,
    }
}

fn stopped_event() -> WatchEvent {
    WatchEvent::DaemonStopped { at: START }
}

/// Records `event` the way a command that is not the daemon does.
async fn record(h: &Harness, event: WatchEvent) -> Seq {
    h.store
        .write(move |tx| tx.append_watch_event(&event))
        .await
        .unwrap()
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {what}");
}

/// Lets the push loop run until it has slept `rounds` times.
async fn until_slept(h: &Harness, rounds: usize) {
    until("the push loop to sleep", || {
        h.clock.sleeps().iter().filter(|nap| **nap == EVERY).count() >= rounds
    })
    .await;
}

fn exits_at_once(pid: u32) -> ChildScript {
    ChildScript::exits(pid, secs(0), 0)
}

fn env_of(h: &Harness, index: usize) -> BTreeMap<String, String> {
    h.runner.spawned()[index]
        .env
        .iter()
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect()
}

fn failures(h: &Harness) -> Vec<(Seq, String, PushFailure)> {
    h.store
        .watch_events()
        .into_iter()
        .filter_map(|event| match event {
            WatchEvent::PushFailed { seq, rule, why, .. } => Some((seq, rule.to_string(), why)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn only_the_events_after_the_start_are_pushed_with_their_place_their_kind_and_the_program() {
    let h = pushing(vec![rule("tell", &["space_removed"], 30)]);
    // Recorded before any daemon ran: the past is not pushed.
    record(&h, removed("/abs/path/trees/old")).await;
    h.runner.script_child(exits_at_once(5001));
    let new = std::cell::Cell::new(Seq::ZERO);
    let driver = async {
        until_slept(&h, 1).await;
        assert!(h.runner.spawned().is_empty(), "the past is not pushed");
        new.set(record(&h, removed("/abs/path/trees/new")).await);
        h.clock.advance(EVERY);
        until("the cursor to move", || {
            h.store.push_cursor() == Some(new.get())
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let spawned = h.runner.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].command.program(), "/abs/path/tell");
    assert_eq!(spawned[0].command.args(), ["--tell"]);
    let env = env_of(&h, 0);
    assert_eq!(env["LANECTL_PUSH_SEQ"], new.get().to_string());
    assert_eq!(env["LANECTL_PUSH_KIND"], "space_removed");
    assert_eq!(env["LANECTL_PUSH_EXE"], "/abs/path/bin/lanectl");
    assert_eq!(env.len(), 3, "{env:?}");
    assert!(failures(&h).is_empty());
}

#[tokio::test]
async fn a_cursor_that_is_there_is_continued_from_and_the_events_after_it_are_pushed() {
    let h = pushing(vec![rule("tell", &["space_removed"], 30)]);
    let missed = record(&h, removed("/abs/path/trees/missed")).await;
    h.store
        .write(|tx| tx.put_push_cursor(Seq::ZERO))
        .await
        .unwrap();
    h.runner.script_child(exits_at_once(5001));
    let driver = async {
        until("the command to be run", || h.runner.spawned().len() == 1).await;
        // The events after the one it was run for were dealt with too.
        until("the cursor to move", || {
            h.store.push_cursor().is_some_and(|cursor| cursor > missed)
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(env_of(&h, 0)["LANECTL_PUSH_SEQ"], missed.to_string());
}

#[tokio::test]
async fn a_round_takes_a_hundred_events_and_the_next_round_the_rest() {
    let h = pushing(vec![rule("tell", &["space_removed"], 30)]);
    for pid in 0..101 {
        h.runner.script_child(exits_at_once(6000 + pid));
    }
    let last = std::cell::Cell::new(Seq::ZERO);
    let driver = async {
        until_slept(&h, 1).await;
        for index in 0..101 {
            last.set(record(&h, removed(&format!("/abs/path/trees/t{index}"))).await);
        }
        h.clock.advance(EVERY);
        // The round that took a hundred is followed at once by the one that
        // takes the rest: the clock is moved once only.
        until("a hundred commands", || h.runner.spawned().len() >= 100).await;
        until("the cursor to reach the last", || {
            h.store.push_cursor() == Some(last.get())
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.runner.spawned().len(), 101);
    let seqs: Vec<i64> = (0..101)
        .map(|index| env_of(&h, index)["LANECTL_PUSH_SEQ"].parse().unwrap())
        .collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "in order");
}

#[tokio::test]
async fn a_round_that_read_exactly_the_limit_is_followed_by_another_without_a_sleep() {
    let h = pushing(vec![rule("tell", &["space_removed"], 30)]);
    for pid in 0..200 {
        h.runner.script_child(exits_at_once(7000 + pid));
    }
    let last = std::cell::Cell::new(Seq::ZERO);
    let driver = async {
        until_slept(&h, 1).await;
        for index in 0..200 {
            last.set(record(&h, removed(&format!("/abs/path/trees/t{index}"))).await);
        }
        // One move of the clock: two full rounds and the empty one after them.
        h.clock.advance(EVERY);
        until("the cursor to reach the last", || {
            h.store.push_cursor() == Some(last.get())
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.runner.spawned().len(), 200);
    let naps = h.clock.sleeps().iter().filter(|nap| **nap == EVERY).count();
    assert!(
        naps <= 2,
        "the first sleep and at most the one after the last: {naps}"
    );
}

#[tokio::test]
async fn what_was_recorded_while_a_daemon_ran_with_no_rule_is_not_pushed_when_rules_come_back() {
    let rules = || vec![rule("tell", &["space_removed"], 30)];
    // A daemon with rules runs, and a cursor is stored.
    let first = pushing(rules());
    let driver = async {
        until_slept(&first, 1).await;
        first.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(first.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(first.store.push_cursor().is_some());

    // One with no rule runs, and an event is recorded meanwhile. (The daemon
    // is taken to have died: nothing but its start is relied on.)
    let bare = first.another_process_with(200, pushing_settings(Vec::new()));
    let driver = async {
        until("the slow loop to sleep", || !bare.clock.sleeps().is_empty()).await;
        record(&bare, removed("/abs/path/trees/meanwhile")).await;
        bare.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(bare.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(bare.store.push_cursor(), None, "no cursor while no rule");

    // Rules are written, and a daemon starts again.
    let next = first.another_process_with(300, pushing_settings(rules()));
    next.runner.script_child(exits_at_once(5001));
    let driver = async {
        until_slept(&next, 1).await;
        next.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(next.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(
        next.runner.spawned().is_empty(),
        "what was recorded with no rule is not pushed"
    );
}

#[tokio::test]
async fn an_event_recorded_while_no_daemon_ran_is_pushed_by_the_next_one_with_rules() {
    let rules = || vec![rule("tell", &["space_removed"], 30)];
    let first = pushing(rules());
    let driver = async {
        until_slept(&first, 1).await;
        first.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(first.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);

    // While nothing runs.
    let missed = record(&first, removed("/abs/path/trees/missed")).await;

    let next = first.another_process_with(200, pushing_settings(rules()));
    next.runner.script_child(exits_at_once(5001));
    let driver = async {
        until("the command", || next.runner.spawned().len() == 1).await;
        until("the cursor to move", || {
            next.store
                .push_cursor()
                .is_some_and(|cursor| cursor >= missed)
        })
        .await;
        next.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(next.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(env_of(&next, 0)["LANECTL_PUSH_SEQ"], missed.to_string());
}

#[tokio::test]
async fn a_daemon_that_cannot_name_its_program_gives_no_program_to_its_commands() {
    use lanectl_core::app::Boot;
    use lanectl_core::domain::watch::{Mark, ProgramSeen};
    let h = pushing(vec![rule("tell", &["space_removed"], 30)]);
    h.runner.script_child(exits_at_once(5001));
    let boot = Boot {
        program: ProgramSeen {
            shown: "lanectl".to_owned(),
            mark: Mark::Unread,
        },
        ..h.boot()
    };
    let new = std::cell::Cell::new(Seq::ZERO);
    let driver = async {
        until_slept(&h, 1).await;
        new.set(record(&h, removed("/abs/path/trees/a")).await);
        h.clock.advance(EVERY);
        until("the cursor to move", || {
            h.store.push_cursor() == Some(new.get())
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon_with(boot), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let env = env_of(&h, 0);
    assert!(!env.contains_key("LANECTL_PUSH_EXE"), "{env:?}");
    assert_eq!(env["LANECTL_PUSH_SEQ"], new.get().to_string());
}

#[tokio::test]
async fn every_rule_that_names_the_kind_runs_in_the_order_written_and_no_other_does() {
    let h = pushing(vec![
        rule("first", &["space_removed"], 30),
        rule("other", &["space_reclaimed"], 30),
        rule("third", &["space_reclaimed", "space_removed"], 30),
    ]);
    h.runner.script_child(exits_at_once(5001));
    h.runner.script_child(exits_at_once(5002));
    let new = std::cell::Cell::new(Seq::ZERO);
    let driver = async {
        until_slept(&h, 1).await;
        new.set(record(&h, removed("/abs/path/trees/a")).await);
        h.clock.advance(EVERY);
        until("the cursor to move", || {
            h.store.push_cursor() == Some(new.get())
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let programs: Vec<String> = h
        .runner
        .spawned()
        .iter()
        .map(|spawned| spawned.command.program().to_owned())
        .collect();
    assert_eq!(programs, ["/abs/path/first", "/abs/path/third"]);
}

#[tokio::test]
async fn an_event_that_cannot_be_pushed_has_no_command_run_for_it() {
    // A rule cannot name these, and the daemon's own start and stop and a failed
    // push are recorded all the time: none of them runs anything.
    let h = pushing(vec![rule("tell", &["space_removed"], 30)]);
    let driver = async {
        until_slept(&h, 1).await;
        let last = record(&h, stopped_event()).await;
        h.clock.advance(EVERY);
        until("the cursor to move", || h.store.push_cursor() == Some(last)).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(h.runner.spawned().is_empty());
}

#[tokio::test]
async fn a_command_that_fails_is_recorded_once_and_not_run_again_and_the_cursor_goes_on() {
    let h = pushing(vec![
        rule("bad-exit", &["space_removed"], 30),
        rule("missing", &["space_removed"], 30),
        rule("slow", &["space_removed"], 5),
    ]);
    h.runner.script_child(ChildScript::exits(5001, secs(0), 3));
    h.runner.script_failure(StartFailure::NotFound);
    h.runner
        .script_child(ChildScript::exits(5003, secs(1_000), 0).dies_on_signal(signaled(15)));
    let new = std::cell::Cell::new(Seq::ZERO);
    let driver = async {
        until_slept(&h, 1).await;
        new.set(record(&h, removed("/abs/path/trees/a")).await);
        h.clock.advance(EVERY);
        until("the slow command to start", || {
            h.runner.spawned().len() == 3
        })
        .await;
        // Its time limit: SIGTERM, which it dies of.
        h.clock.advance(secs(5));
        until("the cursor to move", || {
            h.store.push_cursor() == Some(new.get())
        })
        .await;
        until_slept(&h, 2).await;
        h.clock.advance(EVERY);
        until_slept(&h, 3).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(h.runner.spawned().len(), 3, "not run again");
    assert_eq!(
        failures(&h),
        [
            (
                new.get(),
                "bad-exit".to_owned(),
                PushFailure::Failed(ChildExit::Exited(3))
            ),
            (
                new.get(),
                "missing".to_owned(),
                PushFailure::NotStarted(SpawnFailure::NotFound)
            ),
            (
                new.get(),
                "slow".to_owned(),
                PushFailure::TimedOut(ChildExit::Signaled(
                    lanectl_core::domain::job::TerminationSignal::new(15).unwrap()
                ))
            ),
        ]
    );
}

#[tokio::test]
async fn a_stop_while_a_command_runs_is_no_failure_and_the_next_daemon_pushes_the_event_again() {
    let h = pushing(vec![
        rule("first", &["space_removed"], 600),
        rule("second", &["space_removed"], 600),
    ]);
    h.runner
        .script_child(ChildScript::exits(5001, secs(1_000), 0).dies_on_signal(signaled(15)));
    let ids = std::cell::RefCell::new(Vec::new());
    let started = std::cell::Cell::new(Seq::ZERO);
    let driver = async {
        until_slept(&h, 1).await;
        started.set(h.store.push_cursor().unwrap());
        let a = record(&h, removed("/abs/path/trees/a")).await;
        let b = record(&h, removed("/abs/path/trees/b")).await;
        ids.borrow_mut().extend([a, b]);
        h.clock.advance(EVERY);
        until("the first command to start", || {
            h.runner.spawned().len() == 1
        })
        .await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        h.runner.spawned().len(),
        1,
        "no command is started after a stop"
    );
    assert!(failures(&h).is_empty(), "a stop is no failure");
    assert_eq!(
        h.store.push_cursor(),
        Some(started.get()),
        "the cursor stayed"
    );

    // The next daemon delivers from the cursor: both events, each to both rules.
    let next = h.another_process(200);
    for pid in 0..4 {
        next.runner.script_child(exits_at_once(5100 + pid));
    }
    let driver = async {
        until("four commands", || next.runner.spawned().len() == 4).await;
        until("the cursor to move", || {
            let last = ids.borrow().last().copied().unwrap();
            next.store
                .push_cursor()
                .is_some_and(|cursor| cursor >= last)
        })
        .await;
        next.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(next.daemon(), driver);
    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let seqs: Vec<String> = (0..4)
        .map(|index| {
            next.runner.spawned()[index]
                .env
                .iter()
                .find(|(name, _)| name.as_str() == "LANECTL_PUSH_SEQ")
                .map(|(_, value)| value.clone())
                .unwrap()
        })
        .collect();
    let (a, b) = (ids.borrow()[0].to_string(), ids.borrow()[1].to_string());
    assert_eq!(seqs, [a.clone(), a, b.clone(), b]);
    assert!(failures(&next).is_empty());
}

#[tokio::test]
async fn a_command_that_runs_for_its_whole_limit_delays_no_round_of_the_slow_loop() {
    let h = pushing(vec![rule("tell", &["space_removed"], 600)]);
    h.runner
        .script_child(ChildScript::exits(5001, secs(1_000), 0).dies_on_signal(signaled(15)));
    let beat_at = || async {
        h.store
            .read(|tx| tx.daemon_beat())
            .await
            .unwrap()
            .unwrap()
            .beat_at()
    };
    let driver = async {
        until_slept(&h, 1).await;
        record(&h, removed("/abs/path/trees/a")).await;
        h.clock.advance(EVERY);
        until("the command to start", || h.runner.spawned().len() == 1).await;
        let before = beat_at().await;
        // The command still runs when the slow loop's tick comes.
        h.clock.advance(TICK);
        until("a round of the slow loop", || h.clock.sleeps().len() >= 3).await;
        let after = loop {
            let now = beat_at().await;
            if now > before {
                break now;
            }
            tokio::task::yield_now().await;
        };
        assert!(after > before);
        assert_eq!(h.runner.spawned().len(), 1, "the command is still running");
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
}

#[tokio::test]
async fn with_no_rule_the_loop_reads_and_sleeps_for_nothing_and_no_cursor_is_stored() {
    let h = pushing(Vec::new());
    h.store
        .write(|tx| tx.put_push_cursor(Seq::new(1)))
        .await
        .unwrap();
    let driver = async {
        until("the slow loop to sleep", || !h.clock.sleeps().is_empty()).await;
        record(&h, removed("/abs/path/trees/a")).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert!(!h.clock.sleeps().contains(&EVERY), "{:?}", h.clock.sleeps());
    assert!(h.runner.spawned().is_empty());
    assert_eq!(h.store.push_cursor(), None, "the old cursor was removed");
}
