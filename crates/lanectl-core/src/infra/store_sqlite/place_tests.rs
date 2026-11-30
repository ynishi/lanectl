//! Where a process was found, in the store: the place a sighting keeps, the
//! place in the detail of the guard's events, and the ninth migration, which
//! has to keep what was written before places were.

use std::path::Path;

use super::codes::RowError;
use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::{Store, StoreError};
use crate::domain::guard::{
    ActiveMode, CommandSummary, Cwd, NoPlace, Origin, Place, Sighting, SightingEnd, SightingState,
    Subject, Whereabouts,
};
use crate::domain::ids::{RecipeName, WorkspaceKey};
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(1))
}

fn found_in_a_workspace() -> Place {
    Place::Recorded(Whereabouts::At {
        cwd: Cwd::new("/opt/u/ws/crates").unwrap(),
        workspace: Some(WorkspaceKey::new("/opt/u/ws").unwrap()),
    })
}

fn found_outside() -> Place {
    Place::Recorded(Whereabouts::At {
        cwd: Cwd::new("/srv/u").unwrap(),
        workspace: None,
    })
}

/// A place of every kind.
fn every_place() -> [Place; 6] {
    [
        found_in_a_workspace(),
        found_outside(),
        Place::Recorded(Whereabouts::Unknown(NoPlace::CwdUnreadable)),
        Place::Recorded(Whereabouts::Unknown(NoPlace::NotResolved)),
        Place::Recorded(Whereabouts::Unknown(NoPlace::Gone)),
        Place::NotRecorded,
    ]
}

fn sighting(pid: u32, place: Place) -> Sighting {
    Sighting::from_parts(
        Subject {
            process: process(pid),
            recipe: RecipeName::new("cargo").unwrap(),
            command: CommandSummary {
                program: "cargo".into(),
                args: vec!["build".into()],
            },
            place,
            origin: Origin::Itself,
        },
        at(100),
        SightingState::Flagged {
            at: at(115),
            under: ActiveMode::Shadow,
        },
    )
}

