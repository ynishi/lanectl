//! The LaunchAgent adapter, over a temporary directory and a runner that runs
//! nothing: no test reaches the real `launchctl` or the real `$HOME/Library`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;

use super::*;
use crate::app::ports::{Before, Definition, Differs, PathNow, Registered};
use crate::infra::service_run::fake::{FakeClock, FakeCommands};

const UID: u32 = 501;

fn spec_at(state: &Path, program: &str, extra: &[(&str, &str)]) -> ServiceSpec {
    let mut environment: BTreeMap<String, OsString> = BTreeMap::new();
    environment.insert("LANECTL_STATE_DIR".to_owned(), state.into());
    environment.insert("PATH".to_owned(), "/usr/bin:/bin".into());
    for (name, value) in extra {
        environment.insert((*name).to_owned(), (*value).into());
    }
    ServiceSpec::new(Path::new(program), state, &environment).unwrap()
}

fn spec_with(program: &str, extra: &[(&str, &str)]) -> ServiceSpec {
    spec_at(Path::new("/state"), program, extra)
}

/// A spec for the program that `/state` does not hold: its log directory is
/// below `root`, so carrying out its plan stays in the temporary directory.
fn spec_in(root: &Path, program: &str) -> ServiceSpec {
    spec_at(&root.join("state"), program, &[])
}

/// A spec of fixed paths, for what only renders or plans.
fn spec() -> ServiceSpec {
    spec_with("/usr/local/bin/lanectl", &[])
}

type Service = LaunchdService<FakeCommands, FakeClock>;

/// A service whose definition goes in a directory of `root`, and the clock it
/// waits by. launchd says by default that the job is not loaded, as it does
/// once a job has gone.
fn service_timed(root: &Path) -> (Service, FakeCommands, FakeClock) {
    let commands = FakeCommands::default();
    commands.answer("launchctl print", ProgramExit::Code(113), "", "");
    let clock = FakeClock::default();
    let dir = root.join("LaunchAgents");
    (
        LaunchdService::new(Some(dir), UID, commands.clone(), clock.clone()),
        commands,
        clock,
    )
}

/// A service whose definition goes in a directory of `root`.
fn service_in(root: &Path) -> (Service, FakeCommands) {
    let (service, commands, _) = service_timed(root);
    (service, commands)
}

fn plist(root: &Path) -> PathBuf {
    root.join("LaunchAgents").join("local.lanectl.daemon.plist")
}

const RUNNING: &str = "gui/501/local.lanectl.daemon = {
\tactive count = 1
\tpath = /opt/u/Library/LaunchAgents/local.lanectl.daemon.plist
\ttype = LaunchAgent
\tstate = running

\tprogram = /usr/local/bin/lanectl
\targuments = {
\t\t/usr/local/bin/lanectl
\t\tdaemon
\t}

\tenvironment = {
\t\tLANECTL_STATE_DIR => /state
\t\tpid = not-the-pid
\t}

\tpid = 4242
\tforks = 0
\texecs = 1
\tlast exit code = (never exited)

\tproperties = keepalive | runatload
}
";

fn stopped(last: &str) -> String {
    format!(
        "gui/501/local.lanectl.daemon = {{\n\tstate = not running\n\n\tlast exit code = {last}\n}}\n"
    )
}

#[test]
fn the_property_list_has_the_label_the_command_the_log_and_the_restart_rules() {
    let text = render(&spec());

    for part in [
        "<key>Label</key>\n\t<string>local.lanectl.daemon</string>",
        "<array>\n\t\t<string>/usr/local/bin/lanectl</string>\n\t\t<string>daemon</string>\n\t</array>",
        "<key>LANECTL_STATE_DIR</key>\n\t\t<string>/state</string>",
        "<key>PATH</key>\n\t\t<string>/usr/bin:/bin</string>",
        "<key>StandardOutPath</key>\n\t<string>/state/daemon.log</string>",
        "<key>StandardErrorPath</key>\n\t<string>/state/daemon.log</string>",
        "<key>RunAtLoad</key>\n\t<true/>",
        "<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>",
        "<key>ThrottleInterval</key>\n\t<integer>30</integer>",
        "<key>ProcessType</key>\n\t<string>Background</string>",
    ] {
        assert!(text.contains(part), "{part:?} missing:\n{text}");
    }
    assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist"));
    assert!(text.ends_with("</dict>\n</plist>\n"));
}

