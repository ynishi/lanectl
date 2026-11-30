//! What a process below a stray adds to the sightings: where its sighting
//! starts counting the confirming time from, which of the states count as having
//! asked the process to stop, and the origin and its names.
//!
//! The table of `tests.rs` is for a stray of its own and is not repeated: a
//! process below a stray goes through the same cells.

use super::*;
use crate::domain::guard::classify::classify_all;
use crate::domain::guard::fixtures::{id, process};
use crate::domain::guard::judge::NotJudged;
use crate::domain::guard::seen::ProcessOwner;
use crate::domain::recipe::Recipes;
use crate::domain::testkit::{at, pid, recipe_name, secs};

const CONFIRM: u64 = 15;
const GRACE: u64 = 10;

fn policy(mode: GuardMode) -> GuardPolicy {
    GuardPolicy {
        mode,
        confirm_after: secs(CONFIRM),
        stop_grace: secs(GRACE),
    }
}

fn below(root_since: i64) -> Subject {
    Subject {
        process: pid(60, 10),
        recipe: recipe_name("cargo"),
        command: CommandSummary {
            program: "java".into(),
            args: vec!["-jar".into(), "server.jar".into()],
        },
        place: Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
        origin: Origin::Below {
            root: pid(50, 10),
            since: at(root_since),
        },
    }
}

fn itself() -> Subject {
    Subject {
        origin: Origin::Itself,
        ..below(0)
    }
}

fn stray() -> Observation {
    Observation::Seen(Verdict::Stray)
}

fn step(
    current: Option<Sighting>,
    subject: &Subject,
    observation: Observation,
    now: i64,
    mode: GuardMode,
) -> Step {
    Sighting::step(current, subject, observation, at(now), &policy(mode))
}

#[test]
fn a_process_below_a_stray_starts_suspected_from_when_its_root_was_first_suspected() {
    let first = step(None, &below(100), stray(), 130, GuardMode::Shadow);
    let sighting = first.next.unwrap();
    assert_eq!(
        sighting.state(),
        SightingState::Suspected { since: at(100) }
    );
    assert_eq!(
        sighting.began_at(),
        at(100),
        "a suspected sighting began when it was suspected"
    );
    assert_eq!(sighting.origin(), below(100).origin);
    assert!(first.event.is_none() && first.stop.is_none());
}

#[test]
fn a_stray_of_its_own_starts_suspected_from_now_as_it_always_did() {
    let first = step(None, &itself(), stray(), 130, GuardMode::Shadow);
    let sighting = first.next.unwrap();
    assert_eq!(
        sighting.state(),
        SightingState::Suspected { since: at(130) }
    );
    assert_eq!(sighting.began_at(), at(130));
}

#[test]
fn a_process_below_a_stray_is_flagged_at_the_next_round_when_its_root_was_suspected_long_enough_ago()
 {
    let subject = below(100);
    let first = step(None, &subject, stray(), 130, GuardMode::Enforce);
    let second = step(first.next, &subject, stray(), 135, GuardMode::Enforce);
    let sighting = second.next.unwrap();
    assert_eq!(
        sighting.state(),
        SightingState::Flagged {
            at: at(135),
            under: ActiveMode::Enforce
        },
        "the confirming time is counted since the root was suspected, not since this process was seen"
    );
    assert_eq!(
        second.event,
        Some(WatchEvent::StraySeen {
            at: at(135),
            process: pid(60, 10),
            recipe: recipe_name("cargo"),
            place: Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
            origin: subject.origin,
        })
    );
    let third = step(Some(sighting), &subject, stray(), 140, GuardMode::Enforce);
    assert_eq!(third.stop, Some(StopKind::Graceful));
}

#[test]
fn a_process_below_a_stray_seen_while_its_root_is_new_waits_for_the_confirming_time() {
    let subject = below(130);
    let first = step(None, &subject, stray(), 130, GuardMode::Shadow);
    let second = step(first.next, &subject, stray(), 135, GuardMode::Shadow);
    assert_eq!(
        second.next.as_ref().map(Sighting::state),
        Some(SightingState::Suspected { since: at(130) })
    );
    let flagged = step(second.next, &subject, stray(), 145, GuardMode::Shadow);
    assert!(matches!(
        flagged.next.map(|s| s.state()),
        Some(SightingState::Flagged { .. })
    ));
}

#[test]
fn a_process_below_a_stray_that_is_not_one_any_more_ends_as_no_longer_judged() {
    let subject = below(100);
    let first = step(None, &subject, stray(), 130, GuardMode::Shadow);
    let flagged = step(first.next, &subject, stray(), 135, GuardMode::Shadow);
    let gone = step(
        flagged.next,
        &subject,
        Observation::Seen(Verdict::NotJudged(NotJudged::NotHeavy)),
        140,
        GuardMode::Shadow,
    );
    assert_eq!(
        gone.next.map(|s| s.state()),
        Some(SightingState::Ended {
            at: at(140),
            end: SightingEnd::NoLongerJudged
        })
    );
    assert!(matches!(
        gone.event,
        Some(WatchEvent::StrayCleared {
            reason: SightingEnd::NoLongerJudged,
            ..
        })
    ));
}

