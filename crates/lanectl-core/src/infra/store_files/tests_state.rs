//! What the file store keeps in `state.json`, read back after the files are
//! opened again: the keeps, the sightings and the load of each lease, the
//! records of the health check, the runs of the reactions, the schedules, the
//! census, and the holds for a cleaning (kept in memory only); a write that
//! fails, and a record in `state.json` that does not map.

use uuid::Uuid;

use super::codes::RowError;
use super::sighting_row::SightingRow;
use super::test_fixtures::{
    Opened, at, edit_state, every_lease, first, lease_id, lease_key, main_disk, opened,
};
use crate::app::ports::{CensusState, Store, StoreError};
use crate::domain::census::{
    DirPath, DirState, HeldSize, Placement, Reported, Snapshot, TopDir, Withheld, WithheldWhy,
};
use crate::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath, WorkspaceGroup};
use crate::domain::guard::{
    ActiveMode, CommandSummary, Cwd, LeaseLoad, Origin, Place, Sighting, SightingEnd,
    SightingState, StopKind, Subject, Whereabouts,
};
use crate::domain::health::{
    Bytes, DiskName, DiskSlot, GaugeId, GaugeRecord, GaugeState, GroupName, LadderState, Level,
    ProbeState, ReactionKey, ReactionRecord, ScheduleName, SelectionMark, SkipKind,
    Subject as GaugeSubject, Waiting,
};
use crate::domain::holding::Warnings;
use crate::domain::ids::{HoldingName, KeepId, LeaseId, OwnerName, RecipeName, WorkspaceKey};
use crate::domain::job::CommandLine;
use crate::domain::lease::Lease;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{Cleaning, HoldDecision, Queue};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;
use crate::domain::worktree::Read as Size;

/// Opens `store` again and says whether the files were refused as corrupt.
fn refused(store: &Opened) -> bool {
    matches!(
        super::FileStore::open(store.dir.path()),
        Err(StoreError::Corrupt(_))
    )
}

// --- keeps ------------------------------------------------------------------

fn keep_id(n: u128) -> KeepId {
    KeepId::new(Uuid::from_u128(n))
}

fn keep(n: u128, path: &str, owner: &str, end: KeepEnd) -> DeclaredKeep {
    DeclaredKeep {
        id: keep_id(n),
        path: KeepPath::new(path).unwrap(),
        owner: OwnerName::new(owner).unwrap(),
        at: at(1),
        end,
    }
}

fn until(secs: Option<i64>) -> KeepEnd {
    secs.map_or(KeepEnd::Never, |secs| KeepEnd::At(at(secs)))
}

/// Writes `keeps` and opens the files again.
async fn put_keeps(store: &mut Opened, keeps: &[DeclaredKeep]) {
    let keeps = keeps.to_vec();
    store
        .handle
        .write(move |tx| keeps.iter().try_for_each(|keep| tx.put_keep(keep)))
        .await
        .unwrap();
    store.reopen();
}

async fn keeps(store: &Opened) -> Vec<DeclaredKeep> {
    store.handle.read(|tx| tx.keeps()).await.unwrap()
}

#[tokio::test]
async fn a_store_that_never_had_a_keep_declared_has_none() {
    assert!(keeps(&opened()).await.is_empty());
}

#[tokio::test]
async fn keeps_read_back_as_written_in_order_of_their_path_and_owner() {
    let mut store = opened();
    let (b, a_beta, a_alpha, forever) = (
        keep(1, "/w/b", "alpha", until(Some(500))),
        keep(2, "/w/a", "beta", until(None)),
        keep(3, "/w/a", "alpha", until(Some(100))),
        keep(4, "/w/c", "alpha", until(None)),
    );
    put_keeps(
        &mut store,
        &[b.clone(), a_beta.clone(), a_alpha.clone(), forever.clone()],
    )
    .await;
    assert_eq!(keeps(&store).await, [a_alpha, a_beta, b, forever]);
}

#[tokio::test]
async fn each_way_a_keep_ends_reads_back_as_written() {
    let mut store = opened();
    let written = vec![
        keep(1, "/w/a", "alpha", KeepEnd::Never),
        keep(2, "/w/b", "alpha", KeepEnd::At(at(900))),
        keep(3, "/w/c", "alpha", KeepEnd::Idle(Span::from_secs(3600))),
        keep(4, "/w/d", "alpha", KeepEnd::Idle(Span::from_micros(1))),
    ];
    put_keeps(&mut store, &written).await;
    assert_eq!(keeps(&store).await, written);
}

#[tokio::test]
async fn a_keep_written_again_by_its_id_replaces_it() {
    let mut store = opened();
    put_keeps(&mut store, &[keep(1, "/w/a", "alpha", until(Some(100)))]).await;
    let renewed = keep(1, "/w/a", "alpha", until(None));
    put_keeps(&mut store, std::slice::from_ref(&renewed)).await;
    assert_eq!(keeps(&store).await, [renewed]);
}

