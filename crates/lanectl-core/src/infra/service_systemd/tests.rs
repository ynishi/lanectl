//! The `--user` unit adapter, over a temporary directory and a runner that
//! runs nothing: no test reaches the real `systemctl` or the real
//! `$HOME/.config/systemd`. Rendering and parsing are pure, so these tests run on
//! every platform.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;

use super::*;
use crate::app::ports::{Before, Definition, Differs, PathNow, Registered};
use crate::infra::service_run::fake::FakeCommands;

fn spec_at(state: &Path, program: &str, extra: &[(&str, &str)]) -> ServiceSpec {
    let mut environment: BTreeMap<String, OsString> = BTreeMap::new();
    environment.insert("LANECTL_STATE_DIR".to_owned(), state.into());
    environment.insert("PATH".to_owned(), "/usr/bin:/bin".into());
    for (name, value) in extra {
        environment.insert((*name).to_owned(), (*value).into());
    }
    ServiceSpec::new(Path::new(program), state, &environment).unwrap()
}

/// A spec of fixed paths, for what only renders or plans.
fn spec_with(program: &str, extra: &[(&str, &str)]) -> ServiceSpec {
    spec_at(Path::new("/state"), program, extra)
}

fn spec() -> ServiceSpec {
    spec_with("/usr/local/bin/lanectl", &[])
}

/// A spec whose log directory is below `root`, so carrying out its plan stays
/// in the temporary directory.
fn spec_in(root: &Path, program: &str) -> ServiceSpec {
    spec_at(&root.join("state"), program, &[])
}

fn service_in(root: &Path) -> (SystemdService<FakeCommands>, FakeCommands) {
    let commands = FakeCommands::default();
    let dir = root.join("systemd").join("user");
    (SystemdService::new(Some(dir), commands.clone()), commands)
}

fn unit(root: &Path) -> PathBuf {
    root.join("systemd").join("user").join("lanectl.service")
}

/// What `systemctl show` says for a service in `active` with the usual
/// sub-state of it.
fn shown(active: &str, pid: u32, code: u32, status: i32) -> String {
    let sub = match active {
        "active" => "running",
        "inactive" => "dead",
        "failed" => "failed",
        "deactivating" => "stop-sigterm",
        _ => "start",
    };
    shown_in(active, sub, pid, code, status)
}

fn shown_in(active: &str, sub: &str, pid: u32, code: u32, status: i32) -> String {
    format!(
        "LoadState=loaded\nActiveState={active}\nSubState={sub}\nMainPID={pid}\nExecMainCode={code}\nExecMainStatus={status}\n"
    )
}

/// Puts a unit where the service keeps it, as an earlier install did.
fn installed_by_hand(root: &Path) {
    fs::create_dir_all(root.join("systemd").join("user")).unwrap();
    fs::write(unit(root), "an earlier unit").unwrap();
}

/// Plans and carries out an uninstall, as the use case does.
async fn uninstall_of(service: &SystemdService<FakeCommands>) -> Result<Uninstalled, ServiceError> {
    let plan = service.plan_uninstall().await?;
    service.uninstall(&plan).await
}

