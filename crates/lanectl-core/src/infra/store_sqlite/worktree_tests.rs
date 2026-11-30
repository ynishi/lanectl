//! The records of the removal of worktrees in the store: the event of a
//! removal, and the `project` a time limit's record names only when there is
//! one, so what is stored for every other reaction is what it was.

use super::test_fixtures::{at, opened, raw};
use super::watch_row;
use crate::app::ports::Store;
use crate::domain::health::{ReactionOwner, ReactionWhat, ScheduleName};
use crate::domain::job::CommandLine;
use crate::domain::time::Span;
use crate::domain::watch::WatchEvent;
use crate::domain::worktree::{BranchName, ProjectName};

const BUSY: Span = Span::from_secs(5);

fn project(raw: &str) -> ProjectName {
    ProjectName::new(raw).unwrap()
}

fn schedule_owner() -> ReactionOwner {
    ReactionOwner::Schedule(ScheduleName::new("trees").unwrap())
}

async fn stored(events: Vec<WatchEvent>) -> Vec<(i64, String, Option<String>)> {
    let store = opened(BUSY).await;
    store
        .handle
        .write(move |tx| {
            events
                .iter()
                .try_for_each(|e| tx.append_watch_event(e).map(drop))
        })
        .await
        .unwrap();
    let conn = raw(&store.db());
    let mut statement = conn
        .prepare("SELECT at, kind, detail FROM watch_events ORDER BY seq")
        .unwrap();
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(statement);
    drop(conn);
    store.driver.shutdown().await.unwrap();
    rows
}

fn read_back(rows: &[(i64, String, Option<String>)]) -> Vec<WatchEvent> {
    rows.iter()
        .map(|(at, kind, detail)| {
            watch_row::read::event_with_detail(*at, kind, detail.as_deref()).unwrap()
        })
        .collect()
}

#[tokio::test]
async fn a_removed_worktree_reads_back_with_its_project_path_and_branch() {
    let events = vec![
        WatchEvent::WorktreeRemoved {
            at: at(1),
            project: project("webapp"),
            path: "/work/trees/a".to_owned(),
            branch: Some(BranchName::new("feat/a").unwrap()),
        },
        WatchEvent::WorktreeRemoved {
            at: at(2),
            project: project("webapp"),
            path: "/work/trees/detached".to_owned(),
            branch: None,
        },
    ];
    let rows = stored(events.clone()).await;

    assert_eq!(read_back(&rows), events);
    let details: Vec<(&str, &str)> = rows
        .iter()
        .map(|(_, kind, detail)| (kind.as_str(), detail.as_deref().unwrap()))
        .collect();
    assert_eq!(
        details,
        [
            (
                "worktree_removed",
                r#"{"project":"webapp","path":"/work/trees/a","branch":"feat/a"}"#
            ),
            (
                "worktree_removed",
                r#"{"project":"webapp","path":"/work/trees/detached"}"#
            ),
        ]
    );
}

#[tokio::test]
async fn a_time_limit_names_its_project_only_when_it_has_one_and_other_text_is_unchanged() {
    let command = CommandLine::new("free", vec!["-x".into()]);
    let events = vec![
        WatchEvent::ReactionTimedOut {
            at: at(1),
            owner: schedule_owner(),
            what: ReactionWhat::Worktrees(Some(project("webapp"))),
        },
        WatchEvent::ReactionTimedOut {
            at: at(2),
            owner: schedule_owner(),
            what: ReactionWhat::Worktrees(None),
        },
        WatchEvent::ReactionTimedOut {
            at: at(3),
            owner: schedule_owner(),
            what: ReactionWhat::Clean,
        },
        WatchEvent::ReactionTimedOut {
            at: at(4),
            owner: schedule_owner(),
            what: ReactionWhat::Command(command),
        },
    ];
    let rows = stored(events.clone()).await;

    assert_eq!(read_back(&rows), events);
    let details: Vec<&str> = rows
        .iter()
        .map(|(_, _, detail)| detail.as_deref().unwrap())
        .collect();
    assert_eq!(
        details,
        [
            r#"{"schedule":"trees","do":"worktrees","project":"webapp"}"#,
            r#"{"schedule":"trees","do":"worktrees"}"#,
            r#"{"schedule":"trees","do":"clean"}"#,
            r#"{"schedule":"trees","do":"command","program":"free","args":["-x"]}"#,
        ],
        "the text of the other reactions is what it was before projects"
    );
}

#[test]
fn a_document_that_names_a_project_of_a_command_or_a_bad_project_is_refused() {
    let refused = |detail: &str| {
        watch_row::read::event_with_detail(1, "reaction_timed_out", Some(detail)).is_err()
    };
    assert!(refused(
        r#"{"schedule":"a","do":"clean","project":"webapp"}"#
    ));
    assert!(refused(
        r#"{"schedule":"a","do":"worktrees","project":"not valid"}"#
    ));
    assert!(
        watch_row::read::event_with_detail(
            1,
            "worktree_removed",
            Some(r#"{"project":"a b","path":"/x"}"#)
        )
        .is_err()
    );
}
