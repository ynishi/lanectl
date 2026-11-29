//! `guard_tick`: how a build outside a lease is found, followed and recorded, how
//! the builds below a lease are counted, and how the daemon runs the guard
//! beside its other loop.
//!
//! The clock is moved by the test. A tick of the guard is `guard_tick`, called
//! directly, with the listing of the scripted process table set by the test.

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

use common::listing::{identity, mine, owned_by, unreadable};
use common::{
    ChildScript, EARLIER, Failure, Harness, START, acquire_request, owner, run_request, secs,
    settings, the_lease,
};
use lanectl_core::app::ports::Store;
use lanectl_core::app::settings::{PartialRecipe, PartialSettings};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, DaemonEnd, KEPT_CLEARED_SIGHTINGS, WaitMode,
};
use lanectl_core::domain::guard::{
    ActiveMode, CommandSummary, GuardMode, LeaseLoad, Location, Origin, Place, ProcessOwner,
    ProcessPattern, Sighting, SightingEnd, SightingState, Subject,
};
use lanectl_core::domain::ids::{LeaseId, RecipeName, WorkspaceKey};
use lanectl_core::domain::job::{Signal, WorkKind};
use lanectl_core::domain::lease::Lease;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::{DaemonBeat, WatchEvent};

const TICK: Span = Span::from_secs(5);
const CHILD: u32 = 4242;

/// A process with the guard in `mode`, a tick of 5 s and the default confirming
/// time of 15 s.
fn guarded(mode: GuardMode) -> Harness {
    Harness::with_settings(settings(|args| {
        args.timing.guard_tick = Some(TICK);
        args.guard.mode = Some(mode);
    }))
}

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

fn cargo() -> RecipeName {
    RecipeName::new("cargo").unwrap()
}

/// The stray of most tests: `cargo build`, started by a shell nobody holds.
fn a_stray() -> Vec<lanectl_core::domain::guard::ProcessSeen> {
    vec![
        mine(10, Some(1), "zsh", &[]),
        mine(500, Some(10), "cargo", &["build"]),
    ]
}

fn states(h: &Harness) -> Vec<(u32, SightingState)> {
    h.store
        .sightings()
        .iter()
        .map(|sighting| (sighting.process().pid(), sighting.state()))
        .collect()
}

/// Moves the clock by one tick and runs a round.
async fn tick(h: &Harness) {
    h.clock.advance(TICK);
    h.app.guard_tick().await.unwrap();
}

/// Runs rounds, a tick apart, until the process has been a stray for the
/// confirming time: the first round is at the current time and the last is 15 s
/// later.
async fn until_flagged(h: &Harness) {
    h.app.guard_tick().await.unwrap();
    for _ in 0..3 {
        tick(h).await;
    }
}

async fn hold(h: &Harness, name: &str, pid: u32) -> LeaseId {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}

fn subject(pid: u32) -> Subject {
    Subject {
        process: identity(pid),
        recipe: cargo(),
        command: CommandSummary {
            program: "cargo".into(),
            args: vec!["build".into()],
        },
        place: Place::NotRecorded,
        origin: Origin::Itself,
    }
}

/// Where the scripted process table finds a build it was not told to place: in
/// no workspace, in its own directory.
fn found_outside() -> Place {
    common::process::place_of(&Location::Outside)
}

