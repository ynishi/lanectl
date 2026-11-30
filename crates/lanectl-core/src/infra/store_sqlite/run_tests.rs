//! What the daemon started with, in the store: the one row of `daemon_run`, the
//! fourteenth migration that makes it, and what it holds byte for byte.

use std::collections::BTreeSet;

use super::codes::Tag;
use super::test_fixtures::{at, check_words, opened, raw};
use crate::app::ports::{Store, StoreError};
use crate::app::{FileInput, Input, RunInput, RunRecord};
use crate::domain::ids::OwnerName;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Span;
use crate::domain::watch::{DaemonBeat, DaemonRun, Mark, ProgramSeen, Withheld};

const BUSY: Span = Span::from_secs(5);

fn beat(pid: u32, started: i64) -> DaemonBeat {
    DaemonBeat::start(
        OwnerName::new("lanectl-daemon").unwrap(),
        ProcessIdentity::new(pid, at(1)),
        at(started),
    )
}

fn run(pid: u32, started: i64, mark: Mark, input: Input) -> RunRecord {
    RunRecord {
        run: DaemonRun::of_beat(
            &beat(pid, started),
            "0.1.0".to_owned(),
            ProgramSeen {
                shown: "/abs/path/bin/lanectl".to_owned(),
                mark,
            },
        ),
        input,
    }
}

fn recorded() -> Input {
    Input::Recorded(RunInput {
        file: Some(FileInput {
            shown: "/abs/path/config.toml".to_owned(),
            // What the daemon read, byte for byte: a trailing newline and a
            // multi-byte character stay as they are.
            text: "[guard]\nmode = \"enforce\"  # \u{3042}\n\n".to_owned(),
        }),
        env: vec![
            ("LANECTL_GUARD_MODE".to_owned(), "enforce".to_owned()),
            ("LANECTL_STATE_DIR".to_owned(), "/abs/path/state".to_owned()),
        ],
    })
}

async fn round_trip(written: RunRecord) -> RunRecord {
    let store = opened(BUSY).await;
    let to_write = written.clone();
    store
        .handle
        .write(move |tx| tx.put_daemon_run(&to_write))
        .await
        .unwrap();
    let read = store
        .handle
        .read(|tx| tx.daemon_run())
        .await
        .unwrap()
        .unwrap();
    store.driver.shutdown().await.unwrap();
    read
}

