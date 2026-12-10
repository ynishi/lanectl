//! `remove_worktrees`: what it removes, what it keeps and says why, how it
//! holds a worktree in the queue while it works (a preview in a dry run), what
//! it does when something could not be read, and how a schedule and the
//! cancel run it.
//!
//! Every repository here is planted in a scripted worktrees port; nothing
//! touches git or a file system.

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

use common::worktrees::{ignored_entry, main_checkout, settled, worktree};
use common::{
    ChildScript, EARLIER, Failure, Harness, acquire_request, leave_waiting, run_request, secs,
    settings,
};
use lanectl_core::app::settings::{PartialProject, PartialSchedule};
use lanectl_core::app::{
    AcquireHolder, AcquireReport, CleanCancel, CleanEnd, DaemonEnd, ProjectOutcome,
    SourcedSettings, WaitMode, WorktreeEntry, WorktreeError, WorktreeReport, WorktreeRequest,
    WorktreeVerdict,
};
use lanectl_core::domain::cleanup::{
    CleanMode, DeclaredKeep, KeepEnd, KeepPath, KeepRef, KeepRelation,
};
use lanectl_core::domain::guard::{Command, GuardMode, NoPlace, ProcessOwner, ProcessSeen};
use lanectl_core::domain::guard::{Cwd, TableName, Whereabouts};
use lanectl_core::domain::health::{Cadence, ScheduleName, ScheduledReaction, When};
use lanectl_core::domain::ids::{KeepId, WorkspaceKey};
use lanectl_core::domain::job::Signal;
use lanectl_core::domain::owner::ProcessIdentity;
use lanectl_core::domain::queue::InUse;
use lanectl_core::domain::watch::WatchEvent;
use lanectl_core::domain::worktree::{
    BranchName, Changes, Doubt, Fact, Inner, InsideDoubt, Marker, ProjectName, Read, Shield,
    UnmetTerm, WhyKept,
};

const REPO: &str = "/repos/webapp";
const COMMON: &str = "/repos/webapp/.git";
const A: &str = "/repos/trees/a";
const B: &str = "/repos/trees/b";
const INNER: &str = "/repos/trees/a/pkg";

fn name(raw: &str) -> ProjectName {
    ProjectName::new(raw).unwrap()
}

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

/// Projects `(name, repo)` that all run in `mode`, with the defaults of the
/// terms: 900 seconds of grace, `pushed`.
fn trees_settings(mode: CleanMode, projects: &[(&str, &str)]) -> SourcedSettings {
    settings(|args| {
        args.guard.mode = Some(GuardMode::Off);
        for (project, repo) in projects {
            args.trees.projects.insert(
                name(project),
                PartialProject {
                    repo: Some(PathBuf::from(repo)),
                    mode: Some(mode),
                    ..PartialProject::default()
                },
            );
        }
    })
}

/// lanectl itself, the one process of the table that is the user's own.
fn me(h: &Harness) {
    h.processes.set_listing(vec![ProcessSeen {
        identity: ProcessIdentity::new(100, EARLIER),
        parent: None,
        command: Command::Unreadable(TableName::of("")),
        owner: ProcessOwner::Mine,
    }]);
}

/// A process of the table, that is not lanectl.
fn process(pid: u32, owner: ProcessOwner) -> (ProcessSeen, ProcessIdentity) {
    let identity = ProcessIdentity::new(pid, EARLIER);
    let seen = ProcessSeen {
        identity,
        parent: None,
        command: Command::Unreadable(TableName::of("")),
        owner,
    };
    (seen, identity)
}

/// A project with the main checkout and the worktrees `A` and `B`, ready to be
/// removed: every fact is [`settled`].
fn harness(mode: CleanMode) -> Harness {
    let h = Harness::with_settings(trees_settings(mode, &[("webapp", REPO)]));
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![
            main_checkout(REPO, "main"),
            worktree(A, "feat/a"),
            worktree(B, "feat/b"),
        ],
    );
    me(&h);
    h
}

fn everywhere(dry_run: bool) -> WorktreeRequest {
    WorktreeRequest {
        project: None,
        dry_run,
        cancel: CleanCancel::never(),
    }
}

fn entries(report: &WorktreeReport, project: &str) -> Vec<WorktreeEntry> {
    let found = report
        .projects
        .iter()
        .find(|entry| entry.project == name(project))
        .unwrap_or_else(|| panic!("{project} is not in {report:?}"));
    match &found.outcome {
        ProjectOutcome::Listed(entries) => entries.clone(),
        other => panic!("{project} was not listed: {other:?}"),
    }
}