#[test]
fn the_unit_runs_the_daemon_restarts_it_after_a_failure_and_logs_to_one_file() {
    let text = render(&spec());

    assert_eq!(
        text,
        "[Unit]\n\
         Description=lanectl daemon: the build and test lane manager for local coding agents\n\
         \n\
         [Service]\n\
         ExecStart=/usr/local/bin/lanectl daemon\n\
         Environment=LANECTL_STATE_DIR=/state\n\
         Environment=PATH=/usr/bin:/bin\n\
         Restart=on-failure\n\
         RestartSec=30\n\
         StandardOutput=append:/state/daemon.log\n\
         StandardError=append:/state/daemon.log\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    );
}

#[test]
fn a_word_that_needs_it_is_quoted_for_systemd_and_not_for_a_shell() {
    let cases = [
        ("plain/word-1.2_3:@+=,", "plain/word-1.2_3:@+=,"),
        ("with space", "\"with space\""),
        ("a\"b", "\"a\\\"b\""),
        ("a\\b", "\"a\\\\b\""),
        ("100%", "\"100%%\""),
        ("$HOME", "\"$$HOME\""),
        ("it's", "\"it's\""),
        ("", "\"\""),
        ("a&b<c>", "\"a&b<c>\""),
    ];
    for (word, expected) in cases {
        assert_eq!(quoted(word, true), expected, "{word}");
    }
    assert_eq!(
        quoted("$HOME", false),
        "\"$HOME\"",
        "Environment= does not expand $"
    );
}

#[test]
fn a_path_with_spaces_and_special_characters_is_written_so_systemd_reads_it_back() {
    let text = render(&spec_with(
        "/Apps/my apps/100%/$lanectl \"x\"",
        &[("GREETING", "hello world & <you>")],
    ));

    assert!(
        text.contains("ExecStart=\"/Apps/my apps/100%%/$$lanectl \\\"x\\\"\" daemon\n"),
        "{text}"
    );
    assert!(
        text.contains("Environment=\"GREETING=hello world & <you>\"\n"),
        "{text}"
    );
}

#[test]
fn a_log_path_keeps_its_spaces_and_doubles_a_percent_sign() {
    let spec = ServiceSpec::new(
        Path::new("/bin/lanectl"),
        Path::new("/my state/100%"),
        &BTreeMap::new(),
    )
    .unwrap();

    let text = render(&spec);

    assert!(
        text.contains("StandardOutput=append:/my state/100%%/daemon.log\n"),
        "{text}"
    );
    assert!(!text.contains("Environment="), "{text}");
}

fn step(args: &[&str], absent: &'static [Absent], note: Option<FailureNote>) -> ServiceStep {
    ServiceStep::run(
        Invocation::new("systemctl", args.iter().copied()),
        absent,
        note,
    )
}

#[test]
fn the_plan_lists_the_directories_the_unit_and_the_commands_that_start_it() {
    let root = tempfile::tempdir().unwrap();
    let (service, _) = service_in(root.path());

    let plan = service.plan_install(&spec()).unwrap();

    assert_eq!(
        plan.steps,
        [
            ServiceStep::CreateDir {
                path: root.path().join("systemd").join("user")
            },
            ServiceStep::CreateDir {
                path: PathBuf::from("/state")
            },
            ServiceStep::WriteFile {
                path: unit(root.path()),
                content: render(&spec()),
            },
            step(&["--user", "daemon-reload"], &[], None),
            step(
                &["--user", "enable", "lanectl.service"],
                &[],
                Some(FailureNote::ConfigHomeMayDiffer)
            ),
            step(&["--user", "restart", "lanectl.service"], &[], None),
        ]
    );
}

#[tokio::test]
async fn the_plan_of_an_uninstall_disables_removes_and_reloads_when_there_is_a_unit() {
    let root = tempfile::tempdir().unwrap();
    installed_by_hand(root.path());
    let (service, _) = service_in(root.path());

    let plan = service.plan_uninstall().await.unwrap();

    assert_eq!(
        plan,
        UninstallPlan::Remove {
            file: unit(root.path()),
            plan: ServicePlan {
                steps: vec![
                    step(
                        &["--user", "disable", "--now", "lanectl.service"],
                        DISABLE_ABSENT,
                        Some(FailureNote::DefinitionKept {
                            file: unit(root.path())
                        })
                    ),
                    ServiceStep::RemoveFile {
                        path: unit(root.path())
                    },
                    step(&["--user", "daemon-reload"], &[], None),
                ]
            },
        }
    );
}

#[tokio::test]
async fn with_no_unit_the_plan_of_an_uninstall_is_empty_and_says_not_installed() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());

    let plan = service.plan_uninstall().await.unwrap();
    let done = service.uninstall(&plan).await.unwrap();

    assert_eq!(plan, UninstallPlan::NotInstalled);
    assert_eq!(done, Uninstalled::NotInstalled);
    assert!(commands.calls().is_empty(), "nothing is stopped");
}

#[tokio::test]
async fn making_a_plan_writes_nothing_and_runs_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());

    service.plan_install(&spec()).unwrap();
    service.plan_uninstall().await.unwrap();
    installed_by_hand(root.path());
    service.plan_uninstall().await.unwrap();

    assert!(commands.calls().is_empty());
    assert_eq!(
        std::fs::read_to_string(unit(root.path())).unwrap(),
        "an earlier unit",
        "making the plan of an uninstall only reads"
    );
}