#[test]
fn every_value_is_escaped_for_xml() {
    let text = render(&spec_with(
        "/Apps/a & b/<lanectl> \"q\" 'r'",
        &[("A", "x&y<z>\"'")],
    ));

    assert!(
        text.contains(
            "<string>/Apps/a &amp; b/&lt;lanectl&gt; &quot;q&quot; &apos;r&apos;</string>"
        ),
        "{text}"
    );
    assert!(
        text.contains("<key>A</key>\n\t\t<string>x&amp;y&lt;z&gt;&quot;&apos;</string>"),
        "{text}"
    );
    let raw = text
        .replace("&amp;", "")
        .replace("&lt;", "")
        .replace("&gt;", "");
    let raw = raw.replace("&quot;", "").replace("&apos;", "");
    assert!(!raw.contains('&'), "a bare ampersand is left:\n{text}");
}

#[test]
fn a_spec_without_variables_has_no_environment_dictionary() {
    let spec = ServiceSpec::new(
        Path::new("/bin/lanectl"),
        Path::new("/state"),
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(!render(&spec).contains("EnvironmentVariables"));
}

#[test]
fn the_plan_lists_the_directories_the_file_the_unload_and_the_load() {
    let root = tempfile::tempdir().unwrap();
    let (service, _) = service_in(root.path());

    let plan = service.plan_install(&spec()).unwrap();

    let dir = root.path().join("LaunchAgents");
    let file = plist(root.path());
    assert_eq!(
        plan.steps,
        [
            ServiceStep::CreateDir { path: dir },
            ServiceStep::CreateDir {
                path: PathBuf::from("/state")
            },
            ServiceStep::WriteFile {
                path: file.clone(),
                content: render(&spec()),
            },
            ServiceStep::run(
                Invocation::new("launchctl", ["bootout", "gui/501/local.lanectl.daemon"]),
                BOOTOUT_ABSENT,
                None,
            ),
            ServiceStep::AwaitGone {
                probe: Invocation::new("launchctl", ["print", "gui/501/local.lanectl.daemon"]),
                absent: PRINT_ABSENT,
                reader: PRINT_READER,
                within: Span::from_secs(10),
                every: Span::from_micros(250_000),
            },
            ServiceStep::run(
                Invocation::new(
                    "launchctl",
                    ["bootstrap", "gui/501", file.to_str().unwrap()]
                ),
                &[],
                Some(FailureNote::PreviousRemoved),
            ),
        ]
    );
}

/// Puts a definition where the service keeps it, as an earlier install did.
fn installed_by_hand(root: &Path) {
    fs::create_dir_all(root.join("LaunchAgents")).unwrap();
    fs::write(plist(root), "an earlier definition").unwrap();
}

#[tokio::test]
async fn the_plan_of_an_uninstall_unloads_and_removes_the_file_when_there_is_one() {
    let root = tempfile::tempdir().unwrap();
    installed_by_hand(root.path());
    let (service, _) = service_in(root.path());

    let plan = service.plan_uninstall().await.unwrap();

    assert_eq!(
        plan,
        UninstallPlan::Remove {
            file: plist(root.path()),
            plan: ServicePlan {
                steps: vec![
                    ServiceStep::run(
                        Invocation::new("launchctl", ["bootout", "gui/501/local.lanectl.daemon"]),
                        BOOTOUT_ABSENT,
                        Some(FailureNote::DefinitionKept {
                            file: plist(root.path())
                        }),
                    ),
                    ServiceStep::RemoveFile {
                        path: plist(root.path())
                    },
                ]
            },
        }
    );
}

#[tokio::test]
async fn with_no_definition_the_plan_of_an_uninstall_is_empty_and_says_not_installed() {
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
        std::fs::read_to_string(plist(root.path())).unwrap(),
        "an earlier definition",
        "making the plan of an uninstall only reads"
    );
    assert_eq!(
        std::fs::read_dir(root.path().join("LaunchAgents"))
            .unwrap()
            .count(),
        1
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
            file: plist(root.path())
        }
    );
    assert_eq!(commands.invocations(), planned);
    assert!(!plist(root.path()).exists());
}

