//! What the health check keeps in the store: one record per watched thing and
//! a row for each of its levels that is short, the events it appends, and the
//! fourth and thirteenth migrations that make and rebuild the tables.

use std::collections::BTreeSet;
use std::path::Path;

use super::test_fixtures::{Opened, at, first, main_disk, opened, owner_of, raw};
use super::{gauge_row, watch_row};
use crate::app::ports::{Store, StoreError};
use crate::domain::health::{
    Alarm, Bytes, DiskName, DiskSlot, GaugeId, GaugeRecord, GaugeState, GroupName, LadderState,
    Level, ProbeState, ReactionOwner, ReadingNote, SelectionMark, SkipReason, Subject, VolumeName,
};
use crate::domain::job::{ChildExit, CommandLine, RunOutcome, SpawnFailure, TerminationSignal};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn count(db: &Path, table: &str) -> i64 {
    raw(db)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn data() -> GaugeId {
    GaugeId::Disk(DiskSlot::Named(DiskName::new("data").unwrap()))
}

fn java() -> GaugeId {
    GaugeId::Processes(GroupName::new("java").unwrap())
}

/// What a record of `gauge` is judged for: a disk by a path of its own, the
/// others by nothing.
fn subject(gauge: &GaugeId) -> Subject {
    match gauge {
        GaugeId::Disk(slot) => Subject::Disk {
            slot: slot.clone(),
            path: match slot {
                DiskSlot::Main => "/data".into(),
                DiskSlot::Named(name) => format!("/vol/{name}"),
            },
        },
        GaugeId::Memory => Subject::Memory,
        GaugeId::Swap => Subject::Swap,
        GaugeId::Processes(name) => Subject::Processes {
            name: name.clone(),
            selection: SelectionMark::from_stored(format!("/mark-of-{name}")),
        },
    }
}

/// A record that was read, last at 90 s, with `warning` at its first level.
fn record(gauge: &GaugeId, warning: GaugeState, probe: ProbeState) -> GaugeRecord {
    leveled(
        gauge,
        LadderState::normal().with(Level::Warning, warning),
        probe,
    )
}

/// A record that was read, last at 90 s, with these levels.
fn leveled(gauge: &GaugeId, ladder: LadderState, probe: ProbeState) -> GaugeRecord {
    GaugeRecord {
        subject: subject(gauge),
        ladder,
        probe,
        read_at: Some(at(90)),
    }
}

/// Every state a level can be in.
fn every_state() -> Vec<GaugeState> {
    vec![
        GaugeState::Normal,
        GaugeState::Pending { since: at(10) },
        GaugeState::Alerting {
            since: at(10),
            notified_at: at(70),
        },
    ]
}

fn every_probe_state() -> Vec<ProbeState> {
    vec![
        ProbeState::Readable,
        ProbeState::Failing { since: at(20) },
        ProbeState::FailingReported { since: at(20) },
    ]
}

async fn put(store: &Opened, records: Vec<GaugeRecord>) {
    store
        .handle
        .write(move |tx| records.iter().try_for_each(|r| tx.put_gauge_state(r)))
        .await
        .unwrap();
}

async fn stored(store: &Opened) -> Vec<GaugeRecord> {
    store.handle.read(|tx| tx.gauge_states()).await.unwrap()
}

#[tokio::test]
async fn a_store_that_never_watched_anything_has_no_records() {
    let store = opened(BUSY).await;
    assert!(stored(&store).await.is_empty());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_record_with_every_pair_of_level_states_and_every_probe_state_reads_back_as_written() {
    // One thing for each pair of states of the two levels, so that every pair
    // is stored, with the probe states cycling through them: a covered round
    // leaves a warning that is normal under a critical that is alerting, and
    // every other pair may be stored too.
    let store = opened(BUSY).await;
    let probes = every_probe_state();
    let mut written = Vec::new();
    let pairs = every_state().into_iter().flat_map(|warning| {
        every_state()
            .into_iter()
            .map(move |critical| (warning, critical))
    });
    for (index, (warning, critical)) in pairs.enumerate() {
        let gauge = GaugeId::Disk(DiskSlot::Named(DiskName::new(format!("d{index}")).unwrap()));
        let probe = probes[index % probes.len()];
        let ladder = LadderState::new(warning, critical);
        written.push(leveled(&gauge, ladder, probe));
    }
    assert_eq!(written.len(), 9);
    put(&store, written.clone()).await;
    assert_eq!(stored(&store).await, written);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_subject_and_the_time_of_the_last_read_come_back_as_written() {
    let store = opened(BUSY).await;
    let never_read = GaugeRecord::new(subject(&main_disk()));
    let read = record(&GaugeId::Swap, GaugeState::Normal, ProbeState::Readable);
    let memory = GaugeRecord {
        read_at: None,
        ..GaugeRecord::new(Subject::Memory)
    };
    put(
        &store,
        vec![never_read.clone(), memory.clone(), read.clone()],
    )
    .await;
    assert_eq!(stored(&store).await, vec![never_read, memory, read]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn two_disks_are_two_records_with_a_path_each() {
    let store = opened(BUSY).await;
    let alerting = GaugeState::Alerting {
        since: at(10),
        notified_at: at(70),
    };
    let main = record(&main_disk(), alerting, ProbeState::Readable);
    let added = leveled(
        &data(),
        LadderState::new(GaugeState::Pending { since: at(30) }, alerting),
        ProbeState::Readable,
    );
    put(&store, vec![added.clone(), main.clone()]).await;
    let read = stored(&store).await;
    assert_eq!(read, vec![main.clone(), added.clone()]);
    assert_ne!(read[0].subject, read[1].subject);
    assert_eq!(count(&store.db(), "gauge_states"), 2);
    assert_eq!(count(&store.db(), "gauge_levels"), 3);
    // Taking one away leaves the other.
    store
        .handle
        .write(|tx| tx.delete_gauge_state(&data()))
        .await
        .unwrap();
    assert_eq!(stored(&store).await, vec![main]);
    store.driver.shutdown().await.unwrap();
}

/// The subject column of a group of processes holds the mark of what it picks
/// out, which comes back as the subject, and a group whose selection changed
/// is another subject.
#[tokio::test]
async fn a_group_of_processes_keeps_the_mark_of_its_selection_as_its_subject() {
    let store = opened(BUSY).await;
    let alerting = GaugeState::Alerting {
        since: at(10),
        notified_at: at(70),
    };
    let group = record(&java(), alerting, ProbeState::Readable);
    let other = GaugeId::Processes(GroupName::new("other").unwrap());
    let apart = record(
        &other,
        GaugeState::Normal,
        ProbeState::Failing { since: at(20) },
    );
    put(&store, vec![apart.clone(), group.clone()]).await;
    assert_eq!(stored(&store).await, vec![group.clone(), apart]);
    let column: String = raw(&store.db())
        .query_row(
            "SELECT subject FROM gauge_states WHERE gauge = 'processes:java'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(column, "/mark-of-java");
    // Another selection is another subject, so the stored record is not kept
    // for it.
    let changed = Subject::Processes {
        name: GroupName::new("java").unwrap(),
        selection: SelectionMark::from_stored("another".into()),
    };
    assert_ne!(group.subject, changed);
    store.driver.shutdown().await.unwrap();
}

/// A row of a group with no mark, and a row of memory with a text, do not
/// map.
#[tokio::test]
async fn a_row_of_a_group_without_a_mark_or_of_memory_with_one_is_corrupt() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![
            record(&java(), GaugeState::Normal, ProbeState::Readable),
            record(&GaugeId::Memory, GaugeState::Normal, ProbeState::Readable),
        ],
    )
    .await;
    let db = store.db();
    raw(&db)
        .execute(
            "UPDATE gauge_states SET subject = NULL WHERE gauge = 'processes:java'",
            [],
        )
        .unwrap();
    assert!(store.handle.read(|tx| tx.gauge_states()).await.is_err());
    raw(&db)
        .execute(
            "UPDATE gauge_states SET subject = '/mark-of-java' WHERE gauge = 'processes:java'",
            [],
        )
        .unwrap();
    raw(&db)
        .execute(
            "UPDATE gauge_states SET subject = 'text' WHERE gauge = 'memory'",
            [],
        )
        .unwrap();
    assert!(store.handle.read(|tx| tx.gauge_states()).await.is_err());
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn deleting_a_record_removes_that_thing_and_its_levels_only_and_a_missing_one_is_no_error() {
    let store = opened(BUSY).await;
    let normal = |gauge| record(&gauge, GaugeState::Normal, ProbeState::Readable);
    let alerting = leveled(
        &main_disk(),
        LadderState::new(
            GaugeState::Pending { since: at(1) },
            GaugeState::Alerting {
                since: at(2),
                notified_at: at(3),
            },
        ),
        ProbeState::Readable,
    );
    put(&store, vec![alerting, normal(GaugeId::Swap)]).await;
    assert_eq!(count(&store.db(), "gauge_levels"), 2);
    store
        .handle
        .write(|tx| {
            tx.delete_gauge_state(&main_disk())?;
            tx.delete_gauge_state(&GaugeId::Memory)
        })
        .await
        .unwrap();
    let names: Vec<String> = stored(&store).await.iter().map(|r| r.id().name()).collect();
    assert_eq!(names, ["swap"]);
    assert_eq!(
        count(&store.db(), "gauge_levels"),
        0,
        "the rows of its levels are gone with it"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_records_can_be_read_after_an_alerting_thing_was_deleted() {
    // A thing that no settings write any more is deleted with its level rows;
    // reading the table after it must not meet a level without a gauge.
    let store = opened(BUSY).await;
    let alerting = GaugeState::Alerting {
        since: at(2),
        notified_at: at(3),
    };
    put(
        &store,
        vec![
            leveled(
                &data(),
                LadderState::new(alerting, alerting),
                ProbeState::Readable,
            ),
            record(&GaugeId::Memory, alerting, ProbeState::Readable),
        ],
    )
    .await;
    store
        .handle
        .write(|tx| tx.delete_gauge_state(&data()))
        .await
        .unwrap();
    let left: Vec<String> = stored(&store).await.iter().map(|r| r.id().name()).collect();
    assert_eq!(left, ["memory"]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn storing_a_record_again_replaces_the_row_of_that_thing_and_the_rows_of_its_levels() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![leveled(
            &main_disk(),
            LadderState::new(
                GaugeState::Pending { since: at(10) },
                GaugeState::Pending { since: at(10) },
            ),
            ProbeState::Readable,
        )],
    )
    .await;
    assert_eq!(count(&store.db(), "gauge_levels"), 2);
    let later = record(
        &main_disk(),
        GaugeState::Alerting {
            since: at(10),
            notified_at: at(70),
        },
        ProbeState::Failing { since: at(80) },
    );
    put(&store, vec![later.clone()]).await;
    assert_eq!(stored(&store).await, vec![later]);
    assert_eq!(count(&store.db(), "gauge_states"), 1);
    assert_eq!(
        count(&store.db(), "gauge_levels"),
        1,
        "a level that is normal again has no row"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_records_come_back_in_the_order_of_the_kinds_and_then_the_names_whatever_the_order_written()
 {
    let store = opened(BUSY).await;
    let normal = |gauge| record(&gauge, GaugeState::Normal, ProbeState::Readable);
    let named = |text: &str| GaugeId::Disk(DiskSlot::Named(DiskName::new(text).unwrap()));
    put(
        &store,
        vec![
            normal(GaugeId::Swap),
            normal(named("b")),
            normal(GaugeId::Memory),
            normal(named("a")),
            normal(main_disk()),
        ],
    )
    .await;
    let names: Vec<String> = stored(&store).await.iter().map(|r| r.id().name()).collect();
    assert_eq!(names, ["disk", "disk:a", "disk:b", "memory", "swap"]);
    store.driver.shutdown().await.unwrap();
}

/// The words a `CHECK (<column> IN (...))` of the table `table` lists.
fn check_words(db: &Path, table: &str, column: &str) -> BTreeSet<String> {
    let sql: String = raw(db)
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = ?1",
            [table],
            |row| row.get(0),
        )
        .unwrap();
    let after = sql.split(&format!("{column} IN (")).nth(1).unwrap();
    let list = after.split(')').next().unwrap();
    list.split(',')
        .map(|word| word.trim().trim_matches('\'').to_owned())
        .collect()
}

#[tokio::test]
async fn every_tag_the_row_writer_produces_is_accepted_by_the_tables_and_no_other_is() {
    let store = opened(BUSY).await;
    let mut every = Vec::new();
    // One thing for each probe state; the levels are written in every state
    // across them.
    let states = every_state();
    for (index, probe) in every_probe_state().into_iter().enumerate() {
        let gauge = GaugeId::Disk(DiskSlot::Named(DiskName::new(format!("t{index}")).unwrap()));
        let pick = |shift: usize| states[(index + shift) % states.len()];
        every.push(leveled(&gauge, LadderState::new(pick(1), pick(2)), probe));
    }
    put(&store, every).await;

    let conn = raw(&store.db());
    let column = |table: &str, name: &str| -> BTreeSet<String> {
        let mut statement = conn
            .prepare(&format!("SELECT DISTINCT {name} FROM {table}"))
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let as_set = |tags: Vec<&'static str>| -> BTreeSet<String> {
        tags.into_iter().map(str::to_owned).collect()
    };
    let (levels, states, probes) = gauge_row::written_tags();
    assert_eq!(column("gauge_levels", "level"), as_set(levels.clone()));
    assert_eq!(column("gauge_levels", "state"), as_set(states.clone()));
    assert_eq!(column("gauge_states", "probe"), as_set(probes.clone()));
    // The words the CHECKs of the migration list are the words the domain and
    // the row writer spell.
    assert_eq!(
        check_words(&store.db(), "gauge_levels", "level"),
        as_set(levels)
    );
    assert_eq!(
        check_words(&store.db(), "gauge_levels", "state"),
        as_set(states)
    );
    assert_eq!(
        check_words(&store.db(), "gauge_states", "probe"),
        as_set(probes)
    );
    let named: Vec<&str> = Level::ALL.iter().map(|level| level.name()).collect();
    assert_eq!(named, ["warning", "critical"]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_tables_themselves_refuse_a_level_a_state_or_a_probe_state_nothing_has() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![leveled(
            &main_disk(),
            LadderState::normal().with(Level::Warning, GaugeState::Pending { since: at(1) }),
            ProbeState::Readable,
        )],
    )
    .await;
    let conn = raw(&store.db());
    for statement in [
        "UPDATE gauge_levels SET level = 'severe'",
        "UPDATE gauge_levels SET state = 'dead'",
        "UPDATE gauge_levels SET state = 'normal'",
        "UPDATE gauge_states SET probe = 'gone'",
    ] {
        assert!(conn.execute(statement, []).is_err(), "{statement}");
    }
    // The name of a thing is an open set: the table takes any, and reading
    // refuses one that is none.
    assert!(
        conn.execute("UPDATE gauge_states SET gauge = 'cpu'", [])
            .is_ok()
    );
    store.driver.shutdown().await.unwrap();
}

/// Changes that break a stored record, with the record of a swap whose
/// warning level is alerting, and what each breaks.
const BROKEN: &[(&[&str], &str)] = &[
    (
        &["UPDATE gauge_levels SET state = 'pending', notified_at = 6"],
        "a pending level with an alert time",
    ),
    (
        &["UPDATE gauge_levels SET state = 'alerting', notified_at = NULL"],
        "an alerting level with no alert time",
    ),
    (
        &["UPDATE gauge_states SET probe = 'failing', probe_since = NULL"],
        "a failing probe with no time",
    ),
    (
        &["UPDATE gauge_states SET probe = 'readable', probe_since = 5"],
        "a readable probe with a time",
    ),
    (
        &["UPDATE gauge_states SET read_at = NULL"],
        "an alerting level of a resource that was never read",
    ),
    (
        &["UPDATE gauge_states SET subject = '/data'"],
        "a subject on a resource that has none (the swap)",
    ),
    (
        &[
            "UPDATE gauge_states SET gauge = 'disk', subject = NULL",
            "UPDATE gauge_levels SET gauge = 'disk'",
        ],
        "a disk with no subject to say which path it was judged for",
    ),
    (
        &[
            "UPDATE gauge_states SET gauge = 'disk:a/b', subject = '/data'",
            "UPDATE gauge_levels SET gauge = 'disk:a/b'",
        ],
        "an added disk whose name no disk can have",
    ),
    (
        &[
            "UPDATE gauge_states SET gauge = 'cpu'",
            "UPDATE gauge_levels SET gauge = 'cpu'",
        ],
        "a name that no thing has",
    ),
    (
        &[
            "UPDATE gauge_states SET gauge = 'swap:data'",
            "UPDATE gauge_levels SET gauge = 'swap:data'",
        ],
        "a name with a part that only a disk has",
    ),
    (
        &["DELETE FROM gauge_states"],
        "a level row left without the row of its thing",
    ),
    (
        &[
            "INSERT INTO gauge_levels (gauge, level, state, since, notified_at) VALUES ('disk', 'warning', 'pending', 1, NULL)",
        ],
        "a level row of a thing that has no row, beside one that has",
    ),
];

#[tokio::test]
async fn a_row_that_does_not_map_is_corrupt() {
    for (statements, what) in BROKEN {
        let (statements, what) = (*statements, *what);
        let store = opened(BUSY).await;
        put(
            &store,
            vec![record(
                &GaugeId::Swap,
                GaugeState::Alerting {
                    since: at(1),
                    notified_at: at(2),
                },
                ProbeState::Readable,
            )],
        )
        .await;
        let conn = raw(&store.db());
        for statement in statements {
            conn.execute(statement, []).unwrap();
        }
        let read = store.handle.read(|tx| tx.gauge_states()).await;
        assert!(
            matches!(read, Err(StoreError::Corrupt(_))),
            "{what}: {read:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_failed_write_keeps_neither_the_record_nor_the_event() {
    let store = opened(BUSY).await;
    let result = store
        .handle
        .write(|tx| {
            tx.put_gauge_state(&leveled(
                &main_disk(),
                LadderState::new(
                    GaugeState::Pending { since: at(1) },
                    GaugeState::Pending { since: at(1) },
                ),
                ProbeState::Readable,
            ))?;
            tx.append_watch_event(&WatchEvent::ProbeBack {
                at: at(1),
                gauge: main_disk(),
            })?;
            Err::<(), _>(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(matches!(result, Err(StoreError::Query(_))));
    assert_eq!(count(&store.db(), "gauge_states"), 0);
    assert_eq!(count(&store.db(), "gauge_levels"), 0);
    assert_eq!(count(&store.db(), "watch_events"), 0);
    store.driver.shutdown().await.unwrap();
}

fn volume(name: &str) -> VolumeName {
    VolumeName::new(name).unwrap()
}

fn critical(gauge: GaugeId) -> Alarm {
    Alarm {
        gauge,
        level: Level::Critical,
    }
}

/// One event of every kind the health check appends, with every shape of
/// reading and of how a command ended, for the first level and for the
/// critical one, and for a disk that was added.
fn health_events() -> Vec<WatchEvent> {
    let disk = ReadingNote::DiskFree {
        volume: volume("/System/Volumes/Data"),
        free: Bytes::new(9 * 1024 * 1024 * 1024),
    };
    let memory = ReadingNote::MemoryAvailable(Bytes::new(1_500_000_000));
    let swap = ReadingNote::SwapUsed(Bytes::new(u64::MAX));
    let group = ReadingNote::ProcessMemory {
        group: GroupName::new("java").unwrap(),
        resident: Bytes::new(3 * 1024 * 1024 * 1024),
        count: 4,
        unread: 1,
    };
    let ran = |outcome| WatchEvent::ReactionRan {
        at: at(40),
        owner: owner_of(main_disk()),
        command: CommandLine::new(
            "notify-send",
            vec!["disk is full".into(), "a b \"c\"".into()],
        ),
        outcome,
    };
    vec![
        WatchEvent::GaugeAlert {
            at: at(10),
            alarm: first(main_disk()),
            reading: disk.clone(),
            repeat: false,
        },
        WatchEvent::GaugeAlert {
            at: at(11),
            alarm: first(GaugeId::Memory),
            reading: memory.clone(),
            repeat: true,
        },
        WatchEvent::GaugeRecovered {
            at: at(12),
            alarm: first(GaugeId::Swap),
            reading: swap,
        },
        WatchEvent::GaugeRecovered {
            at: at(13),
            alarm: first(main_disk()),
            reading: disk.clone(),
        },
        WatchEvent::GaugeAlert {
            at: at(14),
            alarm: critical(main_disk()),
            reading: disk.clone(),
            repeat: false,
        },
        WatchEvent::GaugeAlert {
            at: at(15),
            alarm: critical(data()),
            reading: disk.clone(),
            repeat: true,
        },
        WatchEvent::GaugeRecovered {
            at: at(16),
            alarm: first(data()),
            reading: disk,
        },
        WatchEvent::GaugeAlert {
            at: at(17),
            alarm: first(java()),
            reading: group.clone(),
            repeat: false,
        },
        WatchEvent::GaugeRecovered {
            at: at(18),
            alarm: critical(java()),
            reading: group,
        },
        WatchEvent::ProbeFailing {
            at: at(20),
            gauge: GaugeId::Memory,
        },
        WatchEvent::ProbeBack {
            at: at(30),
            gauge: GaugeId::Memory,
        },
        WatchEvent::ProbeFailing {
            at: at(31),
            gauge: data(),
        },
        ran(RunOutcome::Completed(ChildExit::Exited(3))),
        ran(RunOutcome::Completed(ChildExit::Signaled(
            TerminationSignal::new(15).unwrap(),
        ))),
        ran(RunOutcome::NotStarted(SpawnFailure::NotFound)),
        ran(RunOutcome::NotStarted(SpawnFailure::NotExecutable)),
        ran(RunOutcome::NotStarted(SpawnFailure::Other)),
        WatchEvent::ReactionRan {
            at: at(41),
            owner: ReactionOwner::Gauge(critical(data())),
            command: CommandLine::new("free", vec![]),
            outcome: RunOutcome::Completed(ChildExit::Exited(0)),
        },
        WatchEvent::ReactionSkipped {
            at: at(50),
            owner: owner_of(GaugeId::Swap),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionSkipped {
            at: at(51),
            owner: owner_of(GaugeId::Swap),
            reason: SkipReason::ShuttingDown,
        },
        WatchEvent::ReactionSkipped {
            at: at(52),
            owner: ReactionOwner::Gauge(critical(main_disk())),
            reason: SkipReason::Busy,
        },
        WatchEvent::ReactionAbandoned {
            at: at(53),
            owner: ReactionOwner::Gauge(critical(main_disk())),
        },
        WatchEvent::ReactionTimedOut {
            at: at(54),
            owner: ReactionOwner::Gauge(critical(data())),
            what: crate::domain::health::ReactionWhat::Clean,
        },
    ]
}

async fn append(store: &Opened, events: Vec<WatchEvent>) {
    store
        .handle
        .write(move |tx| {
            events
                .iter()
                .try_for_each(|e| tx.append_watch_event(e).map(drop))
        })
        .await
        .unwrap();
}

/// The `kind` and `detail` of every stored event, in order.
fn stored_rows(db: &Path) -> Vec<(String, Option<String>)> {
    let conn = raw(db);
    let mut statement = conn
        .prepare("SELECT kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn the_events_of_the_health_check_read_back_as_written_in_order() {
    let store = opened(BUSY).await;
    let events = health_events();
    append(&store, events.clone()).await;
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
async fn each_kind_of_health_event_is_stored_under_its_own_name() {
    let store = opened(BUSY).await;
    append(&store, health_events()).await;
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT DISTINCT kind FROM watch_events")
        .unwrap();
    let kinds: BTreeSet<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected: BTreeSet<String> = [
        "gauge_alert",
        "gauge_recovered",
        "probe_failing",
        "probe_back",
        "reaction_ran",
        "reaction_skipped",
        "reaction_abandoned",
        "reaction_timed_out",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(kinds, expected);
    store.driver.shutdown().await.unwrap();
}

/// What an event of a rule written before levels and added disks existed is
/// stored as: this text, byte for byte, as it always was.
#[tokio::test]
async fn the_details_of_the_events_of_the_first_level_are_the_text_they_always_were() {
    let store = opened(BUSY).await;
    let disk = ReadingNote::DiskFree {
        volume: volume("/"),
        free: Bytes::new(7),
    };
    let ran = |gauge| WatchEvent::ReactionRan {
        at: at(5),
        owner: owner_of(gauge),
        command: CommandLine::new("notify", vec!["a b".into()]),
        outcome: RunOutcome::Completed(ChildExit::Exited(3)),
    };
    append(
        &store,
        vec![
            WatchEvent::GaugeAlert {
                at: at(1),
                alarm: first(main_disk()),
                reading: disk.clone(),
                repeat: false,
            },
            WatchEvent::GaugeAlert {
                at: at(2),
                alarm: first(GaugeId::Memory),
                reading: ReadingNote::MemoryAvailable(Bytes::new(8)),
                repeat: true,
            },
            WatchEvent::GaugeRecovered {
                at: at(3),
                alarm: first(GaugeId::Swap),
                reading: ReadingNote::SwapUsed(Bytes::new(9)),
            },
            WatchEvent::ProbeFailing {
                at: at(4),
                gauge: main_disk(),
            },
            WatchEvent::ProbeBack {
                at: at(4),
                gauge: GaugeId::Swap,
            },
            ran(main_disk()),
            WatchEvent::ReactionSkipped {
                at: at(6),
                owner: owner_of(GaugeId::Memory),
                reason: SkipReason::Busy,
            },
            WatchEvent::ReactionAbandoned {
                at: at(7),
                owner: owner_of(main_disk()),
            },
            WatchEvent::ReactionTimedOut {
                at: at(8),
                owner: owner_of(GaugeId::Swap),
                what: crate::domain::health::ReactionWhat::Clean,
            },
        ],
    )
    .await;
    let details: Vec<String> = stored_rows(&store.db())
        .into_iter()
        .map(|(_, detail)| detail.unwrap())
        .collect();
    assert_eq!(
        details,
        [
            r#"{"resource":"disk","reading":{"kind":"disk_free","volume":"/","free":7},"repeat":false}"#,
            r#"{"resource":"memory","reading":{"kind":"memory_available","bytes":8},"repeat":true}"#,
            r#"{"resource":"swap","reading":{"kind":"swap_used","bytes":9}}"#,
            r#"{"resource":"disk"}"#,
            r#"{"resource":"swap"}"#,
            r#"{"resource":"disk","program":"notify","args":["a b"],"outcome":{"kind":"exited","code":3}}"#,
            r#"{"resource":"memory","reason":"busy"}"#,
            r#"{"resource":"disk"}"#,
            r#"{"resource":"swap","do":"clean"}"#,
        ]
    );
    store.driver.shutdown().await.unwrap();
}

/// The note of a group of processes is stored as the document of the design,
/// and an old reading of memory (with the bytes only) still reads.
#[tokio::test]
async fn the_note_of_a_group_is_stored_with_its_name_count_and_unread_and_reads_back() {
    let store = opened(BUSY).await;
    let note = ReadingNote::ProcessMemory {
        group: GroupName::new("java").unwrap(),
        resident: Bytes::new(1234),
        count: 3,
        unread: 2,
    };
    append(
        &store,
        vec![
            WatchEvent::GaugeAlert {
                at: at(1),
                alarm: critical(java()),
                reading: note.clone(),
                repeat: false,
            },
            WatchEvent::GaugeRecovered {
                at: at(2),
                alarm: first(java()),
                reading: note,
            },
        ],
    )
    .await;
    let details: Vec<String> = stored_rows(&store.db())
        .into_iter()
        .map(|(_, detail)| detail.unwrap())
        .collect();
    assert_eq!(
        details,
        [
            r#"{"resource":"processes:java","level":"critical","reading":{"kind":"process_memory","group":"java","bytes":1234,"count":3,"unread":2},"repeat":false}"#,
            r#"{"resource":"processes:java","reading":{"kind":"process_memory","group":"java","bytes":1234,"count":3,"unread":2}}"#,
        ]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_detail_of_memory_written_with_the_bytes_only_still_reads() {
    let alert = watch_row::read::event_with_detail(
        at(1).as_micros(),
        "gauge_alert",
        Some(r#"{"resource":"memory","reading":{"kind":"memory_available","bytes":8},"repeat":true}"#),
    )
    .unwrap();
    assert_eq!(
        alert,
        WatchEvent::GaugeAlert {
            at: at(1),
            alarm: first(GaugeId::Memory),
            reading: ReadingNote::MemoryAvailable(Bytes::new(8)),
            repeat: true,
        }
    );
}

#[tokio::test]
async fn a_detail_of_a_group_with_a_name_no_group_has_is_refused_when_it_is_read() {
    for name in ["", "a b", "a:b"] {
        let detail = format!(
            r#"{{"resource":"processes:java","reading":{{"kind":"process_memory","group":"{name}","bytes":1,"count":1,"unread":0}}}}"#
        );
        assert!(
            watch_row::read::event_with_detail(at(1).as_micros(), "gauge_recovered", Some(&detail))
                .is_err(),
            "{name:?}"
        );
    }
}

#[tokio::test]
async fn the_details_name_the_added_disk_and_the_critical_level_only_when_there_are_such() {
    let store = opened(BUSY).await;
    let disk = ReadingNote::DiskFree {
        volume: volume("/"),
        free: Bytes::new(7),
    };
    append(
        &store,
        vec![
            WatchEvent::GaugeAlert {
                at: at(1),
                alarm: critical(main_disk()),
                reading: disk.clone(),
                repeat: false,
            },
            WatchEvent::GaugeRecovered {
                at: at(2),
                alarm: first(data()),
                reading: disk,
            },
            WatchEvent::ProbeFailing {
                at: at(3),
                gauge: data(),
            },
            WatchEvent::ReactionSkipped {
                at: at(4),
                owner: ReactionOwner::Gauge(critical(data())),
                reason: SkipReason::Busy,
            },
        ],
    )
    .await;
    let details: Vec<String> = stored_rows(&store.db())
        .into_iter()
        .map(|(_, detail)| detail.unwrap())
        .collect();
    assert_eq!(
        details,
        [
            r#"{"resource":"disk","level":"critical","reading":{"kind":"disk_free","volume":"/","free":7},"repeat":false}"#,
            r#"{"resource":"disk:data","reading":{"kind":"disk_free","volume":"/","free":7}}"#,
            r#"{"resource":"disk:data"}"#,
            r#"{"resource":"disk:data","level":"critical","reason":"busy"}"#,
        ]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_of_an_event_that_names_no_thing_or_no_level_is_refused_when_it_is_read() {
    let cases = [
        (
            "gauge_alert",
            r#"{"resource":"cpu","reading":{"kind":"swap_used","bytes":1},"repeat":false}"#,
        ),
        (
            "gauge_alert",
            r#"{"resource":"disk","level":"severe","reading":{"kind":"swap_used","bytes":1},"repeat":false}"#,
        ),
        ("probe_back", r#"{"resource":"disk:a/b"}"#),
        (
            "reaction_skipped",
            r#"{"level":"critical","reason":"busy"}"#,
        ),
        (
            "reaction_skipped",
            r#"{"schedule":"s","level":"critical","reason":"busy"}"#,
        ),
    ];
    for (kind, detail) in cases {
        assert!(
            watch_row::read::event_with_detail(1, kind, Some(detail)).is_err(),
            "{kind} {detail}"
        );
    }
}

#[tokio::test]
async fn a_database_with_the_first_three_migrations_gets_the_health_table_and_keeps_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    {
        let conn = raw(&db);
        conn.execute_batch(include_str!("migrations/0001_initial.sql"))
            .unwrap();
        conn.execute_batch(include_str!("migrations/0002_watch.sql"))
            .unwrap();
        conn.execute_batch(include_str!("migrations/0003_guard.sql"))
            .unwrap();
        conn.pragma_update(None, "user_version", 3).unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let before = handle.read(|tx| tx.gauge_states()).await.unwrap();
    assert!(before.is_empty());
    handle
        .write(|tx| {
            tx.put_gauge_state(&record(
                &main_disk(),
                GaugeState::Normal,
                ProbeState::Readable,
            ))
        })
        .await
        .unwrap();
    assert_eq!(
        count(&db, "watch_events"),
        1,
        "a row of an earlier step was lost"
    );
    assert_eq!(count(&db, "gauge_states"), 1);
    driver.shutdown().await.unwrap();
}

/// A database made by the first twelve migrations, with a disk that alerts, a
/// memory that is pending and a swap that is normal, and rows in other
/// tables.
fn twelve(db: &Path) {
    let conn = raw(db);
    for sql in [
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
    ] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", 12).unwrap();
    let micros = |secs| at(secs).as_micros();
    conn.execute(
        "INSERT INTO gauge_states (kind, state, since, notified_at, probe, probe_since, read_at, subject) \
         VALUES ('disk', 'alerting', ?1, ?2, 'readable', NULL, ?3, '/data'), \
                ('memory', 'pending', ?4, NULL, 'failing', ?5, ?3, NULL), \
                ('swap', 'normal', NULL, NULL, 'readable', NULL, NULL, NULL)",
        [micros(10), micros(70), micros(90), micros(20), micros(30)],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO schedules (name, first_seen_at) VALUES ('nightly', 7)",
        [],
    )
    .unwrap();
}

#[tokio::test]
async fn an_old_row_that_is_not_normal_and_has_no_time_opens_and_reads_as_normal() {
    // The old table allowed it, and such a row could not be read before: the
    // copy must not stop the store from opening.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    twelve(&db);
    raw(&db)
        .execute(
            "UPDATE gauge_states SET state = 'pending', since = NULL WHERE kind = 'swap'",
            [],
        )
        .unwrap();
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let read = handle.read(|tx| tx.gauge_states()).await.unwrap();
    let swap = read
        .iter()
        .find(|record| record.id() == GaugeId::Swap)
        .unwrap();
    assert_eq!(swap.ladder, LadderState::normal());
    assert_eq!(count(&db, "gauge_levels"), 2, "no level row for it");
    assert_eq!(count(&db, "gauge_states"), 3);
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_database_at_the_twelfth_migration_is_carried_over_with_its_alerting_disk_and_other_rows()
{
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    twelve(&db);
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let read = handle.read(|tx| tx.gauge_states()).await.unwrap();
    let disk = GaugeRecord {
        subject: Subject::Disk {
            slot: DiskSlot::Main,
            path: "/data".into(),
        },
        ladder: LadderState::normal().with(
            Level::Warning,
            GaugeState::Alerting {
                since: at(10),
                notified_at: at(70),
            },
        ),
        probe: ProbeState::Readable,
        read_at: Some(at(90)),
    };
    let memory = GaugeRecord {
        subject: Subject::Memory,
        ladder: LadderState::normal().with(Level::Warning, GaugeState::Pending { since: at(20) }),
        probe: ProbeState::Failing { since: at(30) },
        read_at: Some(at(90)),
    };
    let swap = GaugeRecord::new(Subject::Swap);
    assert_eq!(read, vec![disk, memory, swap]);
    assert_eq!(count(&db, "gauge_states"), 3);
    assert_eq!(
        count(&db, "gauge_levels"),
        2,
        "a row that was not normal became a row of the first level"
    );
    assert_eq!(
        count(&db, "watch_events"),
        1,
        "a row of another table was lost"
    );
    assert_eq!(
        count(&db, "schedules"),
        1,
        "a row of another table was lost"
    );
    let gone = raw(&db)
        .prepare("SELECT kind FROM gauge_states")
        .map(|_| ())
        .is_err();
    assert!(gone, "the old `kind` column is gone");
    // The new tables are written as before.
    handle
        .write(|tx| {
            tx.put_gauge_state(&leveled(
                &data(),
                LadderState::normal(),
                ProbeState::Readable,
            ))
        })
        .await
        .unwrap();
    assert_eq!(count(&db, "gauge_states"), 4);
    driver.shutdown().await.unwrap();
}
