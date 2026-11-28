//! `guard_tick` and what a cleaning runs: a heavy process below the process that
//! holds a hold in force is covered by the cleaning, in every mode, makes no
//! sighting and is never asked to stop; once the hold is over the same process
//! is judged like any other.
//!
//! The stopper is scripted and signals nothing. The clock is moved by the test;
//! a tick of the guard is `guard_tick`, called directly, with the listing of the
//! scripted process table set by the test.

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

use common::listing::{identity, mine};
use common::{EARLIER, Harness, START, acquire_request, secs, settings};
use lanectl_core::app::{AcquireHolder, AcquireReport, WaitMode};
use lanectl_core::domain::cleanup::WorkspaceGroup;
use lanectl_core::domain::guard::{
    ActiveMode, GuardMode, ProcessOwner, ProcessSeen, SightingState, StopKind,
};
use lanectl_core::domain::ids::{LeaseId, OwnerName, WorkspaceKey};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::{Cleaning, HoldDecision, Queue};
use lanectl_core::domain::time::{Span, Timestamp};

const TICK: Span = Span::from_secs(5);
/// The process that holds the hold: `lanectl clean`, or the daemon.
const HOLDER: u32 = 200;
/// The tool the cleaning runs, below the holder.
const TOOL: u32 = 201;
/// A heavy process that the tool started.
const BUILD: u32 = 300;
const WORKSPACE: &str = "/work/cleaned";

fn guarded(mode: GuardMode) -> Harness {
    Harness::with_settings(settings(|args| {
        args.timing.guard_tick = Some(TICK);
        args.guard.mode = Some(mode);
        args.guard.stop_grace = Some(secs(10));
    }))
}

fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

/// A hold of `WORKSPACE`, as the process `holder` takes it, ending `lasting`
/// seconds after the start of the clock.
fn a_hold(holder: ProcessIdentity, lasting: u64) -> Cleaning {
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let group = WorkspaceGroup::alone(WorkspaceKey::new(WORKSPACE).unwrap());
    let name = OwnerName::new("lanectl-clean").unwrap();
    match queue.hold_for_cleaning(group, name, holder, at(0), at(lasting)) {
        HoldDecision::Held(cleaning) => cleaning,
        HoldDecision::InUse(why) => panic!("not held: {why:?}"),
    }
}

/// A harness whose store holds a hold of the process `HOLDER`, which is
/// running.
fn cleaning(mode: GuardMode, lasting: u64) -> Harness {
    let h = guarded(mode);
    h.processes.set_present(HOLDER, EARLIER);
    h.store.plant_cleaning(a_hold(identity(HOLDER), lasting));
    h
}

/// The listing of a cleaning that runs a tool which started a build.
fn a_cleaning_with_a_build() -> Vec<ProcessSeen> {
    vec![
        mine(10, Some(1), "zsh", &[]),
        mine(HOLDER, Some(10), "lanectl", &["clean"]),
        mine(TOOL, Some(HOLDER), "sh", &["-c", "tool"]),
        mine(BUILD, Some(TOOL), "cargo", &["build"]),
    ]
}

fn states(h: &Harness) -> Vec<(u32, SightingState)> {
    h.store
        .sightings()
        .iter()
        .map(|sighting| (sighting.process().pid(), sighting.state()))
        .collect()
}

async fn tick(h: &Harness) {
    h.clock.advance(TICK);
    h.app.guard_tick().await.unwrap();
}

/// Runs `rounds` rounds, a tick apart, after one at the current time.
async fn rounds(h: &Harness, rounds: u32) {
    h.app.guard_tick().await.unwrap();
    for _ in 0..rounds {
        tick(h).await;
    }
}

fn nothing_was_seen_or_asked(h: &Harness) {
    assert!(h.store.sightings().is_empty(), "{:?}", h.store.sightings());
    assert!(h.store.watch_events().is_empty());
    assert!(h.stopper.calls().is_empty());
}

#[tokio::test]
async fn a_heavy_process_below_the_holder_is_covered_in_the_mode_shadow() {
    let h = cleaning(GuardMode::Shadow, 100_000);
    h.processes.set_listing(a_cleaning_with_a_build());

    rounds(&h, 20).await;

    nothing_was_seen_or_asked(&h);
}

#[tokio::test]
async fn a_heavy_process_below_the_holder_is_never_asked_to_stop_in_the_mode_enforce() {
    let h = cleaning(GuardMode::Enforce, 100_000);
    h.processes.set_listing(a_cleaning_with_a_build());

    rounds(&h, 40).await;

    nothing_was_seen_or_asked(&h);
}

#[tokio::test]
async fn the_cover_does_not_depend_on_what_the_guard_could_read_of_the_process() {
    let h = cleaning(GuardMode::Enforce, 100_000);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(HOLDER, Some(10), "lanectl", &["clean"]),
        common::listing::unreadable(TOOL, Some(HOLDER)),
        common::listing::owned_by(
            ProcessOwner::Other,
            mine(BUILD, Some(TOOL), "cargo", &["test"]),
        ),
    ]);

    rounds(&h, 10).await;

    nothing_was_seen_or_asked(&h);
}

