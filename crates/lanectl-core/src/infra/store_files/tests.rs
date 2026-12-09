//! The file store: what a write keeps across a reopen, what a failed write
//! leaves, the rotation of the history and a damaged history.

use std::collections::BTreeSet;
use std::path::Path;

use super::{FileStore, HISTORY_DIR, STATE_FILE};
use crate::app::ports::{Store, StoreError, Which};
use crate::domain::ids::{OwnerName, OwnerQuery};
use crate::domain::inbox::Read;
use crate::domain::time::Timestamp;
use crate::domain::watch::{Seq, WatchEvent};

fn at(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

fn started(micros: i64) -> WatchEvent {
    WatchEvent::DaemonStarted { at: at(micros) }
}

fn owner() -> OwnerName {
    OwnerName::new("agent-a").unwrap()
}

fn query() -> OwnerQuery {
    OwnerQuery::new("agent-a").unwrap()
}

/// Appends one watch event in a write of its own.
async fn append(store: &FileStore, micros: i64) -> Seq {
    store
        .write(move |tx| tx.append_watch_event(&started(micros)))
        .await
        .unwrap()
}

/// Every watch event kept, oldest first.
async fn watch(store: &FileStore) -> Vec<(Seq, WatchEvent)> {
    store
        .read(|tx| tx.watch_events_after(Seq::new(0), usize::MAX))
        .await
        .unwrap()
}

async fn files_in(dir: &Path) -> BTreeSet<String> {
    let mut entries = tokio::fs::read_dir(dir).await.unwrap();
    let mut names = BTreeSet::new();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        names.insert(entry.file_name().to_string_lossy().into_owned());
    }
    names
}

#[tokio::test]
async fn what_a_write_kept_is_there_after_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    let first = append(&store, 10).await;
    let second = append(&store, 20).await;
    store
        .write(move |tx| {
            tx.put_letters(second, &BTreeSet::from([owner()]), at(21))?;
            tx.put_push_cursor(first)
        })
        .await
        .unwrap();
    drop(store);

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(
        watch(&store).await,
        [(first, started(10)), (second, started(20))]
    );
    let (letters, cursor, newest) = store
        .read(|tx| {
            Ok((
                tx.letters(&query(), Which::Unread)?,
                tx.push_cursor()?,
                tx.newest_watch_seq()?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(letters.len(), 1);
    assert_eq!(letters[0].about, (second, started(20)));
    assert_eq!(letters[0].read, Read::Unread);
    assert_eq!(cursor, Some(first));
    assert_eq!(newest, second);
    let third = append(&store, 30).await;
    assert!(third > second, "a seq is never given twice");
}

#[tokio::test]
async fn a_write_that_fails_keeps_nothing_in_memory_or_in_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    let state = tokio::fs::read(dir.path().join(STATE_FILE)).await.unwrap();
    let failed: Result<(), StoreError> = store
        .write(|tx| {
            tx.append_watch_event(&started(20))?;
            tx.put_push_cursor(Seq::new(1))?;
            Err(StoreError::Query("refused by the test".into()))
        })
        .await;
    assert!(matches!(failed, Err(StoreError::Query(_))));
    assert_eq!(watch(&store).await.len(), 1);
    assert_eq!(store.read(|tx| tx.push_cursor()).await.unwrap(), None);
    assert_eq!(
        tokio::fs::read(dir.path().join(STATE_FILE)).await.unwrap(),
        state
    );
    drop(store);
    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(watch(&store).await.len(), 1);
}

#[tokio::test]
async fn a_write_that_fails_after_its_lines_reached_the_files_is_read_back_and_no_seq_is_given_twice()
 {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    let beside = dir.path().join(format!("{STATE_FILE}.tmp"));
    tokio::fs::create_dir(&beside).await.unwrap();
    let failed: Result<Seq, StoreError> =
        store.write(|tx| tx.append_watch_event(&started(20))).await;
    assert!(matches!(failed, Err(StoreError::Write(_))), "{failed:?}");
    let kept: Vec<i64> = watch(&store)
        .await
        .into_iter()
        .map(|(seq, _)| seq.get())
        .collect();
    assert_eq!(kept, [1, 2], "the memory is what the files hold");
    tokio::fs::remove_dir(&beside).await.unwrap();
    assert_eq!(append(&store, 30).await, Seq::new(3));
    drop(store);
    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(watch(&store).await.len(), 3);
}

#[tokio::test]
async fn a_second_note_to_one_owner_about_one_event_is_refused_and_the_first_stays() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    let seq = append(&store, 10).await;
    store
        .write(move |tx| tx.put_letters(seq, &BTreeSet::from([owner()]), at(11)))
        .await
        .unwrap();
    let again = store
        .write(move |tx| tx.put_letters(seq, &BTreeSet::from([owner()]), at(12)))
        .await;
    assert!(matches!(again, Err(StoreError::Query(_))), "{again:?}");
    let letters = store
        .read(|tx| tx.letters(&query(), Which::Newest(5)))
        .await
        .unwrap();
    assert_eq!(letters.len(), 1);
}

#[tokio::test]
async fn the_state_file_is_replaced_whole_and_nothing_is_left_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    for micros in 1..=3 {
        append(&store, micros).await;
    }
    let names = files_in(dir.path()).await;
    assert_eq!(
        names,
        BTreeSet::from([STATE_FILE.to_owned(), HISTORY_DIR.to_owned()])
    );
    let text = tokio::fs::read_to_string(dir.path().join(STATE_FILE))
        .await
        .unwrap();
    let state: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(state["last_seq"], 3);
}

#[tokio::test]
async fn a_full_history_file_is_followed_by_a_new_one_and_only_the_newest_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open_small(dir.path(), 3, 2).unwrap();
    for micros in 1..=10 {
        append(&store, micros).await;
    }
    let history = files_in(&dir.path().join(HISTORY_DIR)).await;
    assert_eq!(
        history,
        BTreeSet::from([
            "watch.000003.jsonl".to_owned(),
            "watch.000004.jsonl".to_owned()
        ])
    );
    drop(store);
    let store = FileStore::open_small(dir.path(), 3, 2).unwrap();
    let kept: Vec<i64> = watch(&store)
        .await
        .into_iter()
        .map(|(seq, _)| seq.get())
        .collect();
    assert_eq!(kept, [7, 8, 9, 10]);
    assert_eq!(append(&store, 11).await, Seq::new(11));
}

#[tokio::test]
async fn a_last_line_cut_short_is_left_out_and_the_next_line_starts_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    drop(store);
    let file = dir.path().join(HISTORY_DIR).join("watch.000001.jsonl");
    let mut text = tokio::fs::read_to_string(&file).await.unwrap();
    text.push_str("{\"seq\":2,\"ev");
    tokio::fs::write(&file, text).await.unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(watch(&store).await.len(), 1);
    append(&store, 30).await;
    drop(store);
    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(watch(&store).await.len(), 2);
}

#[tokio::test]
async fn a_line_in_the_middle_that_is_not_a_record_is_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    drop(store);
    let file = dir.path().join(HISTORY_DIR).join("watch.000001.jsonl");
    let text = tokio::fs::read_to_string(&file).await.unwrap();
    tokio::fs::write(&file, format!("not a record\n{text}"))
        .await
        .unwrap();
    assert!(matches!(
        FileStore::open(dir.path()),
        Err(StoreError::Corrupt(_))
    ));
}
