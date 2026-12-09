//! The guard's part of `status` when it can stop what it finds: the mode in
//! the first line, how far the asking of each build to stop has got, and the
//! reasons that are new.

use lanectl::domain::guard::{GuardMode, SightingEnd, SightingState, StopKind};
use lanectl::domain::time::Timestamp;
use serde_json::json;

use super::dto::to_json;
use super::exit::CliOutcome;
use super::testkit;
use super::text::stdout_text;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_micros(secs * 1_000_000)
}

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn guard_lines(outcome: &CliOutcome) -> String {
    let text = stdout_text(outcome);
    let (_, rest) = text.split_once("  settings: the daemon's\n").unwrap();
    let (guard, _) = rest.split_once("health:").unwrap();
    guard.to_owned()
}

fn status_with(guard: lanectl::app::GuardStatus) -> CliOutcome {
    let mut report = testkit::empty_status();
    report.guard = guard;
    CliOutcome::status(&report)
}

fn enforcing() -> lanectl::app::GuardStatus {
    let mut guard = testkit::quiet_guard();
    guard.mode = GuardMode::Enforce;
    guard
}

#[test]
fn the_mode_enforce_is_named_in_the_first_line() {
    assert_eq!(
        guard_lines(&status_with(enforcing())),
        "guard: enforce, nothing outside a lease\n"
    );
    let outcome = status_with(enforcing());
    assert_eq!(json_of(&outcome)["guard"]["mode"], json!("enforce"));
}

#[test]
fn a_build_that_is_to_be_asked_to_stop_says_how() {
    let mut guard = enforcing();
    guard.strays.push(testkit::sighting_in(
        123,
        100,
        SightingState::StopPending {
            kind: StopKind::Graceful,
        },
    ));
    let outcome = status_with(guard);
    assert_eq!(
        guard_lines(&outcome),
        "guard: enforce, 1 build outside a lease\n\
         \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws, \
         to be asked to stop (graceful)\n"
    );
    let stray = &json_of(&outcome)["guard"]["strays"][0];
    assert_eq!(
        stray["stopping"],
        json!({"state": "pending", "kind": "graceful"})
    );
    assert!(stray.get("flagged_at_micros").is_none());
}

#[test]
fn a_build_that_was_asked_to_stop_says_when_and_how() {
    let mut guard = enforcing();
    guard.strays.push(testkit::sighting_in(
        123,
        100,
        SightingState::Terminating { asked_at: at(120) },
    ));
    let outcome = status_with(guard);
    assert_eq!(
        guard_lines(&outcome),
        "guard: enforce, 1 build outside a lease\n\
         \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws, \
         asked to stop (graceful) at 1970-01-01T00:02:00Z\n"
    );
    let stray = &json_of(&outcome)["guard"]["strays"][0];
    assert_eq!(
        stray["stopping"],
        json!({"state": "asked", "kind": "graceful", "asked_at_micros": 120_000_000})
    );
}

#[test]
fn a_build_that_was_killed_and_no_round_has_seen_since_is_not_said_to_stay() {
    let mut guard = enforcing();
    guard.strays.push(testkit::sighting_in(
        123,
        100,
        SightingState::Killing {
            asked_at: at(130),
            seen_since: false,
        },
    ));
    let outcome = status_with(guard);
    assert_eq!(
        guard_lines(&outcome),
        "guard: enforce, 1 build outside a lease\n\
         \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws, \
         asked to stop (forced) at 1970-01-01T00:02:10Z\n"
    );
    let stray = &json_of(&outcome)["guard"]["strays"][0];
    assert_eq!(
        stray["stopping"],
        json!({"state": "asked", "kind": "forced", "asked_at_micros": 130_000_000})
    );
}

