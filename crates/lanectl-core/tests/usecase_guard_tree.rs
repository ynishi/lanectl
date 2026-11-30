//! `guard_tick` with the scope `tree`: what runs below a stray is followed as
//! strays of their own, confirmed with the stray, asked to stop in the same
//! way, and followed on when their parent is gone and the stray was asked.
//!
//! The stopper is scripted and signals nothing; the clock is moved by the test;
//! a round is `guard_tick`, called directly, with the listing set by the test.
//! Every test counts what the round recorded where the number is not obvious,
//! because a build can have many processes below it and each one is a sighting
//! and the events of one.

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
use common::{
    EARLIER, Harness, START, acquire_request, leave_waiting, run_request, secs, settings,
};
use lanectl_core::app::{AcquireHolder, AcquireReport, WaitMode};
use lanectl_core::domain::guard::{
    ActiveMode, GuardMode, NoPlace, Origin, Place, ProcessSeen, Sighting, SightingEnd,
    SightingState, StopKind, StopOutcome, StopScope, Whereabouts,
};
use lanectl_core::domain::ids::LeaseId;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::{Span, Timestamp};

const TICK: Span = Span::from_secs(5);
const ROOT: u32 = 500;
const SH: u32 = 501;
const RUSTC: u32 = 502;
const SLEEP: u32 = 503;

fn guarded(mode: GuardMode, scope: StopScope) -> Harness {
    Harness::with_settings(configured(mode, scope))
}

fn configured(mode: GuardMode, scope: StopScope) -> lanectl_core::app::SourcedSettings {
    settings(|args| {
        args.timing.guard_tick = Some(TICK);
        args.guard.mode = Some(mode);
        args.guard.stop_grace = Some(secs(10));
        args.guard.stop_scope = Some(scope);
    })
}

fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

/// A build below a shell nobody holds (500), a shell it runs (501) that runs a
/// compiler (502), and a sleep it runs (503).
fn a_tree() -> Vec<ProcessSeen> {
    vec![
        mine(10, Some(1), "zsh", &[]),
        mine(ROOT, Some(10), "cargo", &["build"]),
        mine(SH, Some(ROOT), "sh", &[]),
        mine(RUSTC, Some(SH), "rustc", &[]),
        mine(SLEEP, Some(ROOT), "sleep", &["60"]),
    ]
}

fn nothing() -> Vec<ProcessSeen> {
    vec![mine(10, Some(1), "zsh", &[])]
}

fn root() -> ProcessIdentity {
    identity(ROOT)
}

fn below_the_root() -> Origin {
    Origin::Below {
        root: root(),
        since: at(0),
    }
}

fn not_read() -> Place {
    Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead))
}

/// Every sighting the store holds, by pid.
fn sightings(h: &Harness) -> Vec<Sighting> {
    let mut all = h.store.sightings();
    all.sort_by_key(|sighting| (sighting.process().pid(), sighting.began_at()));
    all
}

fn states(h: &Harness) -> Vec<(u32, SightingState)> {
    sightings(h)
        .iter()
        .map(|sighting| (sighting.process().pid(), sighting.state()))
        .collect()
}

fn state_of(h: &Harness, pid: u32) -> SightingState {
    let found: Vec<_> = sightings(h)
        .into_iter()
        .filter(|sighting| sighting.process().pid() == pid)
        .collect();
    assert_eq!(found.len(), 1, "one sighting of {pid}: {found:?}");
    found[0].state()
}

fn kinds(h: &Harness) -> Vec<&'static str> {
    h.store
        .watch_events()
        .iter()
        .map(|event| event.kind().name())
        .collect()
}

