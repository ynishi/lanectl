//! `guard_tick` in the mode `enforce`: when a build outside a lease is asked to
//! stop, how, what each answer makes of it, and everything that must keep the
//! stopper from being called.
//!
//! The stopper is scripted and signals nothing. The clock is moved by the
//! test; a tick of the guard is `guard_tick`, called directly, with the
//! listing of the scripted process table set by the test.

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

use common::listing::{identity, mine, owned_by};
use common::{EARLIER, Harness, START, acquire_request, secs, settings};
use lanectl_core::app::{AcquireHolder, AcquireReport, WaitMode};
use lanectl_core::domain::guard::{
    ActiveMode, CommandSummary, GuardMode, Location, Origin, Place, ProcessOwner, ProcessSeen,
    Sighting, SightingEnd, SightingState, StopKind, StopOutcome, Stopping, Subject,
};
use lanectl_core::domain::ids::{LeaseId, RecipeName};
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const TICK: Span = Span::from_secs(5);
const STRAY: u32 = 500;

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

fn a_stray() -> Vec<ProcessSeen> {
    vec![
        mine(10, Some(1), "zsh", &[]),
        mine(STRAY, Some(10), "cargo", &["build"]),
    ]
}

fn no_stray() -> Vec<ProcessSeen> {
    vec![mine(10, Some(1), "zsh", &[])]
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

/// Runs rounds, a tick apart, from the current time until the process has
/// been a stray for the confirming time (15 s): it is flagged at the last.
async fn until_flagged(h: &Harness) {
    h.app.guard_tick().await.unwrap();
    for _ in 0..3 {
        tick(h).await;
    }
}

fn flagged_under(mode: ActiveMode, when: u64) -> SightingState {
    SightingState::Flagged {
        at: at(when),
        under: mode,
    }
}

fn subject() -> Subject {
    Subject {
        process: identity(STRAY),
        recipe: RecipeName::new("cargo").unwrap(),
        command: CommandSummary {
            program: "cargo".into(),
            args: vec!["build".into()],
        },
        place: Place::NotRecorded,
        origin: Origin::Itself,
    }
}

/// Where the scripted process table finds a build it was not told to place.
fn found_outside() -> Place {
    common::process::place_of(&Location::Outside)
}

fn planted(began: u64, state: SightingState) -> Sighting {
    Sighting::from_parts(subject(), at(began), state)
}

async fn hold(h: &Harness, name: &str, pid: u32) -> LeaseId {
    h.processes.set_present(pid, EARLIER);
    let request = acquire_request(name, AcquireHolder::Process { pid }, WaitMode::No);
    match h.app.acquire(request).await.unwrap() {
        AcquireReport::Granted { lease } => lease,
        other => panic!("not granted: {other:?}"),
    }
}

fn asked(kind: StopKind) -> Vec<(ProcessIdentity, StopKind)> {
    vec![(identity(STRAY), kind)]
}

#[tokio::test]
async fn in_the_mode_shadow_the_stopper_is_never_called_however_long_a_stray_stays() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    for _ in 0..40 {
        tick(&h).await;
    }
    assert_eq!(states(&h), [(STRAY, flagged_under(ActiveMode::Shadow, 15))]);
    assert!(h.stopper.calls().is_empty());
}

#[tokio::test]
async fn in_the_mode_shadow_a_stop_pending_that_was_left_is_not_sent_from_the_store_and_is_suspected_again()
 {
    for pending in [StopKind::Graceful, StopKind::Forced] {
        let h = guarded(GuardMode::Shadow);
        h.processes.set_listing(a_stray());
        h.store
            .plant_sighting(planted(0, SightingState::StopPending { kind: pending }));
        tick(&h).await;
        assert_eq!(
            states(&h),
            [(STRAY, SightingState::Suspected { since: at(5) })],
            "{pending:?}: decided under enforce, not acted on under shadow"
        );
        for _ in 0..6 {
            tick(&h).await;
        }
        assert!(h.stopper.calls().is_empty(), "{pending:?}");
        assert_eq!(
            states(&h),
            [(STRAY, flagged_under(ActiveMode::Shadow, 20))],
            "{pending:?}: confirmed again as a finding, and nothing more"
        );
        let status = h.app.status().await.unwrap().guard;
        assert!(
            status.strays.iter().all(|stray| stray.stopping().is_none()),
            "{pending:?}: status no longer says it is to be asked"
        );
    }
}