#[tokio::test]
async fn an_install_writes_what_the_plan_says_and_runs_what_the_plan_says() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    let plan = service.plan_install(&spec).unwrap();

    let installed = service.install(&spec).await.unwrap();

    assert_eq!(installed.file, plist(root.path()));
    assert_eq!(installed.before, Before::Nothing);
    let written = tokio::fs::read_to_string(plist(root.path())).await.unwrap();
    let ServiceStep::WriteFile { content, .. } = &plan.steps[2] else {
        panic!("not a write: {:?}", plan.steps[2]);
    };
    assert_eq!(&written, content);
    let planned: Vec<Invocation> = plan
        .steps
        .iter()
        .filter_map(|step| match step {
            ServiceStep::Run { invocation, .. } => Some(invocation.clone()),
            ServiceStep::AwaitGone { probe, .. } => Some(probe.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(commands.invocations(), planned);
}

#[tokio::test]
async fn installing_again_replaces_the_definition_and_loads_it_again() {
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
        tokio::fs::read_to_string(plist(root.path())).await.unwrap(),
        render(&moved)
    );
    assert_eq!(
        commands.calls().len(),
        9,
        "bootout, print and bootstrap, three times"
    );
}

/// The three commands of an install that finds the job gone at once.
const LOADED_AT_ONCE: [&str; 3] = [
    "launchctl bootout gui/501/local.lanectl.daemon",
    "launchctl print gui/501/local.lanectl.daemon",
    "launchctl bootstrap gui/501 ",
];

#[tokio::test]
async fn an_install_loads_the_new_job_at_once_when_the_old_one_is_gone_at_once() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands, clock) = service_timed(root.path());

    service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap();

    let calls = commands.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    for (call, expected) in calls.iter().zip(LOADED_AT_ONCE) {
        assert!(call.starts_with(expected), "{call}");
    }
    assert!(clock.slept().is_empty(), "nothing was waited for");
}

#[tokio::test]
async fn an_install_waits_while_the_old_job_is_still_registered_and_loads_when_it_is_gone() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands, clock) = service_timed(root.path());
    commands.answer_once("launchctl print", ProgramExit::Code(0), RUNNING, "");
    commands.answer_once("launchctl print", ProgramExit::Code(0), RUNNING, "");

    service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap();

    let calls = commands.calls();
    let prints = calls
        .iter()
        .filter(|call| call.starts_with("launchctl print"))
        .count();
    assert_eq!(prints, 3, "asked until it said gone: {calls:?}");
    assert!(
        calls
            .last()
            .unwrap()
            .starts_with("launchctl bootstrap gui/501 "),
        "the load is the last command: {calls:?}"
    );
    assert_eq!(clock.slept(), [Span::from_micros(250_000); 2]);
}

#[tokio::test]
async fn an_install_whose_old_job_never_goes_stops_before_the_load_and_says_what_remains() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands, clock) = service_timed(root.path());
    commands.answer("launchctl print", ProgramExit::Code(0), RUNNING, "");

    let error = service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap_err();

    let said = error.to_string();
    assert!(said.contains("process 4242"), "{said}");
    assert!(said.contains("not loaded"), "{said}");
    let ServiceError::StillRegistered {
        invocation,
        waited,
        remains,
    } = error
    else {
        panic!("{said}");
    };
    assert_eq!(
        invocation.to_string(),
        "launchctl print gui/501/local.lanectl.daemon"
    );
    assert!(waited >= Span::from_secs(10), "{waited:?}");
    assert_eq!(*remains, ServiceRun::Running { pid: 4242 });
    assert!(
        commands
            .calls()
            .iter()
            .all(|call| !call.starts_with("launchctl bootstrap")),
        "bootstrap must not run: {:?}",
        commands.calls()
    );
    assert!(clock.slept().len() >= 39, "{:?}", clock.slept().len());
}

