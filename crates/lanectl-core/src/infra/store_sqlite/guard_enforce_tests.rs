//! What the guard keeps when it can stop what it finds: the states of a finding
//! that is being asked to stop, the mode a finding was made under, the new
//! events, and the sixth migration, which has to keep what the guard in the
//! mode `shadow` wrote.

use std::path::Path;

use super::codes::RowError;
use super::sighting_row::SightingRow;
use super::test_fixtures::{at, opened, raw};
use super::{sighting_row, watch_row};
use crate::app::ports::{Store, StoreError};
use crate::domain::guard::{
    ActiveMode, CommandSummary, Origin, Place, Sighting, SightingEnd, SightingState, Standing,
    StopKind, Subject,
};
use crate::domain::ids::RecipeName;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(1))
}

fn subject(pid: u32) -> Subject {
    Subject {
        process: process(pid),
        recipe: RecipeName::new("cargo").unwrap(),
        command: CommandSummary {
            program: "cargo".into(),
            args: vec!["build".into()],
        },
        place: Place::NotRecorded,
        origin: Origin::Itself,
    }
}

fn sighting(pid: u32, began: i64, state: SightingState) -> Sighting {
    Sighting::from_parts(subject(pid), at(began), state)
}

fn flagged_under(pid: u32, under: ActiveMode) -> Sighting {
    sighting(pid, 100, SightingState::Flagged { at: at(115), under })
}

fn killing(asked_at: i64, seen_since: bool) -> SightingState {
    SightingState::Killing {
        asked_at: at(asked_at),
        seen_since,
    }
}

fn refused(pid: u32) -> Sighting {
    sighting(
        pid,
        100,
        SightingState::Refused {
            kind: StopKind::Forced,
            at: at(130),
        },
    )
}