#[tokio::test]
async fn a_switch_from_enforce_to_shadow_and_back_never_sends_on_what_was_decided_before() {
    let enforcing = guarded(GuardMode::Enforce);
    enforcing.processes.set_listing(a_stray());
    until_flagged(&enforcing).await;
    tick(&enforcing).await;
    assert_eq!(enforcing.stopper.asked(), asked(StopKind::Graceful));
    assert_eq!(
        states(&enforcing),
        [(STRAY, SightingState::Terminating { asked_at: at(20) })]
    );

    // A round under shadow reads the build as a stray: it is suspected again,
    // and `status` does not say it is being asked.
    let shadow = enforcing.another_process_with(
        101,
        settings(|args| {
            args.timing.guard_tick = Some(TICK);
            args.guard.mode = Some(GuardMode::Shadow);
            args.guard.stop_grace = Some(secs(10));
        }),
    );
    shadow.processes.set_listing(a_stray());
    tick(&shadow).await;
    assert_eq!(
        states(&shadow),
        [(STRAY, SightingState::Suspected { since: at(25) })]
    );
    let status = shadow.app.status().await.unwrap().guard;
    assert!(status.strays.is_empty(), "suspected is not yet a finding");
    assert!(shadow.stopper.calls().is_empty());

    // Back under enforce, with the grace of the first request long past: the
    // next round sends nothing, and nothing is sent until the confirming time
    // (15 s, counted from the round that suspected it again) has passed.
    tick(&enforcing).await;
    assert_eq!(enforcing.stopper.calls().len(), 1, "the next round");
    assert_eq!(
        states(&enforcing),
        [(STRAY, SightingState::Suspected { since: at(25) })]
    );
    for _ in 0..2 {
        tick(&enforcing).await;
    }
    assert_eq!(
        states(&enforcing),
        [(STRAY, flagged_under(ActiveMode::Enforce, 40))]
    );
    assert_eq!(enforcing.stopper.calls().len(), 1, "flagged, not yet asked");

    // Then it is asked, gently first and not with the kill that the first
    // request's grace had earned.
    tick(&enforcing).await;
    assert_eq!(
        enforcing.stopper.asked(),
        [
            (identity(STRAY), StopKind::Graceful),
            (identity(STRAY), StopKind::Graceful)
        ]
    );
    assert_eq!(
        states(&enforcing),
        [(STRAY, SightingState::Terminating { asked_at: at(45) })]
    );
}

#[tokio::test]
async fn with_the_guard_off_the_stopper_is_never_called_and_a_stop_pending_ends() {
    let h = guarded(GuardMode::Off);
    h.processes.set_listing(a_stray());
    h.store.plant_sighting(planted(
        0,
        SightingState::StopPending {
            kind: StopKind::Graceful,
        },
    ));
    for _ in 0..6 {
        tick(&h).await;
    }
    assert!(h.stopper.calls().is_empty());
    assert_eq!(h.processes.list_calls(), 0, "the table is not read");
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::GuardOff,
            ..
        }
    ));
}

