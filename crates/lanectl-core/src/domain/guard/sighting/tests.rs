//! The table of `sighting.rs`, cell by cell, and the rules that cross cells.

use super::*;
use crate::domain::guard::judge::{Coverage, NotJudged, Why};
use crate::domain::testkit::{at, lease_id, pid, recipe_name, secs};

const CONFIRM: u64 = 15;
const GRACE: u64 = 10;
/// When every sighting of a cell began.
const BEGAN: i64 = 100;

fn policy(mode: GuardMode) -> GuardPolicy {
    GuardPolicy {
        mode,
        confirm_after: secs(CONFIRM),
        stop_grace: secs(GRACE),
    }
}

fn subject() -> Subject {
    Subject {
        process: pid(50, 10),
        recipe: recipe_name("cargo"),
        command: CommandSummary {
            program: "cargo".into(),
            args: vec!["build".into()],
        },
        place: place(),
        origin: Origin::Itself,
    }
}

/// Where the process of every cell was found when it was first seen.
fn place() -> Place {
    Place::NotRecorded
}

fn sighting(began: i64, state: SightingState) -> Sighting {
    Sighting::from_parts(subject(), at(began), state)
}

fn suspected(since: i64) -> SightingState {
    SightingState::Suspected { since: at(since) }
}

fn flagged(when: i64, under: ActiveMode) -> SightingState {
    SightingState::Flagged {
        at: at(when),
        under,
    }
}

fn pending(kind: StopKind) -> SightingState {
    SightingState::StopPending { kind }
}

fn terminating(asked_at: i64) -> SightingState {
    SightingState::Terminating {
        asked_at: at(asked_at),
    }
}

fn killing(asked_at: i64, seen_since: bool) -> SightingState {
    SightingState::Killing {
        asked_at: at(asked_at),
        seen_since,
    }
}

fn refused(kind: StopKind, when: i64) -> SightingState {
    SightingState::Refused { kind, at: at(when) }
}

fn ended(end: SightingEnd, when: i64) -> SightingState {
    SightingState::Ended { at: at(when), end }
}

fn step(current: Option<Sighting>, observation: Observation, now: i64, mode: GuardMode) -> Step {
    Sighting::step(current, &subject(), observation, at(now), &policy(mode))
}

fn covered() -> Observation {
    Observation::Seen(Verdict::Covered(Coverage::ByAncestry(lease_id(1))))
}

fn stray() -> Observation {
    Observation::Seen(Verdict::Stray)
}

fn not_judged() -> [Observation; 3] {
    [
        Observation::Seen(Verdict::NotJudged(NotJudged::Daemon)),
        Observation::Seen(Verdict::NotJudged(NotJudged::Exempt)),
        Observation::Seen(Verdict::NotJudged(NotJudged::NotHeavy)),
    ]
}

fn unknown() -> [Observation; 5] {
    [
        Observation::Seen(Verdict::Unknown(Why::CommandUnreadable)),
        Observation::Seen(Verdict::Unknown(Why::ExemptionUnknown)),
        Observation::Seen(Verdict::Unknown(Why::OtherUser)),
        Observation::Seen(Verdict::Unknown(Why::OwnerUnreadable)),
        Observation::Seen(Verdict::Unknown(Why::LocationUnreadable)),
    ]
}

/// Every input that is not a stray reading.
fn not_stray() -> Vec<Observation> {
    let mut all = vec![
        covered(),
        Observation::Missing,
        Observation::TableUnreadable,
    ];
    all.extend(not_judged());
    all.extend(unknown());
    all
}

/// Where a cell of the table leads.
#[derive(Debug, Clone)]
enum Next {
    /// The sighting as it was.
    Unchanged,
    /// The same sighting in this state.
    State(SightingState),
    /// A new run of suspicion that began at the time of the step.
    Suspected,
}

/// What a cell of the table says: the next sighting, the stop and the event.
#[derive(Debug, Clone)]
struct Want {
    next: Next,
    stop: Option<StopKind>,
    event: Option<WatchEvent>,
}

fn unchanged() -> Want {
    Want {
        next: Next::Unchanged,
        stop: None,
        event: None,
    }
}

fn restarts() -> Want {
    Want {
        next: Next::Suspected,
        stop: None,
        event: None,
    }
}

/// The same sighting in this state, and nothing else happens.
fn becomes_state(state: SightingState) -> Want {
    Want {
        next: Next::State(state),
        stop: None,
        event: None,
    }
}

fn stop_again(kind: StopKind) -> Want {
    Want {
        next: Next::Unchanged,
        stop: Some(kind),
        event: None,
    }
}

fn asks(kind: StopKind) -> Want {
    Want {
        next: Next::State(pending(kind)),
        stop: Some(kind),
        event: None,
    }
}

fn cleared_event(end: SightingEnd, now: i64) -> WatchEvent {
    WatchEvent::StrayCleared {
        at: at(now),
        process: pid(50, 10),
        reason: end,
        place: place(),
        origin: Origin::Itself,
    }
}

fn stopped_event(by: StopKind, now: i64) -> WatchEvent {
    WatchEvent::ProcessStopped {
        at: at(now),
        process: pid(50, 10),
        by,
        place: place(),
        origin: Origin::Itself,
    }
}

fn ends(end: SightingEnd, now: i64) -> Want {
    Want {
        next: Next::State(ended(end, now)),
        stop: None,
        event: Some(cleared_event(end, now)),
    }
}