#[test]
fn a_build_that_was_refused_is_shown_as_a_finding_that_could_not_be_stopped() {
    let mut guard = enforcing();
    guard.strays.push(testkit::sighting_in(
        123,
        100,
        SightingState::Refused {
            kind: StopKind::Graceful,
            at: at(120),
        },
    ));
    let outcome = status_with(guard);
    assert_eq!(
        guard_lines(&outcome),
        "guard: enforce, 1 build outside a lease\n\
         \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws, \
         could not be stopped: it may not be asked (graceful), as of 1970-01-01T00:02:00Z; \
         it is not asked again\n"
    );
    let stray = &json_of(&outcome)["guard"]["strays"][0];
    assert_eq!(
        stray["stopping"],
        json!({"state": "refused", "kind": "graceful", "refused_at_micros": 120_000_000})
    );
}

#[test]
fn a_build_that_was_killed_and_was_seen_there_after_is_shown_as_not_stopping() {
    let mut guard = enforcing();
    guard.strays.push(testkit::sighting_in(
        123,
        100,
        SightingState::Killing {
            asked_at: at(130),
            seen_since: true,
        },
    ));
    let outcome = status_with(guard);
    assert_eq!(
        guard_lines(&outcome),
        "guard: enforce, 1 build outside a lease\n\
         \x20 pid 123 cargo build --release (recipe cargo), outside since 1970-01-01T00:01:40Z, in /opt/u/ws, \
         asked to stop (forced) at 1970-01-01T00:02:10Z; it is still running and does not stop\n"
    );
    let stray = &json_of(&outcome)["guard"]["strays"][0];
    assert_eq!(
        stray["stopping"],
        json!({
            "state": "asked",
            "kind": "forced",
            "asked_at_micros": 130_000_000,
            "not_stopping": true
        })
    );
}

#[test]
fn a_build_that_is_only_flagged_has_no_stopping_part() {
    let mut guard = enforcing();
    guard.strays.push(testkit::flagged(123, 100, 115));
    let outcome = status_with(guard);
    assert!(!guard_lines(&outcome).contains("asked"), "{outcome:?}");
    let stray = &json_of(&outcome)["guard"]["strays"][0];
    assert!(stray.get("stopping").is_none(), "{stray}");
    assert_eq!(stray["flagged_at_micros"], json!(115_000_000));
}

#[test]
fn the_new_reasons_a_sighting_ended_are_worded_and_named() {
    let cases = [
        (
            SightingEnd::Stopped {
                by: StopKind::Graceful,
            },
            "stopped_graceful",
            "it was asked to stop (graceful) and is gone",
        ),
        (
            SightingEnd::Stopped {
                by: StopKind::Forced,
            },
            "stopped_forced",
            "it was asked to stop (forced) and is gone",
        ),
        (
            SightingEnd::GoneWhileStopping,
            "gone_while_stopping",
            "it was gone while it was to be asked to stop; whether it was asked is not known",
        ),
    ];
    for (end, tag, words) in cases {
        let mut guard = enforcing();
        guard
            .recently_cleared
            .push(testkit::ended(123, 100, 130, end));
        let outcome = status_with(guard);
        let text = guard_lines(&outcome);
        assert!(
            text.contains(&format!("cleared 1970-01-01T00:02:10Z ({words})")),
            "{text}"
        );
        let cleared = &json_of(&outcome)["guard"]["recently_cleared"][0];
        assert_eq!(cleared["end"], json!(tag));
    }
}

#[test]
fn the_reasons_that_were_there_before_keep_their_names_in_json() {
    for (end, tag) in [
        (SightingEnd::CoveredLater, "covered_later"),
        (SightingEnd::NoLongerJudged, "no_longer_judged"),
        (SightingEnd::ExitedItself, "exited_itself"),
        (SightingEnd::GuardOff, "guard_off"),
    ] {
        let mut guard = testkit::quiet_guard();
        guard
            .recently_cleared
            .push(testkit::ended(123, 100, 130, end));
        let outcome = status_with(guard);
        assert_eq!(
            json_of(&outcome)["guard"]["recently_cleared"][0]["end"],
            json!(tag)
        );
    }
}
