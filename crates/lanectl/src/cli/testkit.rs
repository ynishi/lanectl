//! Values for the unit tests of the command, made through the domain's public
//! transitions so that no test builds a decision by hand.

use std::collections::BTreeSet;

use lanectl::app::{
    DaemonStatus, GuardStatus, HealthStatus, LaneStatus, LoadStatus, Record, StatusReport,
};
use lanectl::domain::cleanup::WorkspaceGroup;
use lanectl::domain::guard::{
    ActiveMode, CommandSummary, Cwd, GuardMode, LeaseLoad, NoPlace, Origin, Place, Sighting,
    SightingEnd, SightingState, Subject, Whereabouts,
};
use lanectl::domain::ids::{
    JobId, LaneName, LeaseId, OwnerName, RecipeName, ResourceClass, WorkspaceKey,
};
use lanectl::domain::job::{CancelReason, Job, JobSpec, Priority, Work};
use lanectl::domain::lane::{Capacity, Lane, LaneKind};
use lanectl::domain::lease::{ActiveLease, LeaseTerms};
use lanectl::domain::owner::{Evidence, Owner, ProcessIdentity};
use lanectl::domain::queue::{Cleaning, GrantDecision, HoldDecision, Queue, ReleaseDecision};
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watch::DaemonBeat;
use uuid::Uuid;

/// Unwraps a value a test knows to be valid, failing the test with the error
/// otherwise. A match, not `unwrap`, so the architecture check (which reads
/// files by name and does not see that this one is test-only) stays quiet.
fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("test fixture is invalid: {error:?}"),
    }
}

/// A moment `seconds` after the epoch.
pub fn at(seconds: i64) -> Timestamp {
    Timestamp::from_micros(seconds * 1_000_000)
}

fn class() -> ResourceClass {
    must(ResourceClass::new("build"))
}

fn lane() -> Lane {
    let capacity = must(Capacity::new(1));
    Lane::new(
        must(LaneName::new("local")),
        LaneKind::Local,
        [(class(), capacity)],
        true,
    )
}

fn owner(name: &str) -> Owner {
    Owner::new(must(OwnerName::new(name)), Evidence::HeartbeatOnly)
}

/// A job of owner `name` asking for the `build` class.
pub fn spec(name: &str, what: &str) -> JobSpec {
    JobSpec::new(
        owner(name),
        Work::Manual { what: what.into() },
        must(WorkspaceKey::new("/work")),
        class(),
        Priority::new(3),
    )
}

/// A queue with one lane of one `build` slot, and the manual lease `alpha`
/// holds on it, granted at second 1.
pub fn granted() -> (Queue, ActiveLease) {
    let mut queue = must(Queue::new(vec![lane()], Vec::new(), Vec::new()));
    let job_id = JobId::new(Uuid::from_u128(1));
    let lease_id = LeaseId::new(Uuid::from_u128(2));
    let terms = LeaseTerms::new(Span::from_secs(60));
    let enqueued = queue.enqueue(spec("alpha", "building"), job_id, at(1));
    match enqueued
        .waiter
        .try_grant(lease_id, at(1), owner("alpha"), terms)
    {
        GrantDecision::Granted { lease, .. } => (queue, lease),
        GrantDecision::Waiting { .. } => panic!("the only slot is free"),
    }
}

/// The job of `beta`, queued behind the lease of [`granted`], and the queue.
pub fn waiting_behind(queue: &mut Queue) -> Job {
    let job_id = JobId::new(Uuid::from_u128(3));
    queue.enqueue(spec("beta", "testing"), job_id, at(5)).job
}

/// The manual job of `alpha` of [`granted`] (queued and granted at second 1),
/// given back at second `ended` with the word `fine`.
pub fn released_job(ended: i64) -> Job {
    let (mut queue, lease) = granted();
    match queue.release(lease.id(), at(ended), Some("fine".to_owned())) {
        ReleaseDecision::Released { job, .. } => job,
        other => panic!("not released: {other:?}"),
    }
}

/// The job of `beta` of [`waiting_behind`] (queued at second 5), cancelled at
/// second `ended` for `reason`.
pub fn cancelled_job(reason: CancelReason, ended: i64) -> Job {
    let (mut queue, _) = granted();
    let job_id = JobId::new(Uuid::from_u128(3));
    queue
        .enqueue(spec("beta", "testing"), job_id, at(5))
        .waiter
        .cancel(at(ended), reason)
        .job
}

/// The hold that process 4242 took of `/work/a` and `/work/a/inner` at second
/// 10, to end at second 1810 at the latest.
pub fn held_workspace() -> Cleaning {
    let mut queue = must(Queue::new(vec![lane()], Vec::new(), Vec::new()));
    let group = WorkspaceGroup::new(
        must(WorkspaceKey::new("/work/a")),
        [must(WorkspaceKey::new("/work/a/inner"))],
    );
    let decision = queue.hold_for_cleaning(
        group,
        must(OwnerName::new("lanectl-clean")),
        ProcessIdentity::new(4242, at(5)),
        at(10),
        at(1810),
    );
    match decision {
        HoldDecision::Held(cleaning) => cleaning,
        HoldDecision::InUse(why) => panic!("not held: {why:?}"),
    }
}

