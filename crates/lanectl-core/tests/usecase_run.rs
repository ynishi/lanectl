//! `run` once it holds a slot: how the child is started, recorded and ended.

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

use common::{
    ChildScript, EARLIER, Failure, Harness, START, StartFailure, active, ended, event_kinds,
    killed, run_request, secs, settings, signaled, the_job, the_lease,
};
use lanectl_core::app::settings::{PartialRecipe, PartialSettings};
use lanectl_core::app::{RunReport, Untracked};
use lanectl_core::domain::ids::{EnvName, RecipeName};
use lanectl_core::domain::job::{ChildExit, JobEnd, JobState, RunOutcome, SpawnFailure};
use lanectl_core::domain::lease::{LeaseEnd, LeaseExpiry};
use lanectl_core::domain::owner::{Evidence, ProcessIdentity};

const CHILD: u32 = 4242;

fn own() -> ProcessIdentity {
    ProcessIdentity::new(100, EARLIER)
}

fn child() -> ProcessIdentity {
    ProcessIdentity::new(CHILD, EARLIER)
}

fn holder_evidence(h: &Harness) -> Evidence {
    ended(&the_lease(&h.store, "agent"))
        .holder()
        .evidence()
        .clone()
}

#[tokio::test]
async fn a_child_that_ends_finishes_its_job_and_its_lease() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner.script_child(ChildScript::exits(CHILD, secs(3), 0));

    let report = h.app.run(run_request("cargo", &["build"])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    let job = the_job(&h.store, "agent");
    let JobState::Finished { end, .. } = job.state() else {
        panic!("the job is {:?}", job.state());
    };
    assert_eq!(
        *end,
        JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(0)))
    );
    assert_eq!(
        ended(&the_lease(&h.store, "agent")).end(),
        LeaseEnd::Finished
    );
    assert_eq!(event_kinds(&h.store), ["queued", "granted", "finished"]);
}

#[tokio::test]
async fn the_child_gets_the_command_the_workspace_and_the_recipe_environment() {
    let mut cargo = PartialRecipe::default();
    cargo
        .env
        .insert(EnvName::new("CARGO_BUILD_JOBS").unwrap(), "2".to_owned());
    let h = Harness::with_settings(settings(|args: &mut PartialSettings| {
        args.recipes
            .insert(RecipeName::new("cargo").unwrap(), cargo);
    }));
    h.workspaces.detect(&["cargo"]);
    h.processes.set_present(CHILD, EARLIER);
    h.runner.script_child(ChildScript::exits(CHILD, secs(1), 0));

    h.app
        .run(run_request("cargo", &["test", "--workspace"]))
        .await
        .unwrap();

    let spawned = h.runner.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].command.program(), "cargo");
    assert_eq!(spawned[0].command.args(), ["test", "--workspace"]);
    assert_eq!(spawned[0].location.as_path().to_str(), Some("/work/main"));
    let jobs = EnvName::new("CARGO_BUILD_JOBS").unwrap();
    assert_eq!(spawned[0].env.get(&jobs).map(String::as_str), Some("2"));
}

#[tokio::test]
async fn a_child_that_cannot_start_is_recorded_as_not_started() {
    let cases = [
        (StartFailure::NotFound, SpawnFailure::NotFound),
        (StartFailure::NotExecutable, SpawnFailure::NotExecutable),
        (StartFailure::Other, SpawnFailure::Other),
    ];
    for (planted, recorded) in cases {
        let h = Harness::new();
        h.runner.script_failure(planted);

        let report = h.app.run(run_request("nope", &[])).await.unwrap();

        let RunReport::NotStarted { failure, .. } = report else {
            panic!("{planted:?} gave {report:?}");
        };
        assert_eq!(failure, recorded);
        let job = the_job(&h.store, "agent");
        let JobState::Finished { end, .. } = job.state() else {
            panic!("the job is {:?}", job.state());
        };
        assert_eq!(*end, JobEnd::Ran(RunOutcome::NotStarted(recorded)));
        assert_eq!(
            ended(&the_lease(&h.store, "agent")).end(),
            LeaseEnd::Finished
        );
    }
}

