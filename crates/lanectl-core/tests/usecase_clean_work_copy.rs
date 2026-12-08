//! `clean` with a work copy in the ledger: a copy whose owner has ended and whose
//! grace has passed is removed whole under a hold that was written to the store,
//! after what changes fast is read again; a dry run says it would and holds and
//! removes nothing; a doubt, a keep, a process or another work tree inside, a
//! root that is not there, and a hold that is refused each leave it; and only a
//! removal that happened is recorded.
//!
//! The disk, the cleaner, the processes and the workspaces are all scripted; no
//! file system is touched and no process is started.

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

use common::cleaner::WholeCall;
use common::holding::GIB;
use common::{EARLIER, Harness, acquire_request, run_request, secs, settings};
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::PartialHolding;
use lanectl_core::app::{
    AcquireHolder, AcquireReport, CleanCancel, CleanEnd, CleanReport, CleanRequest, RemoveOutcome,
    RemovePlanView, WaitMode, WorkCopyRun,
};
use lanectl_core::domain::cleanup::{
    CleanMode, CleanScope, DeclaredKeep, KeepEnd, KeepPath, KeepRef, KeepRelation, VolumeAnswer,
};
use lanectl_core::domain::guard::{
    Command, Cwd, InsideDoubt, NoPlace, ProcessOwner, ProcessSeen, TableName, Whereabouts,
};
use lanectl_core::domain::health::{
    Alarm, Bytes, Conditioned, DiskReaction, DiskSlot, GaugeId, Level, Reaction, ReactionOrder,
    VolumeName,
};
use lanectl_core::domain::holding::{
    HolderDoubt, HoldingKind, HoldingRoot, OverlapWith, RootPlace, StayWhy, WorkOwner,
};
use lanectl_core::domain::ids::{HoldingName, JobId, KeepId, ResourceClass, WorkspaceKey};
use lanectl_core::domain::job::{Job, JobSpec, Priority, Work};
use lanectl_core::domain::owner::{Evidence, Owner, ProcessIdentity};
use lanectl_core::domain::queue::{InUse, Queue};
use lanectl_core::domain::time::Timestamp;
use lanectl_core::domain::watch::WatchEvent;
use lanectl_core::domain::worktree::Inner;

const ROOT: &str = "/work/copies/agent-1";
const SECOND: &str = "/work/copies/agent-2";
const KEEP: &str = "/keeps/agent-1";
const GRACE: u64 = 600;

fn key(raw: &str) -> WorkspaceKey {
    WorkspaceKey::new(raw).unwrap()
}

fn root(raw: &str) -> HoldingRoot {
    HoldingRoot::new(raw).unwrap()
}

fn holding(raw: &str) -> HoldingName {
    HoldingName::new(raw).unwrap()
}

/// A work copy at `at` of `owner`, left alone for `GRACE` seconds after it has
/// ended.
fn work_copy(name: &str, at: &str, owner: WorkOwner) -> PartialHolding {
    PartialHolding {
        name: holding(name),
        kind: HoldingKind::WorkCopy,
        root: PathBuf::from(at),
        owner: Some(owner),
        grace: Some(secs(GRACE)),
        warn_above: None,
        when: None,
        sweep: None,
        engine: None,
        volumes: None,
    }
}

