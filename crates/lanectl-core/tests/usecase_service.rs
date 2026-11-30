//! `service install | uninstall | status`, over a service manager that writes
//! and runs nothing: what the use cases hand to the port, what they hand back,
//! that printing never reaches the part of the port that does something, and
//! that they need nothing but a service manager (no store, no `App`).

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

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use common::service::{Call, ScriptedService};
use lanectl_core::app::ports::{
    Before, Definition, Differs, Installed, Invocation, ProgramExit, ServiceError, ServicePlan,
    ServiceRun, ServiceSpec, ServiceState, ServiceStep, SpecError, UninstallPlan, Uninstalled,
};
use lanectl_core::app::{
    InstallReport, ServiceMode, ServiceRequest, UninstallReport, service_install, service_status,
    service_uninstall,
};

fn request() -> ServiceRequest {
    let environment: BTreeMap<String, OsString> = [
        (
            "LANECTL_STATE_DIR".to_owned(),
            OsString::from("/state/lanectl"),
        ),
        ("PATH".to_owned(), OsString::from("/usr/bin:/bin")),
    ]
    .into();
    ServiceRequest {
        program: PathBuf::from("/opt/bin/lanectl"),
        state_dir: PathBuf::from("/state/lanectl"),
        environment,
    }
}

fn expected_spec() -> ServiceSpec {
    request().spec().unwrap()
}

fn plan() -> ServicePlan {
    ServicePlan {
        steps: vec![
            ServiceStep::WriteFile {
                path: PathBuf::from("/agents/job.plist"),
                content: "content".to_owned(),
            },
            ServiceStep::run(
                Invocation::new("manager", ["load", "/agents/job.plist"]),
                &[],
                None,
            ),
        ],
    }
}

fn removal() -> UninstallPlan {
    UninstallPlan::Remove {
        file: PathBuf::from("/agents/job.plist"),
        plan: ServicePlan {
            steps: vec![
                ServiceStep::run(Invocation::new("manager", ["unload"]), &[], None),
                ServiceStep::RemoveFile {
                    path: PathBuf::from("/agents/job.plist"),
                },
            ],
        },
    }
}

#[test]
fn the_spec_runs_the_program_with_daemon_and_logs_into_the_state_directory() {
    let spec = expected_spec();

    assert_eq!(spec.program(), "/opt/bin/lanectl");
    assert_eq!(spec.arguments(), ["daemon"]);
    assert_eq!(spec.log(), "/state/lanectl/daemon.log");
    assert_eq!(
        spec.environment()
            .get("LANECTL_STATE_DIR")
            .map(String::as_str),
        Some("/state/lanectl")
    );
    assert_eq!(
        spec.environment().get("PATH").map(String::as_str),
        Some("/usr/bin:/bin")
    );
}

#[tokio::test]
async fn the_service_use_cases_need_nothing_but_a_service_manager() {
    let manager = ScriptedService::default();

    service_install(&manager, &request(), ServiceMode::Apply)
        .await
        .unwrap();
    service_uninstall(&manager, ServiceMode::Apply)
        .await
        .unwrap();
    service_status(&manager, &request()).await.unwrap();

    assert_eq!(
        manager.calls().len(),
        4,
        "install, the plan of the uninstall, the uninstall, status: nothing else was asked of anything"
    );
}

#[tokio::test]
async fn an_install_hands_the_spec_to_the_port_and_returns_what_it_did() {
    let manager = ScriptedService::default();
    let installed = Installed {
        file: PathBuf::from("/agents/job.plist"),
        before: Before::Different {
            what: vec![Differs::Other],
        },
    };
    manager.installs(installed.clone());

    let report = service_install(&manager, &request(), ServiceMode::Apply)
        .await
        .unwrap();

    assert_eq!(report, InstallReport::Installed(installed));
    assert_eq!(manager.calls(), [Call::Install(expected_spec())]);
}

#[tokio::test]
async fn printing_an_install_asks_for_the_plan_and_never_installs() {
    let manager = ScriptedService::default();
    manager.plan_is(plan());

    let report = service_install(&manager, &request(), ServiceMode::Print)
        .await
        .unwrap();

    assert_eq!(report, InstallReport::Planned(plan()));
    assert_eq!(
        manager.calls(),
        [Call::PlanInstall(expected_spec())],
        "nothing that writes or runs was asked"
    );
}

#[tokio::test]
async fn an_uninstall_carries_out_the_plan_it_asked_for_and_returns_what_the_port_did() {
    let manager = ScriptedService::default();
    manager.uninstall_plan_is(removal());
    let removed = Uninstalled::Removed {
        file: PathBuf::from("/agents/job.plist"),
    };
    manager.uninstalls(removed.clone());

    let report = service_uninstall(&manager, ServiceMode::Apply)
        .await
        .unwrap();

    assert_eq!(report, UninstallReport::Uninstalled(removed));
    assert_eq!(
        manager.calls(),
        [Call::PlanUninstall, Call::Uninstall(removal())],
        "the port is given the very plan it made"
    );
}

#[tokio::test]
async fn printing_an_uninstall_returns_the_plan_a_real_run_would_carry_out_and_does_not_carry_it_out()
 {
    let manager = ScriptedService::default();
    manager.uninstall_plan_is(removal());

    let printed = service_uninstall(&manager, ServiceMode::Print)
        .await
        .unwrap();

    assert_eq!(printed, UninstallReport::Planned(removal()));
    assert_eq!(manager.calls(), [Call::PlanUninstall]);
}