fn is_stopped(by: StopKind, now: i64) -> Want {
    Want {
        next: Next::State(ended(SightingEnd::Stopped { by }, now)),
        stop: None,
        event: Some(stopped_event(by, now)),
    }
}

/// What a state does to each kind of input, for one time of the step.
struct Row {
    /// The state and when it is stepped.
    from: SightingState,
    now: i64,
    /// A stray reading, in the mode `shadow` and in the mode `enforce`.
    stray_in_shadow: Want,
    stray_in_enforce: Want,
    /// What every other input does, whatever the mode.
    covered: Want,
    not_judged: Want,
    unknown: Want,
    missing: Want,
    table_unreadable: Want,
}

struct Cell {
    label: String,
    from: SightingState,
    now: i64,
    mode: GuardMode,
    observation: Observation,
    want: Want,
}

impl Row {
    fn cells(self) -> Vec<Cell> {
        let mut cells = Vec::new();
        let mut add = |what: &str, mode: GuardMode, observation: Observation, want: &Want| {
            cells.push(Cell {
                label: format!(
                    "{:?} at {} / {what} / {mode:?} / {observation:?}",
                    self.from, self.now
                ),
                from: self.from,
                now: self.now,
                mode,
                observation,
                want: want.clone(),
            });
        };
        add("stray", GuardMode::Shadow, stray(), &self.stray_in_shadow);
        add("stray", GuardMode::Enforce, stray(), &self.stray_in_enforce);
        for mode in [GuardMode::Shadow, GuardMode::Enforce] {
            add("covered", mode, covered(), &self.covered);
            for observation in not_judged() {
                add("not judged", mode, observation, &self.not_judged);
            }
            for observation in unknown() {
                add("unknown", mode, observation, &self.unknown);
            }
            add("missing", mode, Observation::Missing, &self.missing);
            add(
                "table unreadable",
                mode,
                Observation::TableUnreadable,
                &self.table_unreadable,
            );
        }
        cells
    }
}

/// The rows of the table of the module doc, for the states that follow a
/// finding. A `Flagged` row exists for each mode it can have been flagged
/// under.
fn rows() -> Vec<Row> {
    use SightingEnd::{CoveredLater, ExitedItself, GoneWhileStopping, NoLongerJudged};
    let now = 130;
    let leaves = |end_on_stray: (Want, Want)| Row {
        from: flagged(115, ActiveMode::Shadow),
        now,
        stray_in_shadow: end_on_stray.0,
        stray_in_enforce: end_on_stray.1,
        covered: ends(CoveredLater, now),
        not_judged: ends(NoLongerJudged, now),
        unknown: unchanged(),
        missing: ends(ExitedItself, now),
        table_unreadable: unchanged(),
    };
    let flagged_under_shadow = leaves((unchanged(), restarts()));
    let flagged_under_enforce = Row {
        from: flagged(115, ActiveMode::Enforce),
        ..leaves((restarts(), asks(StopKind::Graceful)))
    };
    let stop_pending = |kind: StopKind, missing: Want| Row {
        from: pending(kind),
        now,
        stray_in_shadow: restarts(),
        stray_in_enforce: stop_again(kind),
        covered: ends(CoveredLater, now),
        not_judged: ends(NoLongerJudged, now),
        unknown: unchanged(),
        missing,
        table_unreadable: unchanged(),
    };
    let terminating_at = |asked_at: i64, now: i64, stray_in_enforce: Want| Row {
        from: terminating(asked_at),
        now,
        stray_in_shadow: restarts(),
        stray_in_enforce,
        covered: ends(CoveredLater, now),
        not_judged: ends(NoLongerJudged, now),
        unknown: unchanged(),
        missing: is_stopped(StopKind::Graceful, now),
        table_unreadable: unchanged(),
    };
    let grace = i64::try_from(GRACE).unwrap();
    vec![
        flagged_under_shadow,
        flagged_under_enforce,
        stop_pending(StopKind::Graceful, ends(GoneWhileStopping, now)),
        stop_pending(StopKind::Forced, is_stopped(StopKind::Graceful, now)),
        terminating_at(120, 120 + grace - 1, unchanged()),
        terminating_at(120, 120 + grace, asks(StopKind::Forced)),
        terminating_at(120, 120 + grace + 60, asks(StopKind::Forced)),
        // Not seen since the request: the first reading that finds it there is
        // noted, whatever the mode, and nothing is sent.
        Row {
            from: killing(120, false),
            now,
            stray_in_shadow: becomes_state(killing(120, true)),
            stray_in_enforce: becomes_state(killing(120, true)),
            covered: ends(CoveredLater, now),
            not_judged: ends(NoLongerJudged, now),
            unknown: becomes_state(killing(120, true)),
            missing: is_stopped(StopKind::Forced, now),
            table_unreadable: unchanged(),
        },
        Row {
            from: killing(120, true),
            now,
            stray_in_shadow: unchanged(),
            stray_in_enforce: unchanged(),
            covered: ends(CoveredLater, now),
            not_judged: ends(NoLongerJudged, now),
            unknown: unchanged(),
            missing: is_stopped(StopKind::Forced, now),
            table_unreadable: unchanged(),
        },
        // Refused: never asked again, in any mode, and followed to the end.
        Row {
            from: refused(StopKind::Graceful, 120),
            now,
            stray_in_shadow: unchanged(),
            stray_in_enforce: unchanged(),
            covered: ends(CoveredLater, now),
            not_judged: ends(NoLongerJudged, now),
            unknown: unchanged(),
            missing: ends(ExitedItself, now),
            table_unreadable: unchanged(),
        },
        Row {
            from: refused(StopKind::Forced, 120),
            now,
            stray_in_shadow: unchanged(),
            stray_in_enforce: unchanged(),
            covered: ends(CoveredLater, now),
            not_judged: ends(NoLongerJudged, now),
            unknown: unchanged(),
            missing: ends(ExitedItself, now),
            table_unreadable: unchanged(),
        },
    ]
}