/// The owners a copy may have: the jobs run in it, and the session `agent`
/// (the name `run_request` runs under).
fn owners() -> [WorkOwner; 2] {
    [WorkOwner::Job, WorkOwner::Session(common::owner("agent"))]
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

/// A process in `mode` with these holdings. The roots stand as plain directories
/// that take 3 GiB each; no workspace is cleaned (none is idle for as long as the
/// settings say), so the copies are the only thing a run holds.
fn harness_with(mode: CleanMode, holdings: Vec<PartialHolding>) -> Harness {
    let roots: Vec<String> = holdings
        .iter()
        .map(|entry| entry.root.display().to_string())
        .collect();
    let h = Harness::with_settings(settings(|args| {
        args.cleanup.mode = Some(mode);
        args.cleanup.idle_after = Some(secs(1_000_000));
        args.holdings = Some(holdings);
    }));
    me(&h);
    for at in &roots {
        h.ledger.set_place(at, RootPlace::Plain);
        h.ledger.set_size(at, 3 * GIB);
    }
    h
}

/// A `run` that ends at once, so `workspace` is one lanectl has run a job in,
/// for the owner `agent`.
async fn ran_in(h: &Harness, workspace: &str, child: u32) {
    h.processes.set_present(child, EARLIER);
    h.runner
        .script_child(common::ChildScript::exits(child, secs(1), 0));
    let mut request = run_request("cargo", &["build"]);
    request.workspace = Some(PathBuf::from(workspace));
    h.app.run(request).await.unwrap();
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

/// A copy of `owner` in `mode`, whose owner ended a job in it and whose grace
/// has passed: a candidate, unless something is done to it.
async fn ended_copy(owner: WorkOwner, mode: CleanMode) -> Harness {
    let h = harness_with(mode, vec![work_copy("agent-copy", ROOT, owner)]);
    ran_in(&h, ROOT, 4001).await;
    me(&h);
    h.clock.advance(secs(GRACE + 1));
    h
}

/// A job of `owner` that waits to run in `workspace`, queued now.
fn open_job(h: &Harness, owner: &str, workspace: &str) -> Job {
    let lanes = h.app.settings().lanes().to_vec();
    let mut queue = Queue::new(lanes, Vec::new(), Vec::new()).unwrap();
    let spec = JobSpec::new(
        Owner::new(common::owner(owner), Evidence::HeartbeatOnly),
        Work::Manual {
            what: "work in the copy".to_owned(),
        },
        key(workspace),
        ResourceClass::new("build").unwrap(),
        Priority::default(),
    );
    queue
        .enqueue(spec, JobId::new(uuid::Uuid::from_u128(777)), h.clock.now())
        .job
}

async fn clean_scope(h: &Harness, scope: CleanScope, dry_run: bool) -> CleanReport {
    h.app
        .clean(CleanRequest {
            scope,
            dry_run,
            cancel: CleanCancel::never(),
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap()
}

async fn clean(h: &Harness) -> CleanReport {
    clean_scope(h, CleanScope::All, false).await
}

/// The one work copy of the report.
fn the_copy(report: &CleanReport) -> &WorkCopyRun {
    assert_eq!(report.work_copies.len(), 1, "{:?}", report.work_copies);
    &report.work_copies[0]
}

/// What the plan of the copy that is `ROOT` says of a candidate.
fn candidate() -> RemovePlanView {
    RemovePlanView::Candidate {
        root: root(ROOT),
        size: Bytes::new(3 * GIB),
    }
}

/// What the plan says of a copy that stays.
fn stays(why: StayWhy) -> RemovePlanView {
    RemovePlanView::Keep(why)
}

fn removal_events(h: &Harness) -> Vec<WatchEvent> {
    h.store
        .watch_events()
        .into_iter()
        .filter(|event| matches!(event, WatchEvent::WorkCopyRemoved { .. }))
        .collect()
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

/// The scope of a disk alert on `/`: the only way to make one.
fn volume_scope() -> CleanScope {
    let order = ReactionOrder::Disk {
        alarm: Alarm {
            gauge: GaugeId::Disk(DiskSlot::Main),
            level: Level::Warning,
        },
        volume: VolumeName::new("/").unwrap(),
        since: Timestamp::from_micros(0),
        reactions: vec![Conditioned::always(DiskReaction::Clean)],
    };
    match order.reactions().into_iter().next().map(|step| step.what) {
        Some(Reaction::Clean(scope)) => scope,
        other => panic!("no cleaning in the order: {other:?}"),
    }
}

/// A copy that something keeps: `setup` is done to it, and the run leaves it,
/// for `why`, without a hold, a removal or a record.
async fn stays_for(owner: WorkOwner, setup: impl FnOnce(&Harness), why: StayWhy) {
    let h = ended_copy(owner.clone(), CleanMode::On).await;
    setup(&h);
    let writes = h.store.writes();

    let report = clean(&h).await;

    let run = the_copy(&report);
    assert_eq!(run.holding, holding("agent-copy"), "{owner:?}");
    assert_eq!(run.plan, stays(why), "{owner:?}");
    assert_eq!(run.outcome, None, "{owner:?}");
    assert!(h.cleaner.whole_calls().is_empty(), "{owner:?}");
    assert_eq!(h.store.writes(), writes, "no hold was taken: {owner:?}");
    assert!(h.store.cleanings().is_empty(), "{owner:?}");
    assert!(removal_events(&h).is_empty(), "{owner:?}");
}

// ── removing ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_copy_whose_owner_has_ended_is_removed_whole_under_a_hold_and_recorded_once() {
    for owner in owners() {
        let h = ended_copy(owner.clone(), CleanMode::On).await;
        let writes = h.store.writes();

        let report = clean(&h).await;

        assert_eq!(report.end, CleanEnd::Finished, "{owner:?}");
        let run = the_copy(&report);
        assert_eq!(run.holding, holding("agent-copy"), "{owner:?}");
        assert_eq!(run.plan, candidate(), "{owner:?}");
        assert_eq!(
            run.outcome,
            Some(RemoveOutcome::Removed { unplaced: 0 }),
            "{owner:?}"
        );
        // The cleaner was given the allowance for the root, and nothing else.
        assert_eq!(h.cleaner.removed_whole(), [ROOT], "{owner:?}");
        assert_eq!(
            h.cleaner.whole_calls(),
            [WholeCall {
                holding: "agent-copy".to_owned(),
                root: ROOT.to_owned(),
                size: 3 * GIB,
                unplaced: 0,
            }],
            "{owner:?}"
        );
        assert!(h.cleaner.removal_calls().is_empty(), "{owner:?}");
        // One event, with what was walked.
        let events = removal_events(&h);
        assert_eq!(events.len(), 1, "{owner:?}");
        match &events[0] {
            WatchEvent::WorkCopyRemoved {
                holding: name,
                root: removed,
                size,
                ..
            } => {
                assert_eq!(name, &holding("agent-copy"));
                assert_eq!(removed, &root(ROOT));
                assert_eq!(size, &Bytes::new(3 * GIB));
            }
            other => panic!("{other:?}"),
        }
        // The hold and its release, in the second of which the event and the
        // note are written.
        assert_eq!(h.store.writes() - writes, 2, "{owner:?}");
        assert!(h.store.cleanings().is_empty(), "the hold was released");
        // The owner who worked in the copy is told, by the note written in the
        // same write as the event.
        let letters = h.store.letters();
        assert_eq!(letters.len(), 1, "{letters:?}");
        assert_eq!(letters[0].to, common::owner("agent"));
        assert_eq!(letters[0].about.1, events[0]);
        // The walks of the whole root are done once; the root was spelt twice:
        // before the hold, and under it.
        assert_eq!(h.workspaces.inner_questions(), [key(ROOT)], "{owner:?}");
        assert_eq!(h.workspaces.inner_limits(), [secs(900)], "{owner:?}");
        assert_eq!(h.ledger.measured(), [ROOT], "{owner:?}");
        assert_eq!(h.workspaces.resolve_questions().len(), 2, "{owner:?}");
        assert_eq!(h.ledger.place_questions().len(), 2, "{owner:?}");
    }
}

#[tokio::test]
async fn processes_that_cannot_be_placed_are_carried_to_the_report_and_to_the_allowance() {
    let h = ended_copy(WorkOwner::Job, CleanMode::On).await;
    let (mine, _) = process(100, ProcessOwner::Mine);
    let (hidden, hidden_id) = process(300, ProcessOwner::Other);
    h.processes.set_listing(vec![mine, hidden]);
    h.processes
        .set_whereabouts(hidden_id, Whereabouts::Unknown(NoPlace::CwdUnreadable));

    let report = clean(&h).await;

    assert_eq!(
        the_copy(&report).outcome,
        Some(RemoveOutcome::Removed { unplaced: 1 })
    );
    assert_eq!(h.cleaner.whole_calls()[0].unplaced, 1);
}

#[tokio::test]
async fn a_copy_stays_until_its_grace_has_passed_and_says_when() {
    for owner in owners() {
        // The grace is over `GRACE` seconds after the job ended: one second
        // short of it, the copy stays.
        let h = harness_with(
            CleanMode::On,
            vec![work_copy("agent-copy", ROOT, owner.clone())],
        );
        ran_in(&h, ROOT, 4001).await;
        me(&h);
        let ended = h.store.jobs()[0].ended_at().unwrap();
        h.clock.advance(secs(GRACE - 1));

        let report = clean(&h).await;

        let until = ended.saturating_add(secs(GRACE));
        assert_eq!(
            the_copy(&report).plan,
            stays(StayWhy::InGrace { ended, until }),
            "{owner:?}"
        );
        assert!(h.cleaner.removed_whole().is_empty(), "{owner:?}");
    }
}

// ── the mode ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_dry_run_holds_nothing_removes_nothing_and_records_nothing() {
    // The mode of the settings, and the flag of the command line over a mode on.
    for (mode, flag) in [(CleanMode::DryRun, false), (CleanMode::On, true)] {
        let h = ended_copy(WorkOwner::Job, mode).await;
        let writes = h.store.writes();

        let report = clean_scope(&h, CleanScope::All, flag).await;

        let run = the_copy(&report);
        assert_eq!(run.plan, candidate(), "{mode:?}");
        assert_eq!(run.outcome, Some(RemoveOutcome::WouldRemove), "{mode:?}");
        assert!(h.cleaner.whole_calls().is_empty(), "{mode:?}");
        assert!(removal_events(&h).is_empty(), "{mode:?}");
        assert!(h.store.cleanings().is_empty(), "{mode:?}");
        assert_eq!(
            h.store.writes(),
            writes,
            "a preview stores nothing: {mode:?}"
        );
        assert!(h.store.letters().is_empty(), "{mode:?}");
    }
}

#[tokio::test]
async fn a_dry_run_gives_the_reason_the_mode_on_would_when_the_queue_uses_the_copy() {
    for (mode, flag) in [(CleanMode::DryRun, false), (CleanMode::On, true)] {
        let h = ended_copy(WorkOwner::Session(common::owner("agent")), mode).await;
        lease_in(&h, "other", ROOT).await;

        let report = clean_scope(&h, CleanScope::All, flag).await;

        assert_eq!(
            the_copy(&report).outcome,
            Some(RemoveOutcome::Refused(InUse::Leased)),
            "{mode:?}"
        );
        assert!(h.cleaner.whole_calls().is_empty(), "{mode:?}");
    }
}

#[tokio::test]
async fn the_mode_off_reads_nothing_of_the_copies() {
    let h = ended_copy(WorkOwner::Job, CleanMode::Off).await;

    let report = clean(&h).await;

    assert!(report.work_copies.is_empty());
    assert_eq!(h.ledger.calls(), 0);
    assert!(h.workspaces.resolve_questions().is_empty());
    assert!(h.workspaces.inner_questions().is_empty());
    assert!(h.cleaner.whole_calls().is_empty());
}

#[tokio::test]
async fn a_ledger_with_no_work_copy_has_none_in_the_report() {
    let h = harness_with(CleanMode::On, Vec::new());

    let report = clean(&h).await;

    assert!(report.work_copies.is_empty());
}

// ── the hold ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_hold_that_is_refused_leaves_the_copy_and_records_nothing() {
    // A lease of another owner in the copy: the hold of its group is refused.
    let h = ended_copy(WorkOwner::Session(common::owner("agent")), CleanMode::On).await;
    lease_in(&h, "other", ROOT).await;

    let report = clean(&h).await;

    let run = the_copy(&report);
    assert_eq!(run.plan, candidate());
    assert_eq!(run.outcome, Some(RemoveOutcome::Refused(InUse::Leased)));
    assert!(h.cleaner.whole_calls().is_empty());
    assert!(h.store.cleanings().is_empty());
    assert!(removal_events(&h).is_empty());
}

#[tokio::test]
async fn a_job_that_comes_while_the_copy_is_held_keeps_it_and_the_walks_are_not_made_again() {
    for owner in owners() {
        let h = ended_copy(owner.clone(), CleanMode::On).await;
        // The hold is the first write of the run: right after it, a job of the
        // owner is queued in the copy.
        let planted = open_job(&h, "agent", ROOT);
        let store = h.store.clone();
        h.store
            .after_write(h.store.writes() + 1, move || store.plant_job(planted));

        let report = clean(&h).await;

        let run = the_copy(&report);
        assert_eq!(run.plan, candidate(), "{owner:?}");
        assert_eq!(
            run.outcome,
            Some(RemoveOutcome::Replanned(StayWhy::HolderActive)),
            "{owner:?}"
        );
        assert!(h.cleaner.whole_calls().is_empty(), "{owner:?}");
        assert!(removal_events(&h).is_empty(), "{owner:?}");
        assert!(h.store.cleanings().is_empty(), "the hold was released");
        // The walk of the root, and the size, once; the root spelt twice, and
        // the place asked twice.
        assert_eq!(h.workspaces.inner_questions(), [key(ROOT)], "{owner:?}");
        assert_eq!(h.ledger.measured(), [ROOT], "{owner:?}");
        assert_eq!(h.workspaces.resolve_questions().len(), 2, "{owner:?}");
        assert_eq!(h.ledger.place_questions().len(), 2, "{owner:?}");
    }
}

/// A copy that changes while it is held: `change` gives what happens right after
/// the hold is written (the first write of the run), and the run, having read
/// the facts again under the hold, leaves the copy for `why`, releases the hold
/// and records nothing.
async fn replanned_for(change: impl FnOnce(&Harness) -> Box<dyn FnOnce() + Send>, why: StayWhy) {
    let h = ended_copy(WorkOwner::Job, CleanMode::On).await;
    let happens = change(&h);
    h.store.after_write(h.store.writes() + 1, happens);

    let report = clean(&h).await;

    let run = the_copy(&report);
    assert_eq!(run.plan, candidate());
    assert_eq!(run.outcome, Some(RemoveOutcome::Replanned(why)));
    assert!(h.cleaner.whole_calls().is_empty());
    assert!(h.store.cleanings().is_empty(), "the hold was released");
    assert!(removal_events(&h).is_empty());
    assert!(h.store.letters().is_empty());
}

#[tokio::test]
async fn a_root_that_becomes_a_link_while_the_copy_is_held_keeps_it() {
    replanned_for(
        |h| {
            let ledger = h.ledger.clone();
            Box::new(move || ledger.set_place(ROOT, RootPlace::NotPlainDir))
        },
        StayWhy::NotPlainDir,
    )
    .await;
}

#[tokio::test]
async fn a_root_that_is_spelt_otherwise_under_the_hold_is_not_the_one_that_was_held() {
    // A link on the way to the root is changed: the root is another place now.
    replanned_for(
        |h| {
            let workspaces = h.workspaces.clone();
            Box::new(move || workspaces.plant_link(ROOT, "/work/copies/elsewhere"))
        },
        StayWhy::RootMoved,
    )
    .await;
}

#[tokio::test]
async fn a_process_that_goes_in_while_the_copy_is_held_keeps_it() {
    replanned_for(
        |h| {
            let processes = h.processes.clone();
            let (mine, _) = process(100, ProcessOwner::Mine);
            let (other, other_id) = process(200, ProcessOwner::Other);
            Box::new(move || {
                processes.set_listing(vec![mine, other]);
                processes.set_whereabouts(
                    other_id,
                    Whereabouts::At {
                        cwd: Cwd::new("/work/copies/agent-1/src").unwrap(),
                        workspace: Some(key(ROOT)),
                    },
                );
            })
        },
        StayWhy::ProcessesInside(1),
    )
    .await;
}

#[tokio::test]
async fn a_keep_that_is_declared_while_the_copy_is_held_keeps_it() {
    let kept = declared(KEEP, 1);
    let id = kept.id;
    replanned_for(
        move |h| {
            h.ledger
                .plant_keep_relation(ROOT, KEEP, KeepRelation::Covers);
            let store = h.store.clone();
            Box::new(move || store.plant_keep(&kept))
        },
        StayWhy::Kept(KeepRef::Declared(id)),
    )
    .await;
}

#[tokio::test]
async fn a_removal_the_cleaner_failed_is_in_the_report_and_not_recorded_and_the_hold_is_released() {
    let h = ended_copy(WorkOwner::Job, CleanMode::On).await;
    h.cleaner.fail_removing_whole(ROOT);

    let report = clean(&h).await;

    let run = the_copy(&report);
    assert_eq!(run.plan, candidate());
    assert!(
        matches!(&run.outcome, Some(RemoveOutcome::Failed(words)) if words.contains("could not be removed")),
        "{run:?}"
    );
    assert_eq!(h.cleaner.whole_calls().len(), 1);
    assert!(h.cleaner.removed_whole().is_empty());
    assert!(removal_events(&h).is_empty());
    assert!(h.store.cleanings().is_empty());
    assert!(h.store.letters().is_empty());
}

// ── what keeps a copy ──────────────────────────────────────────────────────

#[tokio::test]
async fn a_root_that_is_not_there_stays_without_a_hold() {
    for owner in owners() {
        stays_for(
            owner,
            |h| h.ledger.set_place(ROOT, RootPlace::Missing),
            StayWhy::Missing,
        )
        .await;
    }
}

#[tokio::test]
async fn a_root_that_is_a_link_overlaps_another_root_or_cannot_be_told_stays() {
    stays_for(
        WorkOwner::Job,
        |h| h.ledger.set_place(ROOT, RootPlace::NotPlainDir),
        StayWhy::NotPlainDir,
    )
    .await;
    stays_for(
        WorkOwner::Job,
        |h| {
            h.ledger.set_place(
                ROOT,
                RootPlace::Overlaps(OverlapWith::Holding(holding("cache"))),
            );
        },
        StayWhy::Overlaps(OverlapWith::Holding(holding("cache"))),
    )
    .await;
    stays_for(
        WorkOwner::Job,
        |h| h.ledger.set_place(ROOT, RootPlace::Unknown),
        StayWhy::PlaceUnknown,
    )
    .await;
}

#[tokio::test]
async fn a_root_whose_key_cannot_be_spelt_stays() {
    for owner in owners() {
        stays_for(
            owner,
            |h| h.workspaces.plant_unreadable(ROOT),
            StayWhy::KeyUnread,
        )
        .await;
    }
}

#[tokio::test]
async fn a_keep_that_covers_is_inside_or_could_not_be_read_keeps_the_copy() {
    let kept = declared(KEEP, 1);
    let id = kept.id;
    for (relation, why) in [
        (KeepRelation::Covers, StayWhy::Kept(KeepRef::Declared(id))),
        (
            KeepRelation::Inside,
            StayWhy::KeepInside(vec![KeepRef::Declared(id)]),
        ),
        (
            KeepRelation::Unknown,
            StayWhy::KeepUnknown(KeepRef::Declared(id)),
        ),
    ] {
        let kept = kept.clone();
        stays_for(
            WorkOwner::Job,
            move |h| {
                h.store.plant_keep(&kept);
                h.ledger.plant_keep_relation(ROOT, KEEP, relation);
            },
            why,
        )
        .await;
    }
}

#[tokio::test]
async fn a_walk_that_could_not_be_read_keeps_the_copy() {
    stays_for(
        WorkOwner::Job,
        |h| h.ledger.fail_size(ROOT),
        StayWhy::Unreadable,
    )
    .await;
}

#[tokio::test]
async fn a_root_that_is_a_directory_of_copies_stays_because_a_work_tree_is_inside() {
    // The root holds two work trees, each with its `.git`: it is not a copy.
    stays_for(
        WorkOwner::Job,
        |h| h.workspaces.plant_inner(ROOT, &[Inner::Some { count: 2 }]),
        StayWhy::InnerWorkTree(Inner::Some { count: 2 }),
    )
    .await;
    // A walk that could not look everywhere, or ran out of its time, rules
    // none out.
    for inner in [Inner::Unknown, Inner::TimedOut] {
        stays_for(
            WorkOwner::Session(common::owner("agent")),
            move |h| h.workspaces.plant_inner(ROOT, &[inner]),
            StayWhy::InnerWorkTree(inner),
        )
        .await;
    }
}

#[tokio::test]
async fn a_process_inside_keeps_the_copy_whoever_owns_it() {
    for owner in owners() {
        stays_for(
            owner,
            |h| {
                let (mine, _) = process(100, ProcessOwner::Mine);
                let (other, other_id) = process(200, ProcessOwner::Other);
                h.processes.set_listing(vec![mine, other]);
                h.processes.set_whereabouts(
                    other_id,
                    Whereabouts::At {
                        cwd: Cwd::new("/work/copies/agent-1/src").unwrap(),
                        workspace: Some(key(ROOT)),
                    },
                );
            },
            StayWhy::ProcessesInside(1),
        )
        .await;
    }
}

#[tokio::test]
async fn processes_that_cannot_be_told_keep_the_copy() {
    // Nothing in the table is read as the user's own.
    stays_for(
        WorkOwner::Job,
        |h| {
            let (other, _) = process(200, ProcessOwner::Other);
            h.processes.set_listing(vec![other]);
        },
        StayWhy::InsideUnknown(InsideDoubt::Owners),
    )
    .await;
    // The table cannot be listed.
    stays_for(
        WorkOwner::Job,
        |h| h.processes.fail_listing(),
        StayWhy::InsideUnknown(InsideDoubt::Listing),
    )
    .await;
}

#[tokio::test]
async fn an_owner_that_has_not_ended_or_is_not_known_to_have_keeps_the_copy() {
    for owner in owners() {
        // A job of the owner is open.
        stays_for(
            owner.clone(),
            |h| {
                let open = open_job(h, "agent", ROOT);
                h.store.plant_job(open);
            },
            StayWhy::HolderActive,
        )
        .await;
    }
    // No job of the session's name was ever recorded.
    let h = harness_with(
        CleanMode::On,
        vec![work_copy(
            "agent-copy",
            ROOT,
            WorkOwner::Session(common::owner("nobody")),
        )],
    );
    let report = clean(&h).await;
    assert_eq!(
        the_copy(&report).plan,
        stays(StayWhy::HolderUnknown(HolderDoubt::NoJob))
    );
    // No job was ever run in the root of a job owner's copy.
    let h = harness_with(
        CleanMode::On,
        vec![work_copy("agent-copy", ROOT, WorkOwner::Job)],
    );
    let report = clean(&h).await;
    assert_eq!(
        the_copy(&report).plan,
        stays(StayWhy::HolderUnknown(HolderDoubt::NoJob))
    );
    assert!(h.cleaner.whole_calls().is_empty());
    assert_eq!(h.store.writes(), 0, "no hold was taken");
}

#[tokio::test]
async fn the_last_job_of_a_session_to_end_counts_and_not_the_one_queued_last() {
    let h = harness_with(
        CleanMode::On,
        vec![work_copy(
            "agent-copy",
            ROOT,
            WorkOwner::Session(common::owner("agent")),
        )],
    );
    ran_in(&h, ROOT, 4001).await;
    me(&h);
    // Another run of the same name, in another place, ends later.
    h.clock.advance(secs(GRACE));
    ran_in(&h, "/elsewhere", 4002).await;
    me(&h);
    let ended = h
        .store
        .jobs()
        .iter()
        .filter_map(Job::ended_at)
        .max()
        .unwrap();
    h.clock.advance(secs(GRACE - 1));

    let report = clean(&h).await;

    let until = ended.saturating_add(secs(GRACE));
    assert_eq!(
        the_copy(&report).plan,
        stays(StayWhy::InGrace { ended, until }),
        "the end of the session is the end of its last job"
    );
}

// ── the volume of a disk alert ─────────────────────────────────────────────

#[tokio::test]
async fn a_run_not_over_a_volume_does_not_ask_for_it() {
    let h = ended_copy(WorkOwner::Job, CleanMode::On).await;

    let report = clean(&h).await;

    assert_eq!(
        the_copy(&report).outcome,
        Some(RemoveOutcome::Removed { unplaced: 0 })
    );
    assert!(h.probe.volume_questions().is_empty());
}

#[tokio::test]
async fn a_run_over_a_volume_removes_a_copy_on_it_and_leaves_one_on_another_or_not_known() {
    for (answer, removed) in [
        (VolumeAnswer::Same, true),
        (VolumeAnswer::Other, false),
        (VolumeAnswer::Unknown, false),
    ] {
        let h = ended_copy(WorkOwner::Job, CleanMode::On).await;
        h.probe.set_volume_of(ROOT, answer);

        let report = clean_scope(&h, volume_scope(), false).await;

        let run = the_copy(&report);
        match (answer, removed) {
            (_, true) => assert_eq!(
                run.outcome,
                Some(RemoveOutcome::Removed { unplaced: 0 }),
                "{answer:?}"
            ),
            (VolumeAnswer::Other, false) => {
                assert_eq!(run.plan, stays(StayWhy::OtherVolume));
            }
            (_, false) => assert_eq!(run.plan, stays(StayWhy::VolumeUnknown)),
        }
        assert_eq!(h.cleaner.removed_whole().len(), usize::from(removed));
        assert!(
            h.probe
                .volume_questions()
                .iter()
                .any(|(asked, volume)| *asked == key(ROOT) && volume.as_str() == "/"),
            "{answer:?}"
        );
    }
}

// ── the order, and the cancel ──────────────────────────────────────────────

#[tokio::test]
async fn the_copies_are_judged_one_after_the_other_in_the_order_written_and_each_is_held_alone() {
    let h = harness_with(
        CleanMode::On,
        vec![
            work_copy("first", ROOT, WorkOwner::Job),
            work_copy("second", SECOND, WorkOwner::Job),
        ],
    );
    ran_in(&h, ROOT, 4001).await;
    ran_in(&h, SECOND, 4002).await;
    me(&h);
    h.clock.advance(secs(GRACE + 1));
    // The second root is a link: it stays; the first is removed.
    h.ledger.set_place(SECOND, RootPlace::NotPlainDir);

    let report = clean(&h).await;

    let names: Vec<&str> = report
        .work_copies
        .iter()
        .map(|run| run.holding.as_str())
        .collect();
    assert_eq!(names, ["first", "second"]);
    assert_eq!(
        report.work_copies[0].outcome,
        Some(RemoveOutcome::Removed { unplaced: 0 })
    );
    assert_eq!(report.work_copies[1].plan, stays(StayWhy::NotPlainDir));
    assert_eq!(h.cleaner.removed_whole(), [ROOT]);
    // Each root was asked where it stands against the other holding: the first
    // twice (before the hold and under it), the second once.
    let asked = h.ledger.place_questions();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_eq!(asked[0], (ROOT.to_owned(), vec!["second".to_owned()]));
    assert_eq!(asked[1], asked[0]);
    assert_eq!(asked[2], (SECOND.to_owned(), vec!["first".to_owned()]));
}

#[tokio::test]
async fn a_cancel_that_is_raised_closes_the_run_before_the_next_copy_is_looked_at() {
    let h = harness_with(
        CleanMode::On,
        vec![
            work_copy("first", ROOT, WorkOwner::Job),
            work_copy("second", SECOND, WorkOwner::Job),
        ],
    );
    ran_in(&h, ROOT, 4001).await;
    ran_in(&h, SECOND, 4002).await;
    me(&h);
    h.clock.advance(secs(GRACE + 1));
    let (switch, cancel) = CleanCancel::new();
    // The walk of the first copy takes the time in which the cancel is raised.
    h.workspaces.during_walk(1, move || switch.raise());

    let report = h
        .app
        .clean(CleanRequest {
            scope: CleanScope::All,
            dry_run: false,
            cancel,
            urgency: lanectl_core::domain::cleanup::Urgency::Routine,
        })
        .await
        .unwrap();

    assert_eq!(report.end, CleanEnd::Cancelled);
    assert_eq!(report.work_copies.len(), 1, "{:?}", report.work_copies);
    assert_eq!(report.work_copies[0].holding, holding("first"));
    assert_eq!(h.workspaces.inner_questions(), [key(ROOT)]);
    // The cancel is asked between two copies: the copy that was being looked
    // at is finished.
    assert_eq!(
        report.work_copies[0].outcome,
        Some(RemoveOutcome::Removed { unplaced: 0 })
    );
    assert_eq!(h.cleaner.removed_whole(), [ROOT]);
}
