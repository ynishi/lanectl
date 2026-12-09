//! The file store: what a write keeps across a reopen, what a failed write
//! leaves, the rotation of the history, a damaged history, and the import of
//! an old database.

use std::collections::BTreeSet;
use std::path::Path;

use super::event_row::EventRow;
use super::job_row::JobRow;
use super::keep_row::KeepRow;
use super::lease_row::LeaseRow;
use super::test_fixtures::{self as fx, lease_key};
use super::{Counts, FileStore, HISTORY_DIR, ImportOutcome, STATE_FILE, import_old_store};
use crate::app::ports::{Store, StoreError, Which};
use crate::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath};
use crate::domain::event::Event;
use crate::domain::history::{LogFilter, RecordLimit};
use crate::domain::ids::{KeepId, OwnerName, OwnerQuery};
use crate::domain::inbox::Read;
use crate::domain::job::{ChildExit, Job, JobEnd, RunOutcome};
use crate::domain::lane::Slot;
use crate::domain::lease::Lease;
use crate::domain::restore::{self, JobStatus};
use crate::domain::time::{Span, Timestamp};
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

#[tokio::test]
async fn without_the_program_to_read_it_an_old_database_is_left_and_the_store_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join("lanectl.db"), "")
        .await
        .unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    let outcome = import_old_store(
        dir.path(),
        &store,
        false,
        Path::new("/nonexistent/sqlite3-for-the-test"),
    );
    assert!(matches!(outcome, ImportOutcome::NoProgram), "{outcome:?}");
    assert!(dir.path().join("lanectl.db").exists());
    assert!(watch(&store).await.is_empty());
}

#[tokio::test]
async fn a_store_with_files_of_its_own_imports_nothing() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join("lanectl.db"), "")
        .await
        .unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    let outcome = import_old_store(dir.path(), &store, true, Path::new("sqlite3"));
    assert!(matches!(outcome, ImportOutcome::NotNeeded), "{outcome:?}");
    assert!(dir.path().join("lanectl.db").exists());
}

/// The tables the import reads, as the last schema of the database had them.
const OLD_SCHEMA: &str = "
CREATE TABLE jobs (id TEXT, owner_name TEXT, owner_evidence TEXT, work TEXT, workspace TEXT,
  class TEXT, priority INTEGER, status TEXT, queued_at INTEGER, seen_at INTEGER,
  started_at INTEGER, ended_at INTEGER, lease_id TEXT, job_end TEXT, cancel_reason TEXT,
  waiter_expiry TEXT, lease_expiry TEXT);
CREATE TABLE leases (id TEXT, job_id TEXT, lane TEXT, class TEXT, holder_name TEXT,
  holder_evidence TEXT, work_kind TEXT, granted_at INTEGER, status TEXT, heartbeat_at INTEGER,
  heartbeat_within INTEGER, ended_at INTEGER, expiry TEXT);
CREATE TABLE events (seq INTEGER PRIMARY KEY, job_id TEXT, at INTEGER, kind TEXT, detail TEXT);
CREATE TABLE watch_events (seq INTEGER PRIMARY KEY, at INTEGER, kind TEXT, detail TEXT,
  sweep_path TEXT, sweep_holding TEXT);
CREATE TABLE inbox (id INTEGER PRIMARY KEY, owner TEXT, event_seq INTEGER, at INTEGER,
  read_at INTEGER);
CREATE TABLE keeps (id TEXT, path TEXT, owner TEXT, declared_at INTEGER, until INTEGER,
  idle INTEGER);
CREATE TABLE push_cursor (id INTEGER PRIMARY KEY, seq INTEGER);
INSERT INTO watch_events (seq, at, kind) VALUES (5, 100, 'daemon_started');
INSERT INTO watch_events (seq, at, kind) VALUES (9, 200, 'daemon_stopped');
INSERT INTO inbox (owner, event_seq, at, read_at) VALUES ('agent-a', 9, 201, 202);
INSERT INTO push_cursor (id, seq) VALUES (1, 9);
";

/// `value` as an SQL text literal.
fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn sql_opt_text(value: Option<&str>) -> String {
    value.map_or_else(|| "NULL".to_owned(), sql_text)
}

fn sql_opt_int(value: Option<i64>) -> String {
    value.map_or_else(|| "NULL".to_owned(), |value| value.to_string())
}

/// What the old database held of jobs, leases, events and keeps: a job that
/// finished, its lease and its events, a job that waits, and a keep.
struct OldRecord {
    finished: Job,
    waiting: Job,
    lease: Lease,
    events: Vec<Event>,
    keep: DeclaredKeep,
}

fn old_record() -> OldRecord {
    let end = JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(0)));
    let mut finished = fx::job_record(50, fx::command_spec(), JobStatus::Finished);
    finished.started_at = Some(fx::at(12));
    finished.ended_at = Some(fx::at(13));
    finished.end = Some(end.clone());
    let mut waiting = fx::job_record(51, fx::manual_spec(), JobStatus::Queued);
    waiting.seen_at = Some(fx::at(11));
    let mut lease = fx::finished_lease(50);
    lease.job = fx::job_id(50);
    let job = fx::job_id(50);
    OldRecord {
        finished: restore::job(finished).unwrap(),
        waiting: restore::job(waiting).unwrap(),
        lease: restore::lease(lease).unwrap(),
        events: vec![
            Event::JobQueued { job, at: fx::at(1) },
            Event::LeaseGranted {
                job,
                at: fx::at(2),
                slot: Slot::Burst,
            },
            Event::JobFinished {
                job,
                at: fx::at(3),
                end,
            },
        ],
        keep: DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(7)),
            path: KeepPath::new("/w/kept").unwrap(),
            owner: owner(),
            at: fx::at(4),
            end: KeepEnd::Idle(Span::from_secs(60)),
        },
    }
}