fn check(cell: &Cell) {
    let before = sighting(BEGAN, cell.from);
    let step = step(Some(before.clone()), cell.observation, cell.now, cell.mode);
    let label = &cell.label;
    assert_eq!(step.stop, cell.want.stop, "{label}");
    assert_eq!(step.event, cell.want.event, "{label}");
    let expected = match &cell.want.next {
        Next::Unchanged => Some(before),
        Next::State(state) => Some(sighting(BEGAN, *state)),
        Next::Suspected => Some(sighting(cell.now, suspected(cell.now))),
    };
    assert_eq!(step.next, expected, "{label}");
}

#[test]
fn every_cell_of_the_table_does_what_the_table_says() {
    let cells: Vec<Cell> = rows().into_iter().flat_map(Row::cells).collect();
    assert!(cells.len() > 150, "the table was not enumerated");
    for cell in &cells {
        check(cell);
    }
}

#[test]
fn a_process_never_seen_that_is_a_stray_is_suspected_from_now_in_every_mode_that_follows() {
    for mode in [GuardMode::Shadow, GuardMode::Enforce] {
        let next = step(None, stray(), 100, mode);
        assert_eq!(next.next, Some(sighting(100, suspected(100))), "{mode:?}");
        assert_eq!((next.stop, next.event), (None, None));
    }
}

#[test]
fn a_process_never_seen_that_is_anything_else_is_not_followed() {
    for mode in [GuardMode::Shadow, GuardMode::Enforce, GuardMode::Off] {
        for observation in not_stray() {
            let next = step(None, observation, 100, mode);
            assert_eq!(
                next,
                Step {
                    next: None,
                    stop: None,
                    event: None
                },
                "{mode:?} {observation:?}"
            );
        }
    }
}

#[test]
fn a_suspected_stray_stays_suspected_until_the_confirming_time_has_passed() {
    for mode in [GuardMode::Shadow, GuardMode::Enforce] {
        for now in [101, 110, 114] {
            let next = step(Some(sighting(100, suspected(100))), stray(), now, mode);
            assert_eq!(next.next, Some(sighting(100, suspected(100))), "at {now}");
            assert_eq!((next.stop, next.event), (None, None));
        }
    }
}

#[test]
fn a_suspected_stray_is_flagged_under_the_mode_when_the_confirming_time_has_passed_and_not_yet_stopped()
 {
    for (mode, under) in [
        (GuardMode::Shadow, ActiveMode::Shadow),
        (GuardMode::Enforce, ActiveMode::Enforce),
    ] {
        for now in [115, 116, 400] {
            let next = step(Some(sighting(100, suspected(100))), stray(), now, mode);
            assert_eq!(
                next.next,
                Some(sighting(100, flagged(now, under))),
                "{mode:?} at {now}"
            );
            assert_eq!(next.stop, None, "a stray is flagged before it is stopped");
            assert_eq!(
                next.event,
                Some(WatchEvent::StraySeen {
                    at: at(now),
                    process: pid(50, 10),
                    recipe: recipe_name("cargo"),
                    place: place(),
                    origin: Origin::Itself,
                })
            );
        }
    }
}

#[test]
fn a_suspected_process_is_dropped_by_any_input_that_is_not_a_stray_reading() {
    for mode in [GuardMode::Shadow, GuardMode::Enforce] {
        for observation in not_stray() {
            let next = step(Some(sighting(100, suspected(100))), observation, 105, mode);
            assert_eq!(
                next,
                Step {
                    next: None,
                    stop: None,
                    event: None
                },
                "{mode:?} {observation:?}"
            );
        }
    }
}

#[test]
fn the_confirming_time_starts_again_after_a_reading_that_is_not_a_stray() {
    let mode = GuardMode::Enforce;
    let mut current = step(None, stray(), 100, mode).next;
    current = step(current, stray(), 110, mode).next;
    assert_eq!(current, Some(sighting(100, suspected(100))));
    current = step(current, Observation::TableUnreadable, 112, mode).next;
    assert_eq!(current, None);
    current = step(current, stray(), 114, mode).next;
    assert_eq!(current, Some(sighting(114, suspected(114))));
    let still = step(current, stray(), 120, mode);
    assert_eq!(
        still.next,
        Some(sighting(114, suspected(114))),
        "6 s of 15 s"
    );
    assert_eq!((still.stop, still.event), (None, None));
    let flagged_now = step(still.next, stray(), 129, mode);
    assert_eq!(
        flagged_now.next,
        Some(sighting(114, flagged(129, ActiveMode::Enforce)))
    );
    assert_eq!(flagged_now.stop, None);
}

#[test]
fn an_ended_sighting_is_never_stepped_again() {
    let mut inputs = not_stray();
    inputs.push(stray());
    for end in SightingEnd::all() {
        for mode in [GuardMode::Shadow, GuardMode::Enforce, GuardMode::Off] {
            for observation in &inputs {
                let before = sighting(0, ended(end, 50));
                let next = step(Some(before.clone()), *observation, 900, mode);
                assert_eq!(next.next, Some(before), "{end:?} {mode:?} {observation:?}");
                assert_eq!((next.stop, next.event), (None, None));
            }
        }
    }
}