#[tokio::test]
async fn a_stray_is_flagged_first_asked_gently_after_that_and_forced_after_the_grace() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());

    until_flagged(&h).await;
    assert_eq!(
        states(&h),
        [(STRAY, flagged_under(ActiveMode::Enforce, 15))]
    );
    assert!(h.stopper.calls().is_empty(), "flagged, not yet asked");

    // The round after the flagging decides, stores, asks, and stores the answer.
    tick(&h).await;
    assert_eq!(h.stopper.asked(), asked(StopKind::Graceful));
    assert_eq!(
        h.stopper.calls()[0].stored,
        Some(SightingState::StopPending {
            kind: StopKind::Graceful
        }),
        "the decision was stored before anything was sent"
    );
    assert_eq!(
        states(&h),
        [(STRAY, SightingState::Terminating { asked_at: at(20) })]
    );

    // The grace is 10 s: nothing is sent while it runs.
    tick(&h).await;
    assert_eq!(h.stopper.calls().len(), 1, "5 s of 10 s");

    tick(&h).await;
    assert_eq!(
        h.stopper.asked(),
        [
            (identity(STRAY), StopKind::Graceful),
            (identity(STRAY), StopKind::Forced)
        ]
    );
    assert_eq!(
        h.stopper.calls()[1].stored,
        Some(SightingState::StopPending {
            kind: StopKind::Forced
        })
    );
    assert_eq!(
        states(&h),
        [(
            STRAY,
            SightingState::Killing {
                asked_at: at(30),
                seen_since: false
            }
        )]
    );
    // No round has seen it since the kill was sent: `status` does not say yet
    // that it does not stop.
    let status = h.app.status().await.unwrap().guard;
    assert_eq!(status.strays.len(), 1);
    assert!(!status.strays[0].not_stopping());

    // A process that stays is not asked a third time.
    for _ in 0..20 {
        tick(&h).await;
    }
    assert_eq!(h.stopper.calls().len(), 2);

    // Each kind was asked once, with each record: the events say so.
    let events = h.store.watch_events();
    assert_eq!(
        events,
        vec![
            WatchEvent::StraySeen {
                at: at(15),
                process: identity(STRAY),
                recipe: RecipeName::new("cargo").unwrap(),
                place: found_outside(),
                origin: Origin::Itself,
            },
            WatchEvent::StopAsked {
                at: at(20),
                process: identity(STRAY),
                kind: StopKind::Graceful,
                place: found_outside(),
                origin: Origin::Itself,
            },
            WatchEvent::StopAsked {
                at: at(30),
                process: identity(STRAY),
                kind: StopKind::Forced,
                place: found_outside(),
                origin: Origin::Itself,
            },
        ]
    );

    // Rounds saw it there after the kill: `status` says the process does not
    // stop.
    let status = h.app.status().await.unwrap().guard;
    assert_eq!(status.strays.len(), 1);
    assert!(status.strays[0].not_stopping());
    assert_eq!(status.mode, GuardMode::Enforce);

    // It goes at last.
    h.processes.set_listing(no_stray());
    tick(&h).await;
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::Stopped {
                by: StopKind::Forced
            },
            ..
        }
    ));
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::ProcessStopped {
            at: at(135),
            process: identity(STRAY),
            by: StopKind::Forced,
            place: found_outside(),
            origin: Origin::Itself,
        })
    );
    assert_eq!(h.stopper.calls().len(), 2);
}

#[tokio::test]
async fn a_process_that_ends_in_the_grace_was_stopped_gently_and_is_not_forced() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    tick(&h).await;
    h.processes.set_listing(no_stray());
    tick(&h).await;

    assert_eq!(h.stopper.asked(), asked(StopKind::Graceful));
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::Stopped {
                by: StopKind::Graceful
            },
            ..
        }
    ));
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::ProcessStopped {
            at: at(25),
            process: identity(STRAY),
            by: StopKind::Graceful,
            place: found_outside(),
            origin: Origin::Itself,
        })
    );
}

#[tokio::test]
async fn every_answer_to_a_stop_ends_or_moves_the_sighting_as_the_table_says() {
    let cases = [
        (
            StopOutcome::NotThere,
            SightingEnd::ExitedItself,
            "stray_cleared",
        ),
        (
            StopOutcome::Replaced,
            SightingEnd::ExitedItself,
            "stray_cleared",
        ),
    ];
    for (outcome, end, event) in cases {
        let h = guarded(GuardMode::Enforce);
        h.processes.set_listing(a_stray());
        h.stopper.answer(outcome);
        until_flagged(&h).await;
        tick(&h).await;
        assert_eq!(h.stopper.asked(), asked(StopKind::Graceful), "{outcome:?}");
        assert_eq!(
            states(&h),
            [(STRAY, SightingState::Ended { at: at(20), end })],
            "{outcome:?}"
        );
        let last = h.store.watch_events().pop().unwrap();
        match (event, last) {
            ("stray_cleared", WatchEvent::StrayCleared { reason, .. }) => {
                assert_eq!(reason, end);
            }
            (_, other) => panic!("{outcome:?}: {other:?}"),
        }
        // Over: the sighting is not asked again. The process is still listed,
        // so it starts a new sighting, which has to be confirmed for the
        // whole time before it can be asked.
        for _ in 0..3 {
            tick(&h).await;
        }
        assert_eq!(h.stopper.calls().len(), 1, "{outcome:?}");
        assert_eq!(h.store.sightings().len(), 2, "{outcome:?}");
    }
}

