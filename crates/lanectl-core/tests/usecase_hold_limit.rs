//! How long a run may hold its slot (`max_hold`): the daemon decides when the
//! limit has passed ([`App::keep_run`]), and a `run` that is told stops its
//! command and gives the slot back.
//!
//! The command's side runs against a fake daemon (the [`Lanes`] port) that
//! grants at once and says the limit has passed when the test tells it to.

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

use std::sync::{Arc, Mutex};

use common::{ChildScript, EARLIER, Harness, START, killed, run_request, secs, settings, signaled};
use lanectl_core::app::ports::{
    Answer, Clock, HoldRequest, HoldTaken, Lanes, LanesError, LineAnswer, LineAsk, WaitNotices,
};
use lanectl_core::app::{KeptRun, RunReport, Untracked};
use lanectl_core::domain::guard::Nesting;
use lanectl_core::domain::ids::{LeaseId, ResourceClass};
use lanectl_core::domain::job::{ChildExit, RunOutcome, Signal};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::{Cleaning, HoldLimit, Overrun};
use lanectl_core::domain::time::Timestamp;
use tokio::sync::watch;
use uuid::Uuid;

const CHILD: u32 = 4242;

/// A daemon that grants every run at once, records what it was asked and how
/// each run ended, and says a run is over its limit when the test says so.
#[derive(Debug)]
struct FakeDaemon {
    asks: Mutex<Vec<LineAsk>>,
    finished: Mutex<Vec<(LeaseId, RunOutcome)>>,
    over: watch::Sender<Option<Overrun>>,
}

impl FakeDaemon {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            asks: Mutex::new(Vec::new()),
            finished: Mutex::new(Vec::new()),
            over: watch::Sender::new(None),
        })
    }

    fn holds(&self) -> Vec<HoldLimit> {
        self.asks
            .lock()
            .unwrap()
            .iter()
            .map(|ask| ask.hold)
            .collect()
    }
}

impl Lanes for FakeDaemon {
    fn nesting<'a>(
        &'a self,
        _own: Option<ProcessIdentity>,
        _wanted: &'a ResourceClass,
    ) -> Answer<'a, Result<Nesting, LanesError>> {
        Box::pin(async { Ok(Nesting::Outside) })
    }

    fn line<'a>(
        &'a self,
        ask: LineAsk,
        _notices: &'a dyn WaitNotices,
        _stop: Answer<'a, Signal>,
    ) -> Answer<'a, Result<LineAnswer, LanesError>> {
        let lease = ask.lease;
        self.asks.lock().unwrap().push(ask);
        Box::pin(async move { Ok(LineAnswer::Granted(lease)) })
    }

    fn attach_child(
        &self,
        _lease: LeaseId,
        _child: ProcessIdentity,
    ) -> Answer<'_, Option<Untracked>> {
        Box::pin(async { None })
    }

    fn finish_run(&self, lease: LeaseId, outcome: RunOutcome) -> Answer<'_, ()> {
        self.finished.lock().unwrap().push((lease, outcome));
        Box::pin(async {})
    }

    fn over_limit(&self, _lease: LeaseId) -> Answer<'_, Overrun> {
        let mut told = self.over.subscribe();
        Box::pin(async move {
            if let Ok(said) = told.wait_for(Option::is_some).await
                && let Some(overrun) = *said
            {
                return overrun;
            }
            std::future::pending().await
        })
    }

    fn hold(&self, _request: HoldRequest) -> Answer<'_, Result<HoldTaken, LanesError>> {
        Box::pin(async { Err(LanesError("no holds in this test".into())) })
    }

    fn let_go(&self, _held: Vec<Cleaning>) -> Answer<'_, ()> {
        Box::pin(async {})
    }
}

/// A harness whose `App` asks `daemon` for its slots.
fn through(daemon: &Arc<FakeDaemon>) -> Harness {
    let mut h = Harness::new();
    h.app = h.app.through(daemon.clone());
    h
}

fn overrun() -> Overrun {
    Overrun {
        limit: secs(3600),
        held: secs(3605),
    }
}

/// What the daemon's round finds for `lease` held within `limit`, counted from
/// `granted` on the steady clock.
async fn kept(h: &Harness, lease: LeaseId, limit: HoldLimit, granted: Timestamp) -> KeptRun {
    h.app.keep_run(lease, limit, Some(granted)).await.unwrap()
}

#[tokio::test]
async fn the_daemon_finds_a_run_over_its_limit_from_the_moment_the_limit_has_passed() {
    let h = Harness::new();
    let lease = h.occupy("holder", 3600).await;
    let granted = h.app.run_granted(lease).await.unwrap().unwrap();
    let limit = HoldLimit::Within(secs(60));

    assert_eq!(kept(&h, lease, limit, granted).await, KeptRun::Kept);
    h.clock.advance(secs(59));
    assert_eq!(kept(&h, lease, limit, granted).await, KeptRun::Kept);
    h.clock.advance(secs(1));
    assert_eq!(
        kept(&h, lease, limit, granted).await,
        KeptRun::Over(Overrun {
            limit: secs(60),
            held: secs(60)
        })
    );
}

#[tokio::test]
async fn the_limit_is_counted_on_the_steady_clock_and_a_step_of_the_wall_clock_does_not_end_it() {
    let h = Harness::new();
    let lease = h.occupy("holder", 3600).await;
    h.clock.advance(secs(10));
    // Read by a daemon that takes the run 10 s after its grant: the time it
    // has held is counted already.
    let granted = h.app.run_granted(lease).await.unwrap().unwrap();
    assert_eq!(granted, START);
    let limit = HoldLimit::Within(secs(60));

    // The time of the machine is set half an hour ahead (short of the lease's
    // own expiry): the run is not over.
    h.clock.step_wall(secs(1800));
    assert_eq!(kept(&h, lease, limit, granted).await, KeptRun::Kept);
    // Fifty more seconds on the steady clock: now it is.
    h.clock.advance(secs(50));
    assert_eq!(
        kept(&h, lease, limit, granted).await,
        KeptRun::Over(Overrun {
            limit: secs(60),
            held: secs(60)
        })
    );
    // With no grant read, the limit is not looked at.
    assert_eq!(
        h.app.keep_run(lease, limit, None).await.unwrap(),
        KeptRun::Kept
    );
}