fn entry(report: &WorktreeReport, shown: &str) -> WorktreeEntry {
    entries(report, "webapp")
        .into_iter()
        .find(|entry| entry.shown == shown)
        .unwrap_or_else(|| panic!("{shown} is not in {report:?}"))
}

fn kept(shield: Shield) -> WorktreeVerdict {
    WorktreeVerdict::Kept(WhyKept::Shield(shield))
}

fn removed_events(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::WorktreeRemoved { .. }))
        .collect()
}

/// A lease for `owner` in `workspace`, held by heartbeats.
async fn lease_in(h: &Harness, owner: &str, workspace: &str) {
    let mut request = acquire_request(
        owner,
        AcquireHolder::Heartbeat {
            ttl: secs(1_000_000),
        },
        WaitMode::No,
    );
    request.workspace = Some(PathBuf::from(workspace));
    let report = h.app.acquire(request).await.unwrap();
    assert!(
        matches!(report, AcquireReport::Granted { .. }),
        "{report:?}"
    );
}

/// A `run` that ends at once, so `workspace` is one lanectl has run a job in.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner.script_child(ChildScript::exits(child, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
}

fn declared(path: &str, id: u128) -> DeclaredKeep {
    DeclaredKeep {
        id: KeepId::new(uuid::Uuid::from_u128(id)),
        path: KeepPath::new(path).unwrap(),
        owner: common::owner("agent-7"),
        at: EARLIER,
        end: KeepEnd::Never,
    }
}

// ── removing ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_worktree_nothing_keeps_is_removed_with_the_mode_on_and_only_then_is_it_recorded() {
    let h = harness(CleanMode::On);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(report.end, CleanEnd::Finished);
    assert_eq!(h.trees.removed(), [key(A), key(B)]);
    assert_eq!(entry(&report, A).verdict, WorktreeVerdict::Removed);
    assert_eq!(entry(&report, REPO).verdict, kept(Shield::MainCheckout));
    let events = removed_events(&h);
    assert_eq!(events.len(), 2, "one event for each removal");
    match &events[0] {
        WatchEvent::WorktreeRemoved {
            project,
            path,
            branch,
            ..
        } => {
            assert_eq!(project, &name("webapp"));
            assert_eq!(path, A);
            assert_eq!(branch, &Some(BranchName::new("feat/a").unwrap()));
        }
        other => panic!("{other:?}"),
    }
    assert!(h.store.cleanings().is_empty(), "every hold was released");
}

#[tokio::test]
async fn a_dry_run_goes_through_the_preview_of_the_hold_and_removes_and_records_nothing() {
    for (mode, flag) in [(CleanMode::DryRun, false), (CleanMode::On, true)] {
        let h = harness(mode);
        let report = h.app.remove_worktrees(everywhere(flag)).await.unwrap();

        assert_eq!(entry(&report, A).verdict, WorktreeVerdict::WouldRemove);
        assert_eq!(entry(&report, B).verdict, WorktreeVerdict::WouldRemove);
        assert!(h.trees.removed().is_empty(), "{mode:?}");
        assert!(removed_events(&h).is_empty(), "{mode:?}");
        assert!(h.store.cleanings().is_empty(), "{mode:?}");
        assert_eq!(h.store.writes(), 0, "nothing is stored by a preview");
        // The same question of the same queue: a lease says the same thing.
        let h = harness(mode);
        lease_in(&h, "holder", A).await;
        let report = h.app.remove_worktrees(everywhere(flag)).await.unwrap();
        assert_eq!(
            entry(&report, A).verdict,
            kept(Shield::InUse(InUse::Leased)),
            "a dry run is kept for a lease as the mode on is"
        );
    }
}

#[tokio::test]
async fn the_mode_off_reads_nothing() {
    let h = harness(CleanMode::Off);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(report.projects.len(), 1);
    assert_eq!(report.projects[0].outcome, ProjectOutcome::Off);
    assert!(h.trees.list_questions().is_empty());
    assert!(h.trees.fact_questions().is_empty());
    assert_eq!(h.store.reads(), 0);
    assert_eq!(h.store.writes(), 0);
    assert_eq!(h.processes.list_calls(), 0);
}

#[tokio::test]
async fn a_project_that_is_named_runs_alone_and_one_the_settings_do_not_have_is_an_error() {
    let h = Harness::with_settings(trees_settings(
        CleanMode::On,
        &[("webapp", REPO), ("other", "/repos/other")],
    ));
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![main_checkout(REPO, "main"), worktree(A, "feat/a")],
    );
    h.trees.plant_listing(
        "/repos/other",
        "/repos/other/.git",
        vec![
            main_checkout("/repos/other", "main"),
            worktree("/repos/o/x", "x"),
        ],
    );
    me(&h);
    let mut request = everywhere(false);
    request.project = Some(name("other"));
    let report = h.app.remove_worktrees(request).await.unwrap();
    assert_eq!(report.projects.len(), 1);
    assert_eq!(h.trees.removed(), [key("/repos/o/x")]);

    let mut missing = everywhere(false);
    missing.project = Some(name("nope"));
    assert!(matches!(
        h.app.remove_worktrees(missing).await,
        Err(WorktreeError::UnknownProject(_))
    ));
}