#[tokio::test]
async fn both_processes_read_so_the_child_joins_the_evidence() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner.script_child(ChildScript::exits(CHILD, secs(1), 0));

    h.app.run(run_request("true", &[])).await.unwrap();

    let expected = Evidence::Processes {
        first: own(),
        rest: vec![child()],
    };
    assert_eq!(holder_evidence(&h), expected);
}

#[tokio::test]
async fn a_child_that_already_ended_is_not_added_and_its_result_stands() {
    let h = Harness::new();
    h.runner.script_child(ChildScript::exits(CHILD, secs(0), 3));

    let report = h.app.run(run_request("true", &[])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(3))),
        "{report:?}"
    );
    assert_eq!(holder_evidence(&h), Evidence::process(own()));
    let job = the_job(&h.store, "agent");
    let JobState::Finished { end, .. } = job.state() else {
        panic!("the job is {:?}", job.state());
    };
    assert_eq!(
        *end,
        JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(3)))
    );
}

#[tokio::test]
async fn when_lanectl_cannot_read_itself_the_child_alone_is_the_evidence() {
    let h = Harness::new();
    h.processes.clear_current();
    h.processes.set_present(CHILD, EARLIER);
    h.runner.script_child(ChildScript::exits(CHILD, secs(1), 0));

    let report = h.app.run(run_request("true", &[])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    assert_eq!(holder_evidence(&h), Evidence::process(child()));
}

#[tokio::test]
async fn when_nothing_can_be_read_the_run_goes_on_with_heartbeats_alone() {
    let h = Harness::new();
    h.processes.go_blind();
    h.runner.script_child(ChildScript::exits(CHILD, secs(1), 0));

    let report = h.app.run(run_request("true", &[])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    assert_eq!(holder_evidence(&h), Evidence::HeartbeatOnly);
    let job = the_job(&h.store, "agent");
    let JobState::Finished { end, .. } = job.state() else {
        panic!("the job is {:?}", job.state());
    };
    assert_eq!(
        *end,
        JobEnd::Ran(RunOutcome::Completed(ChildExit::Exited(0)))
    );
}

#[tokio::test]
async fn a_child_that_cannot_be_read_while_lanectl_can_is_stopped() {
    let h = Harness::new();
    h.processes.set_unreadable(CHILD);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0));

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    assert!(
        matches!(
            report,
            RunReport::ChildUntracked(Untracked::Unidentified(_))
        ),
        "{report:?}"
    );
    assert!(h.runner.children()[0].killed_at().is_some());
    let job = the_job(&h.store, "agent");
    let JobState::Finished { end, .. } = job.state() else {
        panic!("the job is {:?}", job.state());
    };
    assert_eq!(*end, JobEnd::Ran(RunOutcome::Completed(killed())));
}

#[tokio::test]
async fn a_lease_that_ended_before_the_child_was_added_stops_the_child() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0));
    let store = h.store.clone();
    let lanes = h.app.settings().lanes().to_vec();
    h.store
        .after_write(1, move || store.reclaim_everything(lanes, START));

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    let RunReport::ChildUntracked(Untracked::LeaseEnded(end)) = report else {
        panic!("{report:?}");
    };
    assert_eq!(end, LeaseEnd::Expired(LeaseExpiry::OwnerGone));
    assert!(h.runner.children()[0].killed_at().is_some());
    assert!(matches!(
        the_job(&h.store, "agent").state(),
        JobState::Expired { .. }
    ));
}