#[test]
fn a_process_that_is_a_stray_again_after_an_ended_sighting_starts_a_new_one() {
    let ended = step(
        Some(sighting(100, flagged(115, ActiveMode::Shadow))),
        Observation::Missing,
        130,
        GuardMode::Shadow,
    )
    .next;
    assert!(ended.is_some_and(|sighting| !sighting.is_live()));
    let again = step(None, stray(), 500, GuardMode::Shadow).next.unwrap();
    assert_eq!(again.began_at(), at(500));
    assert!(again.is_live());
}

#[test]
fn a_process_is_asked_each_kind_of_stop_once_when_the_asking_is_recorded_each_time() {
    let mode = GuardMode::Enforce;
    let mut asked = Vec::new();
    let mut current = Some(sighting(100, flagged(115, ActiveMode::Enforce)));
    let mut now = 120;
    let run = |current: &mut Option<Sighting>, now: i64, asked: &mut Vec<StopKind>| {
        let next = step(current.take(), stray(), now, mode);
        asked.extend(next.stop);
        *current = next.next;
        next.stop
    };

    // The decision to ask gently, and its answer.
    assert_eq!(run(&mut current, now, &mut asked), Some(StopKind::Graceful));
    let answer = current
        .take()
        .unwrap()
        .stop_answered(StopOutcome::Asked, at(now));
    assert_eq!(answer.next.state(), terminating(now));
    current = Some(answer.next);

    // Every round of the grace passes without a second request of the kind.
    for tick in 1..GRACE {
        now = 120 + i64::try_from(tick).unwrap();
        assert_eq!(run(&mut current, now, &mut asked), None, "at {now}");
    }
    // The grace is over: the other kind is decided, and answered.
    now = 120 + i64::try_from(GRACE).unwrap();
    assert_eq!(run(&mut current, now, &mut asked), Some(StopKind::Forced));
    let answer = current
        .take()
        .unwrap()
        .stop_answered(StopOutcome::Asked, at(now));
    assert_eq!(answer.next.state(), killing(now, false));
    assert!(
        !answer.next.not_stopping(),
        "no round has seen it since the request"
    );
    current = Some(answer.next);

    // A process that stays does not get a third request, however long.
    for tick in 1..50 {
        assert_eq!(run(&mut current, now + tick, &mut asked), None);
    }
    assert_eq!(asked, [StopKind::Graceful, StopKind::Forced]);
    assert!(current.is_some_and(|sighting| sighting.not_stopping()));
}

#[test]
fn a_sighting_that_was_asked_returns_no_stop_of_the_kind_it_was_asked_whatever_it_reads() {
    let mut inputs = not_stray();
    inputs.push(stray());
    for observation in inputs {
        for now in [121, 130, 5_000] {
            for (state, forbidden) in [
                (terminating(120), StopKind::Graceful),
                (killing(120, false), StopKind::Graceful),
                (killing(120, false), StopKind::Forced),
                (killing(120, true), StopKind::Graceful),
                (killing(120, true), StopKind::Forced),
                (refused(StopKind::Graceful, 120), StopKind::Graceful),
                (refused(StopKind::Graceful, 120), StopKind::Forced),
                (refused(StopKind::Forced, 120), StopKind::Graceful),
                (refused(StopKind::Forced, 120), StopKind::Forced),
            ] {
                let next = step(
                    Some(sighting(100, state)),
                    observation,
                    now,
                    GuardMode::Enforce,
                );
                assert_ne!(
                    next.stop,
                    Some(forbidden),
                    "{state:?} {observation:?} {now}"
                );
            }
        }
    }
}

#[test]
fn switching_the_mode_never_stops_a_process_on_what_was_seen_under_the_other_mode() {
    // Flagged under shadow, the mode is enforce now: suspected again, so the
    // process is confirmed for the whole time before it can be asked.
    let flagged_in_shadow = Some(sighting(100, flagged(115, ActiveMode::Shadow)));
    let reset = step(flagged_in_shadow, stray(), 200, GuardMode::Enforce);
    assert_eq!(reset.stop, None);
    assert_eq!(reset.event, None);
    assert_eq!(reset.next, Some(sighting(200, suspected(200))));

    let mut current = reset.next;
    for now in [205, 210, 214] {
        let next = step(current, stray(), now, GuardMode::Enforce);
        assert_eq!(next.stop, None, "at {now}");
        assert_eq!(next.event, None, "at {now}");
        current = next.next;
    }
    let flagged_again = step(current, stray(), 215, GuardMode::Enforce);
    assert_eq!(
        flagged_again.stop, None,
        "flagged first, stopped a round later"
    );
    assert_eq!(
        flagged_again.next,
        Some(sighting(200, flagged(215, ActiveMode::Enforce)))
    );
    let asked = step(flagged_again.next, stray(), 220, GuardMode::Enforce);
    assert_eq!(asked.stop, Some(StopKind::Graceful));

    // The other way: flagged under enforce, the mode is shadow now.
    let flagged_in_enforce = Some(sighting(100, flagged(115, ActiveMode::Enforce)));
    let back = step(flagged_in_enforce, stray(), 300, GuardMode::Shadow);
    assert_eq!((back.stop, back.event), (None, None));
    assert_eq!(back.next, Some(sighting(300, suspected(300))));
}