#[test]
fn a_process_below_a_stray_that_was_asked_under_enforce_is_confirmed_again_under_shadow() {
    let subject = below(100);
    let asked = Sighting::from_parts(
        subject.clone(),
        at(100),
        SightingState::Terminating { asked_at: at(120) },
    );
    let reset = step(Some(asked), &subject, stray(), 125, GuardMode::Shadow);
    let sighting = reset.next.unwrap();
    assert_eq!(
        sighting.state(),
        SightingState::Suspected { since: at(125) }
    );
    assert_eq!(
        sighting.origin(),
        subject.origin,
        "the origin is not changed"
    );
}

#[test]
fn the_origin_of_a_sighting_is_kept_whatever_the_subject_of_a_later_step_says() {
    let first = step(None, &below(100), stray(), 130, GuardMode::Shadow);
    let later = step(first.next, &itself(), stray(), 135, GuardMode::Shadow);
    assert_eq!(later.next.unwrap().origin(), below(100).origin);
}

#[test]
fn every_event_of_a_process_below_a_stray_carries_its_origin_and_one_of_its_own_carries_itself() {
    for subject in [below(100), itself()] {
        let origin = subject.origin;
        let mode = GuardMode::Enforce;
        let first = step(None, &subject, stray(), 100, mode);
        let flagged = step(first.next, &subject, stray(), 115, mode);
        let seen = flagged.event.unwrap();
        let asking = step(flagged.next, &subject, stray(), 120, mode);
        assert_eq!(asking.stop, Some(StopKind::Graceful));
        let asked = asking
            .next
            .unwrap()
            .stop_answered(StopOutcome::Asked, at(141));
        let denied = Sighting::from_parts(
            subject.clone(),
            at(100),
            SightingState::StopPending {
                kind: StopKind::Forced,
            },
        )
        .stop_answered(StopOutcome::Denied, at(142));
        let stopped = step(
            Some(asked.next.clone()),
            &subject,
            Observation::Missing,
            150,
            mode,
        );
        let cleared = step(
            Some(Sighting::from_parts(
                subject.clone(),
                at(100),
                SightingState::Flagged {
                    at: at(135),
                    under: ActiveMode::Enforce,
                },
            )),
            &subject,
            Observation::Seen(Verdict::NotJudged(NotJudged::NotHeavy)),
            150,
            mode,
        );
        let events = [
            seen,
            asked.event.unwrap(),
            denied.event.unwrap(),
            stopped.event.unwrap(),
            cleared.event.unwrap(),
        ];
        let kinds: Vec<&str> = events.iter().map(|event| event.kind().name()).collect();
        assert_eq!(
            kinds,
            [
                "stray_seen",
                "stop_asked",
                "stop_denied",
                "process_stopped",
                "stray_cleared"
            ]
        );
        for event in &events {
            assert_eq!(event.origin(), Some(origin), "{}", event.kind().name());
        }
    }
}

#[test]
fn an_event_that_is_not_about_a_process_of_the_guard_has_no_origin() {
    assert_eq!(WatchEvent::DaemonStarted { at: at(1) }.origin(), None);
}

#[test]
fn which_states_count_as_asking_and_which_ended_after_asking() {
    let subject = below(100);
    let state = |state| Sighting::from_parts(subject.clone(), at(100), state).asked_fate();
    let kind = StopKind::Graceful;

    for asking in [
        SightingState::StopPending { kind },
        SightingState::StopPending {
            kind: StopKind::Forced,
        },
        SightingState::Terminating { asked_at: at(120) },
        SightingState::Killing {
            asked_at: at(120),
            seen_since: false,
        },
        SightingState::Killing {
            asked_at: at(120),
            seen_since: true,
        },
    ] {
        assert_eq!(state(asking), AskedFate::Asking, "{asking:?}");
    }
    for ended_after_asking in [
        SightingEnd::Stopped {
            by: StopKind::Graceful,
        },
        SightingEnd::Stopped {
            by: StopKind::Forced,
        },
        SightingEnd::GoneWhileStopping,
    ] {
        assert_eq!(
            state(SightingState::Ended {
                at: at(150),
                end: ended_after_asking
            }),
            AskedFate::AskedAndEnded { at: at(150) },
            "{ended_after_asking:?}"
        );
    }
    for not_asked in [
        SightingState::Suspected { since: at(100) },
        SightingState::Flagged {
            at: at(115),
            under: ActiveMode::Enforce,
        },
        SightingState::Refused { kind, at: at(120) },
        SightingState::Refused {
            kind: StopKind::Forced,
            at: at(120),
        },
    ] {
        assert_eq!(state(not_asked), AskedFate::NotAsked, "{not_asked:?}");
    }
    for other_end in [
        SightingEnd::CoveredLater,
        SightingEnd::NoLongerJudged,
        SightingEnd::ExitedItself,
        SightingEnd::GuardOff,
    ] {
        assert_eq!(
            state(SightingState::Ended {
                at: at(150),
                end: other_end
            }),
            AskedFate::NotAsked,
            "{other_end:?}"
        );
    }
}

