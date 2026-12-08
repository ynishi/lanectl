//! What the reactions of an alert keep in the store: one record per reaction,
//! the new reasons a skipped reaction is recorded for, and the ninth migration
//! that makes the table.

use super::test_fixtures::{at, first, main_disk, opened, owner_of, raw};
use super::watch_row;
use crate::app::ports::Store;
use crate::domain::health::{
    BusyWhy, GaugeId, ReactionKey, ReactionRecord, SkipKind, SkipReason, Waiting,
};
use crate::domain::job::CommandLine;
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn key(program: &str) -> ReactionKey {
    ReactionKey::of(
        &first(main_disk()),
        &CommandLine::new(program, vec!["--now".into()]),
    )
}

fn waiting(kind: SkipKind, secs: i64) -> Option<Waiting> {
    Some(Waiting {
        kind,
        since: at(secs),
    })
}

async fn put(store: &super::test_fixtures::Opened, key: ReactionKey, record: ReactionRecord) {
    store
        .handle
        .write(move |tx| tx.put_reaction_run(&key, &record))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_store_that_ran_nothing_under_terms_has_no_record() {
    let store = opened(BUSY).await;
    let read_key = key("free");
    let (one, all) = store
        .handle
        .read(move |tx| Ok((tx.reaction_run(&read_key)?, tx.reaction_runs()?)))
        .await
        .unwrap();
    assert_eq!(one, None);
    assert!(all.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_record_in_every_shape_reads_back_as_written() {
    let records = [
        ReactionRecord::default(),
        ReactionRecord {
            last_attempt_at: Some(at(10)),
            waiting: None,
        },
        ReactionRecord {
            last_attempt_at: None,
            waiting: waiting(SkipKind::Leases, 20),
        },
    ]
    .into_iter()
    .chain(SkipKind::ALL.iter().map(|kind| ReactionRecord {
        last_attempt_at: Some(at(30)),
        waiting: waiting(*kind, 40),
    }));
    for written in records {
        let store = opened(BUSY).await;
        put(&store, key("free"), written).await;
        let read_key = key("free");
        let read = store
            .handle
            .read(move |tx| tx.reaction_run(&read_key))
            .await
            .unwrap();
        assert_eq!(read, Some(written));
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_record_is_replaced_by_its_name_and_the_others_are_left_alone() {
    let store = opened(BUSY).await;
    let first = ReactionRecord {
        last_attempt_at: Some(at(1)),
        waiting: waiting(SkipKind::TooSoon, 2),
    };
    let second = ReactionRecord {
        last_attempt_at: Some(at(3)),
        waiting: None,
    };
    let other = ReactionRecord {
        last_attempt_at: Some(at(9)),
        waiting: None,
    };
    put(&store, key("free"), first).await;
    put(&store, key("other"), other).await;
    put(&store, key("free"), second).await;
    let all = store.handle.read(|tx| tx.reaction_runs()).await.unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.contains(&(key("free"), second)));
    assert!(all.contains(&(key("other"), other)));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_name_of_a_reaction_is_kept_as_text_and_comes_back_equal() {
    let store = opened(BUSY).await;
    put(&store, key("free"), ReactionRecord::default()).await;
    let name: String = raw(&store.db())
        .query_row("SELECT key FROM reaction_runs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(name, key("free").as_str());
    assert_eq!(ReactionKey::from_stored(name), key("free"));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_table_keeps_the_reason_and_its_time_together_and_a_name_that_is_no_kind_is_corrupt() {
    let store = opened(BUSY).await;
    let conn = raw(&store.db());
    let refused = |reason: Option<&str>, since: Option<i64>| {
        conn.execute(
            "INSERT INTO reaction_runs (key, waiting_reason, waiting_since) VALUES ('bad', ?1, ?2)",
            rusqlite::params![reason, since],
        )
        .is_err()
    };
    assert!(refused(Some("leases"), None), "a reason without a time");
    assert!(refused(None, Some(5)), "a time without a reason");
    // The table does not list the names; reading a row back does.
    conn.execute(
        "INSERT INTO reaction_runs (key, waiting_reason, waiting_since) VALUES ('odd', 'not_a_reason', 5)",
        [],
    )
    .unwrap();
    let error = store
        .handle
        .read(|tx| tx.reaction_runs())
        .await
        .unwrap_err();
    assert!(
        matches!(error, crate::app::ports::StoreError::Corrupt(_)),
        "{error:?}"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_new_reasons_of_a_skipped_reaction_read_back_as_written() {
    let skipped = |reason| WatchEvent::ReactionSkipped {
        at: at(7),
        owner: owner_of(main_disk()),
        reason,
    };
    let events = vec![
        skipped(SkipReason::TooSoon { again_at: at(3600) }),
        skipped(SkipReason::NotQuiet(BusyWhy::Leases(2))),
        skipped(SkipReason::NotQuiet(BusyWhy::Waiting(1))),
        skipped(SkipReason::NotQuiet(BusyWhy::Cleaning(3))),
        skipped(SkipReason::NotQuiet(BusyWhy::BuildsRunning(4))),
        skipped(SkipReason::NotQuiet(BusyWhy::BuildsUnknown)),
        skipped(SkipReason::Busy),
        skipped(SkipReason::ShuttingDown),
        skipped(SkipReason::Unchecked),
        skipped(SkipReason::Preempted),
    ];
    let store = opened(BUSY).await;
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
    let read: Vec<WatchEvent> = rows
        .iter()
        .map(|(at, kind, detail)| {
            watch_row::read::event_with_detail(*at, kind, detail.as_deref()).unwrap()
        })
        .collect();
    assert_eq!(read, events);
    assert!(rows.iter().all(|(_, kind, _)| kind == "reaction_skipped"));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_skipped_reaction_of_the_old_reasons_keeps_the_document_it_always_had() {
    let store = opened(BUSY).await;
    store
        .handle
        .write(|tx| {
            tx.append_watch_event(&WatchEvent::ReactionSkipped {
                at: at(1),
                owner: owner_of(GaugeId::Swap),
                reason: SkipReason::Busy,
            })
        })
        .await
        .unwrap();
    let detail: String = raw(&store.db())
        .query_row("SELECT detail FROM watch_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(detail, r#"{"resource":"swap","reason":"busy"}"#);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_order_that_was_cut_short_reads_back_as_written_with_who_cut_it() {
    use crate::domain::health::{Alarm, Level, ReactionOwner, ScheduleName};
    let by = Alarm {
        gauge: main_disk(),
        level: Level::Critical,
    };
    let events = vec![
        WatchEvent::ReactionPreempted {
            at: at(7),
            owner: ReactionOwner::Schedule(ScheduleName::new("worktrees").unwrap()),
            by: by.clone(),
        },
        WatchEvent::ReactionPreempted {
            at: at(8),
            owner: owner_of(GaugeId::Swap),
            by,
        },
    ];
    let store = opened(BUSY).await;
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
    assert!(rows.iter().all(|(_, kind, _)| kind == "reaction_preempted"));
    assert_eq!(
        rows[0].2.as_deref(),
        Some(r#"{"schedule":"worktrees","by_resource":"disk","by_level":"critical"}"#)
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

#[tokio::test]
async fn a_row_of_a_cut_short_order_without_the_alarm_that_cut_it_is_corrupt() {
    let detail = r#"{"resource":"swap"}"#;
    assert!(watch_row::read::event_with_detail(1, "reaction_preempted", Some(detail)).is_err());
    assert!(watch_row::read::event_with_detail(1, "reaction_preempted", None).is_err());
}

#[tokio::test]
async fn a_row_that_says_too_soon_without_the_time_is_corrupt() {
    let detail = r#"{"resource":"disk","reason":"too_soon"}"#;
    assert!(watch_row::read::event_with_detail(1, "reaction_skipped", Some(detail)).is_err());
    let no_count = r#"{"resource":"disk","reason":"not_quiet","busy":"leases"}"#;
    assert!(watch_row::read::event_with_detail(1, "reaction_skipped", Some(no_count)).is_err());
}

#[tokio::test]
async fn a_database_with_the_first_nine_migrations_gets_the_table_and_keeps_its_rows() {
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
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 9).unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    assert!(
        handle
            .read(|tx| tx.reaction_runs())
            .await
            .unwrap()
            .is_empty()
    );
    put_through(&handle, key("free"), ReactionRecord::default()).await;
    let rows: i64 = raw(&db)
        .query_row("SELECT count(*) FROM watch_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1, "a row of an earlier step was lost");
    driver.shutdown().await.unwrap();
}

async fn put_through(handle: &super::StoreHandle, key: ReactionKey, record: ReactionRecord) {
    handle
        .write(move |tx| tx.put_reaction_run(&key, &record))
        .await
        .unwrap();
}