async fn put(store: &super::test_fixtures::Opened, sightings: Vec<Sighting>) {
    store
        .handle
        .write(move |tx| sightings.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
}

async fn live(store: &super::test_fixtures::Opened) -> Vec<Sighting> {
    store.handle.read(|tx| tx.live_sightings()).await.unwrap()
}

fn count(db: &Path, table: &str) -> i64 {
    raw(db)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn a_sighting_in_each_state_a_finding_can_have_reads_back_as_written() {
    let store = opened(BUSY).await;
    let all = vec![
        flagged_under(10, ActiveMode::Shadow),
        flagged_under(11, ActiveMode::Enforce),
        sighting(
            12,
            100,
            SightingState::StopPending {
                kind: StopKind::Graceful,
            },
        ),
        sighting(
            13,
            100,
            SightingState::StopPending {
                kind: StopKind::Forced,
            },
        ),
        sighting(14, 100, SightingState::Terminating { asked_at: at(120) }),
        sighting(15, 100, killing(125, false)),
        sighting(16, 100, killing(125, true)),
        sighting(
            17,
            100,
            SightingState::Refused {
                kind: StopKind::Graceful,
                at: at(121),
            },
        ),
        sighting(
            18,
            100,
            SightingState::Refused {
                kind: StopKind::Forced,
                at: at(131),
            },
        ),
    ];
    put(&store, all.clone()).await;
    assert_eq!(live(&store).await, all);
    let shown = store
        .handle
        .read(|tx| tx.recent_sightings(10))
        .await
        .unwrap();
    assert_eq!(shown, all, "every finding that is not over is shown");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_ended_sighting_of_every_reason_reads_back_as_written() {
    let store = opened(BUSY).await;
    let all: Vec<Sighting> = (20..)
        .zip(SightingEnd::all())
        .map(|(pid, end)| sighting(pid, 100, SightingState::Ended { at: at(130), end }))
        .collect();
    assert_eq!(all.len(), SightingEnd::all().len());
    put(&store, all.clone()).await;
    assert!(live(&store).await.is_empty());
    let mut read = store
        .handle
        .read(|tx| tx.recent_sightings(100))
        .await
        .unwrap();
    read.sort_by_key(|s| s.process().pid());
    assert_eq!(read, all);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_stored_text_of_a_reason_is_the_one_the_domain_names() {
    let store = opened(BUSY).await;
    let all: Vec<Sighting> = (20..)
        .zip(SightingEnd::all())
        .map(|(pid, end)| sighting(pid, 100, SightingState::Ended { at: at(130), end }))
        .collect();
    put(&store, all).await;
    let conn = raw(&store.db());
    for (pid, name) in (20_i64..).zip(SightingEnd::all().iter().map(|end| end.name())) {
        let stored: String = conn
            .query_row(
                "SELECT end_reason FROM sightings WHERE pid = ?1",
                [pid],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, name);
    }
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_finding_that_went_back_to_suspected_replaces_the_live_row_of_its_process() {
    let store = opened(BUSY).await;
    let ended = sighting(
        10,
        50,
        SightingState::Ended {
            at: at(80),
            end: SightingEnd::CoveredLater,
        },
    );
    put(
        &store,
        vec![ended.clone(), flagged_under(10, ActiveMode::Shadow)],
    )
    .await;
    let again = sighting(10, 200, SightingState::Suspected { since: at(200) });
    put(&store, vec![again.clone()]).await;
    assert_eq!(live(&store).await, [again]);
    assert_eq!(
        count(&store.db(), "sightings"),
        2,
        "the earlier run of readings is gone, the record of what ended is kept"
    );
    let recent = store
        .handle
        .read(|tx| tx.recent_sightings(10))
        .await
        .unwrap();
    assert_eq!(recent, [ended]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_conditions_on_state_know_the_states_of_a_finding_that_is_being_stopped() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![
            sighting(10, 100, SightingState::Suspected { since: at(100) }),
            flagged_under(11, ActiveMode::Enforce),
            sighting(
                12,
                100,
                SightingState::StopPending {
                    kind: StopKind::Graceful,
                },
            ),
            sighting(13, 100, SightingState::Terminating { asked_at: at(120) }),
            sighting(14, 100, killing(125, true)),
            sighting(
                15,
                100,
                SightingState::Ended {
                    at: at(130),
                    end: SightingEnd::ExitedItself,
                },
            ),
            refused(16),
        ],
    )
    .await;
    let pids = |condition: String| -> Vec<i64> {
        let conn = raw(&store.db());
        let mut statement = conn
            .prepare(&format!(
                "SELECT pid FROM sightings WHERE {condition} ORDER BY pid"
            ))
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(
        pids(sighting_row::live_condition()),
        [10, 11, 12, 13, 14, 16]
    );
    assert_eq!(
        pids(sighting_row::finding_condition()),
        [11, 12, 13, 14, 16]
    );
    assert_eq!(
        pids(sighting_row::standing_condition(Standing::Stray)),
        [11]
    );
    assert_eq!(
        pids(sighting_row::standing_condition(Standing::Stopping)),
        [12, 13, 14]
    );
    assert_eq!(
        pids(sighting_row::standing_condition(Standing::Refused)),
        [16]
    );
    assert_eq!(
        pids(sighting_row::standing_condition(Standing::Cleared)),
        [15]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_of_the_new_columns_that_does_not_map_is_corrupt() {
    let broken = [
        (
            "flagged_under = NULL WHERE state = 'flagged'",
            "a flagged row with no mode",
        ),
        (
            "flagged_under = 'shadow' WHERE state = 'suspected'",
            "a suspected row with a mode",
        ),
        (
            "stop_kind = 'graceful' WHERE state = 'flagged'",
            "a flagged row with a kind of stop",
        ),
        (
            "stop_kind = NULL WHERE state = 'stop_pending'",
            "a stop pending with no kind",
        ),
        (
            "at = 5 WHERE state = 'stop_pending'",
            "a stop pending with a time",
        ),
        (
            "at = NULL WHERE state = 'terminating'",
            "a terminating row with no time",
        ),
        (
            "at = NULL WHERE state = 'killing'",
            "a killing row with no time",
        ),
        (
            "end_reason = 'guard_off' WHERE state = 'killing'",
            "a killing row with a reason",
        ),
        (
            "flagged_under = 'enforce' WHERE state = 'terminating'",
            "a terminating row with a mode",
        ),
        (
            "end_reason = 'stopped' WHERE state = 'ended'",
            "an ended row with a reason that names no kind of stop",
        ),
        (
            "stop_kind = 'forced' WHERE state = 'ended'",
            "an ended row with a kind of stop",
        ),
        (
            "seen_since_kill = NULL WHERE state = 'killing'",
            "a killing row that does not say whether the process was seen",
        ),
        (
            "seen_since_kill = 2 WHERE state = 'killing'",
            "a killing row whose flag is neither 0 nor 1",
        ),
        (
            "seen_since_kill = 1 WHERE state = 'terminating'",
            "a terminating row with the flag of a killing one",
        ),
        (
            "stop_kind = NULL WHERE state = 'refused'",
            "a refused row with no kind",
        ),
        (
            "at = NULL WHERE state = 'refused'",
            "a refused row with no time",
        ),
        (
            "seen_since_kill = 0 WHERE state = 'refused'",
            "a refused row with the flag of a killing one",
        ),
        (
            "flagged_under = 'off' WHERE state = 'flagged'",
            "a flagged row under a mode that is not one a finding can be made under",
        ),
        (
            "flagged_under = 'Enforce' WHERE state = 'flagged'",
            "a flagged row under a mode spelt another way",
        ),
        (
            "stop_kind = 'soft' WHERE state = 'stop_pending'",
            "a stop pending with a kind no stop has",
        ),
        (
            "stop_kind = 'soft' WHERE state = 'refused'",
            "a refused row with a kind no stop has",
        ),
        (
            "end_reason = 'could_not_stop' WHERE state = 'ended'",
            "an ended row with a reason nothing ends with any more",
        ),
    ];
    for (set, what) in broken {
        let store = opened(BUSY).await;
        put(
            &store,
            vec![
                sighting(10, 100, SightingState::Suspected { since: at(100) }),
                flagged_under(11, ActiveMode::Enforce),
                sighting(
                    12,
                    100,
                    SightingState::StopPending {
                        kind: StopKind::Forced,
                    },
                ),
                sighting(13, 100, SightingState::Terminating { asked_at: at(120) }),
                sighting(14, 100, killing(125, false)),
                sighting(
                    15,
                    100,
                    SightingState::Ended {
                        at: at(130),
                        end: SightingEnd::Stopped {
                            by: StopKind::Forced,
                        },
                    },
                ),
                refused(16),
            ],
        )
        .await;
        raw(&store.db())
            .execute(&format!("UPDATE sightings SET {set}"), [])
            .unwrap();
        let read = store.handle.read(|tx| tx.recent_sightings(10)).await;
        let live = store.handle.read(|tx| tx.live_sightings()).await;
        assert!(
            matches!(read, Err(StoreError::Corrupt(_)))
                || matches!(live, Err(StoreError::Corrupt(_))),
            "{what}: {read:?} {live:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[test]
fn a_row_that_holds_a_name_the_domain_does_not_have_is_a_typed_row_error() {
    // The table keeps no list of names: the parser, which reads the domain's
    // tables, is the one check.
    /// A row of `state`, with `column` set to a text that no value has.
    struct Spoilt {
        state: SightingState,
        column: &'static str,
        text: &'static str,
    }
    let broken = [
        Spoilt {
            state: SightingState::Suspected { since: at(100) },
            column: "state",
            text: "dead",
        },
        Spoilt {
            state: SightingState::Flagged {
                at: at(115),
                under: ActiveMode::Shadow,
            },
            column: "flagged_under",
            text: "off",
        },
        Spoilt {
            state: SightingState::StopPending {
                kind: StopKind::Forced,
            },
            column: "stop_kind",
            text: "soft",
        },
        Spoilt {
            state: SightingState::Refused {
                kind: StopKind::Forced,
                at: at(130),
            },
            column: "stop_kind",
            text: "Forced",
        },
        Spoilt {
            state: SightingState::Ended {
                at: at(130),
                end: SightingEnd::GuardOff,
            },
            column: "end_reason",
            text: "could_not_stop",
        },
    ];
    for Spoilt {
        state,
        column,
        text,
    } in broken
    {
        let mut row = SightingRow::from_sighting(&sighting(10, 100, state)).unwrap();
        match column {
            "state" => row.state = text.to_owned(),
            "flagged_under" => row.flagged_under = Some(text.to_owned()),
            "stop_kind" => row.stop_kind = Some(text.to_owned()),
            _ => row.end_reason = Some(text.to_owned()),
        }
        match row.into_sighting() {
            Err(RowError::Tag {
                column: found,
                value,
            }) => assert_eq!((found, value.as_str()), (column, text), "{column}"),
            other => panic!("{column}: {other:?}"),
        }
    }
}

#[test]
fn a_row_that_does_not_map_to_a_sighting_names_the_error_and_the_column() {
    // The layer is the parser alone, with no SQL: it checks which error a row
    // is reported as and which column the report names.
    /// What a row is reported as.
    #[derive(Debug)]
    enum Want {
        /// A column that the state owns is NULL, or one it does not own is set.
        Shape(&'static str, &'static str),
        /// A column holds a name no value has.
        Tag(&'static str),
        /// A column holds a number out of range.
        Range(&'static str),
        /// A column holds a document of the wrong shape.
        Json(&'static str),
    }
    /// A row that is made from `state` and then spoilt by `spoil`.
    struct Broken {
        what: &'static str,
        state: SightingState,
        spoil: fn(&mut SightingRow),
        want: Want,
    }
    let flagged = SightingState::Flagged {
        at: at(115),
        under: ActiveMode::Shadow,
    };
    let broken = [
        Broken {
            what: "refused, with no time and no kind of stop",
            state: SightingState::Refused {
                kind: StopKind::Forced,
                at: at(130),
            },
            spoil: |row| {
                row.at = None;
                row.stop_kind = None;
            },
            want: Want::Shape("at", "refused"),
        },
        Broken {
            what: "flagged, with no mode and a kind of stop",
            state: flagged,
            spoil: |row| {
                row.flagged_under = None;
                row.stop_kind = Some("graceful".to_owned());
            },
            want: Want::Shape("flagged_under", "flagged"),
        },
        Broken {
            what: "killing, with no word of whether a round has seen it",
            state: killing(120, false),
            spoil: |row| row.seen_since_kill = None,
            want: Want::Shape("seen_since_kill", "killing"),
        },
        Broken {
            what: "killing, with a number that is not 0 or 1",
            state: killing(120, false),
            spoil: |row| row.seen_since_kill = Some(2),
            want: Want::Range("seen_since_kill"),
        },
        Broken {
            what: "ended, with a reason that is not one",
            state: SightingState::Ended {
                at: at(130),
                end: SightingEnd::GuardOff,
            },
            spoil: |row| row.end_reason = Some("stopped".to_owned()),
            want: Want::Tag("end_reason"),
        },
        Broken {
            what: "a state that the domain does not have",
            state: SightingState::Suspected { since: at(100) },
            spoil: |row| row.state = "dead".to_owned(),
            want: Want::Tag("state"),
        },
        Broken {
            what: "flagged, with a kind of stop that it does not own",
            state: flagged,
            spoil: |row| row.stop_kind = Some("graceful".to_owned()),
            want: Want::Shape("stop_kind", "flagged"),
        },
        Broken {
            what: "suspected, with a reason that it does not own",
            state: SightingState::Suspected { since: at(100) },
            spoil: |row| row.end_reason = Some("guard_off".to_owned()),
            want: Want::Shape("end_reason", "suspected"),
        },
        // The rows below hold two errors. The values of the state and the
        // columns of the subject are read before the shape of the state, so an
        // error of a value or of the subject is the one reported.
        Broken {
            what: "terminating, with a number that is not 0 or 1 in a column it does not own",
            state: SightingState::Terminating { asked_at: at(120) },
            spoil: |row| row.seen_since_kill = Some(2),
            want: Want::Range("seen_since_kill"),
        },
        Broken {
            what: "suspected, with a mode that is not one in a column it does not own",
            state: SightingState::Suspected { since: at(100) },
            spoil: |row| row.flagged_under = Some("Enforce".to_owned()),
            want: Want::Tag("flagged_under"),
        },
        Broken {
            what: "ended, with no time and a reason that is not one",
            state: SightingState::Ended {
                at: at(130),
                end: SightingEnd::GuardOff,
            },
            spoil: |row| {
                row.at = None;
                row.end_reason = Some("stopped".to_owned());
            },
            want: Want::Tag("end_reason"),
        },
        Broken {
            what: "flagged, with a mode that is not one and a kind of stop it does not own",
            state: flagged,
            spoil: |row| {
                row.flagged_under = Some("bogus".to_owned());
                row.stop_kind = Some("graceful".to_owned());
            },
            want: Want::Tag("flagged_under"),
        },
        Broken {
            what: "flagged, with no time and a place that is not one",
            state: flagged,
            spoil: |row| {
                row.at = None;
                row.place = "bogus".to_owned();
            },
            want: Want::Tag("place"),
        },
        Broken {
            what: "flagged, with no mode and arguments that are not JSON",
            state: flagged,
            spoil: |row| {
                row.flagged_under = None;
                row.args = "not json".to_owned();
            },
            want: Want::Json("args"),
        },
    ];
    for Broken {
        what,
        state,
        spoil,
        want,
    } in broken
    {
        let mut row = SightingRow::from_sighting(&sighting(10, 100, state)).unwrap();
        spoil(&mut row);
        let error = row
            .into_sighting()
            .expect_err(&format!("{what}: the row was read"));
        let fits = match (&error, &want) {
            (RowError::Shape { column, state }, Want::Shape(want_column, want_state)) => {
                (*column, state.as_str()) == (*want_column, *want_state)
            }
            (RowError::Tag { column, .. }, Want::Tag(want_column))
            | (RowError::Range { column }, Want::Range(want_column))
            | (RowError::Json { column, .. }, Want::Json(want_column)) => column == want_column,
            _ => false,
        };
        assert!(fits, "{what}: wanted {want:?}, got {error:?}");
    }
}

/// Makes a database as the third migration left it, and writes the rows of the
/// guard in the mode `shadow` as they were written then (no mode column, no
/// kind of stop).
fn database_of_the_shadow_step(db: &Path) {
    let conn = raw(db);
    for migration in [
        include_str!("migrations/0001_initial.sql"),
        include_str!("migrations/0002_watch.sql"),
        include_str!("migrations/0003_guard.sql"),
        include_str!("migrations/0004_health.sql"),
        include_str!("migrations/0005_cleanup.sql"),
    ] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", 5).unwrap();
    let insert = "INSERT INTO sightings (pid, started_at, began_at, state, at, end_reason, \
                  recipe, program, args) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'cargo', 'cargo', '[\"build\"]')";
    let started = at(1).as_micros();
    let rows: [(i64, &str, Option<i64>, Option<&str>); 6] = [
        (10, "suspected", None, None),
        (11, "flagged", Some(at(115).as_micros()), None),
        (
            12,
            "ended",
            Some(at(130).as_micros()),
            Some("covered_later"),
        ),
        (
            13,
            "ended",
            Some(at(130).as_micros()),
            Some("no_longer_judged"),
        ),
        (
            14,
            "ended",
            Some(at(130).as_micros()),
            Some("exited_itself"),
        ),
        (15, "ended", Some(at(130).as_micros()), Some("guard_off")),
    ];
    for (pid, state, when, reason) in rows {
        conn.execute(
            insert,
            rusqlite::params![pid, started, at(100).as_micros(), state, when, reason],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO lease_loads (lease_id, ticks_with_entries, ticks_shared, max_entries) \
         VALUES ('00000000-0000-0000-0000-000000000001', 3, 1, 2)",
        [],
    )
    .unwrap();
}

#[tokio::test]
async fn a_database_the_shadow_step_wrote_loads_and_its_flagged_rows_were_flagged_under_shadow() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    database_of_the_shadow_step(&db);

    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let live = handle.read(|tx| tx.live_sightings()).await.unwrap();
    let flagged = |pid, state| sighting(pid, 100, state);
    assert_eq!(
        live,
        [
            flagged(10, SightingState::Suspected { since: at(100) }),
            flagged(
                11,
                SightingState::Flagged {
                    at: at(115),
                    under: ActiveMode::Shadow
                }
            ),
        ],
        "the flagged row of the shadow step is a finding made under shadow"
    );
    let recent = handle.read(|tx| tx.recent_sightings(10)).await.unwrap();
    let ends: Vec<SightingEnd> = recent
        .iter()
        .filter_map(|s| s.finish().map(|finish| finish.end))
        .collect();
    for end in [
        SightingEnd::CoveredLater,
        SightingEnd::NoLongerJudged,
        SightingEnd::ExitedItself,
        SightingEnd::GuardOff,
    ] {
        assert!(
            ends.contains(&end),
            "{end:?}: an ended row of the shadow step is gone"
        );
    }
    assert_eq!(ends.len(), 4);
    assert_eq!(count(&db, "sightings"), 6, "no row was lost");
    assert_eq!(
        count(&db, "watch_events"),
        1,
        "a row of another step was lost"
    );
    assert_eq!(
        count(&db, "lease_loads"),
        1,
        "a row of another step was lost"
    );

    // The migrated table takes what the new guard writes, and keeps the index.
    handle
        .write(|tx| {
            tx.put_sighting(&flagged_under(30, ActiveMode::Enforce))?;
            tx.put_sighting(&refused(31))?;
            tx.put_sighting(&sighting(32, 100, killing(125, true)))
        })
        .await
        .unwrap();
    assert_eq!(count(&db, "sightings"), 9);
    let indexes: i64 = raw(&db)
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'sightings_by_state'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(indexes, 1);
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_new_events_of_the_guard_read_back_as_written() {
    let store = opened(BUSY).await;
    let events = [
        WatchEvent::StopAsked {
            at: at(10),
            process: process(7),
            kind: StopKind::Graceful,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StopAsked {
            at: at(20),
            process: process(7),
            kind: StopKind::Forced,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StopDenied {
            at: at(30),
            process: process(8),
            kind: StopKind::Graceful,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::ProcessStopped {
            at: at(40),
            process: process(7),
            by: StopKind::Forced,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(50),
            process: process(9),
            reason: SightingEnd::GoneWhileStopping,
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(60),
            process: process(9),
            reason: SightingEnd::Stopped {
                by: StopKind::Graceful,
            },
            place: Place::NotRecorded,
            origin: Origin::Itself,
        },
    ];
    let to_write = events.clone();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|e| tx.append_watch_event(e).map(drop))
        })
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT at, kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    let rows: Vec<(i64, String, Option<String>)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let kinds: Vec<&str> = rows.iter().map(|(_, kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "stop_asked",
            "stop_asked",
            "stop_denied",
            "process_stopped",
            "stray_cleared",
            "stray_cleared"
        ]
    );
    let read: Vec<WatchEvent> = rows
        .iter()
        .map(|(at, kind, detail)| {
            watch_row::read::event_with_detail(*at, kind, detail.as_deref()).unwrap()
        })
        .collect();
    assert_eq!(read, events);
    store.driver.shutdown().await.unwrap();
}