#[tokio::test]
async fn a_process_the_stopper_refuses_is_recorded_once_and_never_asked_again() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    h.stopper.answer(StopOutcome::Denied);
    until_flagged(&h).await;
    tick(&h).await;
    assert_eq!(h.stopper.asked(), asked(StopKind::Graceful));
    assert_eq!(
        states(&h),
        [(
            STRAY,
            SightingState::Refused {
                kind: StopKind::Graceful,
                at: at(20)
            }
        )]
    );
    let denied = |events: &[WatchEvent]| {
        events
            .iter()
            .filter(|event| matches!(event, WatchEvent::StopDenied { .. }))
            .count()
    };
    assert_eq!(denied(&h.store.watch_events()), 1);

    // The process stays a stray for as long as it likes: no second asking, no
    // second sighting, no second event of any kind.
    let events = h.store.watch_events();
    for _ in 0..40 {
        tick(&h).await;
    }
    assert_eq!(h.stopper.calls().len(), 1);
    assert_eq!(h.store.sightings().len(), 1);
    assert_eq!(h.store.watch_events(), events);

    // `status` shows a finding that could not be stopped.
    let status = h.app.status().await.unwrap().guard;
    assert_eq!(status.strays.len(), 1);
    assert_eq!(
        status.strays[0].stopping(),
        Some(Stopping::Refused {
            kind: StopKind::Graceful,
            at: at(20)
        })
    );
    assert!(!status.strays[0].not_stopping());

    // It ends when the process is gone, and says that it exited, not that it
    // was stopped.
    h.processes.set_listing(no_stray());
    tick(&h).await;
    let ended_at = at(20 + 5 * 41);
    assert_eq!(
        states(&h),
        [(
            STRAY,
            SightingState::Ended {
                at: ended_at,
                end: SightingEnd::ExitedItself
            }
        )]
    );
    assert_eq!(
        h.store.watch_events().last(),
        Some(&WatchEvent::StrayCleared {
            at: ended_at,
            process: identity(STRAY),
            reason: SightingEnd::ExitedItself,
            place: found_outside(),
            origin: Origin::Itself,
        })
    );
    assert_eq!(h.stopper.calls().len(), 1);
}

#[tokio::test]
async fn a_refused_process_that_a_lease_covers_later_ends_as_covered() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    h.stopper.answer(StopOutcome::Denied);
    until_flagged(&h).await;
    tick(&h).await;
    hold(&h, "agent", 10).await;
    tick(&h).await;
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::CoveredLater,
            ..
        }
    ));
    assert_eq!(h.stopper.calls().len(), 1);
}

#[tokio::test]
async fn a_process_that_was_killed_and_is_covered_or_no_longer_judged_ends_the_sighting() {
    for (listing, expected) in [
        (None, SightingEnd::CoveredLater),
        (
            // The same process id now runs something that is not a build.
            Some(vec![
                mine(10, Some(1), "zsh", &[]),
                mine(STRAY, Some(10), "vim", &[]),
            ]),
            SightingEnd::NoLongerJudged,
        ),
    ] {
        let h = guarded(GuardMode::Enforce);
        h.processes.set_listing(a_stray());
        h.store.plant_sighting(planted(
            0,
            SightingState::Killing {
                asked_at: at(1),
                seen_since: true,
            },
        ));
        match listing {
            None => {
                hold(&h, "agent", 10).await;
            }
            Some(listing) => h.processes.set_listing(listing),
        }
        tick(&h).await;
        assert!(
            matches!(
                states(&h)[0].1,
                SightingState::Ended { end, .. } if end == expected
            ),
            "{expected:?}: {:?}",
            states(&h)
        );
        assert!(h.stopper.calls().is_empty());
    }
}

#[tokio::test]
async fn a_forced_stop_that_finds_nobody_there_ends_as_stopped_gently() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    tick(&h).await;
    tick(&h).await;
    h.stopper.answer(StopOutcome::NotThere);
    tick(&h).await;
    assert_eq!(h.stopper.calls().len(), 2);
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::Stopped {
                by: StopKind::Graceful
            },
            ..
        }
    ));
}

