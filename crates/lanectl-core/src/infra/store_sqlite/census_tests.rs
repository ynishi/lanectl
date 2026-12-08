//! What the census keeps in the store (the last snapshot, the directories
//! reported, the holdings warned about), the events it records, the path a
//! sweep ran by, and the eighteenth and nineteenth migrations that make the
//! tables and the columns.

use super::census_row::DirRow;
use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::{CensusState, Store, StoreError};
use crate::domain::census::{
    DirPath, DirState, HeldSize, Placement, Reported, Snapshot, TopDir, Withheld, WithheldWhy,
};
use crate::domain::cleanup::ToolEnd;
use crate::domain::health::Bytes;
use crate::domain::holding::{SizeCap, WarnChange, Warnings};
use crate::domain::ids::{HoldingName, SweepName};
use crate::domain::time::Span;
use crate::domain::watch::{Seq, SweepPath, WatchEvent};
use crate::domain::worktree::Read;

const BUSY: Span = Span::from_secs(5);

fn dir(raw: &str) -> DirPath {
    DirPath::new(raw).unwrap()
}

fn holding(raw: &str) -> HoldingName {
    HoldingName::new(raw).unwrap()
}

fn snapshot() -> Snapshot {
    Snapshot {
        at: at(5),
        held: vec![
            HeldSize {
                holding: holding("claude"),
                size: Read::Got(Bytes::new(8 << 30)),
                within: Some(dir("/home")),
            },
            HeldSize {
                holding: holding("docker"),
                size: Read::Failed,
                within: None,
            },
        ],
        top: vec![
            TopDir {
                dir: dir("/home"),
                size: Bytes::new(10 << 30),
                placement: Placement::Outside,
                parent: None,
            },
            TopDir {
                dir: dir("/home/.claude"),
                size: Bytes::new(8 << 30),
                placement: Placement::Held(holding("claude")),
                parent: Some(dir("/home")),
            },
            TopDir {
                dir: dir("/odd"),
                size: Bytes::new(3),
                placement: Placement::Unknown,
                parent: None,
            },
        ],
        unreadable: vec![dir("/home/locked"), dir("/another")],
        withheld: vec![
            Withheld {
                dir: dir("/home/Documents"),
                why: WithheldWhy::Protected,
            },
            Withheld {
                dir: dir("/home"),
                why: WithheldWhy::ShortOfProtected,
            },
            Withheld {
                dir: dir("/scan"),
                why: WithheldWhy::HomeUnknown,
            },
        ],
        reported: vec![(dir("/gone"), DirState::Gone)],
    }
}

fn reported() -> Reported {
    Reported::from_entries([(dir("/b"), Bytes::new(2)), (dir("/a"), Bytes::new(1))])
}

fn warnings() -> Warnings {
    Warnings::from_entries([(holding("claude"), at(3))])
}

/// What the store reads back of a snapshot: what was asked of the reported
/// directories is not kept.
fn kept(snapshot: &Snapshot) -> Snapshot {
    Snapshot {
        reported: Vec::new(),
        ..snapshot.clone()
    }
}

async fn put(store: &super::test_fixtures::Opened, snap: Snapshot, rep: Reported, warn: Warnings) {
    store
        .handle
        .write(move |tx| tx.put_census(&snap, &rep, &warn))
        .await
        .unwrap();
}

async fn state(store: &super::test_fixtures::Opened) -> CensusState {
    store.handle.read(|tx| tx.census_state()).await.unwrap()
}