fn count(kinds: &[&'static str], kind: &str) -> usize {
    kinds.iter().filter(|k| **k == kind).count()
}

async fn tick(h: &Harness) {
    h.clock.advance(TICK);
    h.app.guard_tick().await.unwrap();
}

/// Rounds from the current time to 15 s later: the build and what is below it
/// are flagged at the last.
async fn until_flagged(h: &Harness) {
    h.app.guard_tick().await.unwrap();
    for _ in 0..3 {
        tick(h).await;
    }
}

fn flagged(mode: ActiveMode, when: u64) -> SightingState {
    SightingState::Flagged {
        at: at(when),
        under: mode,
    }
}

fn terminating(when: u64) -> SightingState {
    SightingState::Terminating { asked_at: at(when) }
}

fn ended(end: SightingEnd, when: u64) -> SightingState {
    SightingState::Ended { at: at(when), end }
}

fn graceful(pid: u32) -> (ProcessIdentity, StopKind) {
    (identity(pid), StopKind::Graceful)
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
async fn with_the_scope_process_only_the_build_is_followed_and_asked() {
    let h = guarded(GuardMode::Enforce, StopScope::Process);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;
    tick(&h).await;

    assert_eq!(states(&h), [(ROOT, terminating(20))]);
    assert_eq!(h.stopper.asked(), [graceful(ROOT)]);
}

#[tokio::test]
async fn with_the_scope_tree_in_shadow_what_is_below_the_build_is_flagged_with_it_and_nothing_is_asked()
 {
    let h = guarded(GuardMode::Shadow, StopScope::Tree);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;
    for _ in 0..6 {
        tick(&h).await;
    }

    let shadow = flagged(ActiveMode::Shadow, 15);
    assert_eq!(
        states(&h),
        [
            (ROOT, shadow),
            (SH, shadow),
            (RUSTC, shadow),
            (SLEEP, shadow)
        ],
        "every process below the build is flagged in the round the build is"
    );
    let all = sightings(&h);
    assert_eq!(all[0].origin(), Origin::Itself);
    for below in &all[1..] {
        assert_eq!(
            below.origin(),
            below_the_root(),
            "pid {}",
            below.process().pid()
        );
        assert_eq!(below.place(), &not_read());
        assert_eq!(below.recipe().as_str(), "cargo", "the recipe of the build");
    }
    assert_eq!(all[2].command().program, "rustc", "its own command");
    assert!(h.stopper.calls().is_empty());

    let status = h.status().await.unwrap().guard;
    assert_eq!(status.strays.len(), 4, "status lists them");
    assert_eq!(
        kinds(&h),
        ["stray_seen", "stray_seen", "stray_seen", "stray_seen"],
        "one event of each"
    );
}

#[tokio::test]
async fn with_the_scope_tree_in_enforce_each_process_is_asked_once_in_the_round_and_each_is_recorded_as_stopped()
 {
    let h = guarded(GuardMode::Enforce, StopScope::Tree);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;
    assert!(h.stopper.calls().is_empty(), "flagged, not yet asked");
    tick(&h).await;

    assert_eq!(
        h.stopper.asked(),
        [
            graceful(ROOT),
            graceful(SH),
            graceful(RUSTC),
            graceful(SLEEP)
        ],
        "one process at a time, in the order of the listing; no group, no ancestor"
    );
    for pid in [ROOT, SH, RUSTC, SLEEP] {
        assert_eq!(state_of(&h, pid), terminating(20), "{pid}");
    }

    h.processes.set_listing(nothing());
    tick(&h).await;

    let stopped = ended(
        SightingEnd::Stopped {
            by: StopKind::Graceful,
        },
        25,
    );
    assert_eq!(
        states(&h),
        [
            (ROOT, stopped),
            (SH, stopped),
            (RUSTC, stopped),
            (SLEEP, stopped)
        ]
    );
    // What the round recorded: four sightings, and three events of each kind.
    let kinds = kinds(&h);
    assert_eq!(h.store.sightings().len(), 4);
    assert_eq!(kinds.len(), 12, "{kinds:?}");
    assert_eq!(count(&kinds, "stray_seen"), 4);
    assert_eq!(count(&kinds, "stop_asked"), 4);
    assert_eq!(count(&kinds, "process_stopped"), 4);
    assert_eq!(h.stopper.calls().len(), 4, "nothing was asked twice");
}

#[tokio::test]
async fn the_events_of_a_process_below_the_build_carry_the_build_it_is_below() {
    let h = guarded(GuardMode::Enforce, StopScope::Tree);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;
    tick(&h).await;
    h.processes.set_listing(nothing());
    tick(&h).await;

    let events = h.store.watch_events();
    assert_eq!(events.len(), 12);
    for event in &events {
        let pid = match event {
            lanectl_core::domain::watch::WatchEvent::StraySeen { process, .. }
            | lanectl_core::domain::watch::WatchEvent::StopAsked { process, .. }
            | lanectl_core::domain::watch::WatchEvent::ProcessStopped { process, .. } => {
                process.pid()
            }
            other => panic!("not an event of the guard: {other:?}"),
        };
        let want = if pid == ROOT {
            Origin::Itself
        } else {
            below_the_root()
        };
        assert_eq!(
            event.origin(),
            Some(want),
            "{} of {pid}",
            event.kind().name()
        );
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| event.origin() == Some(Origin::Itself))
            .count(),
        3,
        "the build's own three events"
    );
}

#[tokio::test]
async fn a_process_that_starts_below_a_build_that_is_being_stopped_is_confirmed_with_the_build() {
    let h = guarded(GuardMode::Enforce, StopScope::Tree);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;
    tick(&h).await; // 20: the build and what is below it are asked
    tick(&h).await; // 25
    let mut later = a_tree();
    later.push(mine(504, Some(SH), "sleep", &["90"]));
    h.processes.set_listing(later);

    tick(&h).await; // 30: seen for the first time
    assert_eq!(
        state_of(&h, 504),
        SightingState::Suspected { since: at(0) },
        "counted from when the build was first suspected, not from now"
    );
    assert!(
        h.stopper
            .asked()
            .iter()
            .all(|(process, _)| *process != identity(504))
    );

    tick(&h).await; // 35: a round later, it is confirmed
    assert_eq!(state_of(&h, 504), flagged(ActiveMode::Enforce, 35));

    tick(&h).await; // 40: and asked, gently
    assert_eq!(state_of(&h, 504), terminating(40));
    let to_504: Vec<_> = h
        .stopper
        .asked()
        .into_iter()
        .filter(|(process, _)| *process == identity(504))
        .collect();
    assert_eq!(to_504, [graceful(504)]);
}

#[tokio::test]
async fn a_process_whose_parent_is_gone_is_followed_and_asked_because_its_build_was_asked() {
    let h = guarded(GuardMode::Enforce, StopScope::Tree);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(ROOT, Some(10), "cargo", &["build"]),
        mine(SH, Some(ROOT), "sh", &[]),
    ]);
    until_flagged(&h).await;
    tick(&h).await; // 20: the build and its shell are asked
    assert_eq!(state_of(&h, ROOT), terminating(20));

    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(ROOT, Some(10), "cargo", &["build"]),
        mine(SH, Some(ROOT), "sh", &[]),
        mine(504, Some(SH), "sleep", &["90"]),
    ]);
    tick(&h).await; // 25: the sleep is seen below the shell
    assert_eq!(state_of(&h, 504), SightingState::Suspected { since: at(0) });

    // The build and the shell end, and the sleep is below the init process now.
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(504, Some(1), "sleep", &["90"]),
    ]);
    tick(&h).await; // 30
    assert_eq!(
        state_of(&h, 504),
        flagged(ActiveMode::Enforce, 30),
        "still followed: the build it was below was being asked when it ended"
    );
    assert_eq!(
        state_of(&h, ROOT),
        ended(
            SightingEnd::Stopped {
                by: StopKind::Graceful
            },
            30
        )
    );

    tick(&h).await; // 35
    assert_eq!(state_of(&h, 504), terminating(35));
    assert!(h.stopper.asked().contains(&graceful(504)));
    tick(&h).await; // 40
    tick(&h).await; // 45: the grace has passed, and it is still there
    assert!(
        h.stopper
            .asked()
            .contains(&(identity(504), StopKind::Forced)),
        "an orphan that was itself asked is asked as any other, whatever time has passed"
    );
}