#[tokio::test]
async fn what_a_dry_run_shows_is_what_the_real_run_carries_out() {
    let root = tempfile::tempdir().unwrap();
    installed_by_hand(root.path());
    let (service, commands) = service_in(root.path());

    let plan = service.plan_uninstall().await.unwrap();
    let UninstallPlan::Remove { plan: shown, .. } = &plan else {
        panic!("{plan:?}");
    };
    let planned: Vec<Invocation> = shown
        .steps
        .iter()
        .filter_map(|step| match step {
            ServiceStep::Run { invocation, .. } => Some(invocation.clone()),
            _ => None,
        })
        .collect();
    assert!(commands.invocations().is_empty(), "the dry run ran nothing");
    let done = service.uninstall(&plan).await.unwrap();

    assert_eq!(
        done,
        Uninstalled::Removed {
            file: unit(root.path())
        }
    );
    assert_eq!(commands.invocations(), planned);
    assert!(!unit(root.path()).exists());
}

#[tokio::test]
async fn an_install_writes_what_the_plan_says_and_runs_what_the_plan_says() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    let plan = service.plan_install(&spec).unwrap();

    let installed = service.install(&spec).await.unwrap();

    assert_eq!(installed.file, unit(root.path()));
    assert_eq!(installed.before, Before::Nothing);
    assert_eq!(
        tokio::fs::read_to_string(unit(root.path())).await.unwrap(),
        render(&spec)
    );
    let planned: Vec<Invocation> = plan
        .steps
        .iter()
        .filter_map(|step| match step {
            ServiceStep::Run { invocation, .. } => Some(invocation.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(commands.invocations(), planned);
}

#[tokio::test]
async fn installing_again_replaces_the_unit_and_restarts_the_service() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    service.install(&spec).await.unwrap();

    let same = service.install(&spec).await.unwrap();
    let moved = spec_in(root.path(), "/opt/lanectl/bin/lanectl");
    let different = service.install(&moved).await.unwrap();

    assert_eq!(
        same.before,
        Before::Same {
            path: PathNow::Same
        }
    );
    assert_eq!(
        different.before,
        Before::Different {
            what: vec![Differs::Program {
                installed: "/usr/local/bin/lanectl".to_owned(),
                now: "/opt/lanectl/bin/lanectl".to_owned(),
            }]
        }
    );
    assert_eq!(
        tokio::fs::read_to_string(unit(root.path())).await.unwrap(),
        render(&moved)
    );
    let restarts = commands
        .calls()
        .iter()
        .filter(|call| call.as_str() == "systemctl --user restart lanectl.service")
        .count();
    assert_eq!(restarts, 3);
}

#[tokio::test]
async fn a_command_that_fails_stops_the_install_and_says_what_systemctl_said() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    commands.answer(
        "systemctl --user enable",
        ProgramExit::Code(1),
        "",
        "Failed to connect to bus: No medium found\n",
    );

    let result = service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await;

    let Err(error) = result else {
        panic!("the install went through");
    };
    match &error {
        ServiceError::CommandFailed {
            invocation,
            stderr,
            note,
            ..
        } => {
            assert_eq!(
                invocation.to_string(),
                "systemctl --user enable lanectl.service"
            );
            assert!(stderr.contains("No medium found"));
            assert_eq!(note, &Some(FailureNote::ConfigHomeMayDiffer));
        }
        other => panic!("{other:?}"),
    }
    let text = error.to_string();
    assert!(text.contains("No medium found"), "{text}");
    assert!(
        text.contains("XDG_CONFIG_HOME") && text.contains("user manager"),
        "the text says where the unit may have been written wrongly: {text}"
    );
    assert!(
        !commands.calls().iter().any(|call| call.contains("restart")),
        "the steps after the failure did not run"
    );
}

#[tokio::test]
async fn an_uninstall_disables_removes_and_reloads_and_without_a_unit_does_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    assert_eq!(
        uninstall_of(&service).await.unwrap(),
        Uninstalled::NotInstalled
    );
    assert!(commands.calls().is_empty());

    service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap();
    let removed = uninstall_of(&service).await.unwrap();

    assert_eq!(
        removed,
        Uninstalled::Removed {
            file: unit(root.path())
        }
    );
    assert!(!unit(root.path()).exists());
    let calls = commands.calls();
    assert_eq!(
        &calls[calls.len() - 2..],
        [
            "systemctl --user disable --now lanectl.service",
            "systemctl --user daemon-reload"
        ]
    );
}