#[test]
fn a_process_that_was_being_stopped_under_enforce_is_suspected_again_by_a_stray_reading_in_shadow()
{
    // R-G9: `StopPending` and `Terminating` do not remember the mode they were
    // decided under, which was `enforce`, so a stray reading in another mode
    // suspects them again, with nothing recorded and nothing sent. A later
    // `enforce` confirms them for the whole time before it sends anything.
    for state in [
        pending(StopKind::Graceful),
        pending(StopKind::Forced),
        terminating(120),
    ] {
        let reset = step(Some(sighting(100, state)), stray(), 400, GuardMode::Shadow);
        assert_eq!((reset.stop, reset.event), (None, None), "{state:?}");
        assert_eq!(reset.next, Some(sighting(400, suspected(400))), "{state:?}");

        let mut current = reset.next;
        for now in [405, 410, 414] {
            let next = step(current, stray(), now, GuardMode::Enforce);
            assert_eq!((next.stop, next.event), (None, None), "{state:?} at {now}");
            current = next.next;
        }
        let flagged_again = step(current, stray(), 415, GuardMode::Enforce);
        assert_eq!(
            flagged_again.stop, None,
            "{state:?}: flagged, not yet asked"
        );
        assert_eq!(
            flagged_again.next,
            Some(sighting(400, flagged(415, ActiveMode::Enforce))),
            "{state:?}"
        );
        let asked = step(flagged_again.next, stray(), 420, GuardMode::Enforce);
        assert_eq!(
            asked.stop,
            Some(StopKind::Graceful),
            "{state:?}: asked gently first, whatever it was asked before"
        );
    }
}

#[test]
fn a_killing_and_a_refused_sighting_are_kept_by_every_mode_and_never_send_anything() {
    for state in [
        killing(120, false),
        killing(120, true),
        refused(StopKind::Graceful, 120),
        refused(StopKind::Forced, 120),
    ] {
        for mode in [GuardMode::Shadow, GuardMode::Enforce] {
            let next = step(Some(sighting(100, state)), stray(), 900, mode);
            assert_eq!(next.stop, None, "{state:?} {mode:?}");
            assert_eq!(next.event, None, "{state:?} {mode:?}");
            let kept = next.next.unwrap();
            assert!(kept.is_live(), "{state:?} {mode:?}");
            assert_eq!(kept.began_at(), at(100), "{state:?} {mode:?}");
        }
    }
}

#[test]
fn a_refused_process_stays_a_finding_that_could_not_be_stopped_until_it_is_gone() {
    // The round after the refusal and every round after it ask nothing and
    // record nothing; the process going away ends it as ended, not stopped.
    let mut current = Some(sighting(100, refused(StopKind::Graceful, 120)));
    for now in (125..400).step_by(5) {
        let next = step(current, stray(), now, GuardMode::Enforce);
        assert_eq!((next.stop, next.event), (None, None), "at {now}");
        current = next.next;
    }
    assert_eq!(
        current.as_ref().map(Sighting::standing),
        Some(Standing::Refused)
    );
    let gone = step(current, Observation::Missing, 400, GuardMode::Enforce);
    assert_eq!(gone.stop, None);
    assert_eq!(
        gone.event,
        Some(cleared_event(SightingEnd::ExitedItself, 400))
    );
    assert_eq!(
        gone.next,
        Some(sighting(100, ended(SightingEnd::ExitedItself, 400)))
    );
}

#[test]
fn turning_the_guard_off_ends_what_is_followed_and_asks_for_nothing() {
    for state in [
        flagged(115, ActiveMode::Shadow),
        flagged(115, ActiveMode::Enforce),
        pending(StopKind::Graceful),
        pending(StopKind::Forced),
        terminating(120),
        killing(120, false),
        killing(120, true),
        refused(StopKind::Graceful, 120),
        refused(StopKind::Forced, 120),
    ] {
        for observation in not_stray().into_iter().chain([stray()]) {
            let next = step(Some(sighting(100, state)), observation, 200, GuardMode::Off);
            assert_eq!(
                next.next,
                Some(sighting(100, ended(SightingEnd::GuardOff, 200))),
                "{state:?} {observation:?}"
            );
            assert_eq!(next.stop, None);
            assert_eq!(next.event, Some(cleared_event(SightingEnd::GuardOff, 200)));
        }
    }
    let suspected = sighting(100, suspected(100)).switch_off(at(200));
    assert_eq!(
        suspected,
        Step {
            next: None,
            stop: None,
            event: None
        }
    );
    let over = sighting(0, ended(SightingEnd::ExitedItself, 150));
    let kept = over.clone().switch_off(at(200));
    assert_eq!(
        kept,
        Step {
            next: Some(over),
            stop: None,
            event: None
        }
    );
}

fn answered(state: SightingState, outcome: StopOutcome) -> Answered {
    sighting(BEGAN, state).stop_answered(outcome, at(140))
}

fn becomes(state: SightingState, event: WatchEvent) -> Answered {
    Answered {
        next: sighting(BEGAN, state),
        event: Some(event),
    }
}

