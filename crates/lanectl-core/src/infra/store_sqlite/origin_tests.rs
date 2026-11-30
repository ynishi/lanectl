//! What the store keeps of how the guard came to follow a process: a stray of
//! its own, or a process below one with the stray it is below; the last
//! sighting of a process, which the guard reads for a root; and the eleventh
//! migration, which has to keep what the guard wrote before the origin.

use std::path::Path;

use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::{Store, StoreError};
use crate::domain::guard::{
    ActiveMode, CommandSummary, NoPlace, Origin, Place, Sighting, SightingEnd, SightingState,
    StopKind, Subject, Whereabouts,
};
use crate::domain::ids::RecipeName;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(1))
}

fn subject(pid: u32, origin: Origin) -> Subject {
    let place = match origin {
        Origin::Itself => Place::NotRecorded,
        Origin::Below { .. } => Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
    };
    Subject {
        process: process(pid),
        recipe: RecipeName::new("cargo").unwrap(),
        command: CommandSummary {
            program: "java".into(),
            args: vec!["-jar".into(), "server.jar".into()],
        },
        place,
        origin,
    }
}

fn below_20() -> Origin {
    Origin::Below {
        root: process(20),
        since: at(100),
    }
}

fn flagged(pid: u32, origin: Origin, began: i64) -> Sighting {
    Sighting::from_parts(
        subject(pid, origin),
        at(began),
        SightingState::Flagged {
            at: at(began + 15),
            under: ActiveMode::Enforce,
        },
    )
}

fn ended(pid: u32, origin: Origin, began: i64, end: SightingEnd) -> Sighting {
    Sighting::from_parts(
        subject(pid, origin),
        at(began),
        SightingState::Ended {
            at: at(began + 40),
            end,
        },
    )
}

async fn stored(all: Vec<Sighting>) -> super::test_fixtures::Opened {
    let store = opened(BUSY).await;
    store
        .handle
        .write(move |tx| all.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
    store
}

#[tokio::test]
async fn a_sighting_reads_back_with_its_origin_whatever_it_is() {
    let all = vec![
        flagged(10, Origin::Itself, 100),
        flagged(11, below_20(), 100),
        Sighting::from_parts(
            subject(12, below_20()),
            at(100),
            SightingState::Terminating { asked_at: at(130) },
        ),
    ];
    let store = stored(all.clone()).await;

    let mut read = store.handle.read(|tx| tx.live_sightings()).await.unwrap();
    read.sort_by_key(|s| s.process().pid());

    assert_eq!(read, all);
    assert_eq!(read[0].origin(), Origin::Itself);
    assert_eq!(read[1].origin(), below_20());
    assert_eq!(
        read[1].place(),
        &Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead))
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_columns_say_the_origin_and_only_a_below_row_has_a_root() {
    let store = stored(vec![
        flagged(10, Origin::Itself, 100),
        flagged(11, below_20(), 100),
    ])
    .await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    let conn = raw(&db);
    let mut statement = conn
        .prepare(
            "SELECT pid, origin, root_pid, root_started_at, root_since, place \
             FROM sightings ORDER BY pid",
        )
        .unwrap();
    type Row = (i64, String, Option<i64>, Option<i64>, Option<i64>, String);
    let rows: Vec<Row> = statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        [
            (
                10,
                "itself".to_owned(),
                None,
                None,
                None,
                "not_recorded".to_owned()
            ),
            (
                11,
                "below".to_owned(),
                Some(20),
                Some(at(1).as_micros()),
                Some(at(100).as_micros()),
                "not_read".to_owned()
            ),
        ]
    );
}

