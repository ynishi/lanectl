//! Where a stray was found: the sighting keeps the place of the round that
//! first saw it and never rewrites it, the events copy it when they are made,
//! the reasons a place is unknown are told apart, and a sighting from before
//! places were kept reads as "not recorded".
//!
//! The clock is moved by the test and the process table is scripted.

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
use common::{Harness, START, secs, settings};
use lanectl_core::domain::guard::{
    ActiveMode, CommandSummary, Cwd, GuardMode, NoPlace, Origin, Place, Sighting, SightingEnd,
    SightingState, StopKind, Subject, Whereabouts,
};
use lanectl_core::domain::ids::{RecipeName, WorkspaceKey};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::watch::WatchEvent;

const TICK: Span = Span::from_secs(5);
const STRAY: u32 = 500;

fn guarded(mode: GuardMode) -> Harness {
    Harness::with_settings(settings(|args| {
        args.timing.guard_tick = Some(TICK);
        args.guard.mode = Some(mode);
    }))
}

fn at(n: u64) -> Timestamp {
    START.saturating_add(secs(n))
}

fn a_stray() -> Vec<lanectl_core::domain::guard::ProcessSeen> {
    vec![
        mine(10, Some(1), "zsh", &[]),
        mine(STRAY, Some(10), "cargo", &["build"]),
    ]
}

async fn tick(h: &Harness) {
    h.clock.advance(TICK);
    h.app.guard_tick().await.unwrap();
}

/// Rounds a tick apart until the process has been a stray for the confirming
/// time.
async fn until_flagged(h: &Harness) {
    h.app.guard_tick().await.unwrap();
    for _ in 0..3 {
        tick(h).await;
    }
}

fn in_workspace() -> Whereabouts {
    Whereabouts::At {
        cwd: Cwd::new("/opt/u/ws/crates").unwrap(),
        workspace: Some(WorkspaceKey::new("/opt/u/ws").unwrap()),
    }
}

fn outside() -> Whereabouts {
    Whereabouts::At {
        cwd: Cwd::new("/srv/u").unwrap(),
        workspace: None,
    }
}

fn the_sighting(h: &Harness) -> Sighting {
    let sightings = h.store.sightings();
    assert_eq!(sightings.len(), 1, "{sightings:?}");
    sightings[0].clone()
}

#[tokio::test]
async fn a_stray_records_where_it_was_found_when_it_was_first_seen() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    h.processes.set_whereabouts(identity(STRAY), in_workspace());

    h.app.guard_tick().await.unwrap();
    let suspected = the_sighting(&h);
    until_flagged(&h).await;

    assert_eq!(
        suspected.place(),
        &Place::Recorded(in_workspace()),
        "the first round records it, while the process is only suspected"
    );
    let flagged = the_sighting(&h);
    assert!(matches!(flagged.state(), SightingState::Flagged { .. }));
    assert_eq!(flagged.place(), &Place::Recorded(in_workspace()));
    let status = h.status().await.unwrap().guard;
    assert_eq!(status.strays[0].place(), &Place::Recorded(in_workspace()));
    match h.store.watch_events().as_slice() {
        [WatchEvent::StraySeen { place, .. }] => {
            assert_eq!(place, &Place::Recorded(in_workspace()));
        }
        other => panic!("not one stray_seen: {other:?}"),
    }
}

#[tokio::test]
async fn a_stray_outside_every_workspace_records_its_directory_and_no_workspace() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    h.processes.set_whereabouts(identity(STRAY), outside());

    until_flagged(&h).await;

    let place = the_sighting(&h).place().clone();
    assert_eq!(place, Place::Recorded(outside()));
    assert_eq!(place.cwd().map(Cwd::as_str), Some("/srv/u"));
    assert_eq!(place.workspace(), None);
}

#[tokio::test]
async fn the_reasons_a_place_is_unknown_are_not_folded_into_one() {
    for (why, name) in [
        (NoPlace::CwdUnreadable, "cwd_unreadable"),
        (NoPlace::NotResolved, "not_resolved"),
        (NoPlace::Gone, "gone"),
    ] {
        let h = guarded(GuardMode::Shadow);
        h.processes.set_listing(a_stray());
        h.processes
            .set_whereabouts(identity(STRAY), Whereabouts::Unknown(why));

        until_flagged(&h).await;

        let sighting = the_sighting(&h);
        assert_eq!(
            sighting.place(),
            &Place::Recorded(Whereabouts::Unknown(why)),
            "{name}"
        );
        assert_eq!(sighting.place().name(), name);
        assert_eq!(sighting.place().cwd(), None, "{name}");
        assert!(
            matches!(sighting.state(), SightingState::Flagged { .. }),
            "{name}: an unknown place is still a stray when no lease asks where it is"
        );
    }
}

