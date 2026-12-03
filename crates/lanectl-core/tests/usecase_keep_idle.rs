//! The keep round of the daemon: an idle keep whose place went unused for its
//! span is removed with an event that says it lapsed; work of lanectl in a
//! workspace it covers (a job, a lease) moves the lapse later; a relation that
//! could not be told keeps it; the keeps of the settings and the keeps that
//! end at a time or never are not touched.
//!
//! Every relation of a keep to a workspace is planted in a scripted inspector
//! (one that is not planted is `Apart`); nothing touches a file system.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

#[allow(
    dead_code,
    unused_imports,
    reason = "each test crate uses a different part of the shared fakes"
)]
mod common;

use std::path::PathBuf;

use common::{ChildScript, EARLIER, Harness, START, owner, run_request, secs, settings};
use lanectl_core::app::KeepRequest;
use lanectl_core::domain::cleanup::{DeclaredKeep, KeepEnd, KeepPath, KeepRelation};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::watch::WatchEvent;

const A: &str = "/work/a";
const B: &str = "/work/b";
/// The workspace the scripted inspector gives a request that names none.
const MAIN: &str = "/work/main";

fn path(raw: &str) -> KeepPath {
    KeepPath::new(raw).unwrap()
}

async fn declare(h: &Harness, raw: &str, end: KeepEnd) -> DeclaredKeep {
    let request = KeepRequest {
        path: PathBuf::from(raw),
        owner: owner("alpha"),
        end,
    };
    h.app.keep(request).await.unwrap().keep
}

/// A keep on `raw` that lapses after `idle` seconds unused.
async fn declare_idle(h: &Harness, raw: &str, idle: u64) -> DeclaredKeep {
    declare(h, raw, KeepEnd::Idle(secs(idle))).await
}

/// A `run` of `cargo build` in `workspace` that ends at once.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
}

fn rest(h: &Harness, seconds: u64) {
    h.clock.advance(secs(seconds));
}

fn unkept_events(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::WorkspaceUnkept { .. }))
        .collect()
}

fn now(h: &Harness) -> Timestamp {
    use lanectl_core::app::ports::Clock as _;
    h.clock.now()
}

#[tokio::test]
async fn an_idle_keep_whose_place_was_not_used_is_removed_with_an_event_that_says_it_lapsed() {
    let h = Harness::new();
    let keep = declare_idle(&h, A, 60).await;
    rest(&h, 59);
    assert!(h.app.keep_round().await.unwrap().is_empty(), "not yet");
    assert_eq!(h.store.keeps(), std::slice::from_ref(&keep));

    rest(&h, 1);
    let removed = h.app.keep_round().await.unwrap();

    assert_eq!(removed, std::slice::from_ref(&keep));
    assert!(h.store.keeps().is_empty());
    assert_eq!(
        unkept_events(&h),
        [WatchEvent::WorkspaceUnkept {
            at: START.saturating_add(secs(60)),
            path: path(A),
            by: owner("alpha"),
            lapsed: Some(secs(60)),
        }]
    );
    // Nothing is left to remove the next round.
    assert!(h.app.keep_round().await.unwrap().is_empty());
    assert_eq!(unkept_events(&h).len(), 1);
}

#[tokio::test]
async fn a_job_in_a_workspace_the_keep_covers_moves_the_lapse_and_one_elsewhere_does_not() {
    let h = Harness::new();
    let covering = declare_idle(&h, A, 60).await;
    let apart = declare_idle(&h, B, 60).await;
    rest(&h, 50);
    ran_in(&h, A, 4001).await;
    let used = now(&h);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    rest(&h, 30);

    // The keep on B is apart from A: the job there is no use of it.
    let removed = h.app.keep_round().await.unwrap();
    assert_eq!(removed, std::slice::from_ref(&apart));
    assert_eq!(h.store.keeps(), std::slice::from_ref(&covering));

    // The one on A lapses 60 s after the job's last time.
    h.clock
        .advance(used.saturating_add(secs(60)).since(now(&h)));
    let removed = h.app.keep_round().await.unwrap();
    assert_eq!(removed, std::slice::from_ref(&covering));
    assert!(h.store.keeps().is_empty());
}

#[tokio::test]
async fn a_lease_held_in_a_workspace_the_keep_covers_is_a_use_until_its_last_beat() {
    let h = Harness::new();
    let keep = declare_idle(&h, MAIN, 60).await;
    h.workspaces
        .plant_keep_relation(MAIN, MAIN, KeepRelation::Covers);
    let lease = h.occupy("agent", 3600).await;
    rest(&h, 50);
    h.app.heartbeat(lease).await.unwrap();
    let beat = now(&h);
    rest(&h, 30);

    assert!(h.app.keep_round().await.unwrap().is_empty());
    assert_eq!(h.store.keeps(), std::slice::from_ref(&keep));

    h.clock
        .advance(beat.saturating_add(secs(60)).since(now(&h)));
    assert_eq!(
        h.app.keep_round().await.unwrap(),
        std::slice::from_ref(&keep)
    );
}

#[tokio::test]
async fn a_keep_whose_relation_to_a_used_workspace_could_not_be_told_stays() {
    let h = Harness::new();
    let keep = declare_idle(&h, A, 60).await;
    ran_in(&h, B, 4001).await;
    h.workspaces
        .plant_keep_relation(B, A, KeepRelation::Unknown);
    rest(&h, 100_000);

    assert!(h.app.keep_round().await.unwrap().is_empty());
    assert_eq!(h.store.keeps(), std::slice::from_ref(&keep));
    assert!(unkept_events(&h).is_empty());
}

#[tokio::test]
async fn declaring_an_idle_keep_again_starts_its_count_again() {
    let h = Harness::new();
    declare_idle(&h, A, 60).await;
    rest(&h, 50);
    let renewed = declare_idle(&h, A, 60).await;
    rest(&h, 30);

    assert!(h.app.keep_round().await.unwrap().is_empty());
    assert_eq!(h.store.keeps(), std::slice::from_ref(&renewed));

    rest(&h, 30);
    assert_eq!(
        h.app.keep_round().await.unwrap(),
        std::slice::from_ref(&renewed)
    );
}

#[tokio::test]
async fn a_keep_that_ends_at_a_time_or_never_and_a_keep_of_the_settings_are_not_touched() {
    let h = Harness::with_settings(settings(|args| {
        args.cleanup.keep = Some(vec![PathBuf::from(B)]);
    }));
    let fixed = declare(&h, A, KeepEnd::At(START.saturating_add(secs(10)))).await;
    let endless = declare(&h, B, KeepEnd::Never).await;
    rest(&h, 100_000);

    assert!(h.app.keep_round().await.unwrap().is_empty());
    let mut left = h.store.keeps();
    left.sort_by_key(|keep| keep.path.clone());
    assert_eq!(left, [fixed, endless]);
    assert!(unkept_events(&h).is_empty());
    assert!(
        h.workspaces.keep_questions().is_empty(),
        "nothing is asked when no keep idles"
    );
}

#[tokio::test]
async fn a_keep_whose_idle_span_is_zero_is_refused_and_nothing_is_written() {
    let h = Harness::new();
    let refused = h
        .app
        .keep(KeepRequest {
            path: PathBuf::from(A),
            owner: owner("alpha"),
            end: KeepEnd::Idle(secs(0)),
        })
        .await;
    assert!(
        matches!(refused, Err(lanectl_core::app::KeepError::NoIdle)),
        "{refused:?}"
    );
    assert!(h.store.keeps().is_empty());
    assert!(h.store.watch_events().is_empty());
}
