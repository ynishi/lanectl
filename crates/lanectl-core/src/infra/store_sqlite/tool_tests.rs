//! What a cleaning with a tool keeps in the record: how each run of a tool
//! ended (a directory that was gone included), a workspace whose work was cut
//! short, and one whose means could not be told. A tool that was not run
//! because a boundary is in its place is said at every run, and is not kept.

use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::Store;
use crate::domain::cleanup::{Kept, PlaceDir, StopCause, ToolEnd, ToolProgram};
use crate::domain::ids::WorkspaceKey;
use crate::domain::job::{SpawnFailure, TerminationSignal};
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;

const BUSY: Span = Span::from_secs(5);

fn ran(at_secs: i64, place: &str, end: ToolEnd) -> WatchEvent {
    WatchEvent::CleanToolRan {
        at: at(at_secs),
        workspace: WorkspaceKey::new("/w/a").unwrap(),
        place: PlaceDir::new(place).unwrap(),
        program: ToolProgram::new("/opt/tools/bin/cleaner").unwrap(),
        end,
    }
}

fn events() -> Vec<WatchEvent> {
    let stopped = |cause| ToolEnd::Stopped(cause);
    vec![
        ran(1, "", ToolEnd::Exited(0)),
        ran(2, "web", ToolEnd::Exited(3)),
        ran(3, "", ToolEnd::Signaled(TerminationSignal::new(9).unwrap())),
        ran(4, "", stopped(StopCause::Budget)),
        ran(5, "", stopped(StopCause::Cancelled)),
        ran(6, "", ToolEnd::NotStarted(SpawnFailure::NotFound)),
        ran(7, "", ToolEnd::NotStarted(SpawnFailure::NotExecutable)),
        ran(8, "", ToolEnd::NotStarted(SpawnFailure::Other)),
        ran(9, "", ToolEnd::EndUnknown),
        ran(10, "web", ToolEnd::DirectoryGone),
        WatchEvent::ArtifactKept {
            at: at(10),
            workspace: WorkspaceKey::new("/w/a").unwrap(),
            reason: Kept::Stopped(StopCause::Budget),
        },
        WatchEvent::ArtifactKept {
            at: at(11),
            workspace: WorkspaceKey::new("/w/a").unwrap(),
            reason: Kept::Stopped(StopCause::Cancelled),
        },
        WatchEvent::ArtifactKept {
            at: at(12),
            workspace: WorkspaceKey::new("/w/a").unwrap(),
            reason: Kept::MeansUnknown,
        },
    ]
}

#[tokio::test]
async fn the_runs_of_a_tool_and_a_cut_short_workspace_read_back_as_written() {
    let store = opened(BUSY).await;
    let written = events();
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

#[tokio::test]
async fn the_place_of_the_workspace_itself_is_left_out_of_the_document() {
    let row = watch_row::WatchRow::from_event(&ran(1, "", ToolEnd::Exited(0))).unwrap();
    assert_eq!(row.kind, "clean_tool_ran");
    let detail = row.detail.unwrap();
    assert!(!detail.contains("place"), "{detail}");
    let below = watch_row::WatchRow::from_event(&ran(1, "web", ToolEnd::Exited(0))).unwrap();
    assert!(below.detail.unwrap().contains("\"place\":\"web\""));
}

#[tokio::test]
async fn a_tool_that_was_not_run_for_a_boundary_has_no_row() {
    let event = WatchEvent::ArtifactKept {
        at: at(1),
        workspace: WorkspaceKey::new("/w/a").unwrap(),
        reason: Kept::ToolWouldReach {
            place: PlaceDir::root(),
        },
    };
    assert!(
        watch_row::WatchRow::from_event(&event).is_err(),
        "it is reported and not recorded: `Kept::is_recorded` keeps it out before a row is made"
    );
}