#[tokio::test]
async fn a_path_has_one_declaration_for_each_owner_and_a_second_one_of_the_same_pair_replaces_it() {
    let mut store = opened();
    put_keeps(
        &mut store,
        &[
            keep(1, "/w/a", "alpha", until(None)),
            keep(2, "/w/a", "beta", until(None)),
        ],
    )
    .await;
    let again = keep(3, "/w/a", "alpha", until(Some(900)));
    put_keeps(&mut store, std::slice::from_ref(&again)).await;
    assert_eq!(
        keeps(&store).await,
        [again, keep(2, "/w/a", "beta", until(None))]
    );
}

#[tokio::test]
async fn deleting_a_keep_removes_only_that_id_and_a_missing_one_is_no_error() {
    let mut store = opened();
    let (a, b) = (
        keep(1, "/w/a", "alpha", until(None)),
        keep(2, "/w/a", "beta", until(None)),
    );
    put_keeps(&mut store, &[a, b.clone()]).await;
    store
        .handle
        .write(|tx| {
            tx.delete_keep(keep_id(1))?;
            tx.delete_keep(keep_id(99))
        })
        .await
        .unwrap();
    store.reopen();
    assert_eq!(keeps(&store).await, [b]);
}

#[tokio::test]
async fn a_keep_written_by_a_write_that_fails_is_not_kept() {
    let mut store = opened();
    let one = keep(1, "/w/a", "alpha", until(None));
    let failed: Result<(), StoreError> = store
        .handle
        .write(move |tx| {
            tx.put_keep(&one)?;
            Err(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(failed.is_err());
    assert!(keeps(&store).await.is_empty());
    store.reopen();
    assert!(keeps(&store).await.is_empty());
}

#[tokio::test]
async fn a_keep_record_the_domain_refuses_is_corrupt_and_not_skipped() {
    use serde_json::json;
    let cases = [
        ("id", json!("not a uuid"), "a broken id"),
        ("path", json!(""), "an empty path"),
        ("path", json!("w/a"), "a relative path"),
        ("path", json!("./a"), "a relative path"),
        ("path", json!(".."), "a relative path"),
        ("owner", json!("has space"), "an owner that is no name"),
        ("idle", json!(-1), "a negative idle span"),
    ];
    for (field, value, what) in cases {
        let store = opened();
        let one = keep(1, "/w/a", "alpha", until(None));
        store
            .handle
            .write(move |tx| tx.put_keep(&one))
            .await
            .unwrap();
        edit_state(&store.state_file(), |state| {
            state["keeps"][0][field] = value;
        })
        .await;
        assert!(refused(&store), "{what}");
    }
    let store = opened();
    let one = keep(1, "/w/a", "alpha", until(Some(9)));
    store
        .handle
        .write(move |tx| tx.put_keep(&one))
        .await
        .unwrap();
    edit_state(&store.state_file(), |state| {
        state["keeps"][0]["idle"] = json!(5);
    })
    .await;
    assert!(refused(&store), "both an end and an idle span");
}

// --- sightings and the load of each lease ---------------------------------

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

/// Writes `sightings` and opens the files again.
async fn put_sightings(store: &mut Opened, sightings: Vec<Sighting>) {
    store
        .handle
        .write(move |tx| sightings.iter().try_for_each(|s| tx.put_sighting(s)))
        .await
        .unwrap();
    store.reopen();
}

async fn live(store: &Opened) -> Vec<Sighting> {
    store.handle.read(|tx| tx.live_sightings()).await.unwrap()
}

async fn recent(store: &Opened, limit: usize) -> Vec<Sighting> {
    store
        .handle
        .read(move |tx| tx.recent_sightings(limit))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_sighting_in_each_state_reads_back_as_written_with_its_command() {
    let mut store = opened();
    let mut all = vec![suspected(10, 100), flagged(11, 100, 115)];
    for (pid, end) in (12..).zip(SightingEnd::all()) {
        all.push(ended(pid, 100, 130, end));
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
        all.push(Sighting::from_parts(subject(pid), at(100), state));
    }
    put_sightings(&mut store, all.clone()).await;
    let mut every = live(&store).await;
    every.extend(
        recent(&store, 100)
            .await
            .into_iter()
            .filter(|s| !s.is_live()),
    );
    every.sort_by_key(|s| s.process().pid());
    all.sort_by_key(|s| s.process().pid());
    assert_eq!(every, all);
}

#[tokio::test]
async fn storing_a_sighting_again_replaces_that_sighting() {
    let mut store = opened();
    put_sightings(&mut store, vec![suspected(10, 100)]).await;
    put_sightings(&mut store, vec![flagged(10, 100, 115)]).await;
    assert_eq!(live(&store).await, vec![flagged(10, 100, 115)]);
    put_sightings(
        &mut store,
        vec![ended(10, 100, 130, SightingEnd::ExitedItself)],
    )
    .await;
    assert!(live(&store).await.is_empty());
    assert_eq!(
        recent(&store, 10).await,
        vec![ended(10, 100, 130, SightingEnd::ExitedItself)],
        "one sighting"
    );
}

#[tokio::test]
async fn a_later_sighting_of_the_same_process_does_not_overwrite_an_ended_one() {
    let mut store = opened();
    put_sightings(
        &mut store,
        vec![ended(10, 100, 130, SightingEnd::CoveredLater)],
    )
    .await;
    put_sightings(&mut store, vec![suspected(10, 500)]).await;
    assert_eq!(live(&store).await, vec![suspected(10, 500)]);
    assert_eq!(
        recent(&store, 10).await,
        vec![ended(10, 100, 130, SightingEnd::CoveredLater)],
        "the suspected one is not shown, the ended one is still there"
    );
}

#[tokio::test]
async fn deleting_removes_the_suspected_sighting_of_a_process_and_nothing_else() {
    let mut store = opened();
    put_sightings(
        &mut store,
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
    store.reopen();
    assert_eq!(
        live(&store).await,
        vec![flagged(12, 100, 115), suspected(11, 500)]
    );
    assert_eq!(
        recent(&store, 10).await.len(),
        2,
        "the flagged one and the ended one are left"
    );
}

#[tokio::test]
async fn a_process_with_the_same_id_and_another_start_time_is_another_process() {
    let mut store = opened();
    put_sightings(&mut store, vec![suspected(10, 100)]).await;
    let other = ProcessIdentity::new(10, at(2));
    store
        .handle
        .write(move |tx| tx.delete_sighting(&other))
        .await
        .unwrap();
    store.reopen();
    assert_eq!(live(&store).await, vec![suspected(10, 100)]);
}

#[tokio::test]
async fn the_latest_sighting_of_a_process_is_the_one_that_began_last_ended_or_not() {
    let mut store = opened();
    put_sightings(
        &mut store,
        vec![
            ended(10, 100, 130, SightingEnd::CoveredLater),
            suspected(10, 500),
            ended(11, 600, 700, SightingEnd::GuardOff),
            suspected(11, 200),
        ],
    )
    .await;
    let latest = |pid: u32| {
        let process = process(pid);
        store.handle.read(move |tx| tx.latest_sighting_of(&process))
    };
    assert_eq!(latest(10).await.unwrap(), Some(suspected(10, 500)));
    assert_eq!(
        latest(11).await.unwrap(),
        Some(ended(11, 600, 700, SightingEnd::GuardOff))
    );
    assert_eq!(latest(99).await.unwrap(), None);
}

#[tokio::test]
async fn recent_sightings_are_the_flagged_ones_oldest_first_and_then_the_last_ended_newest_first() {
    let mut store = opened();
    put_sightings(
        &mut store,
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
    let pids: Vec<u32> = recent(&store, 2)
        .await
        .iter()
        .map(|s| s.process().pid())
        .collect();
    assert_eq!(pids, [31, 30, 21, 22], "two flagged, then 2 of the 3 ended");
    assert_eq!(
        recent(&store, 0).await.len(),
        2,
        "no ended one, both flagged ones"
    );
}

#[tokio::test]
async fn forgetting_keeps_the_newest_ended_sightings_and_touches_nothing_else() {
    let mut store = opened();
    put_sightings(
        &mut store,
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
    store.reopen();
    let pids: Vec<u32> = recent(&store, 100)
        .await
        .iter()
        .map(|s| s.process().pid())
        .collect();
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
    store.reopen();
    assert_eq!(recent(&store, 100).await.len(), 1, "only the flagged one");
}

#[tokio::test]
async fn a_sighting_that_cannot_be_stored_leaves_nothing_behind() {
    let mut store = opened();
    let result = store
        .handle
        .write(|tx| {
            tx.put_sighting(&flagged(10, 100, 115))?;
            Err::<(), _>(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(matches!(result, Err(StoreError::Query(_))));
    assert!(live(&store).await.is_empty());
    store.reopen();
    assert!(live(&store).await.is_empty());
}

#[tokio::test]
async fn a_sighting_record_that_does_not_map_is_corrupt() {
    use serde_json::{Value, json};
    // (the sighting to change, the field, the value, what it breaks)
    let cases: [(u32, &str, Value, &str); 9] = [
        (11, "at", Value::Null, "a flagged record with no time"),
        (13, "at", json!(5), "a suspected record with a time"),
        (
            12,
            "end_reason",
            Value::Null,
            "an ended record with no reason",
        ),
        (12, "end_reason", json!("because"), "an unknown reason"),
        (
            11,
            "end_reason",
            json!("guard_off"),
            "a flagged record with a reason",
        ),
        (11, "recipe", json!("not a name"), "an invalid recipe name"),
        (11, "args", json!("not json"), "a broken document"),
        (11, "args", json!([1, 2]), "arguments that are not text"),
        (11, "pid", json!(-1), "a negative process id"),
    ];
    for (pid, field, value, what) in cases {
        let store = opened();
        let all = [
            flagged(11, 100, 115),
            ended(12, 100, 130, SightingEnd::CoveredLater),
            suspected(13, 100),
        ];
        store
            .handle
            .write(move |tx| all.iter().try_for_each(|s| tx.put_sighting(s)))
            .await
            .unwrap();
        edit_state(&store.state_file(), |state| {
            let sightings = state["sightings"].as_array_mut().unwrap();
            let row = sightings
                .iter_mut()
                .find(|row| row["pid"] == json!(pid))
                .unwrap();
            row[field] = value;
        })
        .await;
        assert!(refused(&store), "{what}");
    }
}

#[test]
fn a_record_that_names_a_state_no_sighting_has_is_a_row_error_and_not_a_sighting() {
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
async fn a_lease_load_reads_back_as_written_and_a_lease_with_none_has_none() {
    let mut store = opened();
    let load = LeaseLoad {
        lease: lease_id(1),
        ticks_with_entries: 12,
        ticks_shared: 3,
        max_entries: 4,
    };
    store
        .handle
        .write(move |tx| tx.put_lease_load(&load))
        .await
        .unwrap();
    store.reopen();
    let (read, absent) = store
        .handle
        .read(|tx| Ok((tx.lease_load(lease_id(1))?, tx.lease_load(lease_id(2))?)))
        .await
        .unwrap();
    assert_eq!(read, Some(load));
    assert_eq!(absent, None);
}

#[tokio::test]
async fn putting_a_load_again_replaces_it_and_all_loads_are_listed_by_lease() {
    let mut store = opened();
    let first_load = LeaseLoad::new(lease_id(2)).observe(1);
    let second = first_load.observe(2);
    let other = LeaseLoad::new(lease_id(1)).observe(3);
    store
        .handle
        .write(move |tx| {
            tx.put_lease_load(&first_load)?;
            tx.put_lease_load(&other)?;
            tx.put_lease_load(&second)
        })
        .await
        .unwrap();
    store.reopen();
    let all = store.handle.read(|tx| tx.lease_loads()).await.unwrap();
    assert_eq!(all, vec![other, second]);
}

#[tokio::test]
async fn a_load_too_large_to_keep_is_refused_and_a_negative_one_is_corrupt() {
    let mut store = opened();
    let too_big = LeaseLoad {
        lease: lease_id(1),
        ticks_with_entries: u64::MAX,
        ticks_shared: 0,
        max_entries: 0,
    };
    let refused_write = store
        .handle
        .write(move |tx| tx.put_lease_load(&too_big))
        .await;
    assert!(refused_write.is_err(), "{refused_write:?}");
    store.reopen();
    let none = store.handle.read(|tx| tx.lease_loads()).await.unwrap();
    assert!(none.is_empty(), "nothing of the refused write is kept");
    store
        .handle
        .write(|tx| tx.put_lease_load(&LeaseLoad::new(lease_id(3)).observe(1)))
        .await
        .unwrap();
    edit_state(&store.state_file(), |state| {
        state["loads"][0]["ticks_shared"] = serde_json::json!(-1);
    })
    .await;
    assert!(refused(&store), "a negative count");
    edit_state(&store.state_file(), |state| {
        state["loads"][0]["ticks_shared"] = serde_json::json!(0);
        state["loads"][0]["lease_id"] = serde_json::json!("not a uuid");
    })
    .await;
    assert!(refused(&store), "a broken lease id");
}

#[tokio::test]
async fn forgetting_loads_keeps_those_of_active_leases_only() {
    let mut store = opened();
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
    store.reopen();
    let (mut kept, mut active_ids) = store
        .handle
        .read(|tx| {
            let kept: Vec<LeaseId> = tx.lease_loads()?.iter().map(|l| l.lease).collect();
            let active: Vec<LeaseId> = tx.active_leases()?.iter().map(lease_key).collect();
            Ok((kept, active))
        })
        .await
        .unwrap();
    kept.sort();
    active_ids.sort();
    assert_eq!(kept, active_ids);
    assert_eq!(kept.len(), active);
}

// --- the records of the health check --------------------------------------

fn data_disk() -> GaugeId {
    GaugeId::Disk(DiskSlot::Named(DiskName::new("data").unwrap()))
}

fn java() -> GaugeId {
    GaugeId::Processes(GroupName::new("java").unwrap())
}

fn gauge_subject(gauge: &GaugeId) -> GaugeSubject {
    match gauge {
        GaugeId::Disk(slot) => GaugeSubject::Disk {
            slot: slot.clone(),
            path: match slot {
                DiskSlot::Main => "/data".into(),
                DiskSlot::Named(name) => format!("/vol/{name}"),
            },
        },
        GaugeId::Memory => GaugeSubject::Memory,
        GaugeId::Swap => GaugeSubject::Swap,
        GaugeId::Processes(name) => GaugeSubject::Processes {
            name: name.clone(),
            selection: SelectionMark::from_stored(format!("/mark-of-{name}")),
        },
    }
}

fn leveled(gauge: &GaugeId, ladder: LadderState, probe: ProbeState) -> GaugeRecord {
    GaugeRecord {
        subject: gauge_subject(gauge),
        ladder,
        probe,
        read_at: Some(at(90)),
    }
}

fn gauge_record(gauge: &GaugeId, warning: GaugeState, probe: ProbeState) -> GaugeRecord {
    leveled(
        gauge,
        LadderState::normal().with(Level::Warning, warning),
        probe,
    )
}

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

/// Writes `records` and opens the files again.
async fn put_gauges(store: &mut Opened, records: Vec<GaugeRecord>) {
    store
        .handle
        .write(move |tx| records.iter().try_for_each(|r| tx.put_gauge_state(r)))
        .await
        .unwrap();
    store.reopen();
}

async fn gauges(store: &Opened) -> Vec<GaugeRecord> {
    store.handle.read(|tx| tx.gauge_states()).await.unwrap()
}

fn alerting() -> GaugeState {
    GaugeState::Alerting {
        since: at(10),
        notified_at: at(70),
    }
}

#[tokio::test]
async fn a_store_that_never_watched_anything_has_no_records() {
    assert!(gauges(&opened()).await.is_empty());
}

#[tokio::test]
async fn a_record_with_every_pair_of_level_states_and_every_probe_state_reads_back_as_written() {
    let mut store = opened();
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
        written.push(leveled(&gauge, LadderState::new(warning, critical), probe));
    }
    assert_eq!(written.len(), 9);
    put_gauges(&mut store, written.clone()).await;
    assert_eq!(gauges(&store).await, written);
}

#[tokio::test]
async fn the_subject_and_the_time_of_the_last_read_come_back_as_written() {
    let mut store = opened();
    let never_read = GaugeRecord::new(gauge_subject(&main_disk()));
    let read = gauge_record(&GaugeId::Swap, GaugeState::Normal, ProbeState::Readable);
    let memory = GaugeRecord {
        read_at: None,
        ..GaugeRecord::new(GaugeSubject::Memory)
    };
    put_gauges(
        &mut store,
        vec![never_read.clone(), memory.clone(), read.clone()],
    )
    .await;
    assert_eq!(gauges(&store).await, vec![never_read, memory, read]);
}

#[tokio::test]
async fn two_disks_are_two_records_with_a_path_each_and_deleting_one_leaves_the_other() {
    let mut store = opened();
    let main = gauge_record(&main_disk(), alerting(), ProbeState::Readable);
    let added = leveled(
        &data_disk(),
        LadderState::new(GaugeState::Pending { since: at(30) }, alerting()),
        ProbeState::Readable,
    );
    put_gauges(&mut store, vec![added.clone(), main.clone()]).await;
    let read = gauges(&store).await;
    assert_eq!(read, vec![main.clone(), added]);
    assert_ne!(read[0].subject, read[1].subject);
    store
        .handle
        .write(|tx| {
            tx.delete_gauge_state(&data_disk())?;
            tx.delete_gauge_state(&GaugeId::Memory)
        })
        .await
        .unwrap();
    store.reopen();
    assert_eq!(gauges(&store).await, vec![main]);
}

#[tokio::test]
async fn a_group_of_processes_keeps_the_mark_of_its_selection_as_its_subject() {
    let mut store = opened();
    let group = gauge_record(&java(), alerting(), ProbeState::Readable);
    let other = GaugeId::Processes(GroupName::new("other").unwrap());
    let apart = gauge_record(
        &other,
        GaugeState::Normal,
        ProbeState::Failing { since: at(20) },
    );
    put_gauges(&mut store, vec![apart.clone(), group.clone()]).await;
    assert_eq!(gauges(&store).await, vec![group.clone(), apart]);
    let changed = GaugeSubject::Processes {
        name: GroupName::new("java").unwrap(),
        selection: SelectionMark::from_stored("another".into()),
    };
    assert_ne!(group.subject, changed);
}

#[tokio::test]
async fn storing_a_record_again_replaces_the_record_of_that_thing() {
    let mut store = opened();
    put_gauges(
        &mut store,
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
    let later = gauge_record(
        &main_disk(),
        alerting(),
        ProbeState::Failing { since: at(80) },
    );
    put_gauges(&mut store, vec![later.clone()]).await;
    assert_eq!(gauges(&store).await, vec![later]);
}

#[tokio::test]
async fn the_records_come_back_in_the_order_of_the_kinds_and_then_the_names_whatever_the_order_written()
 {
    let mut store = opened();
    let normal = |gauge| gauge_record(&gauge, GaugeState::Normal, ProbeState::Readable);
    let named = |text: &str| GaugeId::Disk(DiskSlot::Named(DiskName::new(text).unwrap()));
    put_gauges(
        &mut store,
        vec![
            normal(GaugeId::Swap),
            normal(named("b")),
            normal(GaugeId::Memory),
            normal(named("a")),
            normal(main_disk()),
        ],
    )
    .await;
    let names: Vec<String> = gauges(&store).await.iter().map(|r| r.id().name()).collect();
    assert_eq!(names, ["disk", "disk:a", "disk:b", "memory", "swap"]);
}

#[tokio::test]
async fn a_failed_write_keeps_neither_the_record_nor_the_event() {
    let mut store = opened();
    let result = store
        .handle
        .write(|tx| {
            tx.put_gauge_state(&gauge_record(
                &main_disk(),
                GaugeState::Pending { since: at(1) },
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
    store.reopen();
    assert!(gauges(&store).await.is_empty());
    let watch = store
        .handle
        .read(|tx| tx.watch_events_after(crate::domain::watch::Seq::ZERO, 10))
        .await
        .unwrap();
    assert!(watch.is_empty());
}

#[tokio::test]
async fn a_record_of_a_group_without_a_mark_or_of_memory_with_one_is_corrupt() {
    for (gauge, value) in [
        ("processes:java", serde_json::Value::Null),
        ("memory", serde_json::json!("text")),
    ] {
        let mut store = opened();
        put_gauges(
            &mut store,
            vec![
                gauge_record(&java(), GaugeState::Normal, ProbeState::Readable),
                gauge_record(&GaugeId::Memory, GaugeState::Normal, ProbeState::Readable),
            ],
        )
        .await;
        edit_state(&store.state_file(), |state| {
            let entries = state["gauges"].as_array_mut().unwrap();
            let entry = entries
                .iter_mut()
                .find(|entry| entry["gauge"]["gauge"] == serde_json::json!(gauge))
                .unwrap();
            entry["gauge"]["subject"] = value;
        })
        .await;
        assert!(refused(&store), "{gauge}");
    }
}

// --- the runs of the reactions and the schedules ---------------------------

fn key(program: &str) -> ReactionKey {
    ReactionKey::of(
        &first(main_disk()),
        &CommandLine::new(program, vec!["--now".into()]),
    )
}

fn waiting(kind: SkipKind, secs: i64) -> Option<Waiting> {
    Some(Waiting {
        kind,
        since: at(secs),
    })
}

async fn put_run(store: &mut Opened, key: ReactionKey, record: ReactionRecord) {
    store
        .handle
        .write(move |tx| tx.put_reaction_run(&key, &record))
        .await
        .unwrap();
    store.reopen();
}

#[tokio::test]
async fn a_store_that_ran_nothing_under_terms_has_no_record() {
    let store = opened();
    let read_key = key("free");
    let (one, all) = store
        .handle
        .read(move |tx| Ok((tx.reaction_run(&read_key)?, tx.reaction_runs()?)))
        .await
        .unwrap();
    assert_eq!(one, None);
    assert!(all.is_empty());
}

#[tokio::test]
async fn a_reaction_record_in_every_shape_reads_back_as_written() {
    let records = [
        ReactionRecord::default(),
        ReactionRecord {
            last_attempt_at: Some(at(10)),
            waiting: None,
        },
        ReactionRecord {
            last_attempt_at: None,
            waiting: waiting(SkipKind::Leases, 20),
        },
    ]
    .into_iter()
    .chain(SkipKind::ALL.iter().map(|kind| ReactionRecord {
        last_attempt_at: Some(at(30)),
        waiting: waiting(*kind, 40),
    }));
    for written in records {
        let mut store = opened();
        put_run(&mut store, key("free"), written).await;
        let read_key = key("free");
        let read = store
            .handle
            .read(move |tx| tx.reaction_run(&read_key))
            .await
            .unwrap();
        assert_eq!(read, Some(written));
    }
}

#[tokio::test]
async fn a_reaction_record_is_replaced_by_its_name_and_the_others_are_left_alone() {
    let mut store = opened();
    let first_run = ReactionRecord {
        last_attempt_at: Some(at(1)),
        waiting: waiting(SkipKind::TooSoon, 2),
    };
    let second = ReactionRecord {
        last_attempt_at: Some(at(3)),
        waiting: None,
    };
    let other = ReactionRecord {
        last_attempt_at: Some(at(9)),
        waiting: None,
    };
    put_run(&mut store, key("free"), first_run).await;
    put_run(&mut store, key("other"), other).await;
    put_run(&mut store, key("free"), second).await;
    let all = store.handle.read(|tx| tx.reaction_runs()).await.unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.contains(&(key("free"), second)));
    assert!(all.contains(&(key("other"), other)));
}

#[tokio::test]
async fn a_reaction_record_with_a_reason_and_no_time_or_a_reason_that_is_no_kind_is_corrupt() {
    use serde_json::{Value, json};
    let cases: [(Value, Value, &str); 3] = [
        (json!("leases"), Value::Null, "a reason without a time"),
        (Value::Null, json!(5), "a time without a reason"),
        (json!("not_a_reason"), json!(5), "a name that is no kind"),
    ];
    for (reason, since, what) in cases {
        let mut store = opened();
        put_run(&mut store, key("free"), ReactionRecord::default()).await;
        edit_state(&store.state_file(), |state| {
            state["reaction_runs"][0]["waiting_reason"] = reason;
            state["reaction_runs"][0]["waiting_since"] = since;
        })
        .await;
        assert!(refused(&store), "{what}");
    }
}

fn schedule(text: &str) -> ScheduleName {
    ScheduleName::new(text).unwrap()
}

async fn put_schedule(store: &mut Opened, who: &str, secs: i64) {
    let who = schedule(who);
    store
        .handle
        .write(move |tx| tx.put_schedule(&who, at(secs)))
        .await
        .unwrap();
    store.reopen();
}

#[tokio::test]
async fn a_store_that_saw_no_schedule_has_none() {
    let store = opened();
    assert!(
        store
            .handle
            .read(|tx| tx.schedules())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn the_schedules_read_back_in_the_order_of_their_names_with_the_time_each_was_seen() {
    let mut store = opened();
    put_schedule(&mut store, "nightly", 20).await;
    put_schedule(&mut store, "free-disk", 10).await;
    put_schedule(&mut store, "a b", 30).await;
    let all = store.handle.read(|tx| tx.schedules()).await.unwrap();
    assert_eq!(
        all,
        [
            (schedule("a b"), at(30)),
            (schedule("free-disk"), at(10)),
            (schedule("nightly"), at(20)),
        ]
    );
}

#[tokio::test]
async fn a_schedule_that_is_seen_again_keeps_the_time_it_was_first_seen_at() {
    let mut store = opened();
    put_schedule(&mut store, "free-disk", 10).await;
    put_schedule(&mut store, "free-disk", 99).await;
    let all = store.handle.read(|tx| tx.schedules()).await.unwrap();
    assert_eq!(all, [(schedule("free-disk"), at(10))]);
}

#[tokio::test]
async fn a_schedule_record_whose_name_is_no_schedule_name_is_corrupt() {
    let mut store = opened();
    put_schedule(&mut store, "free-disk", 10).await;
    edit_state(&store.state_file(), |state| {
        state["schedules"][0]["name"] = serde_json::json!("a:b");
    })
    .await;
    assert!(refused(&store));
}

// --- the census -----------------------------------------------------------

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
                size: Size::Got(Bytes::new(8 << 30)),
                within: Some(dir("/home")),
            },
            HeldSize {
                holding: holding("docker"),
                size: Size::Failed,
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

async fn put_census(store: &mut Opened, snap: Snapshot, rep: Reported, warn: Warnings) {
    store
        .handle
        .write(move |tx| tx.put_census(&snap, &rep, &warn))
        .await
        .unwrap();
    store.reopen();
}

async fn census(store: &Opened) -> CensusState {
    store.handle.read(|tx| tx.census_state()).await.unwrap()
}

#[tokio::test]
async fn before_the_first_census_nothing_is_kept() {
    assert_eq!(census(&opened()).await, CensusState::default());
}

#[tokio::test]
async fn a_snapshot_the_directories_reported_and_the_warnings_read_back_as_written() {
    let mut store = opened();
    put_census(&mut store, snapshot(), reported(), warnings()).await;
    let read = census(&store).await;
    assert_eq!(read.last, Some(kept(&snapshot())));
    assert_eq!(read.reported, reported());
    assert_eq!(read.warnings, warnings());
}

#[tokio::test]
async fn the_next_census_replaces_the_last_and_does_not_add_to_it() {
    let mut store = opened();
    put_census(&mut store, snapshot(), reported(), warnings()).await;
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
    let new_reported = Reported::from_entries([(dir("/new"), Bytes::new(7))]);
    put_census(
        &mut store,
        next.clone(),
        new_reported.clone(),
        Warnings::default(),
    )
    .await;
    let read = census(&store).await;
    assert_eq!(read.last, Some(next));
    assert_eq!(read.reported, new_reported);
    assert_eq!(read.warnings, Warnings::default());
}

#[tokio::test]
async fn a_failed_write_leaves_the_census_as_it_was() {
    let mut store = opened();
    put_census(&mut store, snapshot(), reported(), warnings()).await;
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
            Err(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(census(&store).await.last, Some(kept(&snapshot())));
    store.reopen();
    assert_eq!(census(&store).await.last, Some(kept(&snapshot())));
}

#[tokio::test]
async fn a_size_too_large_to_keep_is_refused_and_nothing_is_stored() {
    let mut store = opened();
    let huge = Snapshot {
        top: vec![TopDir {
            dir: dir("/huge"),
            size: Bytes::new(u64::MAX),
            placement: Placement::Outside,
            parent: None,
        }],
        ..snapshot()
    };
    let refused_write = store
        .handle
        .write(move |tx| tx.put_census(&huge, &Reported::default(), &Warnings::default()))
        .await;
    assert!(refused_write.is_err(), "{refused_write:?}");
    assert_eq!(census(&store).await, CensusState::default());
    store.reopen();
    assert_eq!(census(&store).await, CensusState::default());
}

#[tokio::test]
async fn a_census_record_that_no_census_could_have_written_is_corrupt() {
    use serde_json::{Value, json};
    let cases: [(&str, Value, &str); 4] = [
        ("placement", json!("beside"), "a placement no directory has"),
        ("placement", json!("held"), "held by no holding"),
        ("holding", json!("claude"), "outside and held at once"),
        ("dir", json!(""), "a directory with no name"),
    ];
    for (field, value, what) in cases {
        let mut store = opened();
        put_census(&mut store, snapshot(), reported(), warnings()).await;
        edit_state(&store.state_file(), |state| {
            state["census"]["dirs"][0][field] = value;
        })
        .await;
        assert!(refused(&store), "{what}");
    }
    let mut store = opened();
    put_census(&mut store, snapshot(), reported(), warnings()).await;
    edit_state(&store.state_file(), |state| {
        state["census"]["withheld"][0][1] = json!("because");
    })
    .await;
    assert!(refused(&store), "a reason the census never gave");
}

// --- the holds for a cleaning (memory only) -------------------------------

fn holder() -> ProcessIdentity {
    ProcessIdentity::new(77, at(1))
}

/// A hold of `target` from `began` to `until`, as the queue makes it.
fn cleaning(target: &str, began: i64, until: i64) -> Cleaning {
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let group = WorkspaceGroup::new(WorkspaceKey::new(target).unwrap(), []);
    let held = queue.hold_for_cleaning(
        group,
        OwnerName::new("lanectl-daemon").unwrap(),
        holder(),
        at(began),
        at(until),
    );
    match held {
        HoldDecision::Held(cleaning) => cleaning,
        other => panic!("{other:?}"),
    }
}

async fn cleanings(store: &Opened) -> Vec<Cleaning> {
    store.handle.read(|tx| tx.cleanings()).await.unwrap()
}

#[tokio::test]
async fn holds_read_back_as_written_in_order_of_their_target_and_are_not_written_to_the_files() {
    let mut store = opened();
    assert!(cleanings(&store).await.is_empty());
    let (b, a) = (cleaning("/w/b", 1, 100), cleaning("/w/a", 2, 200));
    let to_write = [b.clone(), a.clone()];
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|c| tx.put_cleaning(c)))
        .await
        .unwrap();
    assert_eq!(cleanings(&store).await, [a, b]);
    store.reopen();
    assert!(
        cleanings(&store).await.is_empty(),
        "a hold never outlives its daemon"
    );
}

#[tokio::test]
async fn putting_a_hold_of_a_target_replaces_the_one_that_was_there() {
    let store = opened();
    let (old, new) = (cleaning("/w/a", 1, 100), cleaning("/w/a", 5, 500));
    let to_write = [old, new.clone()];
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|c| tx.put_cleaning(c)))
        .await
        .unwrap();
    assert_eq!(cleanings(&store).await, [new]);
}

#[tokio::test]
async fn deleting_a_hold_removes_only_that_target_and_a_missing_one_is_no_error() {
    let store = opened();
    let (a, b) = (cleaning("/w/a", 1, 100), cleaning("/w/b", 1, 100));
    let to_write = [a, b.clone()];
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|c| tx.put_cleaning(c)))
        .await
        .unwrap();
    store
        .handle
        .write(|tx| {
            tx.delete_cleaning(&WorkspaceKey::new("/w/a").unwrap())?;
            tx.delete_cleaning(&WorkspaceKey::new("/w/none").unwrap())
        })
        .await
        .unwrap();
    assert_eq!(cleanings(&store).await, [b]);
}

#[tokio::test]
async fn a_hold_is_kept_by_a_write_only_if_the_write_succeeds() {
    let store = opened();
    let a = cleaning("/w/a", 1, 100);
    let failed: Result<(), StoreError> = store
        .handle
        .write(move |tx| {
            tx.put_cleaning(&a)?;
            Err(StoreError::Query("planted by the test".into()))
        })
        .await;
    assert!(failed.is_err());
    assert!(cleanings(&store).await.is_empty());
}