// ── what keeps a worktree ──────────────────────────────────────────────────

#[tokio::test]
async fn a_lease_a_waiting_job_or_a_lease_in_a_known_workspace_inside_keeps_the_worktree() {
    for mode in [CleanMode::On, CleanMode::DryRun] {
        // A lease in the worktree.
        let h = harness(mode);
        lease_in(&h, "holder", A).await;
        let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
        assert_eq!(
            entry(&report, A).verdict,
            kept(Shield::InUse(InUse::Leased)),
            "{mode:?}"
        );
        assert_eq!(entry(&report, B).verdict, expected_after(mode));
        assert!(!h.trees.removed().contains(&key(A)), "{mode:?}");

        // A job waits to run in it, with the slot taken elsewhere.
        let h = harness(mode);
        lease_in(&h, "holder", "/elsewhere").await;
        leave_waiting(&h, {
            let mut request = run_request("cargo", &["build"]);
            request.workspace = Some(PathBuf::from(A));
            request
        })
        .await;
        let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
        assert_eq!(
            entry(&report, A).verdict,
            kept(Shield::InUse(InUse::Waiting)),
            "{mode:?}"
        );

        // A lease in a workspace lanectl knows that is inside it.
        let h = harness(mode);
        ran_in(&h, INNER, 4001).await;
        lease_in(&h, "holder", INNER).await;
        let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
        assert_eq!(
            entry(&report, A).verdict,
            kept(Shield::InUse(InUse::Leased)),
            "{mode:?}"
        );
    }
}

fn expected_after(mode: CleanMode) -> WorktreeVerdict {
    match mode {
        CleanMode::On => WorktreeVerdict::Removed,
        CleanMode::DryRun | CleanMode::Off => WorktreeVerdict::WouldRemove,
    }
}

#[tokio::test]
async fn another_work_tree_inside_keeps_the_worktree_and_so_does_not_being_able_to_tell() {
    for (planted, shield) in [
        (Inner::Some { count: 2 }, Shield::HoldsWorkTree { count: 2 }),
        (Inner::Unknown, Shield::Unknown(Doubt::Inner)),
    ] {
        let h = harness(CleanMode::On);
        h.workspaces.plant_inner(A, &[planted]);
        let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
        assert_eq!(entry(&report, A).verdict, kept(shield));
        assert_eq!(h.trees.removed(), [key(B)]);
        assert!(h.store.cleanings().is_empty());
    }
}

#[tokio::test]
async fn the_walk_is_made_again_after_the_hold_before_the_facts_are_read_again() {
    // None at the first walk, and a work tree at the second.
    let h = harness(CleanMode::On);
    h.workspaces
        .plant_inner(A, &[Inner::None, Inner::Some { count: 1 }]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::HoldsWorkTree { count: 1 })
    );
    assert_eq!(h.trees.removed(), [key(B)]);
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    let walks = h
        .workspaces
        .inner_questions()
        .into_iter()
        .filter(|asked| *asked == key(A))
        .count();
    assert_eq!(walks, 2, "once before the hold and once after it");
    // The facts of A were read once, before the hold: the walk after the hold
    // kept it before they were read again.
    let looks = h
        .trees
        .fact_questions()
        .into_iter()
        .filter(|(asked, _)| *asked == key(A))
        .count();
    assert_eq!(looks, 1);

    // A dry run stops at the hold: one walk.
    let h = harness(CleanMode::DryRun);
    h.app.remove_worktrees(everywhere(false)).await.unwrap();
    let walks = h
        .workspaces
        .inner_questions()
        .into_iter()
        .filter(|asked| *asked == key(A))
        .count();
    assert_eq!(walks, 1);
}

