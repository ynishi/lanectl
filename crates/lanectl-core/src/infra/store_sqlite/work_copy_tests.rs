//! The record of the removal of a work copy: the event, as a row of
//! `watch_events` and read back.

use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::Store;
use crate::domain::health::Bytes;
use crate::domain::holding::HoldingRoot;
use crate::domain::ids::HoldingName;
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn removed(seconds: i64, holding: &str, root: &str, size: u64) -> WatchEvent {
    WatchEvent::WorkCopyRemoved {
        at: at(seconds),
        holding: HoldingName::new(holding).unwrap(),
        root: HoldingRoot::new(root).unwrap(),
        size: Bytes::new(size),
    }
}

#[tokio::test]
async fn a_removed_work_copy_reads_back_with_its_holding_root_and_size() {
    let events = vec![
        removed(1, "agent-copy", "/work/copies/agent-1", 3 << 30),
        removed(2, "empty-copy", "/work/copies/agent-2", 0),
    ];
    let store = opened(BUSY).await;
    let written = events.clone();
    store
        .handle
        .write(move |tx| {
            written
                .iter()
                .try_for_each(|event| tx.append_watch_event(event).map(drop))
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
    drop(statement);
    drop(conn);
    store.driver.shutdown().await.unwrap();

    let read: Vec<WatchEvent> = rows
        .iter()
        .map(|(at, kind, detail)| {
            watch_row::read::event_with_detail(*at, kind, detail.as_deref()).unwrap()
        })
        .collect();
    assert_eq!(read, events);
    let details: Vec<(&str, &str)> = rows
        .iter()
        .map(|(_, kind, detail)| (kind.as_str(), detail.as_deref().unwrap()))
        .collect();
    assert_eq!(
        details,
        [
            (
                "work_copy_removed",
                r#"{"holding":"agent-copy","root":"/work/copies/agent-1","size":3221225472}"#
            ),
            (
                "work_copy_removed",
                r#"{"holding":"empty-copy","root":"/work/copies/agent-2","size":0}"#
            ),
        ]
    );
}

#[test]
fn a_row_with_a_field_it_does_not_know_or_a_root_that_is_empty_is_refused() {
    let read =
        |detail: &str| watch_row::read::event_with_detail(1, "work_copy_removed", Some(detail));
    assert!(read(r#"{"holding":"c","root":"/r","size":1}"#).is_ok());
    assert!(read(r#"{"holding":"c","root":"/r","size":1,"extra":true}"#).is_err());
    assert!(read(r#"{"holding":"c","root":"","size":1}"#).is_err());
    assert!(read(r#"{"holding":"has space","root":"/r","size":1}"#).is_err());
    assert!(watch_row::read::event_with_detail(1, "work_copy_removed", None).is_err());
}

#[test]
fn the_row_of_the_event_is_written_without_a_path_for_a_sweep() {
    let row = watch_row::WatchRow::from_event(&removed(3, "c", "/w/c", 7)).unwrap();
    assert_eq!(row.kind, "work_copy_removed");
    assert_eq!((row.sweep_path, row.sweep_holding), (None, None));
}