#[test]
fn the_tracking_limit_is_twice_the_confirming_time_and_twice_the_grace() {
    assert_eq!(policy(GuardMode::Enforce).tracking_limit(), secs(50));
    let long = GuardPolicy {
        mode: GuardMode::Enforce,
        confirm_after: Span::from_micros(u64::MAX),
        stop_grace: secs(10),
    };
    assert_eq!(
        long.tracking_limit(),
        Span::from_micros(u64::MAX),
        "it saturates"
    );
}

#[test]
fn an_origin_is_written_as_its_kind_and_the_root_columns_that_go_with_it() {
    for (kind, name) in OriginKind::NAMES {
        assert_eq!(kind.name(), *name);
        assert_eq!(OriginKind::from_name(name), Some(*kind));
    }
    assert_eq!(OriginKind::from_name("Below"), None);
    assert_eq!(OriginKind::from_name(""), None);

    let origins = [
        Origin::Itself,
        Origin::Below {
            root: pid(50, 10),
            since: at(100),
        },
    ];
    for origin in origins {
        let back = Origin::from_parts(
            OriginKind::from_name(origin.name()).unwrap(),
            origin.root().map(|root| root.pid()),
            origin.root().map(|root| root.started_at()),
            origin.root_since(),
        );
        assert_eq!(back, Ok(origin));
    }
    assert_eq!(Origin::Itself.name(), "itself");
    assert_eq!(origins[1].name(), "below");
    assert_eq!(Origin::Itself.root(), None);
    assert_eq!(origins[1].root(), Some(pid(50, 10)));
}

#[test]
fn a_root_column_that_does_not_fit_the_kind_is_named() {
    let (pid_, started, since) = (Some(50), Some(at(10)), Some(at(100)));
    let misfit = |column| Err(MisfitColumn(column));
    assert_eq!(
        Origin::from_parts(OriginKind::Itself, pid_, None, None),
        misfit("root_pid")
    );
    assert_eq!(
        Origin::from_parts(OriginKind::Itself, None, started, None),
        misfit("root_started_at")
    );
    assert_eq!(
        Origin::from_parts(OriginKind::Itself, None, None, since),
        misfit("root_since")
    );
    assert_eq!(
        Origin::from_parts(OriginKind::Below, None, started, since),
        misfit("root_pid")
    );
    assert_eq!(
        Origin::from_parts(OriginKind::Below, pid_, None, since),
        misfit("root_started_at")
    );
    assert_eq!(
        Origin::from_parts(OriginKind::Below, pid_, started, None),
        misfit("root_since")
    );
}

#[test]
fn the_subject_below_a_stray_has_its_own_command_its_roots_recipe_and_no_place_read() {
    use crate::domain::guard::descent::BelowTarget;
    let processes = [
        process(10, None, "zsh", &[], ProcessOwner::Mine),
        process(20, Some(10), "cargo", &["build"], ProcessOwner::Mine),
        process(
            21,
            Some(20),
            "java",
            &["-jar", "server.jar"],
            ProcessOwner::Mine,
        ),
    ];
    let classified = classify_all(&processes, &Recipes::builtin(), &[]);
    let target = BelowTarget {
        process: id(21),
        root: id(20),
        since: at(77),
    };
    let subject = Subject::below(&classified, &target).unwrap();
    assert_eq!(subject.process, id(21));
    assert_eq!(
        subject.recipe,
        recipe_name("cargo"),
        "the recipe of the root"
    );
    assert_eq!(
        subject.command,
        CommandSummary {
            program: "java".into(),
            args: vec!["-jar".into(), "server.jar".into()]
        }
    );
    assert_eq!(
        subject.place,
        Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
        "not the same as a directory that could not be read"
    );
    assert_ne!(
        subject.place,
        Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable))
    );
    assert_eq!(
        subject.origin,
        Origin::Below {
            root: id(20),
            since: at(77)
        }
    );

    let not_a_root = BelowTarget {
        root: id(10),
        ..target
    };
    assert_eq!(
        Subject::below(&classified, &not_a_root),
        None,
        "the root is not a heavy process"
    );
    let not_listed = BelowTarget {
        process: id(99),
        ..target
    };
    assert_eq!(Subject::below(&classified, &not_listed), None);
}
