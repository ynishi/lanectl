//! What the guard keeps in the store: sightings, lease loads and the workspaces
//! lanectl knows, and the third migration that makes their tables.

use std::collections::BTreeSet;
use std::path::Path;

use super::codes::RowError;
use super::sighting_row::SightingRow;
use super::test_fixtures::{at, every_job, every_lease, lease_id, lease_key, opened, raw};
use super::{sighting_row, watch_row};
use crate::app::ports::{Store, StoreError};
use crate::domain::guard::{
    ActiveMode, CommandSummary, Cwd, LeaseLoad, NoPlace, Origin, Place, Sighting, SightingEnd,
    SightingState, Standing, StopKind, Subject, Whereabouts,
};
use crate::domain::ids::{LeaseId, RecipeName, WorkspaceKey};
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn process(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(1))
}

fn subject(pid: u32) -> Subject {
    Subject {
        process: process(pid),
        recipe: RecipeName::new("cargo").unwrap(),
        command: CommandSummary {
            program: "cargo".into(),
            args: vec!["build".into(), "--release".into(), "a b \"c\"".into()],
        },
        place: Place::Recorded(Whereabouts::At {
            cwd: Cwd::new("/opt/u/ws/crates").unwrap(),
            workspace: Some(WorkspaceKey::new("/opt/u/ws").unwrap()),
        }),
        origin: Origin::Itself,
    }
}

fn suspected(pid: u32, since: i64) -> Sighting {
    Sighting::from_parts(
        subject(pid),
        at(since),
        SightingState::Suspected { since: at(since) },
    )
}

fn flagged(pid: u32, began: i64, flagged: i64) -> Sighting {
    Sighting::from_parts(
        subject(pid),
        at(began),
        SightingState::Flagged {
            at: at(flagged),
            under: ActiveMode::Shadow,
        },
    )
}

fn ended(pid: u32, began: i64, when: i64, end: SightingEnd) -> Sighting {
    Sighting::from_parts(
        subject(pid),
        at(began),
        SightingState::Ended { at: at(when), end },
    )
}