#[tokio::test]
async fn a_process_whose_parent_is_gone_is_not_followed_when_its_build_was_never_asked() {
    let h = guarded(GuardMode::Enforce, StopScope::Tree);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;

    // The build ends by itself before it is asked; its shell and what is below
    // it are left, below the init process.
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(SH, Some(1), "sh", &[]),
        mine(RUSTC, Some(SH), "rustc", &[]),
    ]);
    tick(&h).await; // 20

    assert!(h.stopper.calls().is_empty(), "nothing was asked of anyone");
    assert_eq!(
        state_of(&h, ROOT),
        ended(SightingEnd::ExitedItself, 20),
        "it ended by itself"
    );
    for pid in [SH, RUSTC] {
        assert_eq!(
            state_of(&h, pid),
            ended(SightingEnd::NoLongerJudged, 20),
            "{pid}: no longer below a stray, and not one on its own"
        );
    }
    assert_eq!(
        state_of(&h, SLEEP),
        ended(SightingEnd::ExitedItself, 20),
        "the sleep is not in the listing: it ended too"
    );
}

#[tokio::test]
async fn an_orphan_that_could_not_be_asked_is_followed_for_the_tracking_limit_and_then_ends_as_no_longer_judged()
 {
    let h = guarded(GuardMode::Enforce, StopScope::Tree);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(ROOT, Some(10), "cargo", &["build"]),
        mine(504, Some(ROOT), "sleep", &["90"]),
    ]);
    h.stopper.answer_for(identity(504), StopOutcome::Denied);
    until_flagged(&h).await;
    tick(&h).await; // 20: the build is asked, and the sleep is refused
    assert!(matches!(state_of(&h, 504), SightingState::Refused { .. }));

    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(504, Some(1), "sleep", &["90"]),
    ]);
    tick(&h).await; // 25: the build is gone
    assert_eq!(
        state_of(&h, ROOT),
        ended(
            SightingEnd::Stopped {
                by: StopKind::Graceful
            },
            25
        )
    );
    // The limit is twice the confirming time and twice the grace: 50 s.
    for now in (30..=75).step_by(5) {
        tick(&h).await;
        assert!(
            matches!(state_of(&h, 504), SightingState::Refused { .. }),
            "at {now} s it is still followed"
        );
    }
    tick(&h).await; // 80
    assert_eq!(
        state_of(&h, 504),
        ended(SightingEnd::NoLongerJudged, 80),
        "past the limit, with a build that was asked a while ago"
    );
}