#[test]
fn every_cell_of_the_table_of_answers_does_what_it_says() {
    let asked = |kind| WatchEvent::StopAsked {
        at: at(140),
        process: pid(50, 10),
        kind,
        place: place(),
        origin: Origin::Itself,
    };
    let denied = |kind| WatchEvent::StopDenied {
        at: at(140),
        process: pid(50, 10),
        kind,
        place: place(),
        origin: Origin::Itself,
    };
    let graceful = pending(StopKind::Graceful);
    let forced = pending(StopKind::Forced);

    assert_eq!(
        answered(graceful, StopOutcome::Asked),
        becomes(terminating(140), asked(StopKind::Graceful))
    );
    assert_eq!(
        answered(forced, StopOutcome::Asked),
        becomes(killing(140, false), asked(StopKind::Forced))
    );
    for gone in [StopOutcome::NotThere, StopOutcome::Replaced] {
        assert_eq!(
            answered(graceful, gone),
            becomes(
                ended(SightingEnd::ExitedItself, 140),
                cleared_event(SightingEnd::ExitedItself, 140)
            ),
            "{gone:?}: it is not recorded as stopped"
        );
        assert_eq!(
            answered(forced, gone),
            becomes(
                ended(
                    SightingEnd::Stopped {
                        by: StopKind::Graceful
                    },
                    140
                ),
                stopped_event(StopKind::Graceful, 140)
            ),
            "{gone:?}"
        );
    }
    // A refusal keeps the finding, in a state that is never asked again, and
    // is recorded once.
    assert_eq!(
        answered(graceful, StopOutcome::Denied),
        becomes(refused(StopKind::Graceful, 140), denied(StopKind::Graceful))
    );
    assert_eq!(
        answered(forced, StopOutcome::Denied),
        becomes(refused(StopKind::Forced, 140), denied(StopKind::Forced))
    );
}

#[test]
fn an_answer_changes_nothing_in_a_state_that_was_not_to_be_asked() {
    for state in [
        suspected(100),
        flagged(115, ActiveMode::Shadow),
        flagged(115, ActiveMode::Enforce),
        terminating(120),
        killing(120, false),
        killing(120, true),
        refused(StopKind::Graceful, 120),
        refused(StopKind::Forced, 120),
        ended(SightingEnd::ExitedItself, 130),
    ] {
        for outcome in [
            StopOutcome::Asked,
            StopOutcome::NotThere,
            StopOutcome::Replaced,
            StopOutcome::Denied,
        ] {
            let before = sighting(BEGAN, state);
            let next = before.clone().stop_answered(outcome, at(140));
            assert_eq!(
                next,
                Answered {
                    next: before,
                    event: None
                },
                "{state:?} {outcome:?}"
            );
        }
    }
}

#[test]
fn a_stop_ends_as_stopped_only_from_a_state_that_asked() {
    // Whatever the input, `Stopped` is reached only from the states in which a
    // stop was asked (R-G7 and the rules after the table).
    let states = [
        suspected(100),
        flagged(115, ActiveMode::Shadow),
        flagged(115, ActiveMode::Enforce),
        pending(StopKind::Graceful),
        pending(StopKind::Forced),
        terminating(120),
        killing(120, false),
        killing(120, true),
        refused(StopKind::Graceful, 120),
        refused(StopKind::Forced, 120),
    ];
    let asked = |state: SightingState| {
        matches!(
            state,
            SightingState::Terminating { .. }
                | SightingState::Killing { .. }
                | SightingState::StopPending {
                    kind: StopKind::Forced
                }
        )
    };
    let mut inputs = not_stray();
    inputs.push(stray());
    for state in states {
        for mode in [GuardMode::Shadow, GuardMode::Enforce, GuardMode::Off] {
            for observation in &inputs {
                let next = step(Some(sighting(100, state)), *observation, 400, mode);
                let reached = matches!(
                    next.next.map(|s| s.state()),
                    Some(SightingState::Ended {
                        end: SightingEnd::Stopped { .. },
                        ..
                    })
                );
                assert!(
                    !reached || asked(state),
                    "{state:?} {mode:?} {observation:?}"
                );
            }
        }
    }
}

#[test]
fn a_mode_is_written_as_its_name_and_no_other_text_is_a_mode() {
    for mode in GuardMode::ALL {
        assert_eq!(GuardMode::from_name(mode.name()), Some(mode));
    }
    assert_eq!(GuardMode::Off.name(), "off");
    assert_eq!(GuardMode::Shadow.name(), "shadow");
    assert_eq!(GuardMode::Enforce.name(), "enforce");
    assert_eq!(GuardMode::from_name("Shadow"), None);
    assert_eq!(GuardMode::from_name("on"), None);
    assert_eq!(
        GuardMode::names_text(),
        "\"off\", \"shadow\" and \"enforce\""
    );
}

#[test]
fn a_finding_can_be_made_under_shadow_and_enforce_and_never_under_off() {
    assert_eq!(GuardMode::Off.active(), None);
    assert_eq!(GuardMode::Shadow.active(), Some(ActiveMode::Shadow));
    assert_eq!(GuardMode::Enforce.active(), Some(ActiveMode::Enforce));
    for active in [ActiveMode::Shadow, ActiveMode::Enforce] {
        assert_eq!(active.mode().active(), Some(active));
        assert_eq!(ActiveMode::from_name(active.name()), Some(active));
    }
    assert_eq!(ActiveMode::from_name("off"), None);
    assert_eq!(ActiveMode::from_name("bogus"), None);
}