async fn until_sleeps(h: &Harness, n: usize) {
    for _ in 0..10_000 {
        if h.clock.sleeps().len() >= n {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!(
        "the daemon did not ask for {n} sleeps: {:?}",
        h.clock.sleeps()
    );
}

#[tokio::test]
async fn a_stray_is_suspected_then_flagged_after_the_confirming_time_and_status_shows_it() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());

    h.app.guard_tick().await.unwrap();
    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: START })]
    );
    assert!(h.store.watch_events().is_empty());
    for _ in 0..2 {
        tick(&h).await;
    }
    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: START })],
        "10 s of 15 s"
    );
    assert!(h.store.watch_events().is_empty());

    tick(&h).await;

    assert_eq!(
        states(&h),
        [(
            500,
            SightingState::Flagged {
                at: at(15),
                under: ActiveMode::Shadow,
            }
        )]
    );
    assert_eq!(
        h.store.watch_events(),
        vec![WatchEvent::StraySeen {
            at: at(15),
            process: identity(500),
            recipe: cargo(),
            place: found_outside(),
            origin: Origin::Itself,
        }]
    );
    tick(&h).await;
    assert_eq!(h.store.watch_events().len(), 1, "flagged once");

    let status = h.app.status().await.unwrap().guard;
    assert_eq!(status.mode, GuardMode::Shadow);
    assert_eq!(status.strays.len(), 1);
    assert_eq!(status.strays[0].process(), identity(500));
    assert_eq!(status.strays[0].began_at(), START);
    assert_eq!(status.strays[0].command().program, "cargo");
    assert_eq!(status.strays[0].command().args, ["build"]);
    assert!(status.recently_cleared.is_empty());
}

#[tokio::test]
async fn a_build_below_the_child_of_a_run_is_covered_and_never_recorded() {
    let h = guarded(GuardMode::Shadow);
    h.clock.set_auto(false);
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0));
    h.processes.set_listing(vec![
        mine(100, Some(1), "lanectl", &["run"]),
        mine(CHILD, Some(100), "sh", &["-c", "cargo build"]),
        mine(CHILD + 1, Some(CHILD), "cargo", &["build"]),
    ]);
    let driver = async {
        for _ in 0..10_000 {
            let held = h.store.leases().iter().any(|lease| {
                matches!(lease, Lease::Active(active)
                    if active.holder().evidence().identities().any(|p| p.pid() == CHILD))
            });
            if held {
                break;
            }
            tokio::task::yield_now().await;
        }
        for _ in 0..6 {
            h.app.guard_tick().await.unwrap();
            h.clock.advance(TICK);
        }
        assert!(h.store.sightings().is_empty());
        assert!(h.store.watch_events().is_empty());
        let lease = match the_lease(&h.store, "agent") {
            Lease::Active(active) => active.id(),
            Lease::Ended(_) => panic!("the lease ended"),
        };
        assert_eq!(
            h.store.lease_load(lease),
            Some(LeaseLoad {
                lease,
                ticks_with_entries: 6,
                ticks_shared: 0,
                max_entries: 1,
            })
        );
        h.clock.advance(secs(3600));
    };

    let (report, ()) = tokio::join!(h.app.run(run_request("sh", &["-c", "cargo build"])), driver);

    report.unwrap();
}

#[tokio::test]
async fn a_flagged_stray_that_exits_is_cleared_as_having_exited_itself() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    h.processes.set_listing(vec![mine(10, Some(1), "zsh", &[])]);

    tick(&h).await;

    assert_eq!(
        states(&h),
        [(
            500,
            SightingState::Ended {
                at: at(20),
                end: SightingEnd::ExitedItself
            }
        )]
    );
    assert_eq!(
        h.store.watch_events(),
        vec![
            WatchEvent::StraySeen {
                at: at(15),
                process: identity(500),
                recipe: cargo(),
                place: found_outside(),
                origin: Origin::Itself,
            },
            WatchEvent::StrayCleared {
                at: at(20),
                process: identity(500),
                reason: SightingEnd::ExitedItself,
                place: found_outside(),
                origin: Origin::Itself,
            },
        ]
    );
    let status = h.app.status().await.unwrap().guard;
    assert!(status.strays.is_empty());
    assert_eq!(status.recently_cleared.len(), 1);
    assert_eq!(
        status.recently_cleared[0].state(),
        SightingState::Ended {
            at: at(20),
            end: SightingEnd::ExitedItself
        }
    );
}