#[tokio::test]
async fn facts_that_changed_after_the_hold_keep_the_worktree_and_release_the_hold() {
    let h = harness(CleanMode::On);
    let mut dirty = settled();
    dirty.changes = Read::Got(Changes::Dirty);
    h.trees.plant_facts(A, vec![settled(), dirty]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(entry(&report, A).verdict, kept(Shield::Dirty));
    assert_eq!(h.trees.removed(), [key(B)]);
    assert!(h.store.cleanings().is_empty(), "the hold was released");
}

#[tokio::test]
async fn an_ignored_file_that_is_not_a_cache_keeps_a_clean_merged_worktree_and_a_cache_does_not() {
    let h = harness(CleanMode::On);
    h.trees.plant_ignored(
        A,
        vec![Read::Got(vec![
            ignored_entry("target/", &[Marker::Cargo]),
            ignored_entry(".env", &[]),
        ])],
    );
    h.trees.plant_ignored(
        B,
        vec![Read::Got(vec![ignored_entry("target/", &[Marker::Cargo])])],
    );
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::IgnoredNotCache {
            count: 1,
            first: ".env".to_owned(),
        })
    );
    assert_eq!(entry(&report, B).verdict, WorktreeVerdict::Removed);
    assert_eq!(h.trees.removed(), [key(B)]);
    assert_eq!(removed_events(&h).len(), 1);
    assert!(h.store.cleanings().is_empty(), "every hold was released");
}

#[tokio::test]
async fn ignored_files_that_cannot_be_read_keep_the_worktree() {
    let h = harness(CleanMode::On);
    h.trees.plant_ignored(A, vec![Read::Failed]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Fact(Fact::Ignored)))
    );
    assert_eq!(h.trees.removed(), [key(B)]);
}

#[tokio::test]
async fn an_ignored_file_that_appeared_after_the_hold_keeps_the_worktree_and_releases_the_hold() {
    let h = harness(CleanMode::On);
    // The first look sees only a cache; the second, right before the
    // removal, sees a data directory as well.
    h.trees.plant_ignored(
        A,
        vec![
            Read::Got(vec![ignored_entry(".venv/", &[])]),
            Read::Got(vec![
                ignored_entry(".venv/", &[]),
                ignored_entry("data/", &[]),
            ]),
        ],
    );
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::IgnoredNotCache {
            count: 1,
            first: "data/".to_owned(),
        })
    );
    let asked_of_a = h
        .trees
        .ignored_questions()
        .into_iter()
        .filter(|asked| *asked == key(A))
        .count();
    assert_eq!(asked_of_a, 2, "asked at the first look and before removing");
    assert_eq!(h.trees.removed(), [key(B)]);
    assert!(h.store.cleanings().is_empty(), "the hold was released");
}

#[tokio::test]
async fn a_keep_declared_after_the_first_look_is_seen_by_the_second_and_keeps_the_worktree() {
    let h = harness(CleanMode::On);
    let planted = declared(A, 900);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    // The first look at A is the second question of the keeps (the main
    // checkout is the first); the keep is declared right after it.
    let store = h.store.clone();
    let late = planted.clone();
    h.workspaces
        .after_keep_question(2, move || store.plant_keep(&late));
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Kept(KeepRef::Declared(planted.id)))
    );
    assert_eq!(h.trees.removed(), [key(B)]);
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_keep_of_the_settings_or_declared_and_a_keep_that_cannot_be_read_keep_the_worktree() {
    let h = harness(CleanMode::On);
    h.store.plant_keep(&declared(A, 1));
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    h.store.plant_keep(&declared(B, 2));
    h.workspaces
        .plant_keep_relation(B, B, KeepRelation::Unknown);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Kept(KeepRef::Declared(declared(A, 1).id)))
    );
    assert_eq!(
        entry(&report, B).verdict,
        kept(Shield::Unknown(Doubt::Keep(KeepRef::Declared(
            declared(B, 2).id
        ))))
    );
    assert!(h.trees.removed().is_empty());
}

#[tokio::test]
async fn a_process_inside_keeps_it_whoever_owns_it_and_a_process_that_cannot_be_placed_is_counted()
{
    let h = harness(CleanMode::On);
    let (mine, _) = (
        ProcessSeen {
            identity: ProcessIdentity::new(100, EARLIER),
            parent: None,
            command: Command::Unreadable(TableName::of("")),
            owner: ProcessOwner::Mine,
        },
        (),
    );
    let (other, other_id) = process(200, ProcessOwner::Other);
    let (hidden, hidden_id) = process(300, ProcessOwner::Other);
    h.processes.set_listing(vec![mine, other, hidden]);
    // Another user's process works inside A; one of another user's cannot be
    // placed at all.
    h.processes.set_whereabouts(
        other_id,
        Whereabouts::At {
            cwd: Cwd::new("/repos/trees/a/src").unwrap(),
            workspace: Some(key(A)),
        },
    );
    h.processes
        .set_whereabouts(hidden_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::ProcessInside { count: 1 })
    );
    let b = entry(&report, B);
    assert_eq!(b.verdict, WorktreeVerdict::Removed);
    assert_eq!(
        b.unplaced, 1,
        "the process that could not be placed is said"
    );
    assert_eq!(h.trees.removed(), [key(B)]);
}