#[test]
fn every_end_has_one_name_and_a_stop_is_named_after_its_kind() {
    let ends = SightingEnd::all();
    let mut names: Vec<String> = ends.iter().map(|end| end.name()).collect();
    for end in &ends {
        assert_eq!(SightingEnd::from_name(&end.name()), Some(*end));
    }
    for kind in StopKind::ALL {
        let stopped = SightingEnd::Stopped { by: kind };
        assert_eq!(stopped.name(), format!("stopped_{}", kind.name()));
    }
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), ends.len());
    assert_eq!(SightingEnd::from_name("stopped"), None);
}

#[test]
fn the_kinds_of_every_end_cover_every_kind_of_end() {
    let mut kinds: Vec<SightingEndKind> = SightingEnd::all().iter().map(|end| end.kind()).collect();
    kinds.dedup();
    assert_eq!(kinds, SightingEndKind::ALL);
}

#[test]
fn a_state_tells_its_name_standing_and_how_far_the_asking_has_got() {
    let all = [
        (
            suspected(100),
            "suspected",
            SightingStateKind::Suspected,
            Standing::Suspected,
            None,
            false,
        ),
        (
            flagged(115, ActiveMode::Shadow),
            "flagged",
            SightingStateKind::Flagged,
            Standing::Stray,
            None,
            false,
        ),
        (
            pending(StopKind::Forced),
            "stop_pending",
            SightingStateKind::StopPending,
            Standing::Stopping,
            Some(Stopping::Pending(StopKind::Forced)),
            false,
        ),
        (
            terminating(120),
            "terminating",
            SightingStateKind::Terminating,
            Standing::Stopping,
            Some(Stopping::Asked {
                kind: StopKind::Graceful,
                at: at(120),
            }),
            false,
        ),
        (
            killing(120, false),
            "killing",
            SightingStateKind::Killing,
            Standing::Stopping,
            Some(Stopping::Asked {
                kind: StopKind::Forced,
                at: at(120),
            }),
            false,
        ),
        (
            killing(120, true),
            "killing",
            SightingStateKind::Killing,
            Standing::Stopping,
            Some(Stopping::Asked {
                kind: StopKind::Forced,
                at: at(120),
            }),
            true,
        ),
        (
            refused(StopKind::Graceful, 121),
            "refused",
            SightingStateKind::Refused,
            Standing::Refused,
            Some(Stopping::Refused {
                kind: StopKind::Graceful,
                at: at(121),
            }),
            false,
        ),
        (
            ended(SightingEnd::GuardOff, 130),
            "ended",
            SightingStateKind::Ended,
            Standing::Cleared,
            None,
            false,
        ),
    ];
    let mut names = Vec::new();
    for (state, name, kind, standing, stopping, not_stopping) in all {
        let sighting = sighting(BEGAN, state);
        assert_eq!(state.name(), name);
        assert_eq!(state.kind(), kind, "{name}");
        assert_eq!(kind.name(), name);
        assert_eq!(SightingStateKind::from_name(name), Some(kind));
        assert_eq!(kind.standing(), standing, "{name}");
        assert_eq!(state.standing(), standing, "{name}");
        assert_eq!(sighting.standing(), standing, "{name}");
        assert_eq!(sighting.stopping(), stopping, "{name}");
        assert_eq!(sighting.not_stopping(), not_stopping, "{name}");
        assert_eq!(sighting.is_live(), standing != Standing::Cleared, "{name}");
        assert_eq!(
            standing.is_finding(),
            matches!(
                standing,
                Standing::Stray | Standing::Stopping | Standing::Refused
            )
        );
        names.push(name);
    }
    names.dedup();
    assert_eq!(names.len(), 7, "each state has a name of its own");
}

#[test]
fn how_far_the_asking_has_got_is_named_and_has_its_kind() {
    for (stopping, name, kind) in [
        (
            Stopping::Pending(StopKind::Graceful),
            "pending",
            StopKind::Graceful,
        ),
        (
            Stopping::Asked {
                kind: StopKind::Forced,
                at: at(1),
            },
            "asked",
            StopKind::Forced,
        ),
        (
            Stopping::Refused {
                kind: StopKind::Forced,
                at: at(1),
            },
            "refused",
            StopKind::Forced,
        ),
    ] {
        assert_eq!(stopping.name(), name);
        assert_eq!(stopping.kind(), kind);
    }
}

#[test]
fn a_sighting_tells_what_it_follows() {
    let sighting = sighting(100, flagged(115, ActiveMode::Enforce));
    assert_eq!(sighting.process(), pid(50, 10));
    assert_eq!(sighting.recipe(), &recipe_name("cargo"));
    assert_eq!(sighting.command().program, "cargo");
    assert_eq!(sighting.command().args, ["build"]);
    assert_eq!(sighting.subject(), &subject());
    assert_eq!(sighting.began_at(), at(100));
    assert_eq!(sighting.state(), flagged(115, ActiveMode::Enforce));
}

#[test]
fn a_suspected_sighting_began_when_it_was_first_suspected() {
    let sighting =
        Sighting::from_parts(subject(), at(7), SightingState::Suspected { since: at(9) });
    assert_eq!(sighting.began_at(), at(9));
}

/// One state of each kind, in the order of [`SightingStateKind::ALL`].
fn each_state() -> [SightingState; 7] {
    [
        suspected(BEGAN),
        flagged(115, ActiveMode::Enforce),
        pending(StopKind::Forced),
        terminating(120),
        killing(120, true),
        refused(StopKind::Graceful, 121),
        ended(
            SightingEnd::Stopped {
                by: StopKind::Forced,
            },
            130,
        ),
    ]
}