#[tokio::test]
async fn a_load_that_fails_after_the_old_job_went_says_that_nothing_is_registered_now() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands, _) = service_timed(root.path());
    commands.answer(
        "launchctl bootstrap",
        ProgramExit::Code(5),
        "",
        "Bootstrap failed: 5: Input/output error\n",
    );

    let error = service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap_err();

    let said = error.to_string();
    assert!(said.contains("exit status 5"), "{said}");
    assert!(said.contains("Input/output error"), "{said}");
    assert!(said.contains("taken out first"), "{said}");
    assert!(said.contains("not loaded"), "{said}");
    assert!(said.contains("lanectl service status"), "{said}");
    assert!(!said.contains("nothing is registered"), "{said}");
}

#[tokio::test]
async fn a_question_that_fails_while_waiting_stops_before_the_load_with_the_same_note() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands, _) = service_timed(root.path());
    commands.answer(
        "launchctl print",
        ProgramExit::Code(1),
        "",
        "Could not find domain\n",
    );

    let error = service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap_err();

    let said = error.to_string();
    assert!(said.contains("launchctl print"), "{said}");
    assert!(said.contains("Could not find domain"), "{said}");
    assert!(said.contains("taken out first"), "{said}");
    assert!(said.contains("lanectl service status"), "{said}");
    assert!(
        commands
            .calls()
            .iter()
            .all(|call| !call.starts_with("launchctl bootstrap")),
        "bootstrap must not run: {:?}",
        commands.calls()
    );
}

#[tokio::test]
async fn an_install_whose_load_fails_says_what_launchctl_said() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    commands.answer(
        "launchctl bootstrap",
        ProgramExit::Code(5),
        "",
        "Bootstrap failed: 5: Input/output error\n",
    );

    let result = service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await;

    match result {
        Err(ServiceError::CommandFailed {
            invocation,
            exit,
            stderr,
            ..
        }) => {
            assert!(
                invocation
                    .to_string()
                    .starts_with("launchctl bootstrap gui/501 ")
            );
            assert_eq!(exit, ProgramExit::Code(5));
            assert!(stderr.contains("Input/output error"));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_bootout_that_fails_because_nothing_was_loaded_does_not_stop_an_install() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    commands.answer(
        "launchctl bootout",
        ProgramExit::Code(3),
        "",
        "Boot-out failed: 3: No such process\n",
    );

    let installed = service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap();

    assert_eq!(installed.before, Before::Nothing);
    assert_eq!(commands.calls().len(), 3);
}

/// Plans and carries out an uninstall, as the use case does.
async fn uninstall_of(service: &Service) -> Result<Uninstalled, ServiceError> {
    let plan = service.plan_uninstall().await?;
    service.uninstall(&plan).await
}

#[tokio::test]
async fn bootout_passes_only_for_a_job_that_is_not_loaded() {
    let tolerated = [
        (ProgramExit::Code(113), "Could not find service\n"),
        (ProgramExit::Code(113), ""),
        (
            ProgramExit::Code(3),
            "Boot-out failed: 3: No such process\n",
        ),
    ];
    let failures = [
        (ProgramExit::Code(3), "Boot-out failed: 3: something else\n"),
        (ProgramExit::Code(3), ""),
        (ProgramExit::Code(1), "Could not find service\n"),
        (
            ProgramExit::Code(5),
            "Boot-out failed: 5: Input/output error\n",
        ),
        (
            ProgramExit::Code(36),
            "Boot-out failed: 36: Operation now in progress\n",
        ),
        (ProgramExit::Code(112), ""),
        (ProgramExit::Signal(9), ""),
    ];
    for (exit, said) in tolerated {
        let root = tempfile::tempdir().unwrap();
        let (service, commands) = service_in(root.path());
        commands.answer("launchctl bootout", exit, "", said);

        let result = service
            .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
            .await;

        assert!(result.is_ok(), "{exit:?} {said:?}: {result:?}");
        assert_eq!(
            commands.calls().len(),
            3,
            "bootout, print, bootstrap ran: {exit:?}"
        );
    }
    for (exit, said) in failures {
        let root = tempfile::tempdir().unwrap();
        let (service, commands) = service_in(root.path());
        commands.answer("launchctl bootout", exit, "", said);

        let result = service
            .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
            .await;

        assert!(
            matches!(&result, Err(ServiceError::CommandFailed { exit: got, .. }) if *got == exit),
            "{exit:?} {said:?}: {result:?}"
        );
        assert_eq!(
            commands.calls().len(),
            1,
            "bootstrap did not run after: {exit:?}"
        );
    }
}

#[tokio::test]
async fn an_uninstall_unloads_and_removes_the_file_and_without_one_does_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());

    assert_eq!(
        uninstall_of(&service).await.unwrap(),
        Uninstalled::NotInstalled
    );
    assert!(
        commands.calls().is_empty(),
        "nothing is run without a definition"
    );

    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    service.install(&spec).await.unwrap();
    let removed = uninstall_of(&service).await.unwrap();

    assert_eq!(
        removed,
        Uninstalled::Removed {
            file: plist(root.path())
        }
    );
    assert!(!plist(root.path()).exists());
    assert_eq!(
        commands.calls().last().map(String::as_str),
        Some("launchctl bootout gui/501/local.lanectl.daemon")
    );
    assert_eq!(
        uninstall_of(&service).await.unwrap(),
        Uninstalled::NotInstalled
    );
}