#[tokio::test]
async fn processes_that_cannot_be_told_keep_the_worktree() {
    // Nothing in the table is read as the user's own.
    let h = harness(CleanMode::On);
    let (other, _) = process(200, ProcessOwner::Other);
    h.processes.set_listing(vec![other]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Processes(InsideDoubt::Owners)))
    );

    // The table cannot be listed.
    let h = harness(CleanMode::On);
    h.processes.fail_listing();
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Processes(InsideDoubt::Listing)))
    );

    // A process of my own cannot be placed, also after looking again.
    let h = harness(CleanMode::On);
    let (own, own_id) = process(400, ProcessOwner::Mine);
    h.processes.set_listing(vec![
        ProcessSeen {
            identity: ProcessIdentity::new(100, EARLIER),
            parent: None,
            command: Command::Unreadable(TableName::of("")),
            owner: ProcessOwner::Mine,
        },
        own,
    ]);
    h.processes
        .set_whereabouts(own_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Processes(InsideDoubt::Unplaced(
            vec![own_id]
        ))))
    );
    assert!(h.trees.removed().is_empty());
}

#[tokio::test]
async fn a_worktree_with_no_key_is_kept_and_nothing_is_asked_about_it() {
    let h = harness(CleanMode::On);
    h.trees.plant_listed(
        REPO,
        COMMON,
        vec![
            lanectl_core::domain::worktree::Listed::Keyed(main_checkout(REPO, "main")),
            lanectl_core::domain::worktree::Listed::Unkeyed {
                shown: "/no/where".to_owned(),
                prunable: false,
                locked: false,
            },
            lanectl_core::domain::worktree::Listed::Unkeyed {
                shown: "/gone/by/hand".to_owned(),
                prunable: true,
                locked: false,
            },
        ],
    );
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, "/no/where").verdict,
        kept(Shield::Unknown(Doubt::Key))
    );
    assert_eq!(
        entry(&report, "/gone/by/hand").verdict,
        kept(Shield::Prunable),
        "a worktree git says is prunable is told so, not as one with no key"
    );
    assert_eq!(
        h.trees
            .fact_questions()
            .iter()
            .map(|(asked, _)| asked.clone())
            .collect::<Vec<_>>(),
        [key(REPO)],
        "only the keyed worktree was asked about"
    );
    assert!(h.trees.removed().is_empty());
}

#[tokio::test]
async fn the_terms_keep_what_is_new_unpushed_unmerged_or_unread_and_the_branch_is_the_checkouts() {
    let mut fresh = settled();
    fresh.born = Read::Got(common::worktrees::at_secs(1_000_000 - 60));
    let mut unpushed = settled();
    unpushed.unpushed = Read::Got(3);
    let h = harness(CleanMode::On);
    h.trees.plant_facts(A, vec![fresh]);
    h.trees.plant_facts(B, vec![unpushed]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert!(matches!(
        entry(&report, A).verdict,
        WorktreeVerdict::Kept(WhyKept::Term(UnmetTerm::Fresh { .. }))
    ));
    assert_eq!(
        entry(&report, B).verdict,
        WorktreeVerdict::Kept(WhyKept::Term(UnmetTerm::Unpushed { commits: 3 }))
    );

    // With `merged` and no `main_branch` written, the branch the main checkout
    // is on is what the facts are asked to compare with.
    let h = Harness::with_settings(settings(|args| {
        args.trees.projects.insert(
            name("webapp"),
            PartialProject {
                repo: Some(PathBuf::from(REPO)),
                mode: Some(CleanMode::On),
                merged: Some(true),
                pushed: Some(false),
                ..PartialProject::default()
            },
        );
    }));
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![main_checkout(REPO, "trunk"), worktree(A, "feat/a")],
    );
    me(&h);
    let mut unread = settled();
    unread.merged = Read::Failed;
    h.trees.plant_facts(A, vec![unread]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Fact(Fact::Merged)))
    );
    assert!(
        h.trees
            .fact_questions()
            .iter()
            .all(|(_, branch)| *branch == Some(BranchName::new("trunk").unwrap()))
    );
}

// ── what could not be read ─────────────────────────────────────────────────