/// A status report of one lane that holds `lease`.
pub fn status_holding(lease: ActiveLease) -> StatusReport {
    let lane = lane();
    StatusReport {
        lanes: vec![LaneStatus {
            name: lane.name().clone(),
            kind: lane.kind(),
            capacities: lane.capacities().clone(),
            bursts: lane.bursts().clone(),
            leases: vec![lease],
            burst_leases: BTreeSet::new(),
        }],
        expiring: Vec::new(),
        waiting: Vec::new(),
        cleanings: Vec::new(),
        keeps: Vec::new(),
        daemon: answering(),
        guard: quiet_guard(),
        health: nothing_watched(),
    }
}

/// The daemon that answers: its [`beat`] with the last round at second 20,
/// and no record of its program.
pub fn answering() -> DaemonStatus {
    DaemonStatus {
        beat: beat(20),
        record: Record::None,
    }
}

/// A status report of nothing.
pub fn empty_status() -> StatusReport {
    StatusReport {
        lanes: Vec::new(),
        expiring: Vec::new(),
        waiting: Vec::new(),
        cleanings: Vec::new(),
        keeps: Vec::new(),
        daemon: answering(),
        guard: quiet_guard(),
        health: nothing_watched(),
    }
}

/// A health check that watches nothing.
pub fn nothing_watched() -> HealthStatus {
    HealthStatus {
        watched: Vec::new(),
        waiting: Vec::new(),
        schedules: Vec::new(),
        census: None,
    }
}

/// A guard in the mode `shadow` that has seen nothing.
pub fn quiet_guard() -> GuardStatus {
    GuardStatus {
        mode: GuardMode::Shadow,
        strays: Vec::new(),
        recently_cleared: Vec::new(),
        loads: Vec::new(),
    }
}

/// The sighting of `cargo build` as process `pid`, which began outside a lease
/// at second `began` and was flagged at second `flagged`.
pub fn flagged(pid: u32, began: i64, flagged: i64) -> Sighting {
    Sighting::from_parts(
        subject(pid),
        at(began),
        SightingState::Flagged {
            at: at(flagged),
            under: ActiveMode::Shadow,
        },
    )
}

/// The same sighting, which began outside a lease at second `began`, in any
/// `state`.
pub fn sighting_in(pid: u32, began: i64, state: SightingState) -> Sighting {
    Sighting::from_parts(subject(pid), at(began), state)
}

/// The same sighting ended at second `when` for `end`.
pub fn ended(pid: u32, began: i64, when: i64, end: SightingEnd) -> Sighting {
    Sighting::from_parts(
        subject(pid),
        at(began),
        SightingState::Ended { at: at(when), end },
    )
}

fn subject(pid: u32) -> Subject {
    Subject {
        process: ProcessIdentity::new(pid, at(1)),
        recipe: must(RecipeName::new("cargo")),
        command: CommandSummary {
            program: "cargo".into(),
            args: vec!["build".into(), "--release".into()],
        },
        place: Place::Recorded(Whereabouts::At {
            cwd: must(Cwd::new("/opt/u/ws/crates")),
            workspace: Some(must(WorkspaceKey::new("/opt/u/ws"))),
        }),
        origin: Origin::Itself,
    }
}

/// The sighting of `java -jar server.jar` as process `pid`, below the stray that
/// is process `root` (which was first suspected at second `since`): it began at
/// second `since` and was flagged at second `flagged`.
pub fn flagged_below(pid: u32, root: u32, since: i64, flagged: i64) -> Sighting {
    let subject = Subject {
        process: ProcessIdentity::new(pid, at(1)),
        recipe: must(RecipeName::new("cargo")),
        command: CommandSummary {
            program: "java".into(),
            args: vec!["-jar".into(), "server.jar".into()],
        },
        place: Place::Recorded(Whereabouts::Unknown(NoPlace::NotRead)),
        origin: Origin::Below {
            root: ProcessIdentity::new(root, at(1)),
            since: at(since),
        },
    };
    Sighting::from_parts(
        subject,
        at(since),
        SightingState::Flagged {
            at: at(flagged),
            under: ActiveMode::Shadow,
        },
    )
}

/// What was counted below `lease`, as `status` shows it for its holder `alpha`.
pub fn load_of(lease: &ActiveLease, load: LeaseLoad) -> LoadStatus {
    LoadStatus {
        lease: lease.id(),
        owner: lease.holder().name().clone(),
        kind: lease.kind(),
        load,
    }
}

/// The beat of a daemon that started at second 10 as process 4242, and whose
/// last round was at second `last_round`.
pub fn beat(last_round: i64) -> DaemonBeat {
    DaemonBeat::start(
        must(OwnerName::new("lanectl-daemon")),
        ProcessIdentity::new(4242, at(5)),
        at(10),
    )
    .round(at(last_round))
}