#[tokio::test]
async fn a_sighting_reads_back_with_the_place_it_was_first_seen_at_whatever_kind_it_is() {
    let store = opened(BUSY).await;
    let all: Vec<Sighting> = (10..)
        .zip(every_place())
        .map(|(pid, place)| sighting(pid, place))
        .collect();
    let to_write = all.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();

    let mut read = store.handle.read(|tx| tx.live_sightings()).await.unwrap();
    read.sort_by_key(|s| s.process().pid());

    assert_eq!(read, all);
    let names: Vec<&str> = read.iter().map(|s| s.place().name()).collect();
    assert_eq!(
        names,
        [
            "at",
            "at",
            "cwd_unreadable",
            "not_resolved",
            "gone",
            "not_recorded"
        ]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_columns_say_the_place_and_only_an_at_row_has_a_directory() {
    let store = opened(BUSY).await;
    let all: Vec<Sighting> = (10..)
        .zip(every_place())
        .map(|(pid, place)| sighting(pid, place))
        .collect();
    store
        .handle
        .write(move |tx| all.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    let conn = raw(&db);
    let mut statement = conn
        .prepare("SELECT pid, place, cwd, workspace FROM sightings ORDER BY pid")
        .unwrap();
    let rows: Vec<(i64, String, Option<String>, Option<String>)> = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let text = |value: &str| Some(value.to_owned());
    assert_eq!(
        rows,
        [
            (
                10,
                "at".to_owned(),
                text("/opt/u/ws/crates"),
                text("/opt/u/ws")
            ),
            (11, "at".to_owned(), text("/srv/u"), None),
            (12, "cwd_unreadable".to_owned(), None, None),
            (13, "not_resolved".to_owned(), None, None),
            (14, "gone".to_owned(), None, None),
            (15, "not_recorded".to_owned(), None, None),
        ]
    );
}

#[tokio::test]
async fn a_row_whose_place_columns_do_not_agree_is_corrupt() {
    let broken = [
        ("place = 'elsewhere' WHERE pid = 10", "a place no kind has"),
        ("cwd = NULL WHERE pid = 10", "an at row with no directory"),
        (
            "cwd = 'opt/u' WHERE pid = 10",
            "an at row with a relative directory",
        ),
        (
            "cwd = '/srv/u' WHERE pid = 12",
            "a row that could not read the directory but has one",
        ),
        (
            "workspace = '/opt/u/ws' WHERE pid = 14",
            "a gone row with a workspace",
        ),
        (
            "workspace = '' WHERE pid = 10",
            "an at row with an empty workspace",
        ),
    ];
    for (set, what) in broken {
        let store = opened(BUSY).await;
        let all: Vec<Sighting> = (10..)
            .zip(every_place())
            .map(|(pid, place)| sighting(pid, place))
            .collect();
        store
            .handle
            .write(move |tx| all.iter().try_for_each(|s| tx.put_sighting(s)))
            .await
            .unwrap();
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

// ── the detail of the guard's events ───────────────────────────────────────

fn events_of_every_kind(place: &Place) -> [WatchEvent; 5] {
    let pid = process(7);
    [
        WatchEvent::StraySeen {
            at: at(10),
            process: pid,
            recipe: RecipeName::new("cargo").unwrap(),
            place: place.clone(),
            origin: Origin::Itself,
        },
        WatchEvent::StopAsked {
            at: at(20),
            process: pid,
            kind: crate::domain::guard::StopKind::Graceful,
            place: place.clone(),
            origin: Origin::Itself,
        },
        WatchEvent::StopDenied {
            at: at(30),
            process: pid,
            kind: crate::domain::guard::StopKind::Forced,
            place: place.clone(),
            origin: Origin::Itself,
        },
        WatchEvent::ProcessStopped {
            at: at(40),
            process: pid,
            by: crate::domain::guard::StopKind::Forced,
            place: place.clone(),
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(50),
            process: pid,
            reason: SightingEnd::ExitedItself,
            place: place.clone(),
            origin: Origin::Itself,
        },
    ]
}

fn stored_details(db: &Path) -> Vec<(String, Option<String>)> {
    let conn = raw(db);
    let mut statement = conn
        .prepare("SELECT kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn read_back(db: &Path) -> Vec<WatchEvent> {
    let conn = raw(db);
    let mut statement = conn
        .prepare("SELECT at, kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .unwrap()
        .map(|row| {
            let (at, kind, detail) = row.unwrap();
            watch_row::read::event_with_detail(at, &kind, detail.as_deref()).unwrap()
        })
        .collect()
}

#[tokio::test]
async fn the_place_of_each_guard_event_reads_back_as_written_for_every_kind_of_place() {
    for place in every_place() {
        let store = opened(BUSY).await;
        let events = events_of_every_kind(&place);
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
        let db = store.db();
        store.driver.shutdown().await.unwrap();

        assert_eq!(read_back(&db), events, "{}", place.name());
    }
}

#[tokio::test]
async fn an_event_that_has_no_place_to_say_writes_none_and_a_place_is_a_nested_document() {
    let store = opened(BUSY).await;
    let mut events = events_of_every_kind(&Place::NotRecorded).to_vec();
    events.extend(
        events_of_every_kind(&found_in_a_workspace())
            .into_iter()
            .take(1),
    );
    events.extend(events_of_every_kind(&found_outside()).into_iter().take(1));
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
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    let details = stored_details(&db);
    for (kind, detail) in &details[..5] {
        assert!(!detail.as_deref().unwrap().contains("place"), "{kind}");
    }
    let in_workspace = details[5].1.as_deref().unwrap();
    assert!(
        in_workspace
            .contains(r#""place":{"place":"at","cwd":"/opt/u/ws/crates","workspace":"/opt/u/ws"}"#),
        "{in_workspace}"
    );
    let outside = details[6].1.as_deref().unwrap();
    assert!(
        outside.contains(r#""place":{"place":"at","cwd":"/srv/u"}"#),
        "{outside}"
    );
}

#[test]
fn a_detail_with_a_place_that_no_kind_has_is_refused() {
    let detail = r#"{"pid":7,"started_at":1,"recipe":"cargo","place":{"place":"elsewhere"}}"#;

    let read = watch_row::read::event_with_detail(10, "stray_seen", Some(detail));

    assert!(
        matches!(
            read,
            Err(RowError::Tag {
                column: "detail",
                ..
            })
        ),
        "{read:?}"
    );
}

#[test]
fn a_detail_whose_place_does_not_fit_its_kind_is_a_shape_error_naming_the_column() {
    let head = r#""pid":7,"started_at":1,"recipe":"cargo""#;
    for (place, column) in [
        (r#"{"place":"at"}"#, "cwd"),
        (r#"{"place":"at","cwd":"relative"}"#, "cwd"),
        (r#"{"place":"gone","cwd":"/srv/u"}"#, "cwd"),
        (
            r#"{"place":"cwd_unreadable","workspace":"/opt/u/ws"}"#,
            "workspace",
        ),
    ] {
        let detail = format!("{{{head},\"place\":{place}}}");

        let read = watch_row::read::event_with_detail(10, "stray_seen", Some(&detail));

        match read {
            Err(RowError::Shape {
                column: found,
                state,
            }) => {
                assert_eq!(found, column, "{place}");
                assert!(place.contains(&state), "{place}: {state}");
            }
            other => panic!("{place}: not a shape error: {other:?}"),
        }
    }
}

// ── the ninth migration ────────────────────────────────────────────────────

/// A database as the eighth migration left it, with a sighting and the
/// events of the guard as they were written then: no place anywhere.
fn database_before_places(db: &Path) {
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
    ] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", 8).unwrap();
    conn.execute(
        "INSERT INTO sightings (pid, started_at, began_at, state, at, end_reason, flagged_under, \
         stop_kind, seen_since_kill, recipe, program, args) \
         VALUES (21, ?1, ?2, 'flagged', ?3, NULL, 'shadow', NULL, NULL, 'cargo', 'cargo', '[\"build\"]')",
        rusqlite::params![
            at(1).as_micros(),
            at(100).as_micros(),
            at(115).as_micros()
        ],
    )
    .unwrap();
    for (kind, detail) in [
        (
            "stray_seen",
            format!(
                r#"{{"pid":21,"started_at":{},"recipe":"cargo"}}"#,
                at(1).as_micros()
            ),
        ),
        (
            "stop_asked",
            format!(
                r#"{{"pid":21,"started_at":{},"kind":"graceful"}}"#,
                at(1).as_micros()
            ),
        ),
        (
            "stray_cleared",
            format!(
                r#"{{"pid":21,"started_at":{},"reason":"exited_itself"}}"#,
                at(1).as_micros()
            ),
        ),
    ] {
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (?1, ?2, ?3)",
            rusqlite::params![at(120).as_micros(), kind, detail],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn a_database_from_before_places_keeps_its_rows_and_reads_them_as_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    database_before_places(&db);

    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let old = handle.read(|tx| tx.live_sightings()).await.unwrap();

    assert_eq!(old.len(), 1);
    assert_eq!(old[0].process().pid(), 21);
    assert_eq!(old[0].place(), &Place::NotRecorded);
    assert_eq!(
        old[0].state(),
        SightingState::Flagged {
            at: at(115),
            under: ActiveMode::Shadow
        },
        "nothing else of the row changed"
    );
    handle
        .write(|tx| tx.put_sighting(&sighting(22, found_in_a_workspace())))
        .await
        .unwrap();
    driver.shutdown().await.unwrap();

    let conn = raw(&db);
    let places: Vec<(i64, String)> = conn
        .prepare("SELECT pid, place FROM sightings ORDER BY pid")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        places,
        [(21, "not_recorded".to_owned()), (22, "at".to_owned())]
    );
    let events = read_back(&db);
    assert_eq!(
        events.len(),
        3,
        "the events of the old database are all there"
    );
    for event in &events {
        assert_eq!(
            event.place(),
            Some(&Place::NotRecorded),
            "{}",
            event.kind().name()
        );
    }
}

#[tokio::test]
async fn a_new_store_has_the_place_columns_and_the_version_of_the_ninth_migration() {
    let store = opened(BUSY).await;
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    let conn = raw(&db);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert!(
        version >= 9,
        "the ninth migration was not applied: {version}"
    );
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('sightings')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for column in ["cwd", "workspace", "place"] {
        assert!(columns.iter().any(|name| name == column), "{column}");
    }
}

#[tokio::test]
async fn a_lost_place_is_stored_as_not_resolved_is_and_reads_back_as_it() {
    let store = opened(BUSY).await;
    let lost = Place::Recorded(Whereabouts::Lost {
        nearest: Cwd::new("/opt/u/ws").unwrap(),
        workspace: Some(WorkspaceKey::new("/opt/u/ws").unwrap()),
    });
    let unresolved = Place::Recorded(Whereabouts::Unknown(NoPlace::NotResolved));
    let both = [sighting(10, lost), sighting(11, unresolved.clone())];
    store
        .handle
        .write(move |tx| both.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
    let mut read = store.handle.read(|tx| tx.live_sightings()).await.unwrap();
    read.sort_by_key(|s| s.process().pid());
    let db = store.db();
    store.driver.shutdown().await.unwrap();

    assert_eq!(read[0].place(), &unresolved, "read back as not resolved");
    let conn = raw(&db);
    let mut statement = conn
        .prepare("SELECT place, cwd, workspace FROM sightings ORDER BY pid")
        .unwrap();
    let rows: Vec<(String, Option<String>, Option<String>)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows[0], rows[1],
        "the stored text of a lost place is the one of not resolved"
    );
    assert_eq!(rows[0], ("not_resolved".to_owned(), None, None));
}