#[tokio::test]
async fn a_store_that_cannot_be_read_at_the_first_look_keeps_the_worktree_and_holds_nothing() {
    let h = harness(CleanMode::On);
    // The main checkout is the first look and reads the store once; the first
    // look at A reads it second.
    h.store.fail_read(2, Failure::Query);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Store))
    );
    assert_eq!(h.trees.removed(), [key(B)]);
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_store_that_cannot_be_read_again_after_the_hold_falls_back_on_what_the_hold_read() {
    let h = harness(CleanMode::On);
    // Nothing keeps A at the first look; a keep is declared after it, which
    // the hold's own read sees; the read of the second look fails, and the
    // keeps the hold read are what is used: the keep keeps A, and the hold is
    // released.
    let planted = declared(A, 900);
    h.workspaces.plant_keep_relation(A, A, KeepRelation::Covers);
    let store = h.store.clone();
    let late = planted.clone();
    h.workspaces
        .after_keep_question(2, move || store.plant_keep(&late));
    // Reads: main 1, A's first look 2, A's group 3, the hold's reclaim 4, the
    // read again after the hold 5, the second look 6.
    h.store.fail_read(6, Failure::Query);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Kept(KeepRef::Declared(planted.id)))
    );
    assert_eq!(h.trees.removed(), [key(B)]);
    assert!(h.store.cleanings().is_empty(), "the hold was released");

    // And with nothing to find in what the hold read, the worktree is removed
    // on it, and the hold is released.
    let h = harness(CleanMode::On);
    h.store.fail_read(6, Failure::Query);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(entry(&report, A).verdict, WorktreeVerdict::Removed);
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_store_that_cannot_be_read_right_after_the_hold_gives_the_hold_back_and_keeps_the_worktree()
 {
    let h = harness(CleanMode::On);
    // Reads: main 1, A's first look 2, A's group 3, the hold's reclaim 4, the
    // read again after the hold 5.
    h.store.fail_read(5, Failure::Query);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Store))
    );
    assert_eq!(h.trees.removed(), [key(B)]);
    assert!(h.store.cleanings().is_empty(), "the hold was given back");
}

#[tokio::test]
async fn a_hold_that_cannot_be_taken_keeps_the_worktree() {
    let h = harness(CleanMode::On);
    // The hold of A is the first write.
    h.store.fail_write(1, Failure::Query);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::Store))
    );
    assert_eq!(h.trees.removed(), [key(B)]);
}

#[tokio::test]
async fn the_process_lanectl_runs_as_that_cannot_be_read_keeps_the_worktree() {
    let h = harness(CleanMode::On);
    h.processes.clear_current();
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(entry(&report, A).verdict, kept(Shield::Unknown(Doubt::Own)));
    assert!(h.trees.removed().is_empty());
}

#[tokio::test]
async fn a_project_whose_listing_fails_is_unreadable_and_another_goes_on() {
    let h = Harness::with_settings(trees_settings(
        CleanMode::On,
        &[("broken", "/repos/broken"), ("webapp", REPO)],
    ));
    h.trees.plant_list_failure("/repos/broken");
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![main_checkout(REPO, "main"), worktree(A, "feat/a")],
    );
    me(&h);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert!(matches!(
        &report.projects[0].outcome,
        ProjectOutcome::Unreadable(_)
    ));
    assert_eq!(h.trees.removed(), [key(A)]);
}

#[tokio::test]
async fn the_second_project_naming_one_repository_is_not_run() {
    let h = Harness::with_settings(trees_settings(
        CleanMode::On,
        &[("first", REPO), ("second", "/repos/webapp/")],
    ));
    // Two spellings that reach one repository: the same shared directory.
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![main_checkout(REPO, "main"), worktree(A, "feat/a")],
    );
    h.trees.plant_listing(
        "/repos/webapp/",
        COMMON,
        vec![main_checkout(REPO, "main"), worktree(A, "feat/a")],
    );
    me(&h);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(report.projects[0].project, name("first"));
    assert_eq!(
        report.projects[1].outcome,
        ProjectOutcome::SameRepo(name("first"))
    );
    assert_eq!(h.trees.removed(), [key(A)], "removed once");
    assert_eq!(removed_events(&h).len(), 1);
}

// ── git, the cancel and the schedule ───────────────────────────────────────

#[tokio::test]
async fn a_worktree_git_refuses_is_in_the_report_and_not_in_the_record_and_its_hold_is_released() {
    let h = harness(CleanMode::On);
    h.trees.plant_refusal(A, "contains modified files");
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    match entry(&report, A).verdict {
        WorktreeVerdict::Refused(said) => assert!(said.contains("contains modified files")),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.trees.removed(), [key(B)]);
    assert_eq!(
        removed_events(&h).len(),
        1,
        "only the removal that happened"
    );
    assert!(h.store.cleanings().is_empty());
}