#[tokio::test]
async fn a_lease_missing_from_the_store_stops_the_child() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0));
    let store = h.store.clone();
    h.store
        .after_write(1, move || store.forget_jobs_and_leases());

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    assert!(
        matches!(report, RunReport::ChildUntracked(Untracked::LeaseNotFound)),
        "{report:?}"
    );
    assert!(h.runner.children()[0].killed_at().is_some());
}

#[tokio::test]
async fn a_failed_write_that_adds_the_child_stops_the_child() {
    for failure in [Failure::Busy, Failure::Query] {
        let h = Harness::new();
        h.processes.set_present(CHILD, EARLIER);
        h.runner
            .script_child(ChildScript::exits(CHILD, secs(3600), 0));
        h.store.fail_write(2, failure);

        let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

        assert!(
            matches!(report, RunReport::ChildUntracked(Untracked::NotWritten(_))),
            "{failure:?} gave {report:?}"
        );
        assert!(h.runner.children()[0].killed_at().is_some());
        let lease = the_lease(&h.store, "agent");
        assert_eq!(ended(&lease).end(), LeaseEnd::Finished);
    }
}

#[tokio::test]
async fn a_heartbeat_that_cannot_be_written_does_not_stop_the_child() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(35), 0));
    h.store.fail_write(3, Failure::Busy);
    h.store.fail_write(4, Failure::Query);

    let report = h.app.run(run_request("make", &[])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    assert!(
        h.store.writes() > 5,
        "heartbeats went on after the failures"
    );
    assert_eq!(
        ended(&the_lease(&h.store, "agent")).end(),
        LeaseEnd::Finished
    );
    assert_eq!(event_kinds(&h.store), ["queued", "granted", "finished"]);
}

#[tokio::test]
async fn a_lease_lost_while_running_stops_the_heartbeats_and_the_child_goes_on() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(35), 0));
    let store = h.store.clone();
    let lanes = h.app.settings().lanes().to_vec();
    h.store
        .after_write(2, move || store.reclaim_everything(lanes, START));

    let report = h.app.run(run_request("make", &[])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(0))),
        "{report:?}"
    );
    // First write, adding the child, one heartbeat that found the lease ended,
    // and the attempt to finish it.
    assert_eq!(h.store.writes(), 4);
    assert!(matches!(
        the_job(&h.store, "agent").state(),
        JobState::Expired { .. }
    ));
    assert_eq!(event_kinds(&h.store), ["queued", "granted", "expired"]);
}

#[tokio::test]
async fn a_failed_write_of_the_end_still_reports_the_childs_result() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner.script_child(ChildScript::exits(CHILD, secs(0), 7));
    h.store.fail_write(3, Failure::Query);

    let report = h.app.run(run_request("make", &[])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Exited(7))),
        "{report:?}"
    );
    assert!(matches!(
        the_job(&h.store, "agent").state(),
        JobState::Running { .. }
    ));
    active(&the_lease(&h.store, "agent"));
}

#[tokio::test]
async fn a_child_whose_end_cannot_be_learned_is_killed_and_reported_as_an_error() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0).failing_wait());

    let result = h.app.run(run_request("make", &[])).await;

    assert!(
        matches!(result, Err(lanectl_core::app::RunError::Wait(_))),
        "{result:?}"
    );
    assert!(h.runner.children()[0].killed_at().is_some());
    active(&the_lease(&h.store, "agent"));
}

#[tokio::test]
async fn a_child_that_dies_on_a_signal_is_reported_with_that_signal() {
    let h = Harness::new();
    h.processes.set_present(CHILD, EARLIER);
    h.runner
        .script_child(ChildScript::exits(CHILD, secs(3600), 0).dies_on_signal(signaled(15)));
    h.signals
        .push_after(secs(5), lanectl_core::domain::job::Signal::Terminate);

    let report = h.app.run(run_request("sleep", &["3600"])).await.unwrap();

    assert!(
        matches!(report, RunReport::Ran(ChildExit::Signaled(s)) if s.get() == 15),
        "{report:?}"
    );
}