#[tokio::test]
async fn a_flagged_stray_that_a_lease_covers_later_is_cleared_as_covered_later() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    hold(&h, "late", 10).await;

    tick(&h).await;

    assert_eq!(
        states(&h),
        [(
            500,
            SightingState::Ended {
                at: at(20),
                end: SightingEnd::CoveredLater
            }
        )]
    );
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::StrayCleared {
            at: at(20),
            process: identity(500),
            reason: SightingEnd::CoveredLater,
            place: found_outside(),
            origin: Origin::Itself,
        })
    );
}

#[tokio::test]
async fn a_stray_again_after_it_was_cleared_is_a_new_sighting_beside_the_old_record() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    h.processes.set_listing(vec![mine(10, Some(1), "zsh", &[])]);
    tick(&h).await;
    h.processes.set_listing(a_stray());

    tick(&h).await;

    let sightings = h.store.sightings();
    assert_eq!(sightings.len(), 2);
    assert!(!sightings[0].is_live());
    assert_eq!(
        sightings[1].state(),
        SightingState::Suspected { since: at(25) }
    );
    assert_eq!(sightings[1].began_at(), at(25));
}

#[tokio::test]
async fn a_listing_that_cannot_be_read_changes_what_is_flagged_not_at_all() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    let sightings = h.store.sightings();
    let events = h.store.watch_events();
    h.processes.fail_listing();

    tick(&h).await;
    tick(&h).await;

    assert_eq!(h.store.sightings(), sightings);
    assert_eq!(h.store.watch_events(), events);
    assert_eq!(h.processes.list_calls(), 6);
}

#[tokio::test]
async fn a_listing_that_cannot_be_read_drops_a_suspected_stray_and_the_time_counts_again() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    h.app.guard_tick().await.unwrap();
    tick(&h).await;
    assert_eq!(h.store.sightings().len(), 1);
    h.processes.fail_listing();

    tick(&h).await;

    assert!(h.store.sightings().is_empty());
    assert!(h.store.watch_events().is_empty());
    h.processes.set_listing(a_stray());
    tick(&h).await;
    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: at(15) })]
    );
}

#[tokio::test]
async fn a_stray_that_is_covered_for_one_round_must_be_confirmed_again() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    h.app.guard_tick().await.unwrap();
    tick(&h).await;
    tick(&h).await;
    let lease = hold(&h, "briefly", 10).await;
    tick(&h).await;
    assert!(h.store.sightings().is_empty(), "dropped, with no record");
    assert!(h.store.watch_events().is_empty());
    h.app.release(lease, None).await.unwrap();

    tick(&h).await;
    tick(&h).await;
    tick(&h).await;
    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: at(20) })],
        "10 s since the lease was given back"
    );
    tick(&h).await;
    assert_eq!(
        states(&h),
        [(
            500,
            SightingState::Flagged {
                at: at(35),
                under: ActiveMode::Shadow,
            }
        )]
    );
}

#[tokio::test]
async fn with_the_guard_off_nothing_is_listed_and_what_is_followed_ends_once() {
    let h = guarded(GuardMode::Off);
    h.store.plant_sighting(Sighting::from_parts(
        subject(500),
        at(0),
        SightingState::Suspected { since: at(0) },
    ));
    h.store.plant_sighting(Sighting::from_parts(
        subject(501),
        at(0),
        SightingState::Flagged {
            at: at(15),
            under: ActiveMode::Shadow,
        },
    ));
    h.store.plant_sighting(Sighting::from_parts(
        subject(502),
        at(0),
        SightingState::Ended {
            at: at(30),
            end: SightingEnd::ExitedItself,
        },
    ));
    h.processes.set_listing(a_stray());

    h.clock.advance(secs(60));
    h.app.guard_tick().await.unwrap();

    assert_eq!(h.processes.list_calls(), 0, "the table was not listed");
    assert_eq!(
        states(&h),
        [
            (
                501,
                SightingState::Ended {
                    at: at(60),
                    end: SightingEnd::GuardOff
                }
            ),
            (
                502,
                SightingState::Ended {
                    at: at(30),
                    end: SightingEnd::ExitedItself
                }
            ),
        ]
    );
    assert_eq!(
        h.store.watch_events(),
        vec![WatchEvent::StrayCleared {
            at: at(60),
            process: identity(501),
            reason: SightingEnd::GuardOff,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        }]
    );
    let writes = h.store.writes();
    tick(&h).await;
    assert_eq!(
        h.store.writes(),
        writes,
        "nothing left to end, nothing written"
    );
    assert_eq!(h.processes.list_calls(), 0);
    assert_eq!(h.store.watch_events().len(), 1);
}

