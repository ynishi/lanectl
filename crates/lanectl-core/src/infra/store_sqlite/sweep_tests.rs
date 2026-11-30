//! What a cleaning keeps in the store for a sweep: the one hold of every known
//! workspace (in the table of holds, with no change to it) and how each sweep
//! ended or why it did not run.

use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::Store;
use crate::domain::cleanup::{StopCause, SweepSkip, SweepSkipKind, ToolEnd};
use crate::domain::ids::{OwnerName, SweepName, WorkspaceKey};
use crate::domain::job::SpawnFailure;
use crate::domain::owner::ProcessIdentity;
use crate::domain::queue::{AllHold, InUse, Queue};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn sweep(raw: &str) -> SweepName {
    SweepName::new(raw).unwrap()
}

fn ran(at_secs: i64, end: ToolEnd) -> WatchEvent {
    WatchEvent::SweepRan {
        at: at(at_secs),
        name: sweep("caches"),
        end,
    }
}

fn skipped(at_secs: i64, why: SweepSkip) -> WatchEvent {
    WatchEvent::SweepSkipped {
        at: at(at_secs),
        name: sweep("caches"),
        why,
    }
}

/// Every kind of reason that is recorded, with what each carries.
fn recorded() -> Vec<SweepSkip> {
    vec![
        SweepSkip::DiscoveryIncomplete,
        SweepSkip::OtherVolume,
        SweepSkip::VolumeUnknown,
        SweepSkip::OwnProcessUnreadable,
        SweepSkip::InUse(InUse::Leased),
        SweepSkip::InUse(InUse::Waiting),
        SweepSkip::InUse(InUse::AlreadyHeld),
        SweepSkip::BuildsRunning(3),
        SweepSkip::BuildsUnknown,
        SweepSkip::Stopped(StopCause::Budget),
        SweepSkip::Stopped(StopCause::Cancelled),
    ]
}

#[test]
fn every_reason_that_is_recorded_has_a_kind_the_events_below_cover() {
    let kinds: Vec<_> = recorded().iter().map(SweepSkip::kind).collect();
    for kind in SweepSkipKind::ALL {
        assert!(
            kind == SweepSkipKind::ModeOff || kinds.contains(&kind),
            "{kind:?} is not covered"
        );
    }
}

#[tokio::test]
async fn how_a_sweep_ended_and_why_it_did_not_run_read_back_as_written() {
    let store = opened(BUSY).await;
    let mut written = vec![
        ran(1, ToolEnd::Exited(0)),
        ran(2, ToolEnd::Exited(3)),
        ran(3, ToolEnd::Stopped(StopCause::Budget)),
        ran(4, ToolEnd::Stopped(StopCause::Cancelled)),
        ran(5, ToolEnd::NotStarted(SpawnFailure::NotFound)),
        ran(6, ToolEnd::DirectoryGone),
        ran(7, ToolEnd::EndUnknown),
    ];
    written.extend(
        recorded()
            .into_iter()
            .zip(10..)
            .map(|(why, secs)| skipped(secs, why)),
    );
    let to_write = written.clone();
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
    assert_eq!(read, written);
    store.driver.shutdown().await.unwrap();
}

#[test]
fn a_skip_is_written_with_the_name_of_its_kind_and_only_what_it_carries() {
    let row = |why| watch_row::WatchRow::from_event(&skipped(1, why)).unwrap();
    assert_eq!(row(SweepSkip::BuildsUnknown).kind, "sweep_skipped");
    assert_eq!(
        row(SweepSkip::BuildsUnknown).detail.unwrap(),
        r#"{"sweep":"caches","why":"builds_unknown"}"#
    );
    assert_eq!(
        row(SweepSkip::BuildsRunning(2)).detail.unwrap(),
        r#"{"sweep":"caches","why":"builds_running","builds":2}"#
    );
    assert_eq!(
        row(SweepSkip::InUse(InUse::Waiting)).detail.unwrap(),
        r#"{"sweep":"caches","why":"in_use","in_use":"waiting"}"#
    );
    assert_eq!(
        row(SweepSkip::Stopped(StopCause::Cancelled))
            .detail
            .unwrap(),
        r#"{"sweep":"caches","why":"stopped","cause":"cancelled"}"#
    );
    assert_eq!(
        watch_row::WatchRow::from_event(&ran(1, ToolEnd::Exited(0)))
            .unwrap()
            .kind,
        "sweep_ran"
    );
}

#[test]
fn a_mode_that_is_off_has_no_row_because_it_is_not_recorded() {
    assert!(watch_row::WatchRow::from_event(&skipped(1, SweepSkip::ModeOff)).is_err());
}

#[tokio::test]
async fn the_one_hold_of_every_workspace_is_one_row_that_reads_back_whole() {
    let store = opened(BUSY).await;
    let mut queue = Queue::new(Vec::new(), Vec::new(), Vec::new()).unwrap();
    let all: Vec<WorkspaceKey> = ["/w/b", "/w/a/inner", "/w/a", "/w/c"]
        .iter()
        .map(|raw| WorkspaceKey::new(*raw).unwrap())
        .collect();
    let AllHold::AllHeld(holds) = queue.hold_all(
        &all,
        OwnerName::new("lanectl-clean").unwrap(),
        ProcessIdentity::new(11, at(1)),
        at(10),
        at(100),
    ) else {
        panic!("not held");
    };
    let to_write = holds.clone();
    store
        .handle
        .write(move |tx| to_write.iter().try_for_each(|hold| tx.put_cleaning(hold)))
        .await
        .unwrap();
    let rows: i64 = raw(&store.db())
        .query_row("SELECT count(*) FROM cleanings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    let read = store.handle.read(|tx| tx.cleanings()).await.unwrap();
    assert_eq!(read, holds);
    let members: Vec<_> = read[0].group().members().map(|k| k.as_str()).collect();
    assert_eq!(members, ["/w/a", "/w/a/inner", "/w/b", "/w/c"]);
    let target = read[0].target().clone();
    store
        .handle
        .write(move |tx| tx.delete_cleaning(&target))
        .await
        .unwrap();
    assert!(
        store
            .handle
            .read(|tx| tx.cleanings())
            .await
            .unwrap()
            .is_empty()
    );
    store.driver.shutdown().await.unwrap();
}