#[tokio::test]
async fn an_uninstall_of_a_job_that_was_not_loaded_still_removes_the_definition() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap();
    commands.answer(
        "launchctl bootout",
        ProgramExit::Code(113),
        "",
        "Could not find service\n",
    );

    let removed = uninstall_of(&service).await.unwrap();

    assert!(matches!(removed, Uninstalled::Removed { .. }));
    assert!(!plist(root.path()).exists());
}

#[tokio::test]
async fn an_uninstall_whose_bootout_fails_keeps_the_definition_and_says_so() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    service
        .install(&spec_in(root.path(), "/usr/local/bin/lanectl"))
        .await
        .unwrap();
    commands.answer(
        "launchctl bootout",
        ProgramExit::Code(5),
        "",
        "Boot-out failed: 5: Input/output error\n",
    );

    let result = uninstall_of(&service).await;

    let Err(error) = result else {
        panic!("the uninstall went through");
    };
    assert!(
        matches!(&error, ServiceError::CommandFailed { exit: ProgramExit::Code(5), note: Some(FailureNote::DefinitionKept { file }), .. } if *file == plist(root.path())),
        "{error:?}"
    );
    let text = error.to_string();
    assert!(text.contains("Input/output error"), "{text}");
    assert!(text.contains("was left in place"), "{text}");
    assert!(
        text.contains(plist(root.path()).to_str().unwrap()),
        "{text}"
    );
    assert!(
        plist(root.path()).exists(),
        "the definition is still there, so the job can be removed by it"
    );
}

#[tokio::test]
async fn status_without_a_definition_is_not_installed_and_asks_nobody() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());

    assert_eq!(
        service.status(&spec()).await.unwrap(),
        ServiceState::NotInstalled
    );
    assert!(commands.calls().is_empty());
}