#[tokio::test]
async fn the_rounds_count_how_many_build_entries_run_below_a_lease() {
    let h = guarded(GuardMode::Shadow);
    let lease = hold(&h, "alpha", 10).await;
    let shell = mine(10, Some(1), "zsh", &[]);
    let rounds = [
        vec![shell.clone(), mine(11, Some(10), "cargo", &["test"])],
        vec![shell.clone(), mine(11, Some(10), "cargo", &["test"])],
        vec![
            shell.clone(),
            mine(11, Some(10), "cargo", &["test"]),
            mine(12, Some(10), "cargo", &["build"]),
        ],
        vec![shell.clone()],
        vec![
            shell,
            mine(11, Some(10), "cargo", &["test"]),
            mine(13, Some(11), "cargo", &["build"]),
        ],
    ];
    for round in rounds {
        h.processes.set_listing(round);
        tick(&h).await;
    }

    let load = h.store.lease_load(lease).unwrap();
    assert_eq!(
        load.ticks_with_entries, 4,
        "the round with none is not counted"
    );
    assert_eq!(load.ticks_shared, 1);
    assert_eq!(load.max_entries, 2);
    assert!(h.store.sightings().is_empty(), "nothing here is a stray");
    let status = h.app.status().await.unwrap().guard;
    assert_eq!(status.loads.len(), 1);
    assert_eq!(status.loads[0].lease, lease);
    assert_eq!(status.loads[0].owner.as_str(), "alpha");
    assert_eq!(status.loads[0].kind, WorkKind::Manual);
    assert_eq!(status.loads[0].load, load);
}

#[tokio::test]
async fn a_lease_that_has_ended_has_no_load_in_status() {
    let h = guarded(GuardMode::Shadow);
    let lease = hold(&h, "alpha", 10).await;
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(11, Some(10), "cargo", &["test"]),
    ]);
    tick(&h).await;
    assert!(h.store.lease_load(lease).is_some());
    h.app.release(lease, None).await.unwrap();

    let status = h.app.status().await.unwrap().guard;

    assert!(status.loads.is_empty());
}

async fn put_beat(h: &Harness, pid: u32) {
    let beat = DaemonBeat::start(
        owner("lanectl-daemon"),
        ProcessIdentity::new(pid, EARLIER),
        START,
    );
    Store::write(&h.store, move |tx| tx.put_daemon_beat(&beat))
        .await
        .unwrap();
}

fn plant_ended(h: &Harness, pid: u32, ended_at: Timestamp) {
    h.store.plant_sighting(Sighting::from_parts(
        subject(pid),
        at(0),
        SightingState::Ended {
            at: ended_at,
            end: SightingEnd::ExitedItself,
        },
    ));
}

#[tokio::test]
async fn with_the_guard_off_status_lists_no_stray_but_still_the_recently_cleared() {
    let h = guarded(GuardMode::Off);
    h.store.plant_sighting(Sighting::from_parts(
        subject(501),
        at(0),
        SightingState::Flagged {
            at: at(15),
            under: ActiveMode::Shadow,
        },
    ));
    plant_ended(&h, 502, at(30));

    let status = h.app.status().await.unwrap().guard;

    assert_eq!(status.mode, GuardMode::Off);
    assert!(status.strays.is_empty(), "left over, not a finding");
    assert_eq!(status.recently_cleared.len(), 1);
    assert_eq!(status.recently_cleared[0].process(), identity(502));
    assert_eq!(h.store.sightings().len(), 2, "status writes nothing");
}

