//! The file store: what a write keeps across a reopen, what a failed write
//! leaves, the rotation of the history, a damaged history, what an earlier
//! version kept that this one dropped, and the upgrade of a store of
//! version 1.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

use super::{FileStore, HISTORY_DIR, STATE_FILE};
use crate::app::ports::{Store, StoreError};
use crate::domain::health::{
    Bytes, DiskSlot, FREE_WINDOW, FreePoint, ReactionKey, ReactionRecord, ScheduleName, VolumeName,
};
use crate::domain::ids::WorkspaceKey;
use crate::domain::job::JobState;
use crate::domain::lease::Lease;
use crate::domain::time::{Span, Timestamp};
use crate::domain::watch::{Seq, WatchEvent};

fn at(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

fn started(micros: i64) -> WatchEvent {
    WatchEvent::DaemonStarted { at: at(micros) }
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
        .write(move |tx| tx.put_push_cursor(first))
        .await
        .unwrap();
    drop(store);

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(
        watch(&store).await,
        [(first, started(10)), (second, started(20))]
    );
    let (cursor, newest) = store
        .read(|tx| Ok((tx.push_cursor()?, tx.newest_watch_seq()?)))
        .await
        .unwrap();
    assert_eq!(cursor, Some(first));
    assert_eq!(newest, second);
    let third = append(&store, 30).await;
    assert!(third > second, "a seq is never given twice");
}

/// Adds what an earlier version kept beside the last start of a reaction (what
/// it waited for, and since when) to every record of `value`; how many.
fn add_waiting(value: &mut Value) -> usize {
    match value {
        Value::Object(fields) if fields.contains_key("last_attempt_at") => {
            fields.insert(
                "waiting".to_owned(),
                json!({"kind": "Leases", "since": 800}),
            );
            1
        }
        Value::Object(fields) => fields.values_mut().map(add_waiting).sum(),
        Value::Array(items) => items.iter_mut().map(add_waiting).sum(),
        _ => 0,
    }
}

#[tokio::test]
async fn a_record_of_a_reaction_that_still_says_what_it_waited_for_loads_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    let key = ReactionKey::from_stored("disk/clean".to_owned());
    let record = ReactionRecord {
        last_attempt_at: Some(at(900)),
    };
    let put = key.clone();
    store
        .write(move |tx| tx.put_reaction_run(&put, &record))
        .await
        .unwrap();
    drop(store);
    let path = dir.path().join(STATE_FILE);
    let mut state: Value = serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
    assert_eq!(add_waiting(&mut state), 1, "{state}");
    tokio::fs::write(&path, serde_json::to_vec(&state).unwrap())
        .await
        .unwrap();

    let store = FileStore::open(dir.path()).unwrap();

    let runs = store.read(|tx| tx.reaction_runs()).await.unwrap();
    assert_eq!(runs, [(key, record)]);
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
async fn a_state_file_with_the_keeps_and_the_inbox_of_an_earlier_version_loads_and_drops_them() {
    let dir = tempfile::tempdir().unwrap();
    // What a daemon that still had keeps and an inbox wrote: a keep that
    // lapses after a day unused, a note about an event, the counter of the
    // notes, and the last use of a workspace by a lease.
    let state = json!({
        "version": 2,
        "last_seq": 4,
        "jobs": [],
        "leases": [],
        "small": {
            "keeps": [[
                "01890000-0000-7000-8000-000000000003",
                {
                    "id": "01890000-0000-7000-8000-000000000003",
                    "path": "/work/proj",
                    "owner": "agent-a",
                    "at": 1_500,
                    "end": {"Idle": 86_400_000_000_i64},
                },
            ]],
            "notes": [{"id": 1, "to": "agent-a", "seq": 3, "at": 100, "read": "Unread"}],
            "next_note": 1,
            "push_cursor": 2,
            "uses": [["/work/proj", {"job": 3_000, "lease": 4_000}]],
        },
    });
    tokio::fs::write(
        dir.path().join(STATE_FILE),
        serde_json::to_vec(&state).unwrap(),
    )
    .await
    .unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    let (known, cursor, newest) = store
        .read(|tx| {
            Ok((
                tx.known_workspaces()?,
                tx.push_cursor()?,
                tx.newest_watch_seq()?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(known, [WorkspaceKey::new("/work/proj").unwrap()]);
    assert_eq!(cursor, Some(Seq::new(2)));
    assert_eq!(newest, Seq::new(4));
    assert_eq!(append(&store, 10).await, Seq::new(5));
    drop(store);

    let written: Value =
        serde_json::from_slice(&tokio::fs::read(dir.path().join(STATE_FILE)).await.unwrap())
            .unwrap();
    for dropped in ["keeps", "notes", "next_note"] {
        assert!(
            written["small"].get(dropped).is_none(),
            "{dropped} is written no more: {written}"
        );
    }
    assert_eq!(
        written["small"]["uses"],
        json!([["/work/proj", {"job": 3_000}]])
    );
}

#[tokio::test]
async fn a_history_line_of_a_keep_or_a_removed_worktree_is_read_as_a_retired_event() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    drop(store);
    let file = dir.path().join(HISTORY_DIR).join("watch.000001.jsonl");
    let mut text = tokio::fs::read_to_string(&file).await.unwrap();
    let first: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    let old = [
        json!({"type": "workspace_kept", "path": "/work/proj", "by": "agent-a", "end": "Never"}),
        json!({"type": "workspace_unkept", "path": "/work/proj", "by": "agent-a", "lapsed": null}),
        json!({"type": "worktree_removed", "project": "web", "path": "/work/a", "branch": null}),
    ];
    for (n, mut event) in old.into_iter().enumerate() {
        event["at"] = first["event"]["at"].clone();
        let line = json!({"seq": n + 2, "event": event});
        text.push_str(&format!("{line}\n"));
    }
    tokio::fs::write(&file, text).await.unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    let retired = |kind: &str| WatchEvent::Retired {
        at: at(10),
        kind: kind.to_owned(),
    };
    assert_eq!(
        watch(&store).await,
        vec![
            (Seq::new(1), started(10)),
            (Seq::new(2), retired("workspace_kept")),
            (Seq::new(3), retired("workspace_unkept")),
            (Seq::new(4), retired("worktree_removed")),
        ]
    );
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
async fn an_event_of_a_retired_kind_is_read_as_its_kind_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    drop(store);
    let file = dir.path().join(HISTORY_DIR).join("watch.000001.jsonl");
    let text = tokio::fs::read_to_string(&file).await.unwrap();
    let mut line: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    line["seq"] = json!(2);
    line["event"]["type"] = json!("sweep_ran");
    line["event"]["sweep"] = json!("tmp");
    tokio::fs::write(&file, format!("{text}{line}\n"))
        .await
        .unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(
        watch(&store).await,
        vec![
            (Seq::new(1), started(10)),
            (
                Seq::new(2),
                WatchEvent::Retired {
                    at: at(10),
                    kind: "sweep_ran".to_owned(),
                }
            ),
        ]
    );
}

#[tokio::test]
async fn a_skip_for_a_reason_earlier_versions_had_is_read_as_its_kind_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    drop(store);
    let file = dir.path().join(HISTORY_DIR).join("watch.000001.jsonl");
    let mut text = tokio::fs::read_to_string(&file).await.unwrap();
    let first: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    let reasons = [
        json!({"NotQuiet": {"Leases": 1}}),
        json!({"TooSoon": {"until": first["event"]["at"]}}),
    ];
    for (n, reason) in reasons.into_iter().enumerate() {
        let mut line = first.clone();
        line["seq"] = json!(n + 2);
        line["event"] = json!({
            "type": "reaction_skipped",
            "at": first["event"]["at"],
            "owner": {"Schedule": "free"},
            "reason": reason,
        });
        text.push_str(&format!("{line}\n"));
    }
    tokio::fs::write(&file, text).await.unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    let retired = WatchEvent::Retired {
        at: at(10),
        kind: "reaction_skipped".to_owned(),
    };
    assert_eq!(
        watch(&store).await,
        vec![
            (Seq::new(1), started(10)),
            (Seq::new(2), retired.clone()),
            (Seq::new(3), retired),
        ]
    );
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

const V1_JOB: &str = "01890000-0000-7000-8000-000000000001";
const V1_LEASE: &str = "01890000-0000-7000-8000-000000000002";
const V1_KEEP: &str = "01890000-0000-7000-8000-000000000003";
const V1_HISTORY: &str = "jobs.000001.jsonl";

/// A keep as version 1 wrote it: it lapses after a day unused. This version
/// has no keeps, so the upgrade does not read it.
fn v1_keep() -> Value {
    json!({
        "id": V1_KEEP,
        "path": "/work/proj",
        "owner": "agent-a",
        "declared_at": 1_500,
        "idle": 86_400_000_000_i64,
    })
}

/// A `state.json` of version 1 with `keep`, a running job and its lease, a
/// schedule, a use, and parts that are dropped.
fn v1_state(keep: Value) -> Value {
    let evidence = json!({"kind": "processes", "processes": [{"pid": 4242, "started_at": 1_000}]});
    json!({
        "version": 1,
        "last_seq": 7,
        "next_note": 3,
        "jobs": [{
            "id": V1_JOB,
            "owner_name": "agent-a",
            "owner_evidence": evidence,
            "work": {"kind": "command", "program": "cargo", "args": ["build"]},
            "workspace": "/work/proj",
            "class": "build",
            "priority": 0,
            "status": "running",
            "queued_at": 2_000,
            "started_at": 3_000,
            "lease_id": V1_LEASE,
        }],
        "leases": [{
            "id": V1_LEASE,
            "job_id": V1_JOB,
            "lane": "local",
            "class": "build",
            "holder_name": "agent-a",
            "holder_evidence": evidence,
            "work_kind": "command",
            "granted_at": 3_000,
            "status": "active",
            "heartbeat_at": 4_000,
            "heartbeat_within": 30_000_000,
        }],
        "keeps": [keep],
        "schedules": [{"name": "disk-free", "first_seen_at": 500}],
        "reaction_runs": [{
            "key": "disk-free",
            "last_attempt_at": 900,
            "waiting_reason": "not read",
            "waiting_since": 800,
        }],
        "gauges": [{"not": "read"}],
        "sightings": [{"not": "read"}],
        "loads": [{"not": "read"}],
        "census": {"not": "read"},
        "push_cursor": 5,
        "notes": [{"id": 1, "owner": "agent-a", "seq": 6, "at": 100}],
        "uses": [{"workspace": "/work/proj", "job": 3_000, "lease": 4_000}],
    })
}

/// Writes `state` as `state.json` and one history file of version 1 into
/// `dir`; the text of `state.json`.
async fn write_v1(dir: &Path, state: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec_pretty(state).unwrap();
    tokio::fs::write(dir.join(STATE_FILE), &bytes)
        .await
        .unwrap();
    let history = dir.join(HISTORY_DIR);
    tokio::fs::create_dir(&history).await.unwrap();
    tokio::fs::write(
        history.join(V1_HISTORY),
        format!("{{\"job\":{{\"id\":\"{V1_JOB}\",\"owner_name\":\"agent-a\"}}}}\n"),
    )
    .await
    .unwrap();
    bytes
}

fn v1_copy(dir: &Path) -> std::path::PathBuf {
    dir.join(format!("{STATE_FILE}.v1"))
}

#[tokio::test]
async fn a_store_of_version_1_is_upgraded_keeping_what_cannot_be_observed_again() {
    let dir = tempfile::tempdir().unwrap();
    let old = write_v1(dir.path(), &v1_state(v1_keep())).await;

    let store = FileStore::open(dir.path()).unwrap();
    let (jobs, leases, schedules) = store
        .read(|tx| Ok((tx.live_jobs()?, tx.active_leases()?, tx.schedules()?)))
        .await
        .unwrap();
    let (known, cursor, newest) = store
        .read(|tx| {
            Ok((
                tx.known_workspaces()?,
                tx.push_cursor()?,
                tx.newest_watch_seq()?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id().as_uuid().to_string(), V1_JOB);
    assert!(
        matches!(jobs[0].state(), JobState::Running { lease, .. } if lease.as_uuid().to_string() == V1_LEASE),
        "{:?}",
        jobs[0].state()
    );
    assert_eq!(leases.len(), 1);
    match &leases[0] {
        Lease::Active(active) => {
            assert_eq!(active.job(), jobs[0].id());
            assert_eq!(active.heartbeat_at(), at(4_000));
        }
        Lease::Ended(ended) => panic!("{ended:?}"),
    }
    assert_eq!(
        schedules,
        [(ScheduleName::new("disk-free").unwrap(), at(500))]
    );
    assert_eq!(known, [WorkspaceKey::new("/work/proj").unwrap()]);
    assert_eq!(cursor, Some(Seq::new(5)));
    assert_eq!(newest, Seq::new(7));
    let runs = store.read(|tx| tx.reaction_runs()).await.unwrap();
    assert_eq!(runs.len(), 1, "the last start of a schedule is carried");
    assert_eq!(runs[0].0.as_str(), "disk-free");
    assert_eq!(runs[0].1.last_attempt_at, Some(at(900)));
    assert!(watch(&store).await.is_empty(), "the history is not carried");

    assert_eq!(
        files_in(&dir.path().join(HISTORY_DIR)).await,
        BTreeSet::from([format!("{V1_HISTORY}.v1")])
    );
    assert_eq!(tokio::fs::read(v1_copy(dir.path())).await.unwrap(), old);
    let state: Value =
        serde_json::from_slice(&tokio::fs::read(dir.path().join(STATE_FILE)).await.unwrap())
            .unwrap();
    assert_eq!(state["version"], 2);
    assert!(
        state["small"].get("keeps").is_none(),
        "the keeps are not carried: {state}"
    );
    assert_eq!(
        append(&store, 10).await,
        Seq::new(8),
        "no seq is given twice"
    );
    drop(store);

    let before = tokio::fs::read(dir.path().join(STATE_FILE)).await.unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(store.read(|tx| tx.live_jobs()).await.unwrap().len(), 1);
    assert_eq!(watch(&store).await.len(), 1);
    assert_eq!(
        tokio::fs::read(dir.path().join(STATE_FILE)).await.unwrap(),
        before,
        "a second open changes nothing"
    );
    assert_eq!(tokio::fs::read(v1_copy(dir.path())).await.unwrap(), old);
    assert_eq!(
        files_in(&dir.path().join(HISTORY_DIR)).await,
        BTreeSet::from([format!("{V1_HISTORY}.v1"), "watch.000001.jsonl".to_owned()])
    );
}

#[tokio::test]
async fn a_seq_of_the_version_1_history_beyond_the_state_file_is_never_given_again() {
    let dir = tempfile::tempdir().unwrap();
    // `state.json` says 7, but version 1 wrote events 8 to 12 into its history
    // and stopped before it wrote `state.json` again.
    write_v1(dir.path(), &v1_state(v1_keep())).await;
    let watch_v1 = "watch.000001.jsonl";
    tokio::fs::write(
        dir.path().join(HISTORY_DIR).join(watch_v1),
        "{\"seq\":8,\"event\":\"not read\"}\nnot a record\n{\"seq\":12,\"event\":\"not read\"}\n",
    )
    .await
    .unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    let newest = store.read(|tx| tx.newest_watch_seq()).await.unwrap();
    assert_eq!(newest, Seq::new(12));
    assert_eq!(
        append(&store, 10).await,
        Seq::new(13),
        "the next seq is beyond every seq the history of version 1 gave"
    );
    assert_eq!(
        files_in(&dir.path().join(HISTORY_DIR)).await,
        BTreeSet::from([
            format!("{V1_HISTORY}.v1"),
            format!("{watch_v1}.v1"),
            "watch.000001.jsonl".to_owned(),
        ])
    );
}

#[tokio::test]
async fn an_upgrade_resumed_after_the_history_was_set_aside_never_gives_a_seq_twice() {
    let dir = tempfile::tempdir().unwrap();
    // The crash came between the renames and the new `state.json`: one watch
    // file is moved already, a second one is not.
    write_v1(dir.path(), &v1_state(v1_keep())).await;
    let history = dir.path().join(HISTORY_DIR);
    tokio::fs::write(
        history.join("watch.000001.jsonl.v1"),
        "{\"seq\":8,\"event\":\"not read\"}\n{\"seq\":12,\"event\":\"not read\"}\n",
    )
    .await
    .unwrap();
    tokio::fs::write(
        history.join("watch.000002.jsonl"),
        "{\"seq\":9,\"event\":\"not read\"}\n",
    )
    .await
    .unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(
        store.read(|tx| tx.newest_watch_seq()).await.unwrap(),
        Seq::new(12)
    );
    assert_eq!(append(&store, 10).await, Seq::new(13));
    assert_eq!(
        files_in(&history).await,
        BTreeSet::from([
            format!("{V1_HISTORY}.v1"),
            "watch.000001.jsonl.v1".to_owned(),
            "watch.000002.jsonl.v1".to_owned(),
            "watch.000001.jsonl".to_owned(),
        ])
    );
}

#[tokio::test]
async fn a_state_file_of_version_1_that_has_the_small_part_is_loaded_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    // The format of main before the number moved to 2: it has `small`, so it
    // is not upgraded.
    tokio::fs::write(
        dir.path().join(STATE_FILE),
        r#"{"version":1,"last_seq":0,"jobs":[],"leases":[],"small":{}}"#,
    )
    .await
    .unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    assert!(store.read(|tx| tx.live_jobs()).await.unwrap().is_empty());
    assert!(
        !v1_copy(dir.path()).exists(),
        "no copy is made of a file that is not upgraded"
    );
}

/// A keep of version 1 that could not be read as one.
fn v1_broken_keep() -> Value {
    json!({
        "id": "not a uuid",
        "path": "/work/proj",
        "owner": "agent-a",
        "declared_at": 1_500,
    })
}

#[tokio::test]
async fn a_store_of_version_1_with_a_keep_that_cannot_be_read_is_upgraded_without_it() {
    let dir = tempfile::tempdir().unwrap();
    write_v1(dir.path(), &v1_state(v1_broken_keep())).await;

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(store.read(|tx| tx.live_jobs()).await.unwrap().len(), 1);
    assert!(v1_copy(dir.path()).exists());
}

#[tokio::test]
async fn a_store_of_version_1_with_a_lease_that_cannot_be_read_fails_and_is_left_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = v1_state(v1_keep());
    state["leases"][0]["id"] = json!("not a uuid");
    let old = write_v1(dir.path(), &state).await;

    match FileStore::open(dir.path()) {
        Err(StoreError::Corrupt(error)) => {
            let text = error.to_string();
            assert!(text.contains(STATE_FILE), "{text}");
            assert!(text.contains("leases"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        files_in(dir.path()).await,
        BTreeSet::from([STATE_FILE.to_owned(), HISTORY_DIR.to_owned()])
    );
    assert_eq!(
        files_in(&dir.path().join(HISTORY_DIR)).await,
        BTreeSet::from([V1_HISTORY.to_owned()])
    );
    assert_eq!(
        tokio::fs::read(dir.path().join(STATE_FILE)).await.unwrap(),
        old
    );
}

#[tokio::test]
async fn a_store_that_kept_a_census_opens_with_the_census_passed_over() {
    let dir = tempfile::tempdir().unwrap();
    // What an earlier version kept of its census, beside a schedule this one
    // still has: the census is passed over, the schedule is read.
    let state = json!({
        "version": 2,
        "last_seq": 0,
        "jobs": [],
        "leases": [],
        "small": {
            "schedules": [["disk-free", 500]],
            "census": {
                "last": {
                    "at": 1_000,
                    "held": [{"holding": "claude", "size": {"Got": 8}, "within": null}],
                    "top": [{
                        "dir": "/home/big",
                        "size": 3,
                        "placement": "Outside",
                        "parent": null,
                    }],
                    "unreadable": [],
                    "withheld": [],
                    "reported": [],
                },
                "reported": {"/home/big": 3},
                "warnings": [["claude", {"level": "over"}]],
            },
        },
    });
    tokio::fs::write(
        dir.path().join(STATE_FILE),
        serde_json::to_vec(&state).unwrap(),
    )
    .await
    .unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    let schedules = store.read(|tx| tx.schedules()).await.unwrap();
    assert_eq!(
        schedules
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        vec![ScheduleName::new("disk-free").unwrap()]
    );
    // The census is not written again.
    store
        .write(|tx| tx.put_push_cursor(Seq::new(1)))
        .await
        .unwrap();
    let text = tokio::fs::read_to_string(dir.path().join(STATE_FILE))
        .await
        .unwrap();
    assert!(!text.contains("census"), "{text}");
}

#[tokio::test]
async fn a_census_event_and_a_time_limit_of_a_census_are_read_as_their_kind_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    append(&store, 10).await;
    drop(store);
    let file = dir.path().join(HISTORY_DIR).join("watch.000001.jsonl");
    let mut text = tokio::fs::read_to_string(&file).await.unwrap();
    let first: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    let events = [
        json!({
            "type": "disk_unaccounted",
            "at": first["event"]["at"],
            "dir": "/home/big",
            "size": 3,
        }),
        json!({
            "type": "reaction_timed_out",
            "at": first["event"]["at"],
            "owner": {"Schedule": "census"},
            "what": "Census",
        }),
        json!({
            "type": "reaction_timed_out",
            "at": first["event"]["at"],
            "owner": {"Schedule": "trees"},
            "what": {"Worktrees": "web"},
        }),
    ];
    for (n, event) in events.into_iter().enumerate() {
        let line = json!({"seq": n + 2, "event": event});
        text.push_str(&format!("{line}\n"));
    }
    tokio::fs::write(&file, text).await.unwrap();

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(
        watch(&store).await,
        vec![
            (Seq::new(1), started(10)),
            (
                Seq::new(2),
                WatchEvent::Retired {
                    at: at(10),
                    kind: "disk_unaccounted".to_owned(),
                }
            ),
            (
                Seq::new(3),
                WatchEvent::Retired {
                    at: at(10),
                    kind: "reaction_timed_out".to_owned(),
                }
            ),
            (
                Seq::new(4),
                WatchEvent::Retired {
                    at: at(10),
                    kind: "reaction_timed_out".to_owned(),
                }
            ),
        ]
    );
}

fn free_point(secs: u64, free: u64) -> FreePoint {
    FreePoint {
        at: Timestamp::from_micros(0).saturating_add(Span::from_secs(secs)),
        disk: DiskSlot::Main,
        volume: VolumeName::new("/").unwrap(),
        free: Bytes::new(free),
    }
}

/// Every point of the free space kept, oldest first.
async fn free_points(store: &FileStore) -> Vec<FreePoint> {
    store
        .read(|tx| tx.free_points_since(Timestamp::from_micros(0)))
        .await
        .unwrap()
}

#[tokio::test]
async fn the_points_of_the_free_space_are_there_after_a_reopen_and_the_last_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    let points = vec![free_point(60, 50), free_point(120, 40)];
    for point in points.clone() {
        store
            .write(move |tx| tx.append_free_point(&point))
            .await
            .unwrap();
    }
    // A write that fails leaves no point.
    let failed: Result<(), StoreError> = store
        .write(|tx| {
            tx.append_free_point(&free_point(180, 30))?;
            Err(StoreError::Write("on purpose".into()))
        })
        .await;
    assert!(failed.is_err());
    drop(store);

    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(free_points(&store).await, points);
    let last = store
        .read(|tx| tx.last_free_point(&DiskSlot::Main))
        .await
        .unwrap();
    assert_eq!(last, Some(free_point(120, 40)));
    let since = store
        .read(|tx| {
            tx.free_points_since(Timestamp::from_micros(0).saturating_add(Span::from_secs(100)))
        })
        .await
        .unwrap();
    assert_eq!(since, vec![free_point(120, 40)]);
    assert!(
        files_in(&dir.path().join(HISTORY_DIR))
            .await
            .contains("free.000001.jsonl")
    );
}

#[tokio::test]
async fn the_points_older_than_the_window_from_the_newest_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::open(dir.path()).unwrap();
    let window = FREE_WINDOW.as_micros() / 1_000_000;
    let old = free_point(60, 50);
    let kept = free_point(window, 45);
    let newest = free_point(window + 120, 40);
    for point in [old, kept.clone(), newest.clone()] {
        store
            .write(move |tx| tx.append_free_point(&point))
            .await
            .unwrap();
    }
    assert_eq!(
        free_points(&store).await,
        vec![kept.clone(), newest.clone()]
    );
    drop(store);

    // The file still has the old line; the memory read from it does not.
    let store = FileStore::open(dir.path()).unwrap();
    assert_eq!(free_points(&store).await, vec![kept, newest]);
}

#[tokio::test]
async fn a_state_file_of_a_newer_version_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(
        dir.path().join(STATE_FILE),
        r#"{"version":3,"last_seq":0,"jobs":[],"leases":[],"small":{}}"#,
    )
    .await
    .unwrap();
    assert!(matches!(
        FileStore::open(dir.path()),
        Err(StoreError::Corrupt(_))
    ));
}