#[tokio::test]
async fn status_says_whether_the_job_runs_and_whether_the_file_is_current() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    service.install(&spec).await.unwrap();
    commands.answer("launchctl print", ProgramExit::Code(0), RUNNING, "");

    let current = service.status(&spec).await.unwrap();
    let after_upgrade = service
        .status(&spec_in(root.path(), "/opt/lanectl/bin/lanectl"))
        .await
        .unwrap();

    assert_eq!(
        current,
        ServiceState::Installed {
            file: plist(root.path()),
            run: ServiceRun::Running { pid: 4242 },
            definition: Definition::Current,
            installed: read_back(&render(&spec)),
        }
    );
    assert!(matches!(
        after_upgrade,
        ServiceState::Installed {
            definition: Definition::Differs { .. },
            ..
        }
    ));
    assert_eq!(
        commands.calls().last().map(String::as_str),
        Some("launchctl print gui/501/local.lanectl.daemon")
    );
}

#[tokio::test]
async fn a_job_that_is_not_loaded_is_not_running_a_failed_command_is_its_own_answer_and_garbage_is_unknown()
 {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    service.install(&spec).await.unwrap();

    commands.answer(
        "launchctl print",
        ProgramExit::Code(113),
        "",
        "Could not find service",
    );
    let not_loaded = service.status(&spec).await.unwrap();
    commands.answer(
        "launchctl print",
        ProgramExit::Code(1),
        "",
        "Could not find domain\n",
    );
    let denied = service.status(&spec).await.unwrap();
    commands.answer("launchctl print", ProgramExit::Signal(9), "", "");
    let killed = service.status(&spec).await.unwrap();
    commands.answer("launchctl print", ProgramExit::Code(0), "no idea\n", "");
    let garbled = service.status(&spec).await.unwrap();

    let run = |state: ServiceState| match state {
        ServiceState::Installed { run, .. } => run,
        ServiceState::NotInstalled => panic!("not installed"),
    };
    let print = Invocation::new("launchctl", ["print", "gui/501/local.lanectl.daemon"]);
    assert_eq!(run(not_loaded), ServiceRun::NotRunning { last_exit: None });
    assert_eq!(
        run(denied),
        ServiceRun::ManagerFailed {
            invocation: print.clone(),
            exit: ProgramExit::Code(1),
            stderr: "Could not find domain\n".to_owned(),
        },
        "a command that failed is not 'the answer was not understood'"
    );
    assert_eq!(
        run(killed),
        ServiceRun::ManagerFailed {
            invocation: print,
            exit: ProgramExit::Signal(9),
            stderr: String::new(),
        }
    );
    assert_eq!(
        run(garbled),
        ServiceRun::Unknown,
        "an answer that could not be read stays unknown"
    );
}