#[tokio::test]
async fn before_the_first_census_nothing_is_kept() {
    let store = opened(BUSY).await;
    assert_eq!(state(&store).await, CensusState::default());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_snapshot_the_directories_reported_and_the_warnings_read_back_as_written() {
    let store = opened(BUSY).await;
    put(&store, snapshot(), reported(), warnings()).await;
    let read = state(&store).await;
    assert_eq!(read.last, Some(kept(&snapshot())));
    assert_eq!(read.reported, reported());
    assert_eq!(read.warnings, warnings());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_next_census_replaces_every_table_and_does_not_add_to_it() {
    let store = opened(BUSY).await;
    put(&store, snapshot(), reported(), warnings()).await;
    let next = Snapshot {
        at: at(9),
        held: Vec::new(),
        top: vec![TopDir {
            dir: dir("/new"),
            size: Bytes::new(7),
            placement: Placement::Outside,
            parent: None,
        }],
        unreadable: Vec::new(),
        withheld: Vec::new(),
        reported: Vec::new(),
    };
    put(
        &store,
        next.clone(),
        Reported::from_entries([(dir("/new"), Bytes::new(7))]),
        Warnings::default(),
    )
    .await;
    let read = state(&store).await;
    assert_eq!(read.last, Some(next));
    assert_eq!(
        read.reported,
        Reported::from_entries([(dir("/new"), Bytes::new(7))])
    );
    assert_eq!(read.warnings, Warnings::default());
    for table in [
        "census_runs",
        "census_dirs",
        "census_held",
        "census_unreadable",
        "census_withheld",
        "census_reported",
        "holding_warnings",
    ] {
        let rows: i64 = raw(&store.db())
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        let expected = match table {
            "census_runs" | "census_dirs" | "census_reported" => 1,
            _ => 0,
        };
        assert_eq!(rows, expected, "{table}");
    }
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failed_write_leaves_the_census_as_it_was() {
    let store = opened(BUSY).await;
    put(&store, snapshot(), reported(), warnings()).await;
    let failed: Result<(), StoreError> = store
        .handle
        .write(|tx| {
            tx.put_census(
                &Snapshot {
                    at: at(99),
                    ..snapshot()
                },
                &Reported::default(),
                &Warnings::default(),
            )?;
            Err(StoreError::Cancelled)
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(state(&store).await.last, Some(kept(&snapshot())));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_size_too_large_for_the_column_is_refused_and_nothing_is_stored() {
    let store = opened(BUSY).await;
    let huge = Snapshot {
        top: vec![TopDir {
            dir: dir("/huge"),
            size: Bytes::new(u64::MAX),
            placement: Placement::Outside,
            parent: None,
        }],
        ..snapshot()
    };
    let refused = store
        .handle
        .write(move |tx| tx.put_census(&huge, &Reported::default(), &Warnings::default()))
        .await;
    assert!(matches!(refused, Err(StoreError::Query(_))));
    assert_eq!(state(&store).await, CensusState::default());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_that_is_no_directory_the_census_could_have_written_is_corrupt_and_not_skipped() {
    for (placement, holding_column) in [
        ("held", None),
        ("outside", Some("claude")),
        ("beside", None),
    ] {
        let store = opened(BUSY).await;
        put(&store, snapshot(), reported(), warnings()).await;
        raw(&store.db())
            .execute(
                "INSERT INTO census_dirs (dir, size, placement, holding, parent) \
                 VALUES ('/bad', 1, ?1, ?2, NULL)",
                rusqlite::params![placement, holding_column],
            )
            .unwrap();
        let refused = store.handle.read(|tx| tx.census_state()).await;
        assert!(
            matches!(refused, Err(StoreError::Corrupt(_))),
            "{placement} {holding_column:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn directories_of_a_census_that_has_no_run_are_corrupt() {
    let store = opened(BUSY).await;
    put(&store, snapshot(), reported(), warnings()).await;
    raw(&store.db())
        .execute("DELETE FROM census_runs", [])
        .unwrap();
    let refused = store.handle.read(|tx| tx.census_state()).await;
    assert!(matches!(refused, Err(StoreError::Corrupt(_))));
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_reason_the_census_never_gave_is_corrupt_and_not_skipped() {
    let store = opened(BUSY).await;
    put(&store, snapshot(), reported(), warnings()).await;
    raw(&store.db())
        .execute(
            "INSERT INTO census_withheld (dir, why) VALUES ('/bad', 'unreadable')",
            [],
        )
        .unwrap();
    let refused = store.handle.read(|tx| tx.census_state()).await;
    assert!(matches!(refused, Err(StoreError::Corrupt(_))));
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_directory_row_names_its_placement_and_holding_together() {
    let held = DirRow::from_columns(
        "/a".to_owned(),
        1,
        "held".to_owned(),
        Some("claude".to_owned()),
        None,
    )
    .unwrap();
    assert_eq!(held.placement, Placement::Held(holding("claude")));
    assert!(DirRow::from_columns("/a".to_owned(), -1, "outside".to_owned(), None, None).is_err());
}

// ── the events ─────────────────────────────────────────────────────────────

fn row_event(event: &WatchEvent) -> WatchEvent {
    let row = watch_row::WatchRow::from_event(event).unwrap();
    watch_row::read::event_of_row(
        row.at,
        row.kind,
        row.detail.as_deref(),
        row.sweep_path,
        row.sweep_holding.as_deref(),
    )
    .unwrap()
}

fn cap() -> SizeCap {
    SizeCap::new(Bytes::new(30 << 30), Bytes::new(20 << 30)).unwrap()
}

#[test]
fn an_unaccounted_directory_reads_back_with_and_without_the_residual_it_was_reported_at() {
    for reported_before in [None, Some(Bytes::new(2 << 30))] {
        let event = WatchEvent::DiskUnaccounted {
            at: at(4),
            dir: dir("/home/me/.cache"),
            residual: Bytes::new(3 << 30),
            reported_before,
        };
        assert_eq!(row_event(&event), event);
    }
    let row = watch_row::WatchRow::from_event(&WatchEvent::DiskUnaccounted {
        at: at(4),
        dir: dir("/x"),
        residual: Bytes::new(3),
        reported_before: None,
    })
    .unwrap();
    assert_eq!(row.kind, "disk_unaccounted");
    assert_eq!(row.detail.unwrap(), r#"{"dir":"/x","residual":3}"#);
    assert_eq!((row.sweep_path, row.sweep_holding), (None, None));
}

#[test]
fn a_warning_that_entered_and_one_that_left_read_back_with_the_size_and_the_cap() {
    for change in [
        WarnChange::Entered {
            size: Bytes::new(31 << 30),
            cap: cap(),
        },
        WarnChange::Left {
            size: Bytes::new(19 << 30),
            cap: cap(),
        },
    ] {
        let event = WatchEvent::HoldingWarned {
            at: at(6),
            holding: holding("claude-transcripts"),
            change,
        };
        assert_eq!(row_event(&event), event);
    }
    let row = watch_row::WatchRow::from_event(&WatchEvent::HoldingWarned {
        at: at(6),
        holding: holding("t"),
        change: WarnChange::Entered {
            size: Bytes::new(5),
            cap: SizeCap::new(Bytes::new(4), Bytes::new(2)).unwrap(),
        },
    })
    .unwrap();
    assert_eq!(row.kind, "holding_warned");
    assert_eq!(
        row.detail.unwrap(),
        r#"{"holding":"t","change":"entered","size":5,"high":4,"low":2}"#
    );
}

#[test]
fn a_document_with_a_field_it_does_not_know_or_marks_that_are_no_cap_is_refused() {
    let read = |kind: &str, detail: &str| watch_row::read::event_with_detail(1, kind, Some(detail));
    assert!(read("disk_unaccounted", r#"{"dir":"/x","residual":3}"#).is_ok());
    assert!(
        read(
            "disk_unaccounted",
            r#"{"dir":"/x","residual":3,"owner":"a"}"#
        )
        .is_err()
    );
    assert!(read("disk_unaccounted", r#"{"dir":"","residual":3}"#).is_err());
    assert!(read("disk_unaccounted", r#"{"dir":"/x"}"#).is_err());
    let warned = |change: &str, high: u64, low: u64| {
        format!(r#"{{"holding":"t","change":"{change}","size":5,"high":{high},"low":{low}}}"#)
    };
    assert!(read("holding_warned", &warned("entered", 4, 2)).is_ok());
    assert!(
        read("holding_warned", &warned("entered", 2, 2)).is_err(),
        "marks"
    );
    assert!(
        read("holding_warned", &warned("stayed", 4, 2)).is_err(),
        "change"
    );
    assert!(
        read(
            "holding_warned",
            r#"{"holding":"t","change":"left","size":5,"high":4,"low":2,"extra":1}"#
        )
        .is_err()
    );
    assert!(watch_row::read::event_with_detail(1, "disk_unaccounted", None).is_err());
}

fn sweep_ran(path: SweepPath) -> WatchEvent {
    WatchEvent::SweepRan {
        at: at(1),
        name: SweepName::new("docker-volumes").unwrap(),
        path,
        end: ToolEnd::Exited(0),
    }
}

#[test]
fn the_path_a_sweep_ran_by_is_written_in_two_columns_and_nothing_else_has_them() {
    let free = watch_row::WatchRow::from_event(&sweep_ran(SweepPath::Free)).unwrap();
    assert_eq!((free.sweep_path, free.sweep_holding), (Some("free"), None));
    let held =
        watch_row::WatchRow::from_event(&sweep_ran(SweepPath::Holding(holding("docker")))).unwrap();
    assert_eq!(
        (held.sweep_path, held.sweep_holding.as_deref()),
        (Some("holding"), Some("docker"))
    );
    let other = watch_row::WatchRow::from_event(&WatchEvent::DaemonStarted { at: at(1) }).unwrap();
    assert_eq!((other.sweep_path, other.sweep_holding), (None, None));
}

#[test]
fn a_sweep_event_of_a_holding_reads_back_with_its_holding() {
    for path in [SweepPath::Free, SweepPath::Holding(holding("docker"))] {
        assert_eq!(row_event(&sweep_ran(path.clone())), sweep_ran(path));
    }
}

#[test]
fn a_pair_of_columns_that_no_sweep_writes_is_refused() {
    let detail = r#"{"sweep":"docker-volumes","end":{"kind":"exited","code":0}}"#;
    let read = |path: Option<&str>, holding: Option<&str>| {
        watch_row::read::event_of_row(1, "sweep_ran", Some(detail), path, holding)
    };
    assert!(read(Some("free"), None).is_ok());
    assert!(read(Some("holding"), Some("docker")).is_ok());
    assert!(read(None, None).is_ok(), "a row written before the columns");
    assert!(
        read(Some("free"), Some("docker")).is_err(),
        "free with a name"
    );
    assert!(
        read(Some("holding"), None).is_err(),
        "holding without a name"
    );
    assert!(read(None, Some("docker")).is_err(), "a name with no path");
    assert!(read(Some("elsewhere"), None).is_err(), "no such path");
    assert!(
        read(Some("holding"), Some("not a name")).is_err(),
        "no such name"
    );
}

#[test]
fn a_row_that_is_not_about_a_sweep_has_neither_column() {
    assert!(watch_row::read::event_of_row(1, "daemon_started", None, None, None).is_ok());
    assert!(watch_row::read::event_of_row(1, "daemon_started", None, Some("free"), None).is_err());
    assert!(
        watch_row::read::event_of_row(1, "daemon_started", None, None, Some("docker")).is_err()
    );
}

#[tokio::test]
async fn the_events_of_the_census_and_of_a_sweep_by_a_holding_read_back_from_the_store() {
    let store = opened(BUSY).await;
    let written = vec![
        sweep_ran(SweepPath::Free),
        sweep_ran(SweepPath::Holding(holding("docker"))),
        WatchEvent::DiskUnaccounted {
            at: at(2),
            dir: dir("/x"),
            residual: Bytes::new(9),
            reported_before: Some(Bytes::new(4)),
        },
        WatchEvent::HoldingWarned {
            at: at(3),
            holding: holding("claude"),
            change: WarnChange::Left {
                size: Bytes::new(1),
                cap: cap(),
            },
        },
    ];
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();
    let read = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 10))
        .await
        .unwrap();
    let events: Vec<WatchEvent> = read.into_iter().map(|(_, event)| event).collect();
    assert_eq!(events, written);
    let columns: Vec<(Option<String>, Option<String>)> = raw(&store.db())
        .prepare("SELECT sweep_path, sweep_holding FROM watch_events ORDER BY seq")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        columns,
        [
            (Some("free".to_owned()), None),
            (Some("holding".to_owned()), Some("docker".to_owned())),
            (None, None),
            (None, None)
        ]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_with_a_pair_of_columns_no_sweep_writes_is_corrupt_when_the_store_reads_it() {
    let store = opened(BUSY).await;
    store
        .handle
        .write(|tx| tx.append_watch_event(&sweep_ran(SweepPath::Free)).map(drop))
        .await
        .unwrap();
    raw(&store.db())
        .execute("DROP TRIGGER watch_events_no_update", [])
        .unwrap();
    raw(&store.db())
        .execute("UPDATE watch_events SET sweep_holding = 'docker'", [])
        .unwrap();
    let refused = store
        .handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 10))
        .await;
    assert!(matches!(refused, Err(StoreError::Corrupt(_))));
    store.driver.shutdown().await.unwrap();
}

// ── the migration ──────────────────────────────────────────────────────────

#[tokio::test]
async fn a_database_before_the_census_gets_its_tables_and_its_events_read_back_as_before() {
    let dir_of_db = tempfile::tempdir().unwrap();
    let db = dir_of_db.path().join("lanectl.db");
    let old_detail = r#"{"sweep":"caches","end":{"kind":"exited","code":0}}"#;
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
            include_str!("migrations/0012_schedules.sql"),
            include_str!("migrations/0013_gauge_ladder.sql"),
            include_str!("migrations/0014_daemon_run.sql"),
            include_str!("migrations/0015_inbox.sql"),
            include_str!("migrations/0016_keep_idle.sql"),
            include_str!("migrations/0017_burst_grants.sql"),
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 17).unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (6, 'sweep_ran', ?1)",
            [old_detail],
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    assert_eq!(
        handle.read(|tx| tx.census_state()).await.unwrap(),
        CensusState::default()
    );
    let before = handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 10))
        .await
        .unwrap();
    assert_eq!(before.len(), 2, "a row of an earlier step was lost");
    assert!(matches!(
        &before[1].1,
        WatchEvent::SweepRan {
            path: SweepPath::Free,
            ..
        }
    ));
    handle
        .write(|tx| {
            tx.append_watch_event(&sweep_ran(SweepPath::Holding(holding("docker"))))
                .map(drop)
        })
        .await
        .unwrap();
    let all = handle
        .read(|tx| tx.watch_events_after(Seq::ZERO, 10))
        .await
        .unwrap();
    assert_eq!(all.len(), 3);
    driver.shutdown().await.unwrap();

    let version: i64 = raw(&db)
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert!(version >= 18, "the step that makes the census was applied");
}

#[tokio::test]
async fn the_triggers_that_keep_the_events_append_only_are_still_there() {
    let store = opened(BUSY).await;
    store
        .handle
        .write(|tx| tx.append_watch_event(&sweep_ran(SweepPath::Free)).map(drop))
        .await
        .unwrap();
    let conn = raw(&store.db());
    assert!(
        conn.execute("UPDATE watch_events SET sweep_path = 'free'", [])
            .is_err()
    );
    assert!(conn.execute("DELETE FROM watch_events", []).is_err());
    store.driver.shutdown().await.unwrap();
}