#[tokio::test]
async fn what_is_below_a_holder_of_a_lease_is_not_entered() {
    let h = guarded(GuardMode::Shadow, StopScope::Tree);
    hold(&h, "agent", SH).await;
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;

    let shadow = flagged(ActiveMode::Shadow, 15);
    assert_eq!(
        states(&h),
        [(ROOT, shadow), (SLEEP, shadow)],
        "the shell holds a lease, so it and the compiler below it are covered by it"
    );
}

#[tokio::test]
async fn a_process_that_a_waiting_job_belongs_to_is_not_entered_and_neither_is_what_is_below_it() {
    let lanectl = 100;
    let listing = vec![
        mine(10, Some(1), "zsh", &[]),
        mine(ROOT, Some(10), "cargo", &["build"]),
        mine(
            lanectl,
            Some(ROOT),
            "lanectl",
            &["run", "--", "cargo", "build"],
        ),
        mine(101, Some(lanectl), "sleep", &["60"]),
        mine(SLEEP, Some(ROOT), "sleep", &["60"]),
    ];
    let shadow = flagged(ActiveMode::Shadow, 15);

    // Without the waiting job the process is one more below the build.
    let control = guarded(GuardMode::Shadow, StopScope::Tree);
    control.processes.set_listing(listing.clone());
    until_flagged(&control).await;
    assert_eq!(
        states(&control),
        [
            (lanectl, shadow),
            (101, shadow),
            (ROOT, shadow),
            (SLEEP, shadow)
        ]
    );

    // The one slot is held by another process, so this one's job waits, with
    // process 100 (lanectl itself) as its owner.
    let h = guarded(GuardMode::Shadow, StopScope::Tree);
    h.another_process(200).occupy("alpha", 600).await;
    leave_waiting(&h, run_request("cargo", &["build"])).await;
    h.processes.set_listing(listing);
    until_flagged(&h).await;

    assert_eq!(
        states(&h),
        [(ROOT, shadow), (SLEEP, shadow)],
        "the process of the waiting job and what is below it are left out"
    );
}

#[tokio::test]
async fn when_a_lease_covers_the_build_the_whole_tree_stops_being_followed() {
    let h = guarded(GuardMode::Shadow, StopScope::Tree);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;
    assert_eq!(sightings(&h).len(), 4);

    hold(&h, "agent", 10).await;
    tick(&h).await;

    assert_eq!(
        states(&h),
        [
            (ROOT, ended(SightingEnd::CoveredLater, 20)),
            (SH, ended(SightingEnd::NoLongerJudged, 20)),
            (RUSTC, ended(SightingEnd::NoLongerJudged, 20)),
            (SLEEP, ended(SightingEnd::NoLongerJudged, 20)),
        ]
    );
    let kinds = kinds(&h);
    assert_eq!(count(&kinds, "stray_cleared"), 4, "{kinds:?}");
}