#[tokio::test]
async fn a_cancel_stops_between_two_worktrees_and_the_one_being_removed_is_finished() {
    let h = harness(CleanMode::On);
    let (switch, cancel) = CleanCancel::new();
    let raised = std::sync::Mutex::new(Some(switch));
    h.trees.on_remove(move || {
        if let Some(switch) = raised.lock().unwrap().take() {
            switch.raise();
        }
    });
    let report = h
        .app
        .remove_worktrees(WorktreeRequest {
            project: None,
            dry_run: false,
            cancel,
        })
        .await
        .unwrap();

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert_eq!(h.trees.removed(), [key(A)], "A was finished, B not begun");
    assert_eq!(
        entries(&report, "webapp").len(),
        2,
        "the main checkout and A"
    );
    assert!(h.store.cleanings().is_empty(), "the hold of A was released");
}

fn trees_schedule(project: Option<&str>, timeout: u64) -> PartialSchedule {
    PartialSchedule {
        name: ScheduleName::new("trees").unwrap(),
        cadence: Cadence::Every(secs(1)),
        when: When::Always,
        timeout: secs(timeout),
        run: vec![ScheduledReaction::Worktrees(project.map(name))],
    }
}

fn scheduled(project: Option<&str>, timeout: u64) -> Harness {
    let h = Harness::with_settings(settings(|args| {
        args.timing.daemon_tick = Some(secs(1));
        args.timing.signal_grace = Some(secs(5));
        args.guard.mode = Some(GuardMode::Off);
        args.trees.projects.insert(
            name("webapp"),
            PartialProject {
                repo: Some(PathBuf::from(REPO)),
                mode: Some(CleanMode::On),
                ..PartialProject::default()
            },
        );
        args.health.schedules = Some(vec![trees_schedule(project, timeout)]);
    }));
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![main_checkout(REPO, "main"), worktree(A, "feat/a")],
    );
    me(&h);
    h.clock.set_auto(false);
    h.store
        .plant_schedule(ScheduleName::new("trees").unwrap(), EARLIER);
    h
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..10_000 {
        if ready() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("never: {what}");
}

#[tokio::test]
async fn a_schedule_runs_the_removal_of_worktrees_in_the_mode_of_each_project() {
    for project in [None, Some("webapp")] {
        let h = scheduled(project, 600);
        let driver = async {
            until("the removal", || !removed_events(&h).is_empty()).await;
            h.signals.push(Signal::Terminate);
        };
        let (end, ()) = tokio::join!(h.daemon(), driver);

        assert_eq!(end.unwrap(), DaemonEnd::Finished);
        assert_eq!(h.trees.removed(), [key(A)], "{project:?}");
        assert!(h.store.cleanings().is_empty());
    }
}

#[tokio::test]
async fn a_removal_whose_limit_comes_is_cancelled_and_waited_for_never_dropped() {
    let h = scheduled(None, 30);
    h.trees.plant_listing(
        REPO,
        COMMON,
        vec![
            main_checkout(REPO, "main"),
            worktree(A, "feat/a"),
            worktree(B, "feat/b"),
        ],
    );
    let gate = h.trees.hold_removals();
    let driver = async {
        gate.arrived().await;
        assert_eq!(
            h.store.cleanings().len(),
            1,
            "the removal runs under a hold"
        );
        until("the limit to be waited for", || {
            h.clock.sleeps().contains(&secs(30))
        })
        .await;
        h.clock.advance(secs(30));
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            h.store.cleanings().len(),
            1,
            "the removal was not dropped: its hold stands until it returns"
        );
        gate.open();
        until("the limit to be recorded", || {
            h.store
                .watch_events()
                .iter()
                .any(|event| matches!(event, WatchEvent::ReactionTimedOut { .. }))
        })
        .await;
        h.signals.push(Signal::Terminate);
    };
    let (end, ()) = tokio::join!(h.daemon(), driver);

    assert_eq!(end.unwrap(), DaemonEnd::Finished, "nothing was given up");
    assert_eq!(
        h.trees.removed(),
        [key(A)],
        "A was finished and B was not started"
    );
    assert!(h.store.cleanings().is_empty());
}

// ── processes seen again (R-W11 b) ─────────────────────────────────────────

fn just_a(mode: CleanMode) -> Harness {
    let h = Harness::with_settings(trees_settings(mode, &[("webapp", REPO)]));
    h.trees
        .plant_listing(REPO, COMMON, vec![worktree(A, "feat/a")]);
    me(&h);
    h
}

fn mine(pid: u32) -> (ProcessSeen, ProcessIdentity) {
    process(pid, ProcessOwner::Mine)
}

fn me_seen() -> ProcessSeen {
    ProcessSeen {
        identity: ProcessIdentity::new(100, EARLIER),
        parent: None,
        command: Command::Unreadable(TableName::of("")),
        owner: ProcessOwner::Mine,
    }
}