#[tokio::test]
async fn a_row_whose_origin_columns_do_not_agree_is_corrupt() {
    let broken = [
        ("origin = 'above' WHERE pid = 10", "an origin no kind has"),
        ("root_pid = 20 WHERE pid = 10", "an itself row with a root"),
        (
            "root_started_at = 5 WHERE pid = 10",
            "an itself row with the start time of a root",
        ),
        (
            "root_since = 5 WHERE pid = 10",
            "an itself row with the time of a root",
        ),
        ("root_pid = NULL WHERE pid = 11", "a below row with no root"),
        (
            "root_started_at = NULL WHERE pid = 11",
            "a below row with no start time of its root",
        ),
        (
            "root_since = NULL WHERE pid = 11",
            "a below row with no time of its root",
        ),
        (
            "root_pid = -1 WHERE pid = 11",
            "a below row with a pid out of range",
        ),
        (
            "origin = 'itself' WHERE pid = 11",
            "a below row that says itself",
        ),
    ];
    for (set, what) in broken {
        let store = stored(vec![
            flagged(10, Origin::Itself, 100),
            flagged(11, below_20(), 100),
        ])
        .await;
        raw(&store.db())
            .execute(&format!("UPDATE sightings SET {set}"), [])
            .unwrap();

        let read = store.handle.read(|tx| tx.live_sightings()).await;

        assert!(
            matches!(read, Err(StoreError::Corrupt(_))),
            "{what}: {read:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn the_latest_sighting_of_a_process_is_the_one_that_began_last_ended_or_not() {
    let stopped = SightingEnd::Stopped {
        by: StopKind::Graceful,
    };
    let store = stored(vec![
        ended(20, Origin::Itself, 100, stopped),
        ended(20, Origin::Itself, 300, SightingEnd::ExitedItself),
        flagged(20, Origin::Itself, 200),
        ended(21, Origin::Itself, 100, stopped),
        flagged(22, Origin::Itself, 100),
    ])
    .await;

    let latest = |pid| {
        let process = process(pid);
        store.handle.read(move |tx| tx.latest_sighting_of(&process))
    };
    let of_20 = latest(20).await.unwrap().unwrap();
    assert_eq!(of_20.began_at(), at(300), "the one that began last");
    assert_eq!(
        of_20.state(),
        SightingState::Ended {
            at: at(340),
            end: SightingEnd::ExitedItself
        }
    );
    let of_21 = latest(21).await.unwrap().unwrap();
    assert_eq!(
        of_21.asked_fate(),
        crate::domain::guard::AskedFate::AskedAndEnded { at: at(140) }
    );
    assert_eq!(
        latest(22).await.unwrap().map(|s| s.state()),
        Some(SightingState::Flagged {
            at: at(115),
            under: ActiveMode::Enforce
        })
    );
    assert_eq!(latest(23).await.unwrap(), None, "no sighting at all");

    let another_start = ProcessIdentity::new(20, at(2));
    assert_eq!(
        store
            .handle
            .read(move |tx| tx.latest_sighting_of(&another_start))
            .await
            .unwrap(),
        None,
        "a process that reuses the pid is another process"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_new_store_has_the_origin_columns_and_the_version_of_the_eleventh_migration() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    let conn = raw(&db);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert!(
        version >= 11,
        "the eleventh migration was not applied: {version}"
    );
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('sightings')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for column in ["origin", "root_pid", "root_started_at", "root_since"] {
        assert!(columns.iter().any(|name| name == column), "{column}");
    }
}

// ── the origin of the guard's events ───────────────────────────────────────

fn events_of(origin: Origin, place: &Place) -> [WatchEvent; 5] {
    let pid = process(7);
    [
        WatchEvent::StraySeen {
            at: at(10),
            process: pid,
            recipe: RecipeName::new("cargo").unwrap(),
            place: place.clone(),
            origin,
        },
        WatchEvent::StopAsked {
            at: at(20),
            process: pid,
            kind: StopKind::Graceful,
            place: place.clone(),
            origin,
        },
        WatchEvent::StopDenied {
            at: at(30),
            process: pid,
            kind: StopKind::Forced,
            place: place.clone(),
            origin,
        },
        WatchEvent::ProcessStopped {
            at: at(40),
            process: pid,
            by: StopKind::Forced,
            place: place.clone(),
            origin,
        },
        WatchEvent::StrayCleared {
            at: at(50),
            process: pid,
            reason: SightingEnd::NoLongerJudged,
            place: place.clone(),
            origin,
        },
    ]
}

fn not_read() -> Place {
    Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead))
}

async fn written_and_read_back(events: &[WatchEvent]) -> (Vec<WatchEvent>, Vec<Option<String>>) {
    let store = opened(BUSY).await;
    let to_write = events.to_vec();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|e| tx.append_watch_event(e).map(drop))
        })
        .await
        .unwrap();
    let db = store.db();
    store.driver.shutdown().await.unwrap();
    let conn = raw(&db);
    let rows: Vec<(i64, String, Option<String>)> = conn
        .prepare("SELECT at, kind, detail FROM watch_events ORDER BY seq")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let details = rows.iter().map(|(_, _, detail)| detail.clone()).collect();
    let read = rows
        .iter()
        .map(|(at, kind, detail)| {
            watch_row::read::event_with_detail(*at, kind, detail.as_deref()).unwrap()
        })
        .collect();
    (read, details)
}

#[tokio::test]
async fn the_events_of_both_origins_read_back_as_written_and_only_below_has_a_root_in_its_detail() {
    for place in [Place::NotRecorded, not_read()] {
        let itself = events_of(Origin::Itself, &place);
        let (read, details) = written_and_read_back(&itself).await;
        assert_eq!(read, itself);
        for detail in details {
            assert!(
                !detail.unwrap().contains("origin"),
                "a stray of its own writes the detail it always wrote"
            );
        }
    }
    let below = events_of(below_20(), &not_read());
    let (read, details) = written_and_read_back(&below).await;
    assert_eq!(read, below);
    let root = format!(
        r#""origin":{{"kind":"below","root_pid":20,"root_started_at":{},"root_since":{}}}"#,
        at(1).as_micros(),
        at(100).as_micros()
    );
    for detail in details {
        let detail = detail.unwrap();
        assert!(detail.contains(&root), "{detail}");
    }
}