#[tokio::test]
async fn going_back_to_the_scope_process_ends_what_was_followed_below_a_build_as_no_longer_judged()
{
    let tree = guarded(GuardMode::Enforce, StopScope::Tree);
    tree.processes.set_listing(a_tree());
    until_flagged(&tree).await;
    tick(&tree).await; // 20: all four asked
    assert_eq!(tree.stopper.asked().len(), 4);

    let process =
        tree.another_process_with(101, configured(GuardMode::Enforce, StopScope::Process));
    process.processes.set_listing(a_tree());
    tick(&process).await; // 25

    assert_eq!(
        state_of(&process, ROOT),
        terminating(20),
        "the build goes on as it was"
    );
    for pid in [SH, RUSTC, SLEEP] {
        assert_eq!(
            state_of(&process, pid),
            ended(SightingEnd::NoLongerJudged, 25),
            "{pid}: asked, and ended as no longer judged all the same"
        );
    }
    assert!(process.stopper.calls().is_empty());
    let kinds = kinds(&process);
    assert_eq!(count(&kinds, "stray_cleared"), 3, "{kinds:?}");
}

#[tokio::test]
async fn a_change_to_shadow_confirms_a_build_and_what_is_below_it_again() {
    let enforcing = guarded(GuardMode::Enforce, StopScope::Tree);
    enforcing.processes.set_listing(a_tree());
    until_flagged(&enforcing).await;
    tick(&enforcing).await; // 20

    let shadow =
        enforcing.another_process_with(101, configured(GuardMode::Shadow, StopScope::Tree));
    shadow.processes.set_listing(a_tree());
    tick(&shadow).await; // 25

    let again = SightingState::Suspected { since: at(25) };
    assert_eq!(
        states(&shadow),
        [(ROOT, again), (SH, again), (RUSTC, again), (SLEEP, again)],
        "what was decided under enforce is not acted on under shadow, below a build or not"
    );
    assert_eq!(sightings(&shadow)[1].origin(), below_the_root());
    assert!(shadow.stopper.calls().is_empty());
}

#[tokio::test]
async fn with_the_guard_off_what_is_below_a_build_ends_with_it() {
    let tree = guarded(GuardMode::Shadow, StopScope::Tree);
    tree.processes.set_listing(a_tree());
    until_flagged(&tree).await;

    let off = tree.another_process_with(101, configured(GuardMode::Off, StopScope::Tree));
    tick(&off).await;

    let off_at_20 = ended(SightingEnd::GuardOff, 20);
    assert_eq!(
        states(&off),
        [
            (ROOT, off_at_20),
            (SH, off_at_20),
            (RUSTC, off_at_20),
            (SLEEP, off_at_20)
        ]
    );
}

#[tokio::test]
async fn a_listing_that_cannot_be_read_leaves_what_is_below_a_build_as_it_was() {
    let h = guarded(GuardMode::Shadow, StopScope::Tree);
    h.processes.set_listing(a_tree());
    until_flagged(&h).await;
    let before = states(&h);

    h.processes.fail_listing();
    tick(&h).await;

    assert_eq!(states(&h), before);
}

#[tokio::test]
async fn the_number_of_records_of_a_tree_is_one_sighting_and_three_events_for_each_process() {
    // Counted so that a build with many processes is seen to cost what it costs:
    // each process below the build is a sighting and the events of one.
    let h = guarded(GuardMode::Enforce, StopScope::Tree);
    let mut listing = a_tree();
    for n in 0..20_u32 {
        listing.push(mine(600 + n, Some(SH), "sleep", &["60"]));
    }
    let processes = listing.len() - 1; // the shell nobody holds is not a stray
    h.processes.set_listing(listing);
    until_flagged(&h).await;
    tick(&h).await;
    h.processes.set_listing(nothing());
    tick(&h).await;

    assert_eq!(h.store.sightings().len(), processes);
    let kinds = kinds(&h);
    assert_eq!(kinds.len(), 3 * processes, "{kinds:?}");
    assert!(
        h.store.sightings().len() < 100,
        "a build of {processes} processes is that many sightings"
    );
}