async fn put(store: &super::test_fixtures::Opened, sightings: Vec<Sighting>) {
    store
        .handle
        .write(move |tx| sightings.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
}

async fn live(store: &super::test_fixtures::Opened) -> Vec<Sighting> {
    store.handle.read(|tx| tx.live_sightings()).await.unwrap()
}

fn count(db: &Path, table: &str) -> i64 {
    raw(db)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn a_sighting_in_each_state_reads_back_as_written_with_its_command() {
    let store = opened(BUSY).await;
    let all = vec![
        suspected(10, 100),
        flagged(11, 100, 115),
        ended(12, 100, 130, SightingEnd::CoveredLater),
        ended(13, 100, 130, SightingEnd::NoLongerJudged),
        ended(14, 100, 130, SightingEnd::ExitedItself),
        ended(15, 100, 130, SightingEnd::GuardOff),
    ];
    put(&store, all.clone()).await;
    let read = store
        .handle
        .read(|tx| tx.recent_sightings(100))
        .await
        .unwrap();
    let live = live(&store).await;
    assert_eq!(live, vec![suspected(10, 100), flagged(11, 100, 115)]);
    let mut every = live;
    every.extend(read.into_iter().filter(|s| !s.is_live()));
    every.sort_by_key(|s| s.process().pid());
    assert_eq!(every, all);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn storing_a_sighting_again_replaces_the_row_of_that_sighting() {
    let store = opened(BUSY).await;
    put(&store, vec![suspected(10, 100)]).await;
    put(&store, vec![flagged(10, 100, 115)]).await;
    assert_eq!(live(&store).await, vec![flagged(10, 100, 115)]);
    put(&store, vec![ended(10, 100, 130, SightingEnd::ExitedItself)]).await;
    assert!(live(&store).await.is_empty());
    assert_eq!(count(&store.db(), "sightings"), 1);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_later_sighting_of_the_same_process_does_not_overwrite_an_ended_one() {
    let store = opened(BUSY).await;
    put(&store, vec![ended(10, 100, 130, SightingEnd::CoveredLater)]).await;
    put(&store, vec![suspected(10, 500)]).await;
    assert_eq!(count(&store.db(), "sightings"), 2);
    assert_eq!(live(&store).await, vec![suspected(10, 500)]);
    let recent = store
        .handle
        .read(|tx| tx.recent_sightings(10))
        .await
        .unwrap();
    assert_eq!(
        recent,
        vec![ended(10, 100, 130, SightingEnd::CoveredLater)],
        "the suspected one is not shown, the ended one is still there"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn deleting_removes_the_suspected_sighting_of_a_process_and_nothing_else() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![
            ended(10, 100, 130, SightingEnd::GuardOff),
            suspected(10, 500),
            suspected(11, 500),
            flagged(12, 100, 115),
        ],
    )
    .await;
    store
        .handle
        .write(|tx| {
            tx.delete_sighting(&process(10))?;
            tx.delete_sighting(&process(12))?;
            tx.delete_sighting(&process(99))
        })
        .await
        .unwrap();
    assert_eq!(
        live(&store).await,
        vec![flagged(12, 100, 115), suspected(11, 500)]
    );
    assert_eq!(count(&store.db(), "sightings"), 3);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_process_with_the_same_id_and_another_start_time_is_another_process() {
    let store = opened(BUSY).await;
    put(&store, vec![suspected(10, 100)]).await;
    let other = ProcessIdentity::new(10, at(2));
    store
        .handle
        .write(move |tx| tx.delete_sighting(&other))
        .await
        .unwrap();
    assert_eq!(live(&store).await, vec![suspected(10, 100)]);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn recent_sightings_are_the_flagged_ones_oldest_first_and_then_the_last_ended_newest_first() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![
            flagged(30, 200, 215),
            flagged(31, 100, 115),
            ended(20, 10, 300, SightingEnd::ExitedItself),
            ended(21, 10, 500, SightingEnd::CoveredLater),
            ended(22, 10, 400, SightingEnd::GuardOff),
            suspected(40, 600),
        ],
    )
    .await;
    let shown = store
        .handle
        .read(|tx| tx.recent_sightings(2))
        .await
        .unwrap();
    let pids: Vec<u32> = shown.iter().map(|s| s.process().pid()).collect();
    assert_eq!(pids, [31, 30, 21, 22], "two flagged, then 2 of the 3 ended");
    let none = store
        .handle
        .read(|tx| tx.recent_sightings(0))
        .await
        .unwrap();
    assert_eq!(none.len(), 2, "no ended one, both flagged ones");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_sighting_row_that_does_not_map_is_corrupt() {
    let broken = [
        (
            "at = NULL WHERE state = 'flagged'",
            "a flagged row with no time",
        ),
        (
            "at = 5 WHERE state = 'suspected'",
            "a suspected row with a time",
        ),
        (
            "end_reason = NULL WHERE state = 'ended'",
            "an ended row with no reason",
        ),
        (
            "end_reason = 'because' WHERE state = 'ended'",
            "an ended row with an unknown reason",
        ),
        (
            "end_reason = 'guard_off' WHERE state = 'flagged'",
            "a flagged row with a reason",
        ),
        ("recipe = 'not a name'", "an invalid recipe name"),
        ("args = 'not json'", "a broken document"),
        ("args = '[1, 2]'", "arguments that are not text"),
        ("pid = -1", "a negative process id"),
    ];
    for (set, what) in broken {
        let store = opened(BUSY).await;
        put(
            &store,
            vec![
                flagged(11, 100, 115),
                ended(12, 100, 130, SightingEnd::CoveredLater),
                suspected(13, 100),
            ],
        )
        .await;
        // A change with no WHERE of its own is aimed at the flagged row.
        let statement = if set.contains("WHERE") {
            format!("UPDATE sightings SET {set}")
        } else {
            format!("UPDATE sightings SET {set} WHERE pid = 11")
        };
        raw(&store.db()).execute(&statement, []).unwrap();
        let read = store.handle.read(|tx| tx.recent_sightings(10)).await;
        let live = store.handle.read(|tx| tx.live_sightings()).await;
        assert!(
            matches!(read, Err(StoreError::Corrupt(_)))
                || matches!(live, Err(StoreError::Corrupt(_))),
            "{what}: {read:?} {live:?}"
        );
        store.driver.shutdown().await.unwrap();
    }
}

#[test]
fn a_row_that_names_a_state_no_sighting_has_is_a_row_error_and_not_a_sighting() {
    // The table has no list of states of its own: the parser is the one check.
    let mut row = SightingRow::from_sighting(&suspected(10, 100)).unwrap();
    row.state = "dead".to_owned();
    match row.into_sighting() {
        Err(RowError::Tag { column, value }) => {
            assert_eq!(column, "state");
            assert_eq!(value, "dead");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn every_state_tag_the_row_writer_produces_is_stored_and_read_back() {
    let store = opened(BUSY).await;
    let mut every = vec![suspected(10, 100), flagged(11, 100, 115)];
    for (pid, end) in (12..).zip(SightingEnd::NAMES.iter().map(|(end, _)| *end)) {
        every.push(ended(pid, 100, 130, end));
    }
    for (pid, state) in (40..).zip([
        SightingState::StopPending {
            kind: StopKind::Graceful,
        },
        SightingState::Terminating { asked_at: at(120) },
        SightingState::Killing {
            asked_at: at(125),
            seen_since: false,
        },
        SightingState::Refused {
            kind: StopKind::Forced,
            at: at(126),
        },
    ]) {
        every.push(Sighting::from_parts(subject(pid), at(100), state));
    }
    put(&store, every).await;

    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT DISTINCT state FROM sightings")
        .unwrap();
    let stored: BTreeSet<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let written: BTreeSet<String> = sighting_row::written_tags()
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        stored, written,
        "a tag the writer produces and no row of the test has, or the reverse"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_conditions_on_state_select_the_sightings_of_that_standing() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![
            suspected(10, 100),
            flagged(11, 100, 115),
            ended(12, 100, 130, SightingEnd::GuardOff),
        ],
    )
    .await;
    let pids = |condition: String| -> Vec<i64> {
        let conn = raw(&store.db());
        let mut statement = conn
            .prepare(&format!(
                "SELECT pid FROM sightings WHERE {condition} ORDER BY pid"
            ))
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(pids(sighting_row::live_condition()), [10, 11]);
    assert_eq!(
        pids(sighting_row::standing_condition(Standing::Suspected)),
        [10]
    );
    assert_eq!(
        pids(sighting_row::standing_condition(Standing::Stray)),
        [11]
    );
    assert_eq!(
        pids(sighting_row::standing_condition(Standing::Cleared)),
        [12]
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn forgetting_keeps_the_newest_ended_sightings_and_touches_nothing_else() {
    let store = opened(BUSY).await;
    put(
        &store,
        vec![
            ended(20, 10, 300, SightingEnd::ExitedItself),
            ended(21, 10, 500, SightingEnd::CoveredLater),
            ended(22, 10, 400, SightingEnd::GuardOff),
            ended(23, 10, 100, SightingEnd::ExitedItself),
            flagged(30, 10, 15),
            suspected(31, 600),
        ],
    )
    .await;

    store
        .handle
        .write(|tx| tx.forget_cleared_sightings_beyond(2))
        .await
        .unwrap();

    let shown = store
        .handle
        .read(|tx| tx.recent_sightings(100))
        .await
        .unwrap();
    let pids: Vec<u32> = shown.iter().map(|s| s.process().pid()).collect();
    assert_eq!(pids, [30, 21, 22], "the flagged one and the two last ended");
    assert_eq!(
        live(&store).await,
        vec![flagged(30, 10, 15), suspected(31, 600)]
    );
    store
        .handle
        .write(|tx| tx.forget_cleared_sightings_beyond(0))
        .await
        .unwrap();
    assert_eq!(count(&store.db(), "sightings"), 2, "only those followed");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn forgetting_loads_keeps_those_of_active_leases_only() {
    let store = opened(BUSY).await;
    let leases = every_lease();
    let active = leases
        .iter()
        .filter(|l| matches!(l, Lease::Active(_)))
        .count();
    assert!(active >= 1 && active < leases.len());
    let ids: Vec<LeaseId> = leases.iter().map(lease_key).collect();
    let unknown = lease_id(999);
    store
        .handle
        .write(move |tx| {
            leases.iter().try_for_each(|lease| tx.put_lease(lease))?;
            for id in ids.iter().copied().chain([unknown]) {
                tx.put_lease_load(&LeaseLoad::new(id).observe(1))?;
            }
            Ok(())
        })
        .await
        .unwrap();

    store
        .handle
        .write(|tx| tx.forget_loads_of_inactive_leases())
        .await
        .unwrap();

    let (kept, active_ids) = store
        .handle
        .read(|tx| {
            let kept: Vec<LeaseId> = tx.lease_loads()?.iter().map(|l| l.lease).collect();
            let active: Vec<LeaseId> = tx.active_leases()?.iter().map(lease_key).collect();
            Ok((kept, active))
        })
        .await
        .unwrap();
    let mut kept = kept;
    let mut active_ids = active_ids;
    kept.sort();
    active_ids.sort();
    assert_eq!(kept, active_ids);
    assert_eq!(kept.len(), active);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_sighting_that_cannot_be_stored_leaves_nothing_behind() {
    let store = opened(BUSY).await;
    let result = store
        .handle
        .write(|tx| {
            tx.put_sighting(&flagged(10, 100, 115))?;
            Err::<(), _>(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(matches!(result, Err(StoreError::Query(_))));
    assert_eq!(count(&store.db(), "sightings"), 0);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_lease_load_reads_back_as_written_and_a_lease_with_none_has_none() {
    let store = opened(BUSY).await;
    let load = LeaseLoad {
        lease: lease_id(1),
        ticks_with_entries: 12,
        ticks_shared: 3,
        max_entries: 4,
    };
    let to_write = load;
    store
        .handle
        .write(move |tx| tx.put_lease_load(&to_write))
        .await
        .unwrap();
    let (read, absent) = store
        .handle
        .read(|tx| Ok((tx.lease_load(lease_id(1))?, tx.lease_load(lease_id(2))?)))
        .await
        .unwrap();
    assert_eq!(read, Some(load));
    assert_eq!(absent, None);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn putting_a_load_again_replaces_it_and_all_loads_are_listed_by_lease() {
    let store = opened(BUSY).await;
    let first = LeaseLoad::new(lease_id(2)).observe(1);
    let second = first.observe(2);
    let other = LeaseLoad::new(lease_id(1)).observe(3);
    store
        .handle
        .write(move |tx| {
            tx.put_lease_load(&first)?;
            tx.put_lease_load(&other)?;
            tx.put_lease_load(&second)
        })
        .await
        .unwrap();
    let all = store.handle.read(|tx| tx.lease_loads()).await.unwrap();
    assert_eq!(all, vec![other, second]);
    assert_eq!(count(&store.db(), "lease_loads"), 2);
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_load_that_does_not_fit_the_column_is_refused_and_a_negative_one_is_corrupt() {
    let store = opened(BUSY).await;
    let too_big = LeaseLoad {
        lease: lease_id(1),
        ticks_with_entries: u64::MAX,
        ticks_shared: 0,
        max_entries: 0,
    };
    let refused = store
        .handle
        .write(move |tx| tx.put_lease_load(&too_big))
        .await;
    assert!(matches!(refused, Err(StoreError::Query(_))), "{refused:?}");
    store
        .handle
        .write(|tx| tx.put_lease_load(&LeaseLoad::new(lease_id(3)).observe(1)))
        .await
        .unwrap();
    raw(&store.db())
        .execute("UPDATE lease_loads SET ticks_shared = -1", [])
        .unwrap();
    let read = store.handle.read(|tx| tx.lease_loads()).await;
    assert!(matches!(read, Err(StoreError::Corrupt(_))), "{read:?}");
    raw(&store.db())
        .execute(
            "UPDATE lease_loads SET ticks_shared = 0, lease_id = 'not a uuid'",
            [],
        )
        .unwrap();
    let read = store.handle.read(|tx| tx.lease_loads()).await;
    assert!(matches!(read, Err(StoreError::Corrupt(_))), "{read:?}");
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_known_workspaces_are_the_distinct_workspaces_of_every_job_ever_recorded() {
    let store = opened(BUSY).await;
    let none = store.handle.read(|tx| tx.known_workspaces()).await.unwrap();
    assert!(none.is_empty());
    let jobs = every_job();
    store
        .handle
        .write(move |tx| jobs.iter().try_for_each(|job| tx.put_job(job)))
        .await
        .unwrap();
    let known = store.handle.read(|tx| tx.known_workspaces()).await.unwrap();
    assert_eq!(
        known,
        vec![
            WorkspaceKey::new("/other").unwrap(),
            WorkspaceKey::new("/work/space").unwrap()
        ],
        "jobs that ended count too, and each workspace once"
    );
    store.driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_two_events_of_the_guard_read_back_as_written() {
    let store = opened(BUSY).await;
    let events = [
        WatchEvent::StraySeen {
            at: at(10),
            process: process(7),
            recipe: RecipeName::new("cargo").unwrap(),
            place: subject(7).place,
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(20),
            process: process(7),
            reason: SightingEnd::CoveredLater,
            place: Place::Recorded(Whereabouts::At {
                cwd: Cwd::new("/srv/u").unwrap(),
                workspace: None,
            }),
            origin: Origin::Itself,
        },
        WatchEvent::StrayCleared {
            at: at(30),
            process: process(8),
            reason: SightingEnd::GuardOff,
            place: Place::Recorded(Whereabouts::Unknown(NoPlace::Gone)),
            origin: Origin::Itself,
        },
    ];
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
async fn a_database_with_the_first_two_migrations_gets_the_guard_tables_and_keeps_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lanectl.db");
    {
        let conn = raw(&db);
        conn.execute_batch(include_str!("migrations/0001_initial.sql"))
            .unwrap();
        conn.execute_batch(include_str!("migrations/0002_watch.sql"))
            .unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute(
            "INSERT INTO watch_events (at, kind, detail) VALUES (5, 'daemon_started', NULL)",
            [],
        )
        .unwrap();
    }
    let (handle, driver) = super::open(&db, BUSY).await.unwrap();
    let before = handle.read(|tx| tx.live_sightings()).await.unwrap();
    assert!(before.is_empty());
    handle
        .write(|tx| {
            tx.put_sighting(&suspected(1, 10))?;
            tx.put_lease_load(&LeaseLoad::new(lease_id(1)).observe(1))
        })
        .await
        .unwrap();
    assert_eq!(
        count(&db, "watch_events"),
        1,
        "a row of the second step was lost"
    );
    assert_eq!(count(&db, "sightings"), 1);
    assert_eq!(count(&db, "lease_loads"), 1);
    driver.shutdown().await.unwrap();
}