#[tokio::test]
async fn the_strays_are_current_only_while_the_daemon_runs() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;

    let never = h.app.status().await.unwrap().guard;
    put_beat(&h, 700).await;
    h.processes.set_present(700, EARLIER);
    let running = h.app.status().await.unwrap().guard;
    h.processes.set_absent(700);
    let stopped = h.app.status().await.unwrap().guard;
    let strays_stopped = stopped.strays.len();
    h.processes.set_unreadable(700);
    let unknown = h.app.status().await.unwrap().guard;

    assert!(running.current);
    for (what, guard) in [
        ("never ran", never),
        ("stopped", stopped),
        ("unknown", unknown),
    ] {
        assert!(!guard.current, "{what}");
    }
    assert_eq!(running.strays.len(), 1);
    assert_eq!(strays_stopped, 1, "the last round's strays are kept");
}

#[tokio::test]
async fn a_round_keeps_the_newest_ended_sightings_and_forgets_the_older_ones() {
    let h = guarded(GuardMode::Shadow);
    let kept = KEPT_CLEARED_SIGHTINGS;
    let extra = 5;
    let total = u32::try_from(kept + extra).unwrap();
    for n in 1..=total {
        plant_ended(&h, 1000 + n, at(100 + u64::from(n)));
    }
    h.store.plant_sighting(Sighting::from_parts(
        subject(500),
        at(0),
        SightingState::Flagged {
            at: at(15),
            under: ActiveMode::Shadow,
        },
    ));
    h.processes.set_listing(a_stray());

    tick(&h).await;

    let sightings = h.store.sightings();
    let (live, ended): (Vec<_>, Vec<_>) = sightings.iter().partition(|s| s.is_live());
    assert_eq!(live.len(), 1, "what is followed is never forgotten");
    assert_eq!(ended.len(), kept);
    let oldest_kept = ended
        .iter()
        .filter_map(|s| match s.state() {
            SightingState::Ended { at, .. } => Some(at),
            _ => None,
        })
        .min();
    assert_eq!(
        oldest_kept,
        Some(at(100 + u64::try_from(extra).unwrap() + 1))
    );
}

#[tokio::test]
async fn a_round_forgets_the_load_of_a_lease_that_ended_and_keeps_the_others() {
    let h = guarded(GuardMode::Shadow);
    let alpha = hold(&h, "alpha", 10).await;
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(11, Some(10), "cargo", &["test"]),
        mine(20, Some(1), "zsh", &[]),
        mine(21, Some(20), "cargo", &["test"]),
    ]);
    tick(&h).await;
    assert!(h.store.lease_load(alpha).is_some());
    h.app.release(alpha, None).await.unwrap();
    assert!(
        h.store.lease_load(alpha).is_some(),
        "release does not touch the load"
    );
    let beta = hold(&h, "beta", 20).await;

    tick(&h).await;

    assert_eq!(h.store.lease_load(alpha), None);
    assert!(h.store.lease_load(beta).is_some());
}

#[tokio::test]
async fn a_lease_granted_between_the_read_and_the_write_is_honoured_by_the_judgement() {
    let h = guarded(GuardMode::Shadow);
    h.processes
        .set_listing(vec![mine(500, Some(1), "cargo", &["build"])]);
    let gate = h.processes.hold_listing();
    let driver = async {
        gate.arrived().await;
        hold(&h, "late", 500).await;
        gate.open();
    };

    let (round, ()) = tokio::join!(h.app.guard_tick(), driver);

    round.unwrap();
    assert!(
        h.store.sightings().is_empty(),
        "the write judged against the leases of the write, not of the read"
    );
}