#[tokio::test]
async fn the_detail_of_an_event_of_a_stray_of_its_own_is_what_it_was_before_the_origin() {
    let seen = events_of(Origin::Itself, &Place::NotRecorded)[0].clone();
    let (_, details) = written_and_read_back(&[seen]).await;
    assert_eq!(
        details[0].as_deref(),
        Some(
            format!(
                r#"{{"pid":7,"started_at":{},"recipe":"cargo"}}"#,
                at(1).as_micros()
            )
            .as_str()
        )
    );
}

#[test]
fn a_detail_written_before_the_origin_reads_as_a_stray_of_its_own() {
    let before = [
        ("stray_seen", r#"{"pid":7,"started_at":1,"recipe":"cargo"}"#),
        (
            "stray_cleared",
            r#"{"pid":7,"started_at":1,"reason":"exited_itself"}"#,
        ),
        (
            "stop_asked",
            r#"{"pid":7,"started_at":1,"kind":"graceful"}"#,
        ),
        ("stop_denied", r#"{"pid":7,"started_at":1,"kind":"forced"}"#),
        (
            "process_stopped",
            r#"{"pid":7,"started_at":1,"by":"forced"}"#,
        ),
    ];
    for (kind, detail) in before {
        let event = watch_row::read::event_with_detail(10, kind, Some(detail)).unwrap();
        assert_eq!(event.origin(), Some(Origin::Itself), "{kind}");
    }
}

#[test]
fn an_origin_document_that_does_not_fit_is_refused() {
    let broken = [
        (
            r#","origin":{"kind":"below","root_pid":20,"root_started_at":1,"root_since":2,"extra":1}"#,
            "a field it does not know",
        ),
        (
            r#","origin":{"kind":"above","root_pid":20,"root_started_at":1,"root_since":2}"#,
            "a kind no origin has",
        ),
        (
            r#","origin":{"kind":"itself","root_pid":20,"root_started_at":1,"root_since":2}"#,
            "a stray of its own with a root",
        ),
        (
            r#","origin":{"kind":"below","root_pid":20,"root_started_at":1}"#,
            "a root with no time",
        ),
        (r#","origin":{"kind":"below"}"#, "a below with no root"),
    ];
    for (origin, what) in broken {
        let detail = format!(r#"{{"pid":7,"started_at":1,"recipe":"cargo"{origin}}}"#);
        let read = watch_row::read::event_with_detail(10, "stray_seen", Some(&detail));
        assert!(read.is_err(), "{what}: {read:?}");
    }
}

/// A database that has the tables up to the tenth migration and a sighting a
/// guard wrote then.
fn database_before_origins(db: &Path) {
    let conn = raw(db);
    for migration in [
        include_str!("migrations/0001_initial.sql"),
        include_str!("migrations/0002_watch.sql"),
        include_str!("migrations/0003_guard.sql"),
        include_str!("migrations/0004_health.sql"),
        include_str!("migrations/0005_cleanup.sql"),
        include_str!("migrations/0006_guard_enforce.sql"),
        include_str!("migrations/0007_keeps.sql"),
        include_str!("migrations/0008_history_indexes.sql"),
        include_str!("migrations/0009_sighting_place.sql"),
        include_str!("migrations/0010_reaction_runs.sql"),
    ] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", 10).unwrap();
    conn.execute(
        "INSERT INTO sightings (pid, started_at, began_at, state, at, end_reason, flagged_under, \
         stop_kind, seen_since_kill, recipe, program, args, cwd, workspace, place) \
         VALUES (21, ?1, ?2, 'flagged', ?3, NULL, 'enforce', NULL, NULL, 'cargo', 'cargo', \
         '[\"build\"]', '/srv/u', NULL, 'at')",
        rusqlite::params![at(1).as_micros(), at(100).as_micros(), at(115).as_micros()],
    )
    .unwrap();
}

#[tokio::test]
async fn a_database_from_before_origins_keeps_its_rows_and_reads_them_as_a_stray_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    database_before_origins(&db);

    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let old = handle.read(|tx| tx.live_sightings()).await.unwrap();

    assert_eq!(old.len(), 1);
    assert_eq!(old[0].process().pid(), 21);
    assert_eq!(old[0].origin(), Origin::Itself);
    assert_eq!(
        old[0].state(),
        SightingState::Flagged {
            at: at(115),
            under: ActiveMode::Enforce
        },
        "nothing else of the row changed"
    );
    handle
        .write(|tx| tx.put_sighting(&flagged(22, below_20(), 100)))
        .await
        .unwrap();
    driver.shutdown().await.unwrap();

    let origins: Vec<(i64, String)> = raw(&db)
        .prepare("SELECT pid, origin FROM sightings ORDER BY pid")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        origins,
        [(21, "itself".to_owned()), (22, "below".to_owned())]
    );
}