#[tokio::test]
async fn a_store_that_never_had_a_daemon_of_this_version_has_no_run() {
    let store = opened(BUSY).await;
    let read = store.handle.read(|tx| tx.daemon_run()).await.unwrap();
    assert_eq!(read, None);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_record_of_what_the_settings_were_built_from_reads_back_as_written() {
    let written = run(4242, 100, Mark::Read("123:456".to_owned()), recorded());
    assert_eq!(round_trip(written.clone()).await, written);
}

#[tokio::test]
async fn a_record_without_a_settings_file_reads_back_without_one() {
    let written = run(
        4242,
        100,
        Mark::Read("1:2".to_owned()),
        Input::Recorded(RunInput {
            file: None,
            env: Vec::new(),
        }),
    );
    assert_eq!(round_trip(written.clone()).await, written);
}

#[tokio::test]
async fn each_mark_of_the_program_reads_back_as_the_mark_it_was() {
    for mark in [Mark::Read("9:9".to_owned()), Mark::Missing, Mark::Unread] {
        let written = run(4242, 100, mark, recorded());
        assert_eq!(round_trip(written.clone()).await, written);
    }
}

#[tokio::test]
async fn each_reason_an_input_was_withheld_reads_back_as_it_was() {
    for reason in [Withheld::NotOwner, Withheld::CouldNotTighten] {
        let written = run(
            4242,
            100,
            Mark::Read("1:2".to_owned()),
            Input::Withheld(reason),
        );
        assert_eq!(round_trip(written.clone()).await, written);
    }
}

#[tokio::test]
async fn a_withheld_record_holds_no_input() {
    let store = opened(BUSY).await;
    let written = run(
        4242,
        100,
        Mark::Read("1:2".to_owned()),
        Input::Withheld(Withheld::NotOwner),
    );
    store
        .handle
        .write(move |tx| tx.put_daemon_run(&written))
        .await
        .unwrap();
    let db = store.db();
    store.driver.shutdown().await.unwrap();
    let (file_shown, file_text, env): (Option<String>, Option<String>, Option<String>) = raw(&db)
        .query_row(
            "SELECT file_shown, file_text, env FROM daemon_run",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((file_shown, file_text, env), (None, None, None));
}

#[tokio::test]
async fn putting_a_record_replaces_the_single_row() {
    let store = opened(BUSY).await;
    let first = run(1, 10, Mark::Missing, recorded());
    let second = run(2, 20, Mark::Unread, Input::Withheld(Withheld::NotOwner));
    let expected = second.clone();
    for next in [first, second] {
        store
            .handle
            .write(move |tx| tx.put_daemon_run(&next))
            .await
            .unwrap();
    }
    let rows: i64 = raw(&store.db())
        .query_row("SELECT count(*) FROM daemon_run", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    let read = store.handle.read(|tx| tx.daemon_run()).await.unwrap();
    assert_eq!(read, Some(expected));
    let second_row = raw(&store.db()).execute(
        "INSERT INTO daemon_run (id, holder_name, holder_evidence, started_at, version, \
         program_shown, program_mark, input) VALUES (2, 'x', '{}', 0, 'v', 'p', 'missing', 'recorded')",
        [],
    );
    assert!(second_row.is_err(), "a second row was accepted");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_record_is_written_in_the_same_write_as_the_beat_and_goes_with_it() {
    let store = opened(BUSY).await;
    let written = run(4242, 100, Mark::Read("1:2".to_owned()), recorded());
    let (beat_of, run_of) = (beat(4242, 100), written.clone());
    let failed = store
        .handle
        .write(move |tx| {
            tx.put_daemon_beat(&beat_of)?;
            tx.put_daemon_run(&run_of)?;
            Err::<(), _>(StoreError::Query("planted".into()))
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(
        store.handle.read(|tx| tx.daemon_run()).await.unwrap(),
        None,
        "a write that fails keeps neither"
    );
    assert_eq!(
        store.handle.read(|tx| tx.daemon_beat()).await.unwrap(),
        None
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_that_does_not_fit_its_tags_is_a_corrupt_row_and_is_never_read_as_something_near() {
    for set in [
        "program_mark = 'read', program_mark_text = NULL",
        "program_mark = 'missing', program_mark_text = 'x'",
        "input = 'recorded', env = NULL",
        "input = 'recorded', file_shown = 'a', file_text = NULL",
        "input = 'withheld', withheld = NULL, env = NULL, file_shown = NULL, file_text = NULL",
        "input = 'withheld', withheld = 'not_owner'",
        "env = 'not json'",
    ] {
        let store = opened(BUSY).await;
        let written = run(4242, 100, Mark::Missing, recorded());
        store
            .handle
            .write(move |tx| tx.put_daemon_run(&written))
            .await
            .unwrap();
        raw(&store.db())
            .execute(&format!("UPDATE daemon_run SET {set}"), [])
            .unwrap();
        let read = store.handle.read(|tx| tx.daemon_run()).await;
        assert!(
            matches!(read, Err(StoreError::Corrupt(_))),
            "{set}: {read:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn the_words_the_table_allows_for_a_withheld_input_are_the_tags_of_withheld() {
    let store = opened(BUSY).await;
    let tags: BTreeSet<String> = Withheld::all()
        .iter()
        .map(|reason| reason.tag().to_owned())
        .collect();
    assert_eq!(check_words(&store.db(), "daemon_run", "withheld"), tags);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_tags_of_the_row_are_checked_by_the_table() {
    let store = opened(BUSY).await;
    let written = run(4242, 100, Mark::Missing, recorded());
    store
        .handle
        .write(move |tx| tx.put_daemon_run(&written))
        .await
        .unwrap();
    for set in [
        "program_mark = 'looked'",
        "input = 'maybe'",
        "withheld = 'because'",
    ] {
        let refused = raw(&store.db()).execute(&format!("UPDATE daemon_run SET {set}"), []);
        assert!(refused.is_err(), "{set}");
    }
    store.driver.shutdown().await.unwrap();
}