#[tokio::test]
async fn a_run_with_no_limit_is_never_over_it() {
    let h = Harness::new();
    let lease = h.occupy("holder", 3600).await;
    let granted = h.app.run_granted(lease).await.unwrap().unwrap();
    for _ in 0..10 {
        h.clock.advance(secs(3000));
        assert_eq!(
            kept(&h, lease, HoldLimit::Unlimited, granted).await,
            KeptRun::Kept
        );
    }
    assert!(matches!(
        kept(&h, lease, HoldLimit::Within(secs(3600)), granted).await,
        KeptRun::Over(_)
    ));
}

#[tokio::test]
async fn a_lease_that_is_not_held_is_gone_whatever_its_limit() {
    let h = Harness::new();
    let unknown = LeaseId::new(Uuid::nil());

    assert_eq!(
        h.app
            .keep_run(unknown, HoldLimit::Within(secs(60)), Some(START))
            .await
            .unwrap(),
        KeptRun::Gone
    );
}

#[tokio::test]
async fn a_run_told_it_is_over_its_limit_stops_its_command_and_gives_the_slot_back() {
    let daemon = FakeDaemon::new();
    let h = through(&daemon);
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(100_000), 0).dies_on_signal(signaled(15)));
    let run = h.app.run(run_request("sleep", &["100000"]));
    let driver = async {
        h.runner.until_started().await;
        daemon.over.send_replace(Some(overrun()));
    };

    let (report, ()) = tokio::join!(run, driver);

    let report = report.unwrap();
    let RunReport::OverLimit {
        exit,
        overrun: told,
    } = report
    else {
        panic!("{report:?}");
    };
    assert_eq!(exit, signaled(15));
    assert_eq!(told, overrun());
    let child = &h.runner.children()[0];
    assert_eq!(
        child
            .signals()
            .iter()
            .map(|(signal, _)| *signal)
            .collect::<Vec<_>>(),
        [Signal::Terminate],
        "SIGTERM went to the command's group, once"
    );
    assert_eq!(child.killed_at(), None, "it ended within the grace");
    let finished = daemon.finished.lock().unwrap().clone();
    assert_eq!(
        finished
            .iter()
            .map(|(_, outcome)| *outcome)
            .collect::<Vec<_>>(),
        [RunOutcome::Completed(signaled(15))],
        "the end was given to the daemon, so the slot is free"
    );
}

#[tokio::test]
async fn a_command_that_ignores_the_sigterm_is_killed_after_the_grace_period() {
    let daemon = FakeDaemon::new();
    let h = through(&daemon);
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(100_000), 0));
    let run = h.app.run(run_request("sleep", &["100000"]));
    let driver = async {
        h.runner.until_started().await;
        daemon.over.send_replace(Some(overrun()));
    };

    let (report, ()) = tokio::join!(run, driver);

    let report = report.unwrap();
    assert!(
        matches!(report, RunReport::OverLimit { exit, .. } if exit == killed()),
        "{report:?}"
    );
    let child = &h.runner.children()[0];
    let (_, sent_at) = child.signals()[0];
    let grace = h.app.settings().timing().signal_grace();
    assert_eq!(child.killed_at(), Some(sent_at.saturating_add(grace)));
    assert_eq!(
        daemon.finished.lock().unwrap()[0].1,
        RunOutcome::Completed(killed())
    );
}

#[tokio::test]
async fn a_run_that_is_never_told_runs_to_its_end() {
    let daemon = FakeDaemon::new();
    let h = through(&daemon);
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(7200), 0));

    let report = h.app.run(run_request("make", &[])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    assert!(h.runner.children()[0].signals().is_empty());
    assert!(h.clock.now() >= START.saturating_add(secs(7200)));
}

#[tokio::test]
async fn the_limit_is_the_runs_own_else_the_setting_of_its_class() {
    let build = ResourceClass::new("build").unwrap();
    let daemon = FakeDaemon::new();
    let mut h = Harness::with_settings(settings(|args| {
        args.max_hold
            .insert(build.clone(), HoldLimit::Within(secs(120)));
    }));
    h.app = h.app.through(daemon.clone());
    for _ in 0..4 {
        h.processes.set_present(CHILD, EARLIER);
        h.runner.script_child(ChildScript::exits(CHILD, secs(0), 0));
    }
    let class = |name: &str| Some(ResourceClass::new(name).unwrap());

    // The setting of the class.
    h.app.run(run_request("make", &[])).await.unwrap();
    // The run's own, over the setting.
    let mut own = run_request("make", &[]);
    own.max_hold = Some(HoldLimit::Within(secs(5)));
    h.app.run(own).await.unwrap();
    // The defaults of the classes no layer names.
    let mut rust = run_request("cargo", &["build"]);
    rust.class = class("rust");
    h.app.run(rust).await.unwrap();
    let mut server = run_request("serve", &[]);
    server.class = class("server");
    h.app.run(server).await.unwrap();

    assert_eq!(
        daemon.holds(),
        [
            HoldLimit::Within(secs(120)),
            HoldLimit::Within(secs(5)),
            HoldLimit::Within(secs(3600)),
            HoldLimit::Unlimited,
        ]
    );
}
