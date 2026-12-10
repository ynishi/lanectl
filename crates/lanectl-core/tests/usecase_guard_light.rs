//! A light command (a `cargo check`): the guard does not judge it and it makes
//! no sighting, and it is not one of the entries below a lease.
//!
//! The clock is moved by the test; the process table and the programs are
//! scripted, and nothing touches a file system.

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
use lanectl_core::domain::guard::{
    ActiveMode, CommandSummary, GuardMode, Origin, Place, Sighting, SightingEnd, SightingState,
    Subject,
};
use lanectl_core::domain::ids::{LeaseId, RecipeName};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const TICK: Span = Span::from_secs(5);

fn cargo() -> RecipeName {
    RecipeName::new("cargo").unwrap()
}

/// `n` seconds after the start of the clock.
fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

// ── the guard ──────────────────────────────────────────────────────────────

fn guarded(mode: GuardMode) -> Harness {
    Harness::with_settings(settings(|args| {
        args.timing.guard_tick = Some(TICK);
        args.guard.mode = Some(mode);
    }))
}

async fn tick(h: &Harness) {
    h.clock.advance(TICK);
    h.app.guard_tick().await.unwrap();
}

/// Runs rounds, a tick apart, for longer than the confirming time.
async fn rounds(h: &Harness) {
    h.app.guard_tick().await.unwrap();
    for _ in 0..4 {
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

#[tokio::test]
async fn a_light_command_is_never_judged_so_it_makes_no_sighting_and_no_event() {
    for mode in [GuardMode::Shadow, GuardMode::Enforce] {
        let h = guarded(mode);
        h.processes.set_listing(vec![
            mine(10, Some(1), "zsh", &[]),
            mine(500, Some(10), "cargo", &["check"]),
            mine(501, Some(10), "cargo", &["clippy", "--bin", "run"]),
            mine(502, Some(10), "cargo", &["check", "-p", "test"]),
        ]);

        rounds(&h).await;

        assert!(h.store.sightings().is_empty(), "{mode:?}");
        assert!(h.store.watch_events().is_empty(), "{mode:?}");
        assert!(
            h.stopper.calls().is_empty(),
            "{mode:?}: nothing is asked to stop"
        );
    }
}

#[tokio::test]
async fn a_heavy_command_beside_the_light_ones_is_still_a_stray() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(500, Some(10), "cargo", &["check"]),
        mine(501, Some(10), "cargo", &["build"]),
    ]);

    rounds(&h).await;

    let followed: Vec<u32> = h
        .store
        .sightings()
        .iter()
        .map(|sighting| sighting.process().pid())
        .collect();
    assert_eq!(followed, [501]);
}

#[tokio::test]
async fn a_cargo_build_whose_first_word_is_mistaken_is_light_and_not_a_stray() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        // `--foo` takes a value and is not one of cargo's `value_flags`, so the
        // first word is `x` and the command is not read as a `build`.
        mine(500, Some(10), "cargo", &["--foo", "x", "build"]),
        mine(501, Some(10), "cargo", &["--color", "always", "build"]),
    ]);

    rounds(&h).await;

    let followed: Vec<u32> = h
        .store
        .sightings()
        .iter()
        .map(|sighting| sighting.process().pid())
        .collect();
    assert_eq!(
        followed,
        [501],
        "the mistaken one is light, the one with a listed option is heavy"
    );
}

#[tokio::test]
async fn a_cargo_check_that_is_flagged_now_is_cleared_as_no_longer_judged() {
    let h = guarded(GuardMode::Shadow);
    let flagged = Sighting::from_parts(
        Subject {
            process: identity(505),
            recipe: cargo(),
            command: CommandSummary {
                program: "cargo".into(),
                args: vec!["check".into()],
            },
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        at(0),
        SightingState::Flagged {
            at: at(15),
            under: ActiveMode::Shadow,
        },
    );
    h.store.plant_sighting(flagged);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(505, Some(10), "cargo", &["check"]),
    ]);

    h.clock.advance(secs(20));
    h.app.guard_tick().await.unwrap();

    let sightings = h.store.sightings();
    assert_eq!(sightings.len(), 1);
    assert_eq!(
        sightings[0].state(),
        SightingState::Ended {
            at: at(20),
            end: SightingEnd::NoLongerJudged
        }
    );
    assert_eq!(
        h.store.watch_events(),
        vec![WatchEvent::StrayCleared {
            at: at(20),
            process: identity(505),
            reason: SightingEnd::NoLongerJudged,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        }]
    );
}

#[tokio::test]
async fn a_light_command_below_a_lease_is_not_an_entry_of_its_load() {
    let h = guarded(GuardMode::Shadow);
    let lease = hold(&h, "alpha", 10).await;
    let shell = mine(10, Some(1), "zsh", &[]);
    let rounds = [
        vec![
            shell.clone(),
            mine(11, Some(10), "cargo", &["test"]),
            mine(12, Some(10), "cargo", &["check"]),
        ],
        vec![
            shell.clone(),
            mine(11, Some(10), "cargo", &["test"]),
            mine(13, Some(10), "cargo", &["clippy"]),
        ],
        vec![shell, mine(14, Some(10), "cargo", &["check"])],
    ];
    for round in rounds {
        h.processes.set_listing(round);
        tick(&h).await;
    }

    let load = h.store.lease_load(lease).unwrap();
    assert_eq!(
        load.ticks_with_entries, 2,
        "the round of light ones only is not counted"
    );
    assert_eq!(
        load.ticks_shared, 0,
        "a light command is not a second entry"
    );
    assert_eq!(load.max_entries, 1);
    assert!(h.store.sightings().is_empty());
}