#[tokio::test]
async fn disable_now_passes_only_for_a_unit_that_is_not_loaded() {
    let tolerated = [(
        ProgramExit::Code(5),
        "Failed to disable unit: Unit lanectl.service not loaded.\n",
    )];
    let failures = [
        (ProgramExit::Code(5), "Failed to connect to bus\n"),
        (ProgramExit::Code(5), ""),
        (ProgramExit::Code(1), "Unit lanectl.service not loaded.\n"),
        (
            ProgramExit::Code(1),
            "Failed to connect to bus: No medium found\n",
        ),
        (ProgramExit::Code(1), ""),
        (ProgramExit::Signal(15), ""),
    ];
    for (exit, said) in tolerated {
        let root = tempfile::tempdir().unwrap();
        let (service, commands) = service_in(root.path());
        service
            .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
            .await
            .unwrap();
        commands.answer("systemctl --user disable", exit, "", said);

        let result = uninstall_of(&service).await;

        assert!(
            matches!(result, Ok(Uninstalled::Removed { .. })),
            "{exit:?} {said:?}: {result:?}"
        );
        assert!(!unit(root.path()).exists());
    }
    for (exit, said) in failures {
        let root = tempfile::tempdir().unwrap();
        let (service, commands) = service_in(root.path());
        service
            .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
            .await
            .unwrap();
        commands.answer("systemctl --user disable", exit, "", said);
        let before = commands.calls().len();

        let result = uninstall_of(&service).await;

        let Err(error) = result else {
            panic!("{exit:?} {said:?}: the uninstall went through");
        };
        assert!(
            matches!(&error, ServiceError::CommandFailed { exit: got, note: Some(FailureNote::DefinitionKept { .. }), .. } if *got == exit),
            "{exit:?} {said:?}: {error:?}"
        );
        assert!(error.to_string().contains("was left in place"), "{error}");
        assert!(
            unit(root.path()).exists(),
            "{exit:?} {said:?}: the unit file stays so the service can be removed by it"
        );
        assert_eq!(
            commands.calls().len(),
            before + 1,
            "nothing ran after the failure"
        );
    }
}

#[tokio::test]
async fn status_says_whether_the_service_runs_and_whether_the_unit_is_current() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    assert_eq!(
        service.status(&spec).await.unwrap(),
        ServiceState::NotInstalled
    );
    service.install(&spec).await.unwrap();
    commands.answer(
        "systemctl --user show",
        ProgramExit::Code(0),
        &shown("active", 777, 0, 0),
        "",
    );

    let current = service.status(&spec).await.unwrap();
    let upgraded = service
        .status(&spec_in(root.path(), "/opt/lanectl/bin/lanectl"))
        .await
        .unwrap();

    assert_eq!(
        current,
        ServiceState::Installed {
            file: unit(root.path()),
            run: ServiceRun::Running { pid: 777 },
            definition: Definition::Current,
            installed: read_back(&render(&spec)),
        }
    );
    assert!(matches!(
        upgraded,
        ServiceState::Installed {
            definition: Definition::Differs { .. },
            ..
        }
    ));
    assert_eq!(
        commands.calls().last().map(String::as_str),
        Some(
            "systemctl --user show lanectl.service --property=LoadState,ActiveState,SubState,MainPID,ExecMainCode,ExecMainStatus"
        )
    );
}