#[tokio::test]
async fn without_that_lease_the_same_round_suspects_the_build() {
    let h = guarded(GuardMode::Shadow);
    h.processes
        .set_listing(vec![mine(500, Some(1), "cargo", &["build"])]);
    let gate = h.processes.hold_listing();
    let driver = async {
        gate.arrived().await;
        gate.open();
    };

    let (round, ()) = tokio::join!(h.app.guard_tick(), driver);

    round.unwrap();
    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: START })]
    );
}

#[tokio::test]
async fn the_process_table_is_read_between_the_read_and_the_write_and_not_inside_either() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    let gate = h.processes.hold_listing();
    let driver = async {
        gate.arrived().await;
        assert_eq!(h.processes.list_calls(), 1);
        assert_eq!(
            h.store.writes(),
            0,
            "no write is open while the table is read"
        );
        assert!(h.store.reads() >= 1, "what is read comes first");
        assert!(
            h.processes.located().is_empty(),
            "locating comes after listing"
        );
        gate.open();
    };

    let (round, ()) = tokio::join!(h.app.guard_tick(), driver);

    round.unwrap();
    assert_eq!(h.store.writes(), 1, "one write for the whole round");
    let located = h.processes.located();
    assert_eq!(located.len(), 1);
    assert_eq!(
        located[0].0,
        vec![identity(500)],
        "only the heavy process is located"
    );
}

#[tokio::test]
async fn the_working_directories_are_asked_for_in_the_workspaces_lanectl_knows() {
    let h = guarded(GuardMode::Shadow);
    h.occupy("alpha", 600).await;
    h.processes.set_listing(vec![
        mine(600, Some(1), "cargo", &["build"]),
        mine(601, Some(1), "cargo", &["test"]),
        mine(602, Some(1), "vim", &[]),
    ]);
    let main = WorkspaceKey::new("/work/main").unwrap();
    h.processes
        .set_location(identity(600), Location::Within(main.clone()));
    h.processes.set_location(
        identity(601),
        Location::Within(WorkspaceKey::new("/work/other").unwrap()),
    );

    h.app.guard_tick().await.unwrap();

    let located = h.processes.located();
    assert_eq!(located[0].0, vec![identity(600), identity(601)]);
    assert_eq!(located[0].1, vec![main]);
    assert_eq!(
        states(&h),
        [(601, SightingState::Suspected { since: START })],
        "the lease of a holder with no process covers the build in its workspace and no other"
    );
}

#[tokio::test]
async fn a_build_outside_every_workspace_is_a_stray_even_with_a_lease_that_names_no_process() {
    let h = guarded(GuardMode::Shadow);
    h.occupy("alpha", 600).await;
    h.processes
        .set_listing(vec![mine(600, Some(1), "cargo", &["build"])]);
    h.processes.set_location(identity(600), Location::Outside);

    h.app.guard_tick().await.unwrap();

    assert_eq!(
        states(&h),
        [(600, SightingState::Suspected { since: START })]
    );
}

#[tokio::test]
async fn what_cannot_be_judged_is_never_followed() {
    let h = guarded(GuardMode::Shadow);
    let gradle = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
    h.processes.set_listing(vec![
        owned_by(ProcessOwner::Other, mine(500, Some(1), "cargo", &["build"])),
        unreadable(501, Some(1)),
        mine(502, Some(501), "cargo", &["build"]),
        mine(503, Some(1), "java", &[gradle]),
        mine(504, Some(1), "rust-analyzer", &[]),
        mine(505, Some(504), "cargo", &["check"]),
        mine(506, Some(1), "cargo", &["fmt"]),
        owned_by(
            ProcessOwner::Unreadable,
            mine(507, Some(1), "cargo", &["build"]),
        ),
    ]);

    for _ in 0..6 {
        tick(&h).await;
    }

    assert!(h.store.sightings().is_empty());
    assert!(h.store.watch_events().is_empty());
}