#[test]
fn each_state_of_the_table_is_of_the_kind_in_its_place() {
    let kinds: Vec<SightingStateKind> = each_state().into_iter().map(SightingState::kind).collect();
    assert_eq!(kinds, SightingStateKind::ALL);
}

#[test]
fn a_sighting_of_every_state_is_made_again_from_its_kind_and_its_parts() {
    for state in each_state() {
        let s = sighting(BEGAN, state);
        assert_eq!(
            Sighting::from_stored(
                s.subject().clone(),
                s.began_at(),
                s.state().kind(),
                s.state_parts()
            ),
            Ok(s),
            "{}",
            state.name()
        );
    }
}

#[test]
fn a_suspected_sighting_that_a_step_made_below_a_stray_is_made_again_from_its_parts() {
    let below = Subject {
        origin: Origin::Below {
            root: pid(40, 10),
            since: at(90),
        },
        ..subject()
    };
    let made = Sighting::step(None, &below, stray(), at(120), &policy(GuardMode::Shadow));
    let s = made
        .next
        .expect("a stray that is not followed is suspected");
    assert_eq!(
        s.began_at(),
        at(90),
        "it counts from when its root was first suspected"
    );
    assert_eq!(s.state(), suspected(90));
    assert_eq!(s.state_parts(), none());
    assert_eq!(
        Sighting::from_stored(
            s.subject().clone(),
            s.began_at(),
            s.state().kind(),
            s.state_parts()
        ),
        Ok(s)
    );
}

/// The parts of a state that holds none.
fn none() -> StateParts {
    StateParts {
        at: None,
        end: None,
        under: None,
        stop: None,
        seen_since: None,
    }
}

/// `parts` with `part` taken away if it is there, and put there if it is not.
fn flipped(parts: StateParts, part: StatePart) -> StateParts {
    let mut parts = parts;
    match part {
        StatePart::At => parts.at = parts.at.map_or(Some(at(1)), |_| None),
        StatePart::End => parts.end = parts.end.map_or(Some(SightingEnd::GuardOff), |_| None),
        StatePart::Under => {
            parts.under = parts.under.map_or(Some(ActiveMode::Shadow), |_| None);
        }
        StatePart::Stop => parts.stop = parts.stop.map_or(Some(StopKind::Graceful), |_| None),
        StatePart::SeenSince => parts.seen_since = parts.seen_since.map_or(Some(false), |_| None),
    }
    parts
}

#[test]
fn a_part_that_does_not_fit_the_kind_is_named() {
    let from = |kind, parts| Sighting::from_stored(subject(), at(BEGAN), kind, parts);
    // Each part of each kind, missing if the kind has it and there if it has
    // not, is the one named.
    for state in each_state() {
        let kind = state.kind();
        let parts = sighting(BEGAN, state).state_parts();
        for part in [
            StatePart::At,
            StatePart::End,
            StatePart::Under,
            StatePart::Stop,
            StatePart::SeenSince,
        ] {
            assert_eq!(
                from(kind, flipped(parts, part)),
                Err(MisfitPart(part)),
                "{} with {part:?} flipped",
                state.name()
            );
        }
    }
    // With two parts wrong the first in the order of the fields is named.
    let both = |kind, parts: StateParts, first| {
        assert_eq!(from(kind, parts), Err(MisfitPart(first)), "{kind:?}");
    };
    both(SightingStateKind::Refused, none(), StatePart::At);
    both(
        SightingStateKind::Ended,
        StateParts {
            at: Some(at(1)),
            ..none()
        },
        StatePart::End,
    );
    both(
        SightingStateKind::Flagged,
        StateParts {
            at: Some(at(1)),
            stop: Some(StopKind::Graceful),
            ..none()
        },
        StatePart::Under,
    );
    both(
        SightingStateKind::Suspected,
        StateParts {
            stop: Some(StopKind::Graceful),
            seen_since: Some(true),
            ..none()
        },
        StatePart::Stop,
    );
    // A kind with no part takes a sighting that began when it was suspected.
    assert_eq!(
        from(SightingStateKind::Suspected, none()),
        Ok(sighting(BEGAN, suspected(BEGAN)))
    );
}

#[test]
fn a_state_tells_whether_and_when_it_ended_and_when_it_was_flagged() {
    let stopped = SightingEnd::Stopped {
        by: StopKind::Forced,
    };
    let all = [
        (suspected(BEGAN), None, None),
        (flagged(115, ActiveMode::Enforce), None, Some(at(115))),
        (pending(StopKind::Forced), None, None),
        (terminating(120), None, None),
        (killing(120, true), None, None),
        (refused(StopKind::Graceful, 121), None, None),
        (
            ended(stopped, 130),
            Some(Finish {
                at: at(130),
                end: stopped,
            }),
            None,
        ),
    ];
    assert_eq!(all.len(), SightingStateKind::ALL.len());
    for (state, finish, flagged_at) in all {
        let name = state.name();
        let sighting = sighting(BEGAN, state);
        assert_eq!(state.finish(), finish, "{name}");
        assert_eq!(sighting.finish(), finish, "{name}");
        assert_eq!(sighting.flagged_at(), flagged_at, "{name}");
        assert_eq!(
            sighting.finish().is_some(),
            sighting.standing() == Standing::Cleared,
            "{name}"
        );
        assert_eq!(
            sighting.flagged_at().is_some(),
            sighting.standing() == Standing::Stray,
            "{name}"
        );
    }
}