#[tokio::test]
async fn a_systemctl_that_fails_is_its_own_answer_garbage_is_unknown_and_one_that_cannot_start_is_an_error()
 {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    service.install(&spec).await.unwrap();
    commands.answer(
        "systemctl --user show",
        ProgramExit::Code(1),
        "",
        "Failed to connect to bus: No medium found\n",
    );

    let state = service.status(&spec).await.unwrap();

    assert_eq!(
        state,
        ServiceState::Installed {
            file: unit(root.path()),
            run: ServiceRun::ManagerFailed {
                invocation: Invocation::new(
                    "systemctl",
                    [
                        "--user",
                        "show",
                        "lanectl.service",
                        "--property=LoadState,ActiveState,SubState,MainPID,ExecMainCode,ExecMainStatus"
                    ]
                ),
                exit: ProgramExit::Code(1),
                stderr: "Failed to connect to bus: No medium found\n".to_owned(),
            },
            definition: Definition::Current,
            installed: read_back(&render(&spec)),
        }
    );
    commands.answer(
        "systemctl --user show",
        ProgramExit::Code(0),
        "not what was asked for\n",
        "",
    );
    let garbled = service.status(&spec).await.unwrap();
    assert!(matches!(
        garbled,
        ServiceState::Installed {
            run: ServiceRun::Unknown,
            ..
        }
    ));
    commands.cannot_start("systemctl");
    let result = service.status(&spec).await;
    assert!(
        matches!(result, Err(ServiceError::CommandNotRun { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn without_a_directory_every_call_says_there_is_no_home() {
    let commands = FakeCommands::default();
    let service = SystemdService::new(None, commands.clone());

    assert!(matches!(
        service.plan_install(&spec()),
        Err(ServiceError::NoHome)
    ));
    assert!(matches!(
        service.plan_uninstall().await,
        Err(ServiceError::NoHome)
    ));
    assert!(matches!(
        service.install(&spec()).await,
        Err(ServiceError::NoHome)
    ));
    assert!(matches!(
        service.status(&spec()).await,
        Err(ServiceError::NoHome)
    ));
    assert!(commands.calls().is_empty());
}

#[test]
fn a_running_service_has_its_main_pid() {
    assert_eq!(
        parse_show(&shown("active", 4242, 0, 0)),
        ServiceRun::Running { pid: 4242 }
    );
}

#[test]
fn a_service_that_is_not_running_says_how_it_ended_when_it_has_run() {
    let cases = [
        (shown("inactive", 0, 0, 0), None),
        (shown("inactive", 0, 1, 0), Some(ProgramExit::Code(0))),
        (shown("failed", 0, 1, 1), Some(ProgramExit::Code(1))),
        (shown("failed", 0, 2, 9), Some(ProgramExit::Signal(9))),
        (shown("failed", 0, 3, 11), Some(ProgramExit::Signal(11))),
    ];
    for (output, last_exit) in cases {
        assert_eq!(
            parse_show(&output),
            ServiceRun::NotRunning { last_exit },
            "{output}"
        );
    }
}

#[test]
fn a_daemon_that_ended_and_waits_to_be_started_again_is_not_running_with_the_last_exit() {
    let cases = [
        (
            shown_in("activating", "auto-restart", 0, 1, 1),
            Some(ProgramExit::Code(1)),
        ),
        (
            shown_in("activating", "auto-restart", 0, 2, 9),
            Some(ProgramExit::Signal(9)),
        ),
        (shown_in("activating", "auto-restart", 0, 0, 0), None),
    ];
    for (output, last_exit) in cases {
        assert_eq!(
            parse_show(&output),
            ServiceRun::NotRunning { last_exit },
            "{output}"
        );
    }
}

#[test]
fn activating_in_any_other_sub_state_is_unknown_because_it_is_neither_running_nor_stopped() {
    for sub in [
        "start",
        "start-pre",
        "start-post",
        "auto-restart-queued",
        "",
    ] {
        let output = shown_in("activating", sub, 0, 1, 1);
        assert_eq!(parse_show(&output), ServiceRun::Unknown, "{sub:?}");
    }
    assert_eq!(
        parse_show("ActiveState=activating\nExecMainCode=1\nExecMainStatus=1\n"),
        ServiceRun::Unknown,
        "without a sub-state it is not said that it waits to be restarted"
    );
}

#[test]
fn a_property_that_is_missing_is_unknown_and_not_a_service_that_never_ran() {
    for output in [
        "ActiveState=inactive\nSubState=dead\n",
        "ActiveState=inactive\nSubState=dead\nExecMainCode=0\n",
        "ActiveState=inactive\nSubState=dead\nExecMainStatus=0\n",
        "ActiveState=failed\nSubState=failed\nExecMainCode=1\n",
        "ActiveState=failed\nSubState=failed\nExecMainStatus=1\n",
        "ActiveState=activating\nSubState=auto-restart\n",
        "ActiveState=activating\nSubState=auto-restart\nExecMainCode=1\n",
        "ActiveState=active\nSubState=running\n",
    ] {
        assert_eq!(parse_show(output), ServiceRun::Unknown, "{output:?}");
    }
}

#[test]
fn what_is_not_understood_is_unknown() {
    for output in [
        String::new(),
        "nonsense".to_owned(),
        shown("activating", 0, 0, 0),
        shown("deactivating", 5, 0, 0),
        shown("active", 0, 0, 0),
        shown("failed", 0, 9, 1),
        "ActiveState=active\nMainPID=lots\n".to_owned(),
        "ActiveState=failed\nExecMainCode=x\nExecMainStatus=1\n".to_owned(),
        shown_in("reloading", "reload", 3, 1, 0),
    ] {
        assert_eq!(parse_show(&output), ServiceRun::Unknown, "{output:?}");
    }
}

#[test]
fn the_directory_follows_xdg_config_home_and_then_the_home() {
    let env = |pairs: &[(&str, &str)]| Environment::from_pairs(pairs.iter().copied());
    assert_eq!(
        user_unit_dir(&env(&[("XDG_CONFIG_HOME", "/cfg"), ("HOME", "/srv/u")])),
        Some(PathBuf::from("/cfg/systemd/user"))
    );
    assert_eq!(
        user_unit_dir(&env(&[("HOME", "/srv/u")])),
        Some(PathBuf::from("/srv/u/.config/systemd/user"))
    );
    assert_eq!(
        user_unit_dir(&env(&[("XDG_CONFIG_HOME", "relative"), ("HOME", "/srv/u")])),
        Some(PathBuf::from("/srv/u/.config/systemd/user"))
    );
    assert_eq!(user_unit_dir(&env(&[("HOME", "relative")])), None);
    assert_eq!(user_unit_dir(&env(&[])), None);
}

/// The facts of a spec, as `read_back` of its rendering gives them back.
fn facts_of(spec: &ServiceSpec) -> ServiceFacts {
    ServiceFacts {
        program: spec.program().to_owned(),
        environment: spec.environment().clone(),
    }
}

#[test]
fn a_rendered_unit_reads_back_as_the_facts_of_its_spec() {
    for spec in [
        spec(),
        spec_with(
            "/opt/my app/$lanectl%",
            &[("LANECTL_CONFIG", "/etc/\"q\" $x %y\\z.toml")],
        ),
        spec_with("/bin/lanectl", &[("EMPTY", ""), ("WITH_EQUALS", "a=b c")]),
    ] {
        assert_eq!(read_back(&render(&spec)), Some(facts_of(&spec)));
    }
}

#[test]
fn a_unit_that_only_differs_in_its_path_is_the_same() {
    let installed = render(&spec_with(
        "/usr/local/bin/lanectl",
        &[("PATH", "/shell/a:/bin")],
    ));
    let now = spec_with("/usr/local/bin/lanectl", &[("PATH", "/shell/b:/usr/bin")]);
    assert_eq!(
        Registered::compare(Some(&installed), &now, &FORMAT),
        Registered::Same {
            path: PathNow::Differs
        }
    );
}

#[test]
fn a_unit_of_another_state_directory_differs_in_that_variable() {
    let installed = render(&spec_at(
        Path::new("/state/a"),
        "/usr/local/bin/lanectl",
        &[],
    ));
    let now = spec_at(Path::new("/state/b"), "/usr/local/bin/lanectl", &[]);
    let Registered::Different { what } = Registered::compare(Some(&installed), &now, &FORMAT)
    else {
        panic!("the state directory differs");
    };
    assert!(
        what.contains(&Differs::Environment {
            name: "LANECTL_STATE_DIR".to_owned(),
            installed: Some("/state/a".to_owned()),
            now: Some("/state/b".to_owned()),
        }),
        "{what:?}"
    );
}

#[test]
fn a_unit_of_another_program_differs_in_the_program() {
    let installed = render(&spec_with("/old/lanectl", &[]));
    let now = spec_with("/new/lanectl", &[]);
    assert_eq!(
        Registered::compare(Some(&installed), &now, &FORMAT),
        Registered::Different {
            what: vec![Differs::Program {
                installed: "/old/lanectl".to_owned(),
                now: "/new/lanectl".to_owned(),
            }]
        }
    );
}

#[test]
fn a_unit_that_differs_only_in_its_template_differs_in_something_else() {
    let installed = render(&spec()).replace("Restart=on-failure", "Restart=always");
    assert_eq!(
        Registered::compare(Some(&installed), &spec(), &FORMAT),
        Registered::Different {
            what: vec![Differs::Other]
        }
    );
}

#[test]
fn a_text_that_cannot_be_read_back_differs_in_something_else() {
    for text in ["", "[Service]\nRestart=always\n", "ExecStart=\"unclosed\n"] {
        assert_eq!(read_back(text), None, "{text:?}");
        assert_eq!(
            Registered::compare(Some(text), &spec(), &FORMAT),
            Registered::Different {
                what: vec![Differs::Other]
            },
            "{text:?}"
        );
    }
}
