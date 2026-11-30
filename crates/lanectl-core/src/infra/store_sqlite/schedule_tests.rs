//! What schedules keep in the store: when a daemon first saw each one, the
//! reaction events that name a schedule or a time limit, and the migration that
//! makes the table.

use super::test_fixtures::{Opened, at, main_disk, opened, owner_of, raw};
use super::watch_row;
use crate::app::ports::{Store, StoreError};
use crate::domain::health::{GaugeId, ReactionOwner, ReactionWhat, ScheduleName, SkipReason};
use crate::domain::job::{ChildExit, CommandLine, RunOutcome};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn name(text: &str) -> ScheduleName {
    ScheduleName::new(text).unwrap()
}

fn schedule_owner(text: &str) -> ReactionOwner {
    ReactionOwner::Schedule(name(text))
}

async fn put(store: &Opened, who: &str, secs: i64) {
    let who = name(who);
    store
        .handle
        .write(move |tx| tx.put_schedule(&who, at(secs)))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_store_that_saw_no_schedule_has_none() {
    let store = opened(BUSY).await;
    let all = store.handle.read(|tx| tx.schedules()).await.unwrap();
    assert!(all.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_schedules_read_back_in_the_order_of_their_names_with_the_time_each_was_seen() {
    let store = opened(BUSY).await;
    put(&store, "nightly", 20).await;
    put(&store, "free-disk", 10).await;
    put(&store, "a b", 30).await;

    let all = store.handle.read(|tx| tx.schedules()).await.unwrap();

    assert_eq!(
        all,
        [
            (name("a b"), at(30)),
            (name("free-disk"), at(10)),
            (name("nightly"), at(20)),
        ]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_schedule_that_is_seen_again_keeps_the_time_it_was_first_seen_at() {
    let store = opened(BUSY).await;
    put(&store, "free-disk", 10).await;
    put(&store, "free-disk", 99).await;

    let all = store.handle.read(|tx| tx.schedules()).await.unwrap();

    assert_eq!(all, [(name("free-disk"), at(10))]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_name_is_kept_as_text_and_the_time_as_microseconds() {
    let store = opened(BUSY).await;
    put(&store, "free-disk", 10).await;
    let (stored, first): (String, i64) = raw(&store.db())
        .query_row("SELECT name, first_seen_at FROM schedules", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(stored, "free-disk");
    assert_eq!(first, at(10).as_micros(), "microseconds since the epoch");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_whose_name_is_no_schedule_name_is_corrupt() {
    let store = opened(BUSY).await;
    raw(&store.db())
        .execute(
            "INSERT INTO schedules (name, first_seen_at) VALUES ('a:b', 5)",
            [],
        )
        .unwrap();
    let error = store.handle.read(|tx| tx.schedules()).await.unwrap_err();
    assert!(matches!(error, StoreError::Corrupt(_)), "{error:?}");
    store.driver.shutdown().await.unwrap();
}

// ── the events ─────────────────────────────────────────────────────────────

fn read_back(rows: &[(i64, String, Option<String>)]) -> Vec<WatchEvent> {
    rows.iter()
        .map(|(at, kind, detail)| {
            watch_row::read::event_with_detail(*at, kind, detail.as_deref()).unwrap()
        })
        .collect()
}

async fn stored(events: Vec<WatchEvent>) -> Vec<(i64, String, Option<String>)> {
    let store = opened(BUSY).await;
    store
        .handle
        .write(move |tx| {
            events
                .iter()
                .try_for_each(|e| tx.append_watch_event(e).map(drop))
        })
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT at, kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(statement);
    drop(conn);
    store.driver.shutdown().await.unwrap();
    rows
}

#[tokio::test]
async fn the_reaction_events_of_a_schedule_and_of_a_resource_read_back_as_written() {
    let command = CommandLine::new("free", vec!["--now".into(), "a b".into()]);
    let mut events = Vec::new();
    for owner in [schedule_owner("free-disk"), owner_of(GaugeId::Memory)] {
        events.push(WatchEvent::ReactionRan {
            at: at(1),
            owner: owner.clone(),
            command: command.clone(),
            outcome: RunOutcome::Completed(ChildExit::Exited(0)),
        });
        events.push(WatchEvent::ReactionSkipped {
            at: at(2),
            owner: owner.clone(),
            reason: SkipReason::Busy,
        });
        events.push(WatchEvent::ReactionAbandoned {
            at: at(3),
            owner: owner.clone(),
        });
        events.push(WatchEvent::ReactionTimedOut {
            at: at(4),
            owner: owner.clone(),
            what: ReactionWhat::Command(command.clone()),
        });
        events.push(WatchEvent::ReactionTimedOut {
            at: at(5),
            owner,
            what: ReactionWhat::Clean,
        });
    }

    let rows = stored(events.clone()).await;

    assert_eq!(read_back(&rows), events);
}

#[tokio::test]
async fn the_document_of_a_schedule_has_a_schedule_and_no_resource_and_the_other_way_round() {
    let rows = stored(vec![
        WatchEvent::ReactionSkipped {
            at: at(1),
            owner: schedule_owner("free-disk"),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionSkipped {
            at: at(2),
            owner: owner_of(main_disk()),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionAbandoned {
            at: at(3),
            owner: schedule_owner("free-disk"),
        },
        WatchEvent::ReactionTimedOut {
            at: at(4),
            owner: schedule_owner("free-disk"),
            what: ReactionWhat::Command(CommandLine::new("free", vec!["-x".into()])),
        },
        WatchEvent::ReactionTimedOut {
            at: at(5),
            owner: owner_of(main_disk()),
            what: ReactionWhat::Clean,
        },
    ])
    .await;

    let details: Vec<(&str, &str)> = rows
        .iter()
        .map(|(_, kind, detail)| (kind.as_str(), detail.as_deref().unwrap()))
        .collect();
    assert_eq!(
        details,
        [
            (
                "reaction_skipped",
                r#"{"schedule":"free-disk","reason":"busy"}"#
            ),
            ("reaction_skipped", r#"{"resource":"disk","reason":"busy"}"#),
            ("reaction_abandoned", r#"{"schedule":"free-disk"}"#),
            (
                "reaction_timed_out",
                r#"{"schedule":"free-disk","do":"command","program":"free","args":["-x"]}"#
            ),
            ("reaction_timed_out", r#"{"resource":"disk","do":"clean"}"#),
        ]
    );
}

#[test]
fn a_document_that_names_both_or_neither_or_a_bad_schedule_is_refused() {
    let skipped = |detail: &str| {
        watch_row::read::event_with_detail(1, "reaction_skipped", Some(detail)).is_err()
    };
    assert!(skipped(
        r#"{"resource":"disk","schedule":"a","reason":"busy"}"#
    ));
    assert!(skipped(r#"{"reason":"busy"}"#));
    assert!(skipped(r#"{"schedule":"a:b","reason":"busy"}"#));
    assert!(skipped(r#"{"schedule":"","reason":"busy"}"#));
    assert!(skipped(r#"{"resource":"cpu","reason":"busy"}"#));
    let abandoned = |detail: &str| {
        watch_row::read::event_with_detail(1, "reaction_abandoned", Some(detail)).is_err()
    };
    assert!(abandoned("{}"));
    assert!(abandoned(r#"{"resource":"disk","schedule":"a"}"#));
    let ran = r#"{"resource":"disk","schedule":"a","program":"x","args":[],"outcome":{"kind":"exited","code":0}}"#;
    assert!(watch_row::read::event_with_detail(1, "reaction_ran", Some(ran)).is_err());
}

#[test]
fn a_time_out_document_needs_a_known_do_and_a_program_exactly_when_it_is_a_command() {
    let timed_out =
        |detail: &str| watch_row::read::event_with_detail(1, "reaction_timed_out", Some(detail));
    assert!(timed_out(r#"{"schedule":"a","do":"command","program":"x"}"#).is_ok());
    assert!(timed_out(r#"{"schedule":"a","do":"clean"}"#).is_ok());
    for refused in [
        r#"{"schedule":"a","do":"command"}"#,
        r#"{"schedule":"a","do":"clean","program":"x"}"#,
        r#"{"schedule":"a","do":"reboot"}"#,
        r#"{"schedule":"a"}"#,
        r#"{"do":"clean"}"#,
        r#"{"schedule":"a","do":"clean","extra":1}"#,
    ] {
        assert!(timed_out(refused).is_err(), "{refused}");
    }
}

// ── the migration ──────────────────────────────────────────────────────────

#[tokio::test]
async fn a_database_with_the_first_eleven_migrations_gets_the_table_and_keeps_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    {
        let conn = raw(&db);
        for step in [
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
            include_str!("migrations/0011_sighting_origin.sql"),
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO reaction_runs (key, last_attempt_at) VALUES ('disk/clean', 7)",
            [],
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    assert!(handle.read(|tx| tx.schedules()).await.unwrap().is_empty());
    let who = name("free-disk");
    handle
        .write(move |tx| tx.put_schedule(&who, at(1)))
        .await
        .unwrap();
    driver.shutdown().await.unwrap();

    let conn = raw(&db);
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM watch_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1, "a row of an earlier step was lost");
    let kept: i64 = conn
        .query_row("SELECT count(*) FROM reaction_runs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, 1);
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert!(version >= 12, "the step that makes the table was applied");
}