#[tokio::test]
async fn a_launchctl_that_cannot_be_started_is_an_error_not_a_guess() {
    let root = tempfile::tempdir().unwrap();
    let (service, commands) = service_in(root.path());
    let spec = spec_in(root.path(), "/usr/local/bin/lanectl");
    service.install(&spec).await.unwrap();
    commands.cannot_start("launchctl");

    let result = service.status(&spec).await;

    assert!(
        matches!(result, Err(ServiceError::CommandNotRun { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn without_a_home_directory_every_call_says_so() {
    let commands = FakeCommands::default();
    let service = LaunchdService::new(None, UID, commands.clone(), FakeClock::default());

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
fn the_answer_of_launchctl_print_is_read_for_its_top_level_properties_only() {
    assert_eq!(parse_print(RUNNING), ServiceRun::Running { pid: 4242 });
}

#[test]
fn a_job_that_is_not_running_says_how_it_ended_when_it_says() {
    let cases = [
        ("(never exited)", ServiceRun::NotRunning { last_exit: None }),
        (
            "0",
            ServiceRun::NotRunning {
                last_exit: Some(ProgramExit::Code(0)),
            },
        ),
        (
            "78: EX_CONFIG",
            ServiceRun::NotRunning {
                last_exit: Some(ProgramExit::Code(78)),
            },
        ),
        ("what", ServiceRun::Unknown),
    ];
    for (last, expected) in cases {
        assert_eq!(parse_print(&stopped(last)), expected, "{last}");
    }
    let signalled = "x = {\n\tstate = not running\n\tlast exit code = (never exited)\n\tlast terminating signal = Killed: 9\n}\n";
    assert_eq!(
        parse_print(signalled),
        ServiceRun::NotRunning {
            last_exit: Some(ProgramExit::Signal(9))
        }
    );
    let no_exit = "x = {\n\tstate = waiting\n}\n";
    assert_eq!(
        parse_print(no_exit),
        ServiceRun::NotRunning { last_exit: None }
    );
}

#[test]
fn what_is_not_understood_is_unknown() {
    for text in [
        "",
        "garbage\nwithout properties\n",
        "x = {\n\tstate = running\n}\n",
        "x = {\n\tstate = running\n\tpid = none\n}\n",
        "x = {\n\tstate = running\n\tpid = 0\n}\n",
        "x = {\n\tstate = exiting\n}\n",
        "x = {\n\tpid = 5\n}\n",
        "x = {\n\tstate = not running\n\tlast terminating signal = sideways\n}\n",
    ] {
        assert_eq!(parse_print(text), ServiceRun::Unknown, "{text:?}");
    }
}

#[test]
fn the_directory_is_in_the_home_when_the_home_is_an_absolute_path() {
    let env = |pairs: &[(&str, &str)]| Environment::from_pairs(pairs.iter().copied());
    assert_eq!(
        launch_agents_dir(&env(&[("HOME", "/opt/u")])),
        Some(PathBuf::from("/opt/u/Library/LaunchAgents"))
    );
    assert_eq!(launch_agents_dir(&env(&[("HOME", "relative")])), None);
    assert_eq!(launch_agents_dir(&env(&[("HOME", "")])), None);
    assert_eq!(launch_agents_dir(&env(&[])), None);
}

/// The facts of a spec, as `read_back` of its rendering gives them back.
fn facts_of(spec: &ServiceSpec) -> ServiceFacts {
    ServiceFacts {
        program: spec.program().to_owned(),
        environment: spec.environment().clone(),
    }
}

#[test]
fn a_rendered_definition_reads_back_as_the_facts_of_its_spec() {
    for spec in [
        spec(),
        spec_with(
            "/opt/a & b/<lanectl>",
            &[("LANECTL_CONFIG", "/etc/\"q\"'s&lt;.toml")],
        ),
        spec_with("/bin/lanectl", &[("EMPTY", "")]),
    ] {
        assert_eq!(read_back(&render(&spec)), Some(facts_of(&spec)));
    }
}

#[test]
fn a_definition_that_only_differs_in_its_path_is_the_same() {
    let installed = render(&spec_with(
        "/usr/local/bin/lanectl",
        &[("PATH", "/shell/a:/bin")],
    ));
    let now = spec_with("/usr/local/bin/lanectl", &[("PATH", "/shell/b:/usr/bin")]);
    assert_eq!(
        Registered::compare(Some(&installed), &now, &FORMAT),
        Registered::Same {
            path: PathNow::Differs
        },
        "the same, and the PATH is said to differ for an install to say it"
    );
}

#[test]
fn a_definition_with_no_path_is_the_same_as_a_spec_that_has_one() {
    let installed = render(&spec().with_variable("PATH", None));
    assert_eq!(
        Registered::compare(Some(&installed), &spec(), &FORMAT),
        Registered::Same {
            path: PathNow::Differs
        }
    );
}

#[test]
fn a_definition_of_another_state_directory_differs_in_that_variable() {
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
fn a_definition_of_another_program_differs_in_the_program() {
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
fn a_definition_that_differs_only_in_its_template_differs_in_something_else() {
    let installed = render(&spec()).replace("<integer>30</integer>", "<integer>99</integer>");
    assert_eq!(
        Registered::compare(Some(&installed), &spec(), &FORMAT),
        Registered::Different {
            what: vec![Differs::Other]
        }
    );
}

#[test]
fn a_text_that_cannot_be_read_back_differs_in_something_else() {
    for text in [
        "",
        "not a plist",
        "\t<key>ProgramArguments</key>\n\t<array>\n",
    ] {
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