/// The rows the old database held of `record`, as the record modules write
/// them, inserted into the tables of [`OLD_SCHEMA`].
fn old_rows(record: &OldRecord) -> String {
    let mut sql = String::new();
    for job in [&record.finished, &record.waiting] {
        let r = JobRow::from_job(job).unwrap();
        sql.push_str(&format!(
            "INSERT INTO jobs VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {});\n",
            sql_text(&r.id),
            sql_text(&r.owner_name),
            sql_text(&r.owner_evidence),
            sql_text(&r.work),
            sql_text(&r.workspace),
            sql_text(&r.class),
            r.priority,
            sql_text(&r.status),
            r.queued_at,
            sql_opt_int(r.seen_at),
            sql_opt_int(r.started_at),
            sql_opt_int(r.ended_at),
            sql_opt_text(r.lease_id.as_deref()),
            sql_opt_text(r.job_end.as_deref()),
            sql_opt_text(r.cancel_reason.as_deref()),
            sql_opt_text(r.waiter_expiry.as_deref()),
            sql_opt_text(r.lease_expiry.as_deref()),
        ));
    }
    let r = LeaseRow::from_lease(&record.lease).unwrap();
    sql.push_str(&format!(
        "INSERT INTO leases VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {});\n",
        sql_text(&r.id),
        sql_text(&r.job_id),
        sql_text(&r.lane),
        sql_text(&r.class),
        sql_text(&r.holder_name),
        sql_text(&r.holder_evidence),
        sql_text(&r.work_kind),
        r.granted_at,
        sql_text(&r.status),
        sql_opt_int(r.heartbeat_at),
        sql_opt_int(r.heartbeat_within),
        sql_opt_int(r.ended_at),
        sql_opt_text(r.expiry.as_deref()),
    ));
    for event in &record.events {
        let r = EventRow::from_event(event).unwrap();
        sql.push_str(&format!(
            "INSERT INTO events (job_id, at, kind, detail) VALUES ({}, {}, {}, {});\n",
            sql_text(&r.job_id),
            r.at,
            sql_text(&r.kind),
            sql_opt_text(r.detail.as_deref()),
        ));
    }
    let r = KeepRow::from_keep(&record.keep).unwrap();
    sql.push_str(&format!(
        "INSERT INTO keeps VALUES ({}, {}, {}, {}, {}, {});\n",
        sql_text(&r.id),
        sql_text(&r.path),
        sql_text(&r.owner),
        r.declared_at,
        sql_opt_int(r.until),
        sql_opt_int(r.idle),
    ));
    sql
}

/// Checks that `store` holds the jobs, the lease, the events and the keep of
/// `record`.
async fn holds_old_record(store: &FileStore, record: &OldRecord) {
    let (finished, waiting, lease) = (
        record.finished.id(),
        record.waiting.id(),
        lease_key(&record.lease),
    );
    let (jobs, live, lease_read, mut events, keeps) = store
        .read(move |tx| {
            Ok((
                (tx.job(finished)?, tx.job(waiting)?),
                tx.live_jobs()?,
                tx.lease(lease)?,
                tx.job_events_since(
                    Timestamp::from_micros(0),
                    &LogFilter::default(),
                    RecordLimit::new(50).unwrap(),
                )?,
                tx.keeps()?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(
        jobs,
        (Some(record.finished.clone()), Some(record.waiting.clone()))
    );
    assert_eq!(live, std::slice::from_ref(&record.waiting));
    assert_eq!(lease_read, Some(record.lease.clone()));
    events.reverse();
    assert_eq!(events, record.events);
    assert_eq!(keeps, std::slice::from_ref(&record.keep));
}

/// The program `sqlite3` of the system, when there is one.
fn sqlite3() -> Option<&'static Path> {
    let program = Path::new("sqlite3");
    std::process::Command::new(program)
        .arg("-version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|_| program)
}

#[tokio::test]
async fn an_old_database_is_imported_once_and_set_aside() {
    let Some(program) = sqlite3() else {
        eprintln!("no sqlite3 on this machine: the import is not tried");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    let record = old_record();
    let made = std::process::Command::new(program)
        .arg(&db)
        .arg(format!("{OLD_SCHEMA}{}", old_rows(&record)))
        .status()
        .unwrap();
    assert!(made.success());

    let (store, outcome) = FileStore::open_daemon(dir.path()).unwrap();
    let ImportOutcome::Imported(counts) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        counts,
        Counts {
            jobs: 2,
            leases: 1,
            events: 3,
            watch_events: 2,
            notes: 1,
            keeps: 1,
        }
    );
    holds_old_record(&store, &record).await;
    assert!(!db.exists());
    assert!(dir.path().join("lanectl.db.imported").exists());
    let events = watch(&store).await;
    assert_eq!(
        events,
        [
            (Seq::new(1), started(100)),
            (Seq::new(2), WatchEvent::DaemonStopped { at: at(200) })
        ]
    );
    let (letters, cursor) = store
        .read(|tx| Ok((tx.letters(&query(), Which::Newest(5))?, tx.push_cursor()?)))
        .await
        .unwrap();
    assert_eq!(letters.len(), 1);
    assert_eq!(letters[0].about.0, Seq::new(2));
    assert_eq!(letters[0].read, Read::ReadAt(at(202)));
    assert_eq!(cursor, Some(Seq::new(2)));
    drop(store);

    let (store, outcome) = FileStore::open_daemon(dir.path()).unwrap();
    assert!(matches!(outcome, ImportOutcome::NotNeeded), "{outcome:?}");
    assert_eq!(watch(&store).await.len(), 2);
    holds_old_record(&store, &record).await;
}