#[tokio::test]
async fn with_nothing_installed_the_plan_says_so_in_both_modes_and_nothing_is_stopped() {
    let manager = ScriptedService::default();
    manager.uninstall_plan_is(UninstallPlan::NotInstalled);
    manager.uninstalls(Uninstalled::NotInstalled);

    let printed = service_uninstall(&manager, ServiceMode::Print)
        .await
        .unwrap();
    let applied = service_uninstall(&manager, ServiceMode::Apply)
        .await
        .unwrap();

    assert_eq!(
        printed,
        UninstallReport::Planned(UninstallPlan::NotInstalled)
    );
    assert_eq!(
        applied,
        UninstallReport::Uninstalled(Uninstalled::NotInstalled)
    );
    assert_eq!(
        manager.calls(),
        [
            Call::PlanUninstall,
            Call::PlanUninstall,
            Call::Uninstall(UninstallPlan::NotInstalled)
        ]
    );
}

#[tokio::test]
async fn status_gives_the_spec_to_the_port_and_returns_every_state_it_can_answer() {
    let manager = ScriptedService::default();
    let file = PathBuf::from("/agents/job.plist");
    let states = [
        ServiceState::NotInstalled,
        ServiceState::Installed {
            file: file.clone(),
            run: ServiceRun::Running { pid: 42 },
            definition: Definition::Current,
            installed: None,
        },
        ServiceState::Installed {
            file: file.clone(),
            run: ServiceRun::NotRunning {
                last_exit: Some(ProgramExit::Code(1)),
            },
            definition: Definition::Differs {
                what: vec![Differs::Other],
            },
            installed: None,
        },
        ServiceState::Installed {
            file: file.clone(),
            run: ServiceRun::Unknown,
            definition: Definition::Current,
            installed: None,
        },
        ServiceState::Installed {
            file,
            run: ServiceRun::ManagerFailed {
                invocation: Invocation::new("manager", ["print"]),
                exit: ProgramExit::Code(1),
                stderr: "denied".to_owned(),
            },
            definition: Definition::Current,
            installed: None,
        },
    ];

    for state in states {
        manager.is(state.clone());
        let answer = service_status(&manager, &request()).await.unwrap();
        assert_eq!(answer, state);
    }

    assert!(
        manager
            .calls()
            .iter()
            .all(|call| *call == Call::Status(expected_spec()))
    );
}

#[tokio::test]
async fn a_request_that_cannot_be_written_into_a_definition_fails_before_the_port_is_asked() {
    let manager = ScriptedService::default();
    let mut relative = request();
    relative.program = PathBuf::from("lanectl");
    let mut odd = request();
    odd.environment
        .insert("BAD".to_owned(), OsString::from("two\nlines"));
    let mut nameless = request();
    nameless
        .environment
        .insert("not a name".to_owned(), OsString::from("x"));
    let mut relative_settings = request();
    relative_settings
        .environment
        .insert("LANECTL_CONFIG".to_owned(), OsString::from("config.toml"));

    for (request, mode) in [
        (&relative, ServiceMode::Apply),
        (&relative, ServiceMode::Print),
        (&odd, ServiceMode::Apply),
        (&nameless, ServiceMode::Print),
        (&relative_settings, ServiceMode::Print),
    ] {
        let result = service_install(&manager, request, mode).await;
        assert!(
            matches!(result, Err(ServiceError::Spec(_))),
            "{request:?}: {result:?}"
        );
    }
    let status = service_status(&manager, &relative).await;
    assert!(matches!(
        status,
        Err(ServiceError::Spec(SpecError::NotAbsolute { .. }))
    ));
    let status = service_status(&manager, &relative_settings).await;
    assert!(matches!(
        status,
        Err(ServiceError::Spec(SpecError::NotAbsolute {
            what: "settings file",
            ..
        }))
    ));
    assert!(manager.calls().is_empty());
}

#[tokio::test]
async fn what_the_port_fails_with_reaches_the_caller_unchanged() {
    let manager = ScriptedService::default();
    manager.fail_next(ServiceError::CommandFailed {
        invocation: Invocation::new("manager", ["load"]),
        exit: ProgramExit::Code(5),
        stderr: "denied".to_owned(),
        note: None,
    });

    let result = service_install(&manager, &request(), ServiceMode::Apply).await;

    match result {
        Err(ServiceError::CommandFailed { exit, stderr, .. }) => {
            assert_eq!(exit, ProgramExit::Code(5));
            assert_eq!(stderr, "denied");
        }
        other => panic!("{other:?}"),
    }
    manager.fail_next(ServiceError::NoHome);
    let uninstall = service_uninstall(&manager, ServiceMode::Print).await;
    assert!(matches!(uninstall, Err(ServiceError::NoHome)));
    manager.fail_next(ServiceError::Unsupported { os: "plan9" });
    let status = service_status(&manager, &request()).await;
    assert!(matches!(
        status,
        Err(ServiceError::Unsupported { os: "plan9" })
    ));
}

#[tokio::test]
async fn a_plan_that_could_not_be_made_is_never_carried_out() {
    let manager = ScriptedService::default();
    manager.fail_next(ServiceError::NoHome);

    let result = service_uninstall(&manager, ServiceMode::Apply).await;

    assert!(matches!(result, Err(ServiceError::NoHome)));
    assert_eq!(manager.calls(), [Call::PlanUninstall]);
}