#[tokio::test]
async fn the_heavy_commands_of_a_recipe_are_the_ones_the_settings_name() {
    let pattern = ProcessPattern::new(vec!["sleep".into()], vec!["31".into()], Vec::new()).unwrap();
    let h = Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.timing.guard_tick = Some(TICK);
        args.recipes.insert(
            cargo(),
            PartialRecipe {
                heavy: Some(vec![pattern.clone()]),
                ..PartialRecipe::default()
            },
        );
    }));
    h.processes.set_listing(vec![
        mine(500, Some(1), "sleep", &["31"]),
        mine(501, Some(1), "sleep", &["32"]),
        mine(502, Some(1), "cargo", &["build"]),
    ]);

    h.app.guard_tick().await.unwrap();

    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: START })],
        "the list of the recipe was replaced, not added to"
    );
}

#[tokio::test]
async fn the_daemon_runs_the_guard_beside_its_slow_loop() {
    let h = guarded(GuardMode::Shadow);
    h.clock.set_auto(false);
    h.processes.set_listing(a_stray());
    let driver = async {
        until_sleeps(&h, 2).await;
        assert_eq!(
            h.store.sightings().len(),
            1,
            "the guard's round at the start"
        );
        for n in 3..=5 {
            h.clock.advance(TICK);
            until_sleeps(&h, n).await;
        }
        assert_eq!(
            states(&h),
            [(
                500,
                SightingState::Flagged {
                    at: at(15),
                    under: ActiveMode::Shadow,
                }
            )],
            "the guard's tick, not the daemon's, moved the time on"
        );
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    let sleeps = h.clock.sleeps();
    assert_eq!(sleeps.iter().filter(|s| **s == TICK).count(), 4);
    assert_eq!(sleeps.iter().filter(|s| **s == secs(60)).count(), 1);
}

#[tokio::test]
async fn a_round_of_the_guard_that_fails_does_not_end_the_daemon_and_the_next_one_works() {
    let h = guarded(GuardMode::Shadow);
    h.clock.set_auto(false);
    h.processes.set_listing(a_stray());
    // The start is the first write, the slow loop's round the second and the
    // guard's round at the start the third.
    h.store.fail_write(3, Failure::Busy);
    let driver = async {
        until_sleeps(&h, 2).await;
        assert!(
            h.store.sightings().is_empty(),
            "the failed round kept nothing"
        );
        h.clock.advance(TICK);
        until_sleeps(&h, 3).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: at(5) })]
    );
}

#[tokio::test]
async fn a_suspected_stray_left_by_an_earlier_daemon_is_confirmed_again_and_not_flagged_at_once() {
    let h = guarded(GuardMode::Shadow);
    h.clock.set_auto(false);
    h.clock.advance(secs(60));
    h.processes.set_listing(a_stray());
    h.store.plant_sighting(Sighting::from_parts(
        subject(500),
        START,
        SightingState::Suspected { since: START },
    ));
    let driver = async {
        until_sleeps(&h, 2).await;
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        states(&h),
        [(500, SightingState::Suspected { since: at(60) })],
        "the first round of this run starts the confirming time again"
    );
}

#[tokio::test]
async fn a_daemon_with_the_guard_off_ends_what_was_followed_and_does_not_sleep_for_the_guard() {
    let h = guarded(GuardMode::Off);
    h.clock.set_auto(false);
    h.store.plant_sighting(Sighting::from_parts(
        subject(501),
        at(0),
        SightingState::Flagged {
            at: at(15),
            under: ActiveMode::Shadow,
        },
    ));
    let driver = async {
        until_sleeps(&h, 1).await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            h.clock.sleeps(),
            vec![secs(60)],
            "only the slow loop sleeps"
        );
        h.signals.push(Signal::Terminate);
    };

    let (end, ()) = tokio::join!(h.app.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished);
    assert_eq!(
        states(&h),
        [(
            501,
            SightingState::Ended {
                at: START,
                end: SightingEnd::GuardOff
            }
        )]
    );
    assert_eq!(h.processes.list_calls(), 0);
}