#[tokio::test]
async fn a_stop_that_could_not_be_asked_is_decided_again_at_the_next_round_and_never_recorded() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    h.stopper.fail(true);
    tick(&h).await;
    assert_eq!(h.stopper.calls().len(), 1);
    assert_eq!(
        states(&h),
        [(
            STRAY,
            SightingState::StopPending {
                kind: StopKind::Graceful
            }
        )]
    );
    assert_eq!(h.store.watch_events().len(), 1, "only the flagging");

    h.stopper.fail(false);
    tick(&h).await;
    assert_eq!(h.stopper.asked().len(), 2);
    assert_eq!(
        states(&h),
        [(STRAY, SightingState::Terminating { asked_at: at(25) })]
    );
}

#[tokio::test]
async fn a_stop_pending_that_a_round_left_is_decided_again_by_the_next_rounds_step() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    h.store.plant_sighting(planted(
        0,
        SightingState::StopPending {
            kind: StopKind::Forced,
        },
    ));
    tick(&h).await;
    assert_eq!(h.stopper.asked(), asked(StopKind::Forced));
    assert_eq!(
        states(&h),
        [(
            STRAY,
            SightingState::Killing {
                asked_at: at(5),
                seen_since: false
            }
        )]
    );
}

#[tokio::test]
async fn a_stop_pending_whose_process_is_gone_is_not_asked_and_ends_as_gone_while_stopping() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(no_stray());
    h.store.plant_sighting(planted(
        0,
        SightingState::StopPending {
            kind: StopKind::Graceful,
        },
    ));
    tick(&h).await;
    assert!(h.stopper.calls().is_empty());
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::GoneWhileStopping,
            ..
        }
    ));
    assert!(matches!(
        h.store.watch_events().as_slice(),
        [WatchEvent::StrayCleared {
            reason: SightingEnd::GoneWhileStopping,
            ..
        }]
    ));
}

#[tokio::test]
async fn a_lease_that_covers_the_process_before_the_stop_is_decided_cancels_it() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    // A holder that is the shell the build runs below takes a lease.
    hold(&h, "agent", 10).await;
    tick(&h).await;
    assert!(h.stopper.calls().is_empty());
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::CoveredLater,
            ..
        }
    ));
}

#[tokio::test]
async fn a_lease_that_covers_a_process_that_was_asked_ends_the_asking() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    tick(&h).await;
    hold(&h, "agent", 10).await;
    for _ in 0..4 {
        tick(&h).await;
    }
    assert_eq!(h.stopper.calls().len(), 1, "no forced stop after the lease");
    assert!(matches!(
        states(&h)[0].1,
        SightingState::Ended {
            end: SightingEnd::CoveredLater,
            ..
        }
    ));
}

#[tokio::test]
async fn a_lease_is_judged_after_it_is_reaped_so_the_stop_is_decided_on_the_queue_that_is_left() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(vec![
        mine(600, Some(1), "zsh", &[]),
        mine(STRAY, Some(600), "cargo", &["build"]),
    ]);
    hold(&h, "agent", 600).await;
    for _ in 0..4 {
        tick(&h).await;
    }
    assert!(h.store.sightings().is_empty(), "covered by the holder");

    // The holder dies. The round that sees it reaps the lease and judges the
    // build against what is left: a stray, from this very round.
    h.processes.set_absent(600);
    tick(&h).await;
    assert_eq!(
        states(&h),
        [(STRAY, SightingState::Suspected { since: at(25) })]
    );
    for _ in 0..3 {
        tick(&h).await;
    }
    assert_eq!(
        states(&h),
        [(STRAY, flagged_under(ActiveMode::Enforce, 40))]
    );
    assert!(h.stopper.calls().is_empty());
    tick(&h).await;
    assert_eq!(h.stopper.asked(), asked(StopKind::Graceful));
}

#[tokio::test]
async fn a_process_that_cannot_be_judged_is_never_stopped() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    // The owner of the build cannot be read from now on, and nothing covers it.
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        owned_by(
            ProcessOwner::Unreadable,
            mine(STRAY, Some(10), "cargo", &["build"]),
        ),
    ]);
    for _ in 0..20 {
        tick(&h).await;
    }
    assert!(h.stopper.calls().is_empty());
    assert_eq!(
        states(&h),
        [(STRAY, flagged_under(ActiveMode::Enforce, 15))]
    );

    // A table that cannot be listed says nothing either, and asks nothing.
    h.processes.fail_listing();
    for _ in 0..6 {
        tick(&h).await;
    }
    assert!(h.stopper.calls().is_empty());
}

