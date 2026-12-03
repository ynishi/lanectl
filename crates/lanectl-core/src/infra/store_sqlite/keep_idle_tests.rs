//! What the store keeps of a keep that lapses once its place goes unused: the
//! column `idle` and its check, the sixteenth migration that adds them, the
//! events that say how a keep ends and that it lapsed, and the uses of the
//! workspaces that leases were held in.

use rusqlite_migration::{M, Migrations};
use uuid::Uuid;

use super::codes::RowError;
use super::keep_row::KeepRow;
use super::test_fixtures::{at, every_job, every_lease, lease_key, opened, raw};
use super::watch_row;
use crate::app::ports::Store;
use crate::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath, WorkspaceUse};
use crate::domain::ids::{KeepId, OwnerName};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn id(n: u128) -> KeepId {
    KeepId::new(Uuid::from_u128(n))
}

fn keep(n: u128, path: &str, end: KeepEnd) -> DeclaredKeep {
    DeclaredKeep {
        id: id(n),
        path: KeepPath::new(path).unwrap(),
        owner: OwnerName::new("alpha").unwrap(),
        at: at(1),
        end,
    }
}

fn row(until: Option<i64>, idle: Option<i64>) -> KeepRow {
    KeepRow {
        id: "00000000-0000-0000-0000-000000000001".to_owned(),
        path: "/w/a".to_owned(),
        owner: "alpha".to_owned(),
        declared_at: 1,
        until,
        idle,
    }
}