#[tokio::test]
async fn a_process_the_port_gave_no_answer_for_is_a_place_that_could_not_be_read_and_not_a_record_from_before()
 {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    h.processes.leave_unlocated(identity(STRAY));

    until_flagged(&h).await;

    let sighting = the_sighting(&h);
    assert_eq!(
        sighting.place(),
        &Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable))
    );
    assert_ne!(sighting.place(), &Place::NotRecorded);
    match h.store.watch_events().as_slice() {
        [WatchEvent::StraySeen { place, .. }] => {
            assert_eq!(place.name(), "cwd_unreadable");
        }
        other => panic!("not one stray_seen: {other:?}"),
    }
}

#[tokio::test]
async fn a_sighting_keeps_the_first_place_when_the_process_works_somewhere_else_later() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    h.processes.set_whereabouts(identity(STRAY), in_workspace());
    h.app.guard_tick().await.unwrap();

    h.processes.set_whereabouts(identity(STRAY), outside());
    for _ in 0..3 {
        tick(&h).await;
    }
    assert_eq!(the_sighting(&h).place(), &Place::Recorded(in_workspace()));

    h.processes
        .set_whereabouts(identity(STRAY), Whereabouts::Unknown(NoPlace::Gone));
    h.processes.set_listing(Vec::new());
    tick(&h).await;

    let ended = the_sighting(&h);
    assert!(matches!(ended.state(), SightingState::Ended { .. }));
    assert_eq!(
        ended.place(),
        &Place::Recorded(in_workspace()),
        "not rewritten by a later round"
    );
    let events = h.store.watch_events();
    assert_eq!(events.len(), 2, "{events:?}");
    for event in events {
        assert_eq!(
            event.place(),
            Some(&Place::Recorded(in_workspace())),
            "{}: copied from the sighting",
            event.kind().name()
        );
    }
}

#[tokio::test]
async fn every_event_of_a_stop_carries_the_place_of_its_sighting() {
    let h = guarded(GuardMode::Enforce);
    h.processes.set_listing(a_stray());
    h.processes.set_whereabouts(identity(STRAY), in_workspace());
    until_flagged(&h).await;
    tick(&h).await;
    h.processes.set_listing(vec![mine(10, Some(1), "zsh", &[])]);
    tick(&h).await;

    let events = h.store.watch_events();
    let kinds: Vec<&str> = events.iter().map(|event| event.kind().name()).collect();
    assert_eq!(kinds, ["stray_seen", "stop_asked", "process_stopped"]);
    assert!(
        events
            .iter()
            .all(|event| event.place() == Some(&Place::Recorded(in_workspace())))
    );
    assert_eq!(h.stopper.calls().len(), 1);
    assert!(matches!(
        the_sighting(&h).state(),
        SightingState::Ended {
            end: SightingEnd::Stopped {
                by: StopKind::Graceful
            },
            ..
        }
    ));
}

fn old_sighting() -> Sighting {
    Sighting::from_parts(
        Subject {
            process: identity(STRAY),
            recipe: RecipeName::new("cargo").unwrap(),
            command: CommandSummary {
                program: "cargo".into(),
                args: vec!["build".into()],
            },
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        at(0),
        SightingState::Flagged {
            at: at(15),
            under: ActiveMode::Shadow,
        },
    )
}

#[tokio::test]
async fn a_sighting_from_before_places_stays_not_recorded_and_so_do_its_events() {
    let h = guarded(GuardMode::Shadow);
    h.store.plant_sighting(old_sighting());
    h.processes.set_listing(a_stray());
    h.processes.set_whereabouts(identity(STRAY), in_workspace());
    h.clock.advance(secs(20));

    h.app.guard_tick().await.unwrap();
    assert_eq!(
        the_sighting(&h).place(),
        &Place::NotRecorded,
        "a round that finds it now does not give it a place it was not found at"
    );
    h.processes.set_listing(vec![mine(10, Some(1), "zsh", &[])]);
    tick(&h).await;

    let ended = the_sighting(&h);
    assert_eq!(ended.place(), &Place::NotRecorded);
    match h.store.watch_events().as_slice() {
        [WatchEvent::StrayCleared { place, reason, .. }] => {
            assert_eq!(place, &Place::NotRecorded);
            assert_eq!(*reason, SightingEnd::ExitedItself);
        }
        other => panic!("not one stray_cleared: {other:?}"),
    }
    let status = h.status().await.unwrap().guard;
    assert_eq!(status.recently_cleared[0].place().name(), "not_recorded");
}

#[tokio::test]
async fn the_working_directory_is_read_once_a_round_and_judging_and_the_record_share_it() {
    let h = guarded(GuardMode::Shadow);
    h.processes.set_listing(a_stray());
    h.processes.set_whereabouts(identity(STRAY), in_workspace());

    for _ in 0..3 {
        tick(&h).await;
    }

    let asked = h.processes.located();
    assert_eq!(asked.len(), 3, "one `locate` a round");
    for (processes, _) in asked {
        assert_eq!(
            processes,
            [identity(STRAY)],
            "only what a place is needed for"
        );
    }
}
