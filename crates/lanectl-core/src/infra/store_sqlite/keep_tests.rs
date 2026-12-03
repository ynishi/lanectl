//! What the store keeps of the keeps: the declarations, one for each path and
//! owner, the events of declaring and taking back, and the seventh migration
//! that makes the table.

use rusqlite_migration::{M, Migrations};
use uuid::Uuid;

use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::{Store, StoreError};
use crate::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath, KeepReason, KeepRef, Kept};
use crate::domain::ids::{KeepId, OwnerName};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn id(n: u128) -> KeepId {
    KeepId::new(Uuid::from_u128(n))
}

fn keep(n: u128, path: &str, owner: &str, until: Option<i64>) -> DeclaredKeep {
    DeclaredKeep {
        id: id(n),
        path: KeepPath::new(path).unwrap(),
        owner: OwnerName::new(owner).unwrap(),
        at: at(1),
        end: until.map_or(KeepEnd::Never, |until| KeepEnd::At(at(until))),
    }
}

fn count(db: &std::path::Path) -> i64 {
    raw(db)
        .query_row("SELECT count(*) FROM keeps", [], |row| row.get(0))
        .unwrap()
}

async fn write_all(store: &super::test_fixtures::Opened, keeps: &[DeclaredKeep]) {
    let keeps = keeps.to_vec();
    store
        .handle
        .write(move |tx| keeps.iter().try_for_each(|keep| tx.put_keep(keep)))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_store_that_never_had_a_keep_declared_has_none() {
    let store = opened(BUSY).await;
    let read = store.handle.read(|tx| tx.keeps()).await.unwrap();
    assert!(read.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn keeps_read_back_as_written_in_order_of_their_path_and_owner() {
    let store = opened(BUSY).await;
    let (b, a_beta, a_alpha, forever) = (
        keep(1, "/w/b", "alpha", Some(500)),
        keep(2, "/w/a", "beta", None),
        keep(3, "/w/a", "alpha", Some(100)),
        keep(4, "/w/c", "alpha", None),
    );
    write_all(
        &store,
        &[b.clone(), a_beta.clone(), a_alpha.clone(), forever.clone()],
    )
    .await;
    let read = store.handle.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(read, [a_alpha, a_beta, b, forever]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_keep_written_again_by_its_id_replaces_it() {
    let store = opened(BUSY).await;
    write_all(&store, &[keep(1, "/w/a", "alpha", Some(100))]).await;
    let renewed = keep(1, "/w/a", "alpha", None);
    write_all(&store, std::slice::from_ref(&renewed)).await;
    let read = store.handle.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(read, [renewed]);
    assert_eq!(count(&store.db()), 1);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_path_has_one_declaration_for_each_owner_and_a_second_one_of_the_same_pair_replaces_it() {
    let store = opened(BUSY).await;
    write_all(
        &store,
        &[
            keep(1, "/w/a", "alpha", None),
            keep(2, "/w/a", "beta", None),
        ],
    )
    .await;
    assert_eq!(count(&store.db()), 2);
    // Another id for the same path and owner is the same declaration.
    let again = keep(3, "/w/a", "alpha", Some(900));
    write_all(&store, std::slice::from_ref(&again)).await;
    let read = store.handle.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(read, [again, keep(2, "/w/a", "beta", None)]);
    // The table itself refuses two rows of one pair.
    let doubled = raw(&store.db()).execute(
        "INSERT INTO keeps (id, path, owner, declared_at, until) VALUES ('x', '/w/a', 'beta', 1, NULL)",
        [],
    );
    assert!(doubled.is_err());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn deleting_a_keep_removes_only_that_id_and_a_missing_one_is_no_error() {
    let store = opened(BUSY).await;
    let (a, b) = (
        keep(1, "/w/a", "alpha", None),
        keep(2, "/w/a", "beta", None),
    );
    write_all(&store, &[a, b.clone()]).await;
    store
        .handle
        .write(|tx| {
            tx.delete_keep(id(1))?;
            tx.delete_keep(id(99))
        })
        .await
        .unwrap();
    let read = store.handle.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(read, [b]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_keep_written_by_a_write_that_fails_is_not_kept() {
    let store = opened(BUSY).await;
    let one = keep(1, "/w/a", "alpha", None);
    let failed: Result<(), StoreError> = store
        .handle
        .write(move |tx| {
            tx.put_keep(&one)?;
            Err(StoreError::Closed)
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(count(&store.db()), 0);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_keep_written_by_one_connection_is_read_by_another() {
    let store = opened(BUSY).await;
    let written = keep(1, "/w/a", "alpha", Some(100));
    write_all(&store, std::slice::from_ref(&written)).await;
    let (other, driver) = super::test_fixtures::another(&store.db(), BUSY).await;
    let read = other.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(read, [written]);
    driver.shutdown().await.unwrap();
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_the_domain_refuses_is_corrupt_and_not_skipped() {
    let store = opened(BUSY).await;
    raw(&store.db())
        .execute(
            "INSERT INTO keeps (id, path, owner, declared_at, until) VALUES ('not a uuid', '/w/a', 'alpha', 1, NULL)",
            [],
        )
        .unwrap();
    let read = store.handle.read(|tx| tx.keeps()).await;
    assert!(matches!(read, Err(StoreError::Corrupt(_))), "{read:?}");
    raw(&store.db()).execute("DELETE FROM keeps", []).unwrap();
    raw(&store.db())
        .execute(
            "INSERT INTO keeps (id, path, owner, declared_at, until) VALUES ('00000000-0000-0000-0000-000000000001', '', 'alpha', 1, NULL)",
            [],
        )
        .unwrap();
    let read = store.handle.read(|tx| tx.keeps()).await;
    assert!(matches!(read, Err(StoreError::Corrupt(_))), "{read:?}");
    raw(&store.db())
        .execute("UPDATE keeps SET path = '/w/a', owner = 'has space'", [])
        .unwrap();
    let read = store.handle.read(|tx| tx.keeps()).await;
    assert!(matches!(read, Err(StoreError::Corrupt(_))), "{read:?}");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_whose_path_is_not_absolute_is_corrupt_and_not_read_back() {
    let store = opened(BUSY).await;
    for relative in ["w/a", "./a", "a", ".."] {
        raw(&store.db()).execute("DELETE FROM keeps", []).unwrap();
        raw(&store.db())
            .execute(
                "INSERT INTO keeps (id, path, owner, declared_at, until) VALUES ('00000000-0000-0000-0000-000000000001', ?1, 'alpha', 1, NULL)",
                [relative],
            )
            .unwrap();
        let read = store.handle.read(|tx| tx.keeps()).await;
        assert!(
            matches!(read, Err(StoreError::Corrupt(_))),
            "{relative}: {read:?}"
        );
    }
    // The same row with an absolute path is read.
    raw(&store.db())
        .execute("UPDATE keeps SET path = '/w/a'", [])
        .unwrap();
    let read = store.handle.read(|tx| tx.keeps()).await.unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].path, KeepPath::new("/w/a").unwrap());
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_path_that_is_not_absolute_is_a_shape_error_of_the_path_column() {
    let row = super::keep_row::KeepRow {
        id: "00000000-0000-0000-0000-000000000001".to_owned(),
        path: "w/a".to_owned(),
        owner: "alpha".to_owned(),
        declared_at: 1,
        until: None,
        idle: None,
    };
    let refused = row.into_keep();
    assert!(
        matches!(
            refused,
            Err(super::codes::RowError::Shape { column: "path", .. })
        ),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_store_made_by_the_sixth_migration_opens_with_the_keeps_table_and_its_rows_intact() {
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
        ]);
        before.to_latest(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (7, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'keeps'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let one = keep(1, "/w/a", "alpha", None);
    let to_write = one.clone();
    handle
        .write(move |tx| tx.put_keep(&to_write))
        .await
        .unwrap();
    assert_eq!(handle.read(|tx| tx.keeps()).await.unwrap(), [one]);
    driver.shutdown().await.unwrap();
    let events: i64 = raw(&db)
        .query_row("SELECT count(*) FROM watch_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(events, 1);
}

#[tokio::test]
async fn the_events_of_declaring_and_taking_back_read_back_as_written() {
    let store = opened(BUSY).await;
    let path = || KeepPath::new("/w/a").unwrap();
    let owner = || OwnerName::new("alpha").unwrap();
    let events = vec![
        WatchEvent::WorkspaceKept {
            at: at(1),
            path: path(),
            by: owner(),
            end: KeepEnd::At(at(900)),
        },
        WatchEvent::WorkspaceKept {
            at: at(2),
            path: path(),
            by: owner(),
            end: KeepEnd::Never,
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
    let read: Vec<WatchEvent> = statement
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
        .collect();
    assert_eq!(read, events);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_workspace_kept_for_a_reason_the_record_does_not_keep_is_never_written() {
    let store = opened(BUSY).await;
    let reasons = [
        KeepReason::ModeOff,
        KeepReason::RecentlyUsed,
        KeepReason::NotTracked,
        KeepReason::OtherVolume,
        KeepReason::Declared(KeepRef::Declared(id(1))),
        KeepReason::Declared(KeepRef::Settings(KeepPath::new("/w").unwrap())),
        KeepReason::KeepUnknown(KeepRef::Settings(KeepPath::new("/w/u").unwrap())),
        KeepReason::KeepUnknown(KeepRef::Declared(id(2))),
    ];
    for reason in reasons {
        let kept = Kept::Workspace(reason);
        assert!(!kept.is_recorded());
        let event = WatchEvent::ArtifactKept {
            at: at(1),
            workspace: crate::domain::ids::WorkspaceKey::new("/w/a").unwrap(),
            reason: kept,
        };
        let written = store
            .handle
            .write(move |tx| tx.append_watch_event(&event))
            .await;
        assert!(matches!(written, Err(StoreError::Query(_))), "{written:?}");
    }
    let events: i64 = raw(&store.db())
        .query_row("SELECT count(*) FROM watch_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(events, 0);
    store.driver.shutdown().await.unwrap();
}