#[tokio::test]
async fn each_way_a_keep_ends_reads_back_as_written() {
    let store = opened(BUSY).await;
    let written = vec![
        keep(1, "/w/a", KeepEnd::Never),
        keep(2, "/w/b", KeepEnd::At(at(900))),
        keep(3, "/w/c", KeepEnd::Idle(Span::from_secs(3600))),
        keep(4, "/w/d", KeepEnd::Idle(Span::from_micros(1))),
    ];
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|keep| tx.put_keep(keep)))
        .await
        .unwrap();
    let read = store.handle.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(read, written);
    let idle: Option<i64> = raw(&store.db())
        .query_row("SELECT idle FROM keeps WHERE path = '/w/c'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        idle,
        Some(3_600_000_000),
        "the span is kept in microseconds"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_table_refuses_a_row_with_both_an_end_and_an_idle_span() {
    let store = opened(BUSY).await;
    let both = raw(&store.db()).execute(
        "INSERT INTO keeps (id, path, owner, declared_at, until, idle) \
         VALUES ('00000000-0000-0000-0000-000000000001', '/w/a', 'alpha', 1, 5, 7)",
        [],
    );
    assert!(both.is_err(), "{both:?}");
    for (until, idle) in [("5", "NULL"), ("NULL", "7"), ("NULL", "NULL")] {
        raw(&store.db()).execute("DELETE FROM keeps", []).unwrap();
        let one = raw(&store.db()).execute(
            &format!(
                "INSERT INTO keeps (id, path, owner, declared_at, until, idle) \
                 VALUES ('00000000-0000-0000-0000-000000000001', '/w/a', 'alpha', 1, {until}, {idle})"
            ),
            [],
        );
        assert!(one.is_ok(), "{until} {idle}: {one:?}");
    }
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_row_with_both_ends_or_a_negative_span_is_refused_when_read() {
    let both = row(Some(5), Some(7)).into_keep();
    assert!(
        matches!(both, Err(RowError::Shape { column: "idle", .. })),
        "{both:?}"
    );
    let negative = row(None, Some(-1)).into_keep();
    assert!(
        matches!(negative, Err(RowError::Range { column: "idle" })),
        "{negative:?}"
    );
    assert_eq!(row(None, None).into_keep().unwrap().end, KeepEnd::Never);
    assert_eq!(
        row(Some(5), None).into_keep().unwrap().end,
        KeepEnd::At(crate::domain::time::Timestamp::from_micros(5))
    );
    assert_eq!(
        row(None, Some(7)).into_keep().unwrap().end,
        KeepEnd::Idle(Span::from_micros(7))
    );
}

#[tokio::test]
async fn a_store_made_by_the_fifteenth_migration_opens_with_its_keeps_intact_and_none_idle() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    {
        let mut conn = rusqlite::Connection::open(&db).unwrap();
        let before = Migrations::new(vec![
            M::up(include_str!("migrations/0001_initial.sql")),
            M::up(include_str!("migrations/0002_watch.sql")),
            M::up(include_str!("migrations/0003_guard.sql")),
            M::up(include_str!("migrations/0004_health.sql")),
            M::up(include_str!("migrations/0005_cleanup.sql")),
            M::up(include_str!("migrations/0006_guard_enforce.sql")),
            M::up(include_str!("migrations/0007_keeps.sql")),
            M::up(include_str!("migrations/0008_history_indexes.sql")),
            M::up(include_str!("migrations/0009_sighting_place.sql")),
            M::up(include_str!("migrations/0010_reaction_runs.sql")),
            M::up(include_str!("migrations/0011_sighting_origin.sql")),
            M::up(include_str!("migrations/0012_schedules.sql")),
            M::up(include_str!("migrations/0013_gauge_ladder.sql")),
            M::up(include_str!("migrations/0014_daemon_run.sql")),
            M::up(include_str!("migrations/0015_inbox.sql")),
        ]);
        before.to_latest(&mut conn).unwrap();
        conn.execute_batch(
            "INSERT INTO keeps (id, path, owner, declared_at, until) VALUES \
             ('00000000-0000-0000-0000-000000000001', '/w/a', 'alpha', 1000123, NULL), \
             ('00000000-0000-0000-0000-000000000002', '/w/b', 'beta', 1000123, 900000123);",
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let read = handle.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(
        read,
        [
            DeclaredKeep {
                owner: OwnerName::new("alpha").unwrap(),
                ..keep(1, "/w/a", KeepEnd::Never)
            },
            DeclaredKeep {
                owner: OwnerName::new("beta").unwrap(),
                ..keep(2, "/w/b", KeepEnd::At(at(900)))
            },
        ]
    );
    let idle = keep(3, "/w/c", KeepEnd::Idle(Span::from_secs(60)));
    let to_write = idle.clone();
    handle
        .write(move |tx| tx.put_keep(&to_write))
        .await
        .unwrap();
    assert_eq!(handle.read(|tx| tx.keeps()).await.unwrap().len(), 3);
    driver.shutdown().await.unwrap();
    let conn = raw(&db);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert!(
        version >= 16,
        "the sixteenth migration was not applied: {version}"
    );
    // The check came with the table that was made again, and so did the
    // pair of path and owner.
    let both = conn.execute(
        "UPDATE keeps SET until = 5, idle = 7 WHERE path = '/w/a'",
        [],
    );
    assert!(both.is_err(), "{both:?}");
    let doubled = conn.execute(
        "INSERT INTO keeps (id, path, owner, declared_at) VALUES ('x', '/w/a', 'alpha', 1)",
        [],
    );
    assert!(doubled.is_err(), "{doubled:?}");
}

fn read_back(at: i64, kind: &str, detail: &str) -> Result<WatchEvent, RowError> {
    watch_row::read::event_with_detail(at, kind, Some(detail))
}

#[tokio::test]
async fn the_end_of_a_keep_and_its_lapse_are_in_the_events_and_read_back_as_written() {
    let store = opened(BUSY).await;
    let path = || KeepPath::new("/w/a").unwrap();
    let owner = || OwnerName::new("alpha").unwrap();
    let events = vec![
        WatchEvent::WorkspaceKept {
            at: at(1),
            path: path(),
            by: owner(),
            end: KeepEnd::Idle(Span::from_secs(3600)),
        },
        WatchEvent::WorkspaceUnkept {
            at: at(2),
            path: path(),
            by: owner(),
            lapsed: Some(Span::from_secs(3600)),
        },
        WatchEvent::WorkspaceUnkept {
            at: at(3),
            path: path(),
            by: owner(),
            lapsed: None,
        },
    ];
    let to_write = events.clone();
    store
        .handle
        .write(move |tx| {
            to_write
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
        })
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT at, kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    let rows: Vec<(i64, String, String)> = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let read: Vec<WatchEvent> = rows
        .iter()
        .map(|(at, kind, detail)| read_back(*at, kind, detail).unwrap())
        .collect();
    assert_eq!(read, events);
    // An owner's unkeep writes the document it always wrote.
    assert_eq!(
        rows.last().map(|(_, _, detail)| detail.as_str()),
        Some(r#"{"path":"/w/a","by":"alpha"}"#)
    );
    store.driver.shutdown().await.unwrap();
}

#[test]
fn an_event_written_before_idle_keeps_still_reads_and_a_misfit_is_refused() {
    let old_kept = read_back(
        1,
        "workspace_kept",
        r#"{"path":"/w/a","by":"alpha","until":null}"#,
    );
    assert!(
        matches!(
            old_kept,
            Ok(WatchEvent::WorkspaceKept {
                end: KeepEnd::Never,
                ..
            })
        ),
        "{old_kept:?}"
    );
    let old_until = read_back(
        1,
        "workspace_kept",
        r#"{"path":"/w/a","by":"alpha","until":5}"#,
    );
    assert!(
        matches!(
            old_until,
            Ok(WatchEvent::WorkspaceKept {
                end: KeepEnd::At(_),
                ..
            })
        ),
        "{old_until:?}"
    );
    let old_unkept = read_back(1, "workspace_unkept", r#"{"path":"/w/a","by":"alpha"}"#);
    assert!(
        matches!(
            old_unkept,
            Ok(WatchEvent::WorkspaceUnkept { lapsed: None, .. })
        ),
        "{old_unkept:?}"
    );
    let both = read_back(
        1,
        "workspace_kept",
        r#"{"path":"/w/a","by":"alpha","until":5,"idle":7}"#,
    );
    assert!(both.is_err(), "{both:?}");
    let negative = read_back(
        1,
        "workspace_unkept",
        r#"{"path":"/w/a","by":"alpha","lapsed":-1}"#,
    );
    assert!(negative.is_err(), "{negative:?}");
}

#[tokio::test]
async fn the_use_of_a_workspace_by_leases_is_the_newest_grant_beat_or_end_of_a_lease_held_there() {
    let store = opened(BUSY).await;
    let jobs = every_job();
    let leases = every_lease();
    let (jobs_to_write, leases_to_write) = (jobs.clone(), leases.clone());
    store
        .handle
        .write(move |tx| {
            jobs_to_write.iter().try_for_each(|job| tx.put_job(job))?;
            leases_to_write
                .iter()
                .try_for_each(|lease| tx.put_lease(lease))
        })
        .await
        .unwrap();
    // The leases of the fixture belong to jobs that are not stored: none
    // counts.
    assert!(
        store
            .handle
            .read(|tx| tx.lease_uses())
            .await
            .unwrap()
            .is_empty()
    );

    let first = jobs.first().unwrap();
    let job_text = first.id().as_uuid().to_string();
    let lease_text = |n: usize| lease_key(leases.get(n).unwrap()).as_uuid().to_string();
    // An active lease alone: its last beat.
    raw(&store.db())
        .execute(
            "UPDATE leases SET job_id = ?1 WHERE id = ?2",
            [&job_text, &lease_text(0)],
        )
        .unwrap();
    let read = store.handle.read(|tx| tx.lease_uses()).await.unwrap();
    assert_eq!(
        read,
        [WorkspaceUse {
            workspace: first.workspace().clone(),
            last_used: at(21),
        }]
    );
    // With an ended lease in the same workspace: the end is newer.
    raw(&store.db())
        .execute(
            "UPDATE leases SET job_id = ?1 WHERE id = ?2",
            [&job_text, &lease_text(2)],
        )
        .unwrap();
    let read = store.handle.read(|tx| tx.lease_uses()).await.unwrap();
    assert_eq!(
        read,
        [WorkspaceUse {
            workspace: first.workspace().clone(),
            last_used: at(22),
        }]
    );
    store.driver.shutdown().await.unwrap();
}