#[tokio::test]
async fn the_cover_is_in_no_lease_load_and_status_shows_nothing_for_it() {
    let h = cleaning(GuardMode::Shadow, 100_000);
    h.processes.set_present(10, EARLIER);
    let lease = take_a_lease(&h, "alpha", 10).await;
    let mut listing = a_cleaning_with_a_build();
    h.processes.set_listing(listing.clone());
    rounds(&h, 3).await;
    assert_eq!(
        h.store.lease_load(lease),
        None,
        "a cleaning's build is not below the lease"
    );

    // A build below the lease holder is counted, the cleaning's is not.
    listing.push(mine(11, Some(10), "cargo", &["test"]));
    h.processes.set_listing(listing);
    rounds(&h, 3).await;
    let load = h.store.lease_load(lease).unwrap();
    assert_eq!(load.max_entries, 1);
    assert_eq!(load.ticks_with_entries, 4);

    let status = h.app.status().await.unwrap().guard;
    assert!(status.strays.is_empty() && status.recently_cleared.is_empty());
    assert_eq!(status.loads.len(), 1);
    assert_eq!(status.loads[0].lease, lease);
    assert!(h.store.sightings().is_empty());
}

#[tokio::test]
async fn a_process_that_is_not_below_the_holder_is_a_stray_while_a_hold_exists() {
    for mode in [GuardMode::Shadow, GuardMode::Enforce] {
        let h = cleaning(mode, 100_000);
        let mut listing = a_cleaning_with_a_build();
        listing.push(mine(400, Some(10), "cargo", &["build"]));
        h.processes.set_listing(listing);

        rounds(&h, 3).await;

        let active = if mode == GuardMode::Enforce {
            ActiveMode::Enforce
        } else {
            ActiveMode::Shadow
        };
        assert_eq!(
            states(&h),
            [(
                400,
                SightingState::Flagged {
                    at: at(15),
                    under: active
                }
            )],
            "only the process outside the cleaning is followed ({mode:?})"
        );
    }
}

#[tokio::test]
async fn once_the_hold_is_released_the_same_process_is_a_stray_and_is_then_asked_to_stop() {
    let h = cleaning(GuardMode::Enforce, 100_000);
    h.processes.set_listing(a_cleaning_with_a_build());
    rounds(&h, 10).await;
    nothing_was_seen_or_asked(&h);

    // The cleaning is done: its holder is gone, and the build it left runs on.
    h.processes.set_absent(HOLDER);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(TOOL, Some(1), "sh", &["-c", "tool"]),
        mine(BUILD, Some(TOOL), "cargo", &["build"]),
    ]);
    h.app.guard_tick().await.unwrap();
    assert!(
        h.store.cleanings().is_empty(),
        "the round's reap ended the hold"
    );
    assert_eq!(
        states(&h),
        [(BUILD, SightingState::Suspected { since: at(50) })],
        "it is a stray as any other: suspected first"
    );
    for _ in 0..3 {
        tick(&h).await;
    }
    tick(&h).await;
    assert_eq!(
        h.stopper.asked(),
        [(identity(BUILD), StopKind::Graceful)],
        "and asked to stop, as any other stray under enforce"
    );
}

#[tokio::test]
async fn a_hold_whose_time_is_up_covers_nothing_although_its_holder_lives() {
    let h = cleaning(GuardMode::Shadow, 30);
    h.processes.set_listing(a_cleaning_with_a_build());

    rounds(&h, 5).await;
    nothing_was_seen_or_asked(&h);
    assert_eq!(h.store.cleanings().len(), 1);

    // The 30 seconds of the hold have passed (the clock stands at 25 s).
    tick(&h).await;
    tick(&h).await;

    assert!(h.store.cleanings().is_empty());
    let followed = states(&h);
    assert_eq!(followed.len(), 1);
    assert_eq!(followed[0].0, BUILD);
}

#[tokio::test]
async fn a_hold_whose_holder_is_gone_or_replaced_covers_nothing() {
    for replaced in [false, true] {
        let h = cleaning(GuardMode::Shadow, 100_000);
        if replaced {
            // Another process has the holder's pid now.
            h.processes
                .set_present(HOLDER, EARLIER.saturating_add(secs(1)));
        } else {
            h.processes.set_absent(HOLDER);
        }
        // The listing still shows the processes, as a table read a moment
        // before the holder ended would.
        h.processes.set_listing(a_cleaning_with_a_build());

        h.app.guard_tick().await.unwrap();

        assert!(h.store.cleanings().is_empty(), "replaced: {replaced}");
        assert_eq!(
            states(&h),
            [(BUILD, SightingState::Suspected { since: at(0) })],
            "replaced: {replaced}"
        );
    }
}

#[tokio::test]
async fn a_process_that_took_the_pid_of_the_holder_does_not_cover_what_is_below_it() {
    let h = cleaning(GuardMode::Shadow, 100_000);
    let mut reused = mine(HOLDER, Some(10), "lanectl", &["clean"]);
    reused.identity = ProcessIdentity::new(HOLDER, EARLIER.saturating_add(secs(7)));
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        reused,
        mine(BUILD, Some(HOLDER), "cargo", &["build"]),
    ]);

    rounds(&h, 1).await;

    assert_eq!(
        states(&h),
        [(BUILD, SightingState::Suspected { since: at(0) })]
    );
}

async fn take_a_lease(h: &Harness, name: &str, pid: u32) -> LeaseId {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}