#[tokio::test]
async fn a_process_unplaced_at_the_first_listing_that_has_ended_by_the_last_look_is_not_inside() {
    let h = just_a(CleanMode::On);
    let (x, x_id) = mine(500);
    h.processes
        .set_whereabouts(x_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));
    // The first listing has it; every later one does not.
    h.processes.script_listings(vec![vec![me_seen(), x]]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(entry(&report, A).verdict, WorktreeVerdict::Removed);
}

#[tokio::test]
async fn a_process_unplaced_then_placed_inside_counts_and_placed_outside_does_not() {
    for (inside_it, expected) in [
        (true, kept(Shield::ProcessInside { count: 1 })),
        (false, WorktreeVerdict::Removed),
    ] {
        let h = just_a(CleanMode::On);
        let (x, x_id) = mine(500);
        h.processes
            .set_whereabouts(x_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));
        h.processes
            .script_listings(vec![vec![me_seen(), x.clone()], vec![me_seen(), x]]);
        let table = h.processes.clone();
        h.processes.during_listing(2, move || {
            let place = if inside_it {
                Whereabouts::At {
                    cwd: Cwd::new("/repos/trees/a/src").unwrap(),
                    workspace: Some(key(A)),
                }
            } else {
                Whereabouts::At {
                    cwd: Cwd::new("/elsewhere").unwrap(),
                    workspace: None,
                }
            };
            table.set_whereabouts(x_id, place);
        });
        let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
        assert_eq!(entry(&report, A).verdict, expected, "inside: {inside_it}");
    }
}

#[tokio::test]
async fn a_process_that_only_appears_in_a_later_look_is_not_waited_for_and_counts_if_inside() {
    // Unplaced and new in the second look: not known.
    let h = just_a(CleanMode::On);
    let (x, x_id) = mine(500);
    let (y, y_id) = mine(600);
    h.processes
        .set_whereabouts(x_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));
    h.processes
        .set_whereabouts(y_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));
    h.processes
        .script_listings(vec![vec![me_seen(), x.clone()], vec![me_seen(), y.clone()]]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(entry(&report, A).verdict, WorktreeVerdict::Removed);

    // Inside and new in the last look: counted.
    let h = just_a(CleanMode::On);
    h.processes.set_whereabouts(
        y_id,
        Whereabouts::At {
            cwd: Cwd::new("/repos/trees/a").unwrap(),
            workspace: Some(key(A)),
        },
    );
    h.processes
        .set_whereabouts(x_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));
    h.processes
        .script_listings(vec![vec![me_seen(), x], vec![me_seen(), y]]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::ProcessInside { count: 1 })
    );
}

// ── the group, the hold and the walk ───────────────────────────────────────

#[tokio::test]
async fn a_workspace_first_used_inside_between_the_group_and_the_hold_keeps_the_worktree() {
    let h = just_a(CleanMode::On);
    // The first looks of A see nothing inside; the read at the hold sees one.
    h.workspaces.plant_inside(A, &[&[], &[], &[INNER]]);
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::InsideChanged))
    );
    assert!(h.trees.removed().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
}

#[tokio::test]
async fn a_walk_that_eats_the_hold_keeps_the_worktree_and_releases_the_hold() {
    let h = harness(CleanMode::On);
    // The walk after the hold of A takes 1000 s: of the hold (1800 s) 800 s
    // are left, less than the budget of a removal (900 s).
    let clock = h.clock.clone();
    h.workspaces
        .during_walk(2, move || clock.advance(secs(1000)));
    let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();

    assert_eq!(
        entry(&report, A).verdict,
        kept(Shield::Unknown(Doubt::HoldShort))
    );
    assert_eq!(h.trees.removed(), [key(B)], "B has a hold of its own");
    assert!(h.store.cleanings().is_empty(), "every hold was released");
    // The walk is given the budget of the work (half the hold) as its limit.
    assert!(
        h.workspaces
            .inner_limits()
            .iter()
            .all(|limit| *limit == secs(900))
    );
}

#[tokio::test]
async fn a_walk_that_ran_out_of_time_or_was_cancelled_keeps_the_worktree() {
    for (answer, doubt) in [
        (Inner::TimedOut, Doubt::InnerTimedOut),
        (Inner::Cancelled, Doubt::InnerCancelled),
    ] {
        let h = just_a(CleanMode::On);
        h.workspaces.plant_inner(A, &[answer]);
        let report = h.app.remove_worktrees(everywhere(false)).await.unwrap();
        assert_eq!(entry(&report, A).verdict, kept(Shield::Unknown(doubt)));
        assert!(h.trees.removed().is_empty());
    }
}