#[tokio::test]
async fn an_unreadable_table_never_asks_a_process_that_was_asked_before_to_be_forced() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    tick(&h).await;
    h.processes.fail_listing();
    for _ in 0..8 {
        tick(&h).await;
    }
    assert_eq!(h.stopper.calls().len(), 1);
    assert_eq!(
        states(&h),
        [(STRAY, SightingState::Terminating { asked_at: at(20) })]
    );
}

#[tokio::test]
async fn a_process_flagged_under_shadow_is_confirmed_again_before_enforce_may_stop_it() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    h.store
        .plant_sighting(planted(0, flagged_under(ActiveMode::Shadow, 15)));

    tick(&h).await;
    assert_eq!(
        states(&h),
        [(STRAY, SightingState::Suspected { since: at(5) })],
        "suspected again, not stopped on old evidence"
    );
    assert!(h.stopper.calls().is_empty());
    for _ in 0..2 {
        tick(&h).await;
    }
    assert!(h.stopper.calls().is_empty(), "10 s of 15 s");
    tick(&h).await;
    assert_eq!(
        states(&h),
        [(STRAY, flagged_under(ActiveMode::Enforce, 20))]
    );
    assert!(h.stopper.calls().is_empty(), "flagged, not yet asked");
    tick(&h).await;
    assert_eq!(h.stopper.asked(), asked(StopKind::Graceful));
}

#[tokio::test]
async fn the_process_asked_is_named_by_its_id_and_its_start_time() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    tick(&h).await;
    let call = &h.stopper.calls()[0];
    assert_eq!(call.process.pid(), STRAY);
    assert_eq!(call.process.started_at(), EARLIER);
}

#[tokio::test]
async fn two_strays_are_each_asked_once_and_answered_on_their_own() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(vec![
        mine(10, Some(1), "zsh", &[]),
        mine(STRAY, Some(10), "cargo", &["build"]),
        mine(501, Some(10), "cargo", &["test"]),
    ]);
    h.stopper.answer_for(identity(501), StopOutcome::Denied);
    until_flagged(&h).await;
    tick(&h).await;
    assert_eq!(h.stopper.calls().len(), 2);
    let mut by_pid = states(&h);
    by_pid.sort_by_key(|(pid, _)| *pid);
    assert_eq!(
        by_pid[0],
        (STRAY, SightingState::Terminating { asked_at: at(20) })
    );
    assert_eq!(
        by_pid[1],
        (
            501,
            SightingState::Refused {
                kind: StopKind::Graceful,
                at: at(20)
            }
        )
    );
}

#[tokio::test]
async fn an_answer_is_applied_to_what_the_store_holds_when_it_is_stored() {
    // While the request is being sent, the sighting ends by other means. The
    // answer that comes after finds a sighting that is not waiting for one,
    // and leaves it as it is.
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    let store = h.store.clone();
    h.stopper.during_the_next_call(move || {
        store.plant_clear_sightings();
        store.plant_sighting(planted(
            0,
            SightingState::Ended {
                at: at(19),
                end: SightingEnd::CoveredLater,
            },
        ));
    });
    tick(&h).await;
    assert_eq!(h.stopper.calls().len(), 1);
    assert_eq!(
        states(&h),
        [(
            STRAY,
            SightingState::Ended {
                at: at(19),
                end: SightingEnd::CoveredLater
            }
        )]
    );
    assert_eq!(
        h.store.watch_events().len(),
        1,
        "no StopAsked for a sighting that was no longer to be asked"
    );
}

#[tokio::test]
async fn an_answer_for_a_sighting_that_is_gone_from_the_store_is_dropped() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    until_flagged(&h).await;
    let store = h.store.clone();
    h.stopper
        .during_the_next_call(move || store.plant_clear_sightings());
    tick(&h).await;
    assert!(h.store.sightings().is_empty());
    assert_eq!(h.store.watch_events().len(), 1);
}
