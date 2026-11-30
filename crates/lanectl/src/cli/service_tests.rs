//! `service install | uninstall | status`: the arguments, the help, what is
//! printed in text and in JSON, and the exit codes.

use std::collections::BTreeMap;
use std::path::PathBuf;

use clap::CommandFactory as _;
use clap::Parser as _;
use lanectl::app::ports::{
    Absent, Before, Definition, Differs, FailureNote, Installed, Invocation, PathNow, ProgramExit,
    ServiceError, ServiceFacts, ServicePlan, ServiceRun, ServiceState, ServiceStep, StateReader,
    UninstallPlan, Uninstalled,
};
use lanectl::app::{InstallReport, UninstallReport};
use lanectl::domain::time::Span;
use lanectl::infra::{Environment, Locations};
use serde_json::json;

use super::args::{Cli, Command, ServiceCommand};
use super::commands::service_request;
use super::dto::to_json;
use super::error::{CliError, report};
use super::exit::{CliOutcome, exit_code};
use super::explain::stderr_text;
use super::text::stdout_text;

/// What a `launchctl bootout` of a job that is not loaded says.
const NOT_LOADED: &[Absent] = &[Absent::code(113), Absent::code_saying(3, "No such process")];

/// What a `launchctl print` of a job that is not loaded says.
const GONE: &[Absent] = &[Absent::code(113)];

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("lanectl").chain(args.iter().copied()))
}

fn action(args: &[&str]) -> ServiceCommand {
    match parse(args).unwrap().command {
        Command::Service { action } => action,
        other => panic!("not service: {other:?}"),
    }
}

fn json_of(outcome: &CliOutcome) -> serde_json::Value {
    serde_json::from_str(&to_json(outcome).unwrap().unwrap()).unwrap()
}

fn plan() -> ServicePlan {
    ServicePlan {
        steps: vec![
            ServiceStep::CreateDir {
                path: PathBuf::from("/srv/u/Library/LaunchAgents"),
            },
            ServiceStep::WriteFile {
                path: PathBuf::from("/srv/u/Library/LaunchAgents/job.plist"),
                content: "<plist>\n\t<x/>\n</plist>\n".to_owned(),
            },
            ServiceStep::run(
                Invocation::new("launchctl", ["bootout", "gui/501/job"]),
                NOT_LOADED,
                Some(FailureNote::DefinitionKept {
                    file: PathBuf::from("/srv/u/Library/LaunchAgents/job.plist"),
                }),
            ),
            ServiceStep::AwaitGone {
                probe: Invocation::new("launchctl", ["print", "gui/501/job"]),
                absent: GONE,
                reader: StateReader::new("test", |_| ServiceRun::Unknown),
                within: Span::from_secs(10),
                every: Span::from_micros(250_000),
            },
            ServiceStep::run(
                Invocation::new("launchctl", ["bootstrap", "gui/501", "/f"]),
                &[],
                None,
            ),
            ServiceStep::RemoveFile {
                path: PathBuf::from("/srv/u/Library/LaunchAgents/job.plist"),
            },
        ],
    }
}

fn removal() -> UninstallPlan {
    UninstallPlan::Remove {
        file: PathBuf::from("/srv/u/Library/LaunchAgents/job.plist"),
        plan: plan(),
    }
}

fn installed(before: Before) -> CliOutcome {
    CliOutcome::ServiceInstall(InstallReport::Installed(Installed {
        file: PathBuf::from("/agents/job.plist"),
        before,
    }))
}

fn state(run: ServiceRun, definition: Definition) -> CliOutcome {
    CliOutcome::ServiceStatus(ServiceState::Installed {
        file: PathBuf::from("/agents/job.plist"),
        run,
        definition,
        installed: None,
    })
}

/// A definition that differs, with no way of differing said: the text and the
/// JSON of that are the ones from before the way was said.
fn differs() -> Definition {
    Definition::Differs { what: Vec::new() }
}

/// A definition that was replaced and differed, with no way of differing said.
fn different() -> Before {
    Before::Different { what: Vec::new() }
}

#[test]
fn the_service_commands_parse_with_and_without_print() {
    assert!(matches!(
        action(&["service", "install"]),
        ServiceCommand::Install(args) if !args.print
    ));
    assert!(matches!(
        action(&["service", "install", "--print"]),
        ServiceCommand::Install(args) if args.print
    ));
    assert!(matches!(
        action(&["service", "uninstall", "--print"]),
        ServiceCommand::Uninstall(args) if args.print
    ));
    assert!(matches!(
        action(&["service", "status"]),
        ServiceCommand::Status
    ));
    assert!(parse(&["--json", "service", "status"]).unwrap().json);
    assert!(parse(&["service", "status", "--json"]).unwrap().json);
}

#[test]
fn what_the_service_commands_do_not_take_is_a_usage_error() {
    for args in [
        &["service"][..],
        &["service", "status", "--print"],
        &["service", "install", "--label", "x"],
        &["service", "install", "extra"],
        &["service", "restart"],
    ] {
        assert!(parse(args).is_err(), "{args:?}");
    }
}

fn long_help(path: &[&str]) -> String {
    let mut command = Cli::command();
    for name in path {
        command = command
            .find_subcommand(name)
            .unwrap_or_else(|| panic!("no command {name}"))
            .clone();
    }
    command.render_long_help().to_string()
}

#[test]
fn the_help_of_service_says_where_it_registers_what_it_gives_the_daemon_and_the_exit_codes() {
    let help = long_help(&["service"]);
    for part in [
        "launchd",
        "systemd",
        "local.lanectl.daemon.plist",
        "lanectl.service",
        "daemon.log",
        "root",
        "LANECTL_STATE_DIR",
        "LANECTL_CONFIG",
        "PATH",
        "service install",
        "--print",
        "Exits 0",
        "125",
    ] {
        assert!(help.contains(part), "{part} missing:\n{help}");
    }
    let install = long_help(&["service", "install"]);
    assert!(install.contains("--print"), "{install}");
    assert!(install.contains("replaced"), "{install}");
    let status = long_help(&["service", "status"]);
    assert!(status.contains("out of date"), "{status}");
}

#[test]
fn the_help_for_an_agent_names_the_service_commands() {
    let help = long_help(&[]);
    for part in [
        "lanectl service install",
        "lanectl service status",
        "lanectl service uninstall",
    ] {
        assert!(help.contains(part), "{part} missing:\n{help}");
    }
}

#[test]
fn an_install_says_whether_it_replaced_a_definition() {
    assert_eq!(
        stdout_text(&installed(Before::Nothing)),
        "installed /agents/job.plist\n"
    );
    assert_eq!(
        stdout_text(&installed(different())),
        "reinstalled /agents/job.plist (replaced a different definition)\n"
    );
    assert_eq!(
        stdout_text(&installed(Before::Same {
            path: PathNow::Same
        })),
        "reinstalled /agents/job.plist (the definition was the same)\n"
    );
    assert_eq!(
        stdout_text(&installed(Before::Same {
            path: PathNow::Differs
        })),
        "reinstalled /agents/job.plist (the definition was the same apart from PATH, which is now the one of this shell)\n"
    );
}

#[test]
fn an_uninstall_says_what_it_removed_or_that_nothing_was_installed() {
    let removed =
        CliOutcome::ServiceUninstall(UninstallReport::Uninstalled(Uninstalled::Removed {
            file: PathBuf::from("/agents/job.plist"),
        }));
    let nothing =
        CliOutcome::ServiceUninstall(UninstallReport::Uninstalled(Uninstalled::NotInstalled));

    assert_eq!(stdout_text(&removed), "uninstalled /agents/job.plist\n");
    assert_eq!(stdout_text(&nothing), "not installed\n");
    assert_eq!(exit_code(&Ok(nothing)), 0);
}

#[test]
fn a_printed_plan_lists_each_step_in_order_with_the_content_indented() {
    let text = stdout_text(&CliOutcome::ServiceInstall(InstallReport::Planned(plan())));

    assert_eq!(
        text,
        "create directory /srv/u/Library/LaunchAgents\n\
         write /srv/u/Library/LaunchAgents/job.plist:\n\
         \x20   <plist>\n\
         \x20   \t<x/>\n\
         \x20   </plist>\n\
         run launchctl bootout gui/501/job   (not a failure when: exit status 113; exit status 3 saying \"No such process\")\n\
         wait until launchctl print gui/501/job ends with exit status 113 (asked every 250ms, for up to 10s)\n\
         run launchctl bootstrap gui/501 /f\n\
         remove /srv/u/Library/LaunchAgents/job.plist\n"
    );
    let uninstall = stdout_text(&CliOutcome::ServiceUninstall(UninstallReport::Planned(
        removal(),
    )));
    assert_eq!(uninstall, text);
}

#[test]
fn a_planned_uninstall_of_nothing_reads_as_the_real_one_does() {
    let planned =
        CliOutcome::ServiceUninstall(UninstallReport::Planned(UninstallPlan::NotInstalled));
    let done =
        CliOutcome::ServiceUninstall(UninstallReport::Uninstalled(Uninstalled::NotInstalled));

    assert_eq!(stdout_text(&planned), "not installed\n");
    assert_eq!(stdout_text(&planned), stdout_text(&done));
    assert_eq!(
        json_of(&planned),
        json!({"outcome": "service_not_installed"})
    );
    assert_eq!(json_of(&planned), json_of(&done));
    assert_eq!(stderr_text(&planned), "");
    assert_eq!(exit_code(&Ok(planned)), 0);
}

#[test]
fn status_says_what_runs_where_and_whether_the_definition_is_current() {
    let cases = [
        (
            state(ServiceRun::Running { pid: 77 }, Definition::Current),
            "service: running (pid 77)\nfile: /agents/job.plist\ndefinition: current\n",
        ),
        (
            state(
                ServiceRun::NotRunning {
                    last_exit: Some(ProgramExit::Code(0)),
                },
                Definition::Current,
            ),
            "service: not running, last exit: exit status 0\nfile: /agents/job.plist\ndefinition: current\n",
        ),
        (
            state(
                ServiceRun::NotRunning {
                    last_exit: Some(ProgramExit::Signal(9)),
                },
                Definition::Current,
            ),
            "service: not running, last exit: signal 9\nfile: /agents/job.plist\ndefinition: current\n",
        ),
        (
            state(
                ServiceRun::NotRunning { last_exit: None },
                Definition::Current,
            ),
            "service: not running\nfile: /agents/job.plist\ndefinition: current\n",
        ),
        (
            state(ServiceRun::Running { pid: 5 }, differs()),
            "service: running (pid 5)\nfile: /agents/job.plist\ndefinition: differs from what this lanectl would write now; run `lanectl service install` again\n",
        ),
    ];
    for (outcome, expected) in cases {
        assert_eq!(stdout_text(&outcome), expected);
    }
    let unknown = stdout_text(&state(ServiceRun::Unknown, Definition::Current));
    assert!(unknown.starts_with("service: state unknown"), "{unknown}");
    let failed = stdout_text(&state(
        ServiceRun::ManagerFailed {
            invocation: Invocation::new("launchctl", ["print", "gui/501/job"]),
            exit: ProgramExit::Code(1),
            stderr: "Could not find domain\n".to_owned(),
        },
        Definition::Current,
    ));
    assert_eq!(
        failed,
        "service: the manager's command failed: `launchctl print gui/501/job` ended with exit status 1: Could not find domain\nfile: /agents/job.plist\ndefinition: current\n"
    );
    assert!(
        !failed.contains("not understood"),
        "a failed command is not an answer that was not understood: {failed}"
    );
    let silent = stdout_text(&state(
        ServiceRun::ManagerFailed {
            invocation: Invocation::new("systemctl", ["--user", "show"]),
            exit: ProgramExit::Signal(9),
            stderr: String::new(),
        },
        differs(),
    ));
    assert!(
        silent.starts_with(
            "service: the manager's command failed: `systemctl --user show` ended with signal 9\n"
        ),
        "{silent}"
    );
    let none = stdout_text(&CliOutcome::ServiceStatus(ServiceState::NotInstalled));
    assert!(none.starts_with("service: not installed"), "{none}");
    assert!(none.contains("lanectl service install"), "{none}");
}

fn program_differs() -> Differs {
    Differs::Program {
        installed: "/old/lanectl".to_owned(),
        now: "/new/lanectl".to_owned(),
    }
}

fn state_dir_differs() -> Differs {
    Differs::Environment {
        name: "LANECTL_STATE_DIR".to_owned(),
        installed: Some("/state/a".to_owned()),
        now: Some("/state/b".to_owned()),
    }
}

fn variable_not_set_before() -> Differs {
    Differs::Environment {
        name: "LANECTL_CONFIG".to_owned(),
        installed: None,
        now: Some("/abs/path/config.toml".to_owned()),
    }
}

#[test]
fn an_install_says_how_the_definition_it_replaced_differed() {
    let what = vec![
        program_differs(),
        state_dir_differs(),
        variable_not_set_before(),
        Differs::Other,
    ];
    assert_eq!(
        stdout_text(&installed(Before::Different { what })),
        "reinstalled /agents/job.plist (replaced a different definition)\n\
         \x20 program: /old/lanectl -> /new/lanectl\n\
         \x20 LANECTL_STATE_DIR: /state/a -> /state/b\n\
         \x20 LANECTL_CONFIG: (not set) -> /abs/path/config.toml\n\
         \x20 something else in the file differs (not the program or a variable), or it could not be read back\n"
    );
}

#[test]
fn status_says_how_the_definition_differs_under_its_line() {
    let outcome = state(
        ServiceRun::Running { pid: 5 },
        Definition::Differs {
            what: vec![state_dir_differs()],
        },
    );
    assert_eq!(
        stdout_text(&outcome),
        "service: running (pid 5)\nfile: /agents/job.plist\n\
         definition: differs from what this lanectl would write now; run `lanectl service install` again\n\
         \x20 LANECTL_STATE_DIR: /state/a -> /state/b\n"
    );
}

#[test]
fn the_json_says_how_a_definition_differs_and_gives_the_path_it_was_installed_with() {
    assert_eq!(
        json_of(&installed(Before::Different {
            what: vec![program_differs(), Differs::Other]
        })),
        json!({"outcome": "service_installed", "file": "/agents/job.plist",
        "before": "different",
        "differs": [
            {"kind": "program", "installed": "/old/lanectl", "now": "/new/lanectl"},
            {"kind": "other"}
        ]})
    );
    assert_eq!(
        json_of(&installed(Before::Same {
            path: PathNow::Same
        })),
        json!({"outcome": "service_installed", "file": "/agents/job.plist", "before": "same"}),
        "nothing differed, so there is no list"
    );
    assert_eq!(
        json_of(&installed(Before::Same {
            path: PathNow::Differs
        })),
        json!({"outcome": "service_installed", "file": "/agents/job.plist", "before": "same",
               "changed": "path"}),
        "the PATH was written again"
    );
    let outcome = CliOutcome::ServiceStatus(ServiceState::Installed {
        file: PathBuf::from("/agents/job.plist"),
        run: ServiceRun::Running { pid: 9 },
        definition: Definition::Differs {
            what: vec![state_dir_differs(), variable_not_set_before()],
        },
        installed: Some(ServiceFacts {
            program: "/old/lanectl".to_owned(),
            environment: BTreeMap::from([("PATH".to_owned(), "/shell/a:/bin".to_owned())]),
        }),
    });
    assert_eq!(
        json_of(&outcome),
        json!({"outcome": "service_status", "state": "installed", "file": "/agents/job.plist",
               "run": {"state": "running", "pid": 9}, "definition": "differs",
               "differs": [
                   {"kind": "environment", "name": "LANECTL_STATE_DIR",
                    "installed": "/state/a", "now": "/state/b"},
                   {"kind": "environment", "name": "LANECTL_CONFIG",
                    "installed": null, "now": "/abs/path/config.toml"}
               ],
               "installed_path": "/shell/a:/bin"})
    );
}

#[test]
fn the_path_is_given_in_json_and_never_in_the_text() {
    let outcome = CliOutcome::ServiceStatus(ServiceState::Installed {
        file: PathBuf::from("/agents/job.plist"),
        run: ServiceRun::Running { pid: 9 },
        definition: Definition::Current,
        installed: Some(ServiceFacts {
            program: "/old/lanectl".to_owned(),
            environment: BTreeMap::from([("PATH".to_owned(), "/shell/a:/bin".to_owned())]),
        }),
    });
    assert_eq!(
        stdout_text(&outcome),
        "service: running (pid 9)\nfile: /agents/job.plist\ndefinition: current\n"
    );
    assert_eq!(json_of(&outcome)["installed_path"], "/shell/a:/bin");
}

#[test]
fn the_json_of_an_install_is_the_result_or_the_plan() {
    assert_eq!(
        json_of(&installed(different())),
        json!({"outcome": "service_installed", "file": "/agents/job.plist", "before": "different"})
    );
    let printed = json_of(&CliOutcome::ServiceInstall(InstallReport::Planned(plan())));
    assert_eq!(printed["outcome"], "service_install_plan");
    assert_eq!(
        printed["steps"],
        json!([
            {"step": "create_dir", "path": "/srv/u/Library/LaunchAgents"},
            {"step": "write_file", "path": "/srv/u/Library/LaunchAgents/job.plist", "content": "<plist>\n\t<x/>\n</plist>\n"},
            {"step": "run", "program": "launchctl", "arguments": ["bootout", "gui/501/job"],
             "absent": [
                 {"exit": {"kind": "code", "code": 113}, "stderr_contains": null},
                 {"exit": {"kind": "code", "code": 3}, "stderr_contains": "No such process"}]},
            {"step": "await_gone", "program": "launchctl", "arguments": ["print", "gui/501/job"],
             "absent": [{"exit": {"kind": "code", "code": 113}, "stderr_contains": null}],
             "within_micros": 10_000_000, "every_micros": 250_000},
            {"step": "run", "program": "launchctl", "arguments": ["bootstrap", "gui/501", "/f"], "absent": []},
            {"step": "remove_file", "path": "/srv/u/Library/LaunchAgents/job.plist"},
        ])
    );
}

#[test]
fn the_json_of_an_uninstall_is_the_result_or_the_plan() {
    let removed =
        CliOutcome::ServiceUninstall(UninstallReport::Uninstalled(Uninstalled::Removed {
            file: PathBuf::from("/agents/job.plist"),
        }));
    let nothing =
        CliOutcome::ServiceUninstall(UninstallReport::Uninstalled(Uninstalled::NotInstalled));
    assert_eq!(
        json_of(&removed),
        json!({"outcome": "service_uninstalled", "file": "/agents/job.plist"})
    );
    assert_eq!(
        json_of(&nothing),
        json!({"outcome": "service_not_installed"})
    );
    let printed = json_of(&CliOutcome::ServiceUninstall(UninstallReport::Planned(
        removal(),
    )));
    assert_eq!(printed["outcome"], "service_uninstall_plan");
    assert_eq!(printed["steps"].as_array().map(Vec::len), Some(6));
}

#[test]
fn the_json_of_status_has_the_outcome_first_and_a_state_for_every_answer() {
    assert_eq!(
        json_of(&CliOutcome::ServiceStatus(ServiceState::NotInstalled)),
        json!({"outcome": "service_status", "state": "not_installed"})
    );
    assert_eq!(
        json_of(&state(ServiceRun::Running { pid: 9 }, Definition::Current)),
        json!({"outcome": "service_status", "state": "installed", "file": "/agents/job.plist",
               "run": {"state": "running", "pid": 9}, "definition": "current"})
    );
    assert_eq!(
        json_of(&state(
            ServiceRun::NotRunning {
                last_exit: Some(ProgramExit::Code(78))
            },
            differs()
        )),
        json!({"outcome": "service_status", "state": "installed", "file": "/agents/job.plist",
               "run": {"state": "not_running", "last_exit": {"kind": "code", "code": 78}},
               "definition": "differs"})
    );
    assert_eq!(
        json_of(&state(
            ServiceRun::NotRunning {
                last_exit: Some(ProgramExit::Signal(9))
            },
            Definition::Current
        ))["run"],
        json!({"state": "not_running", "last_exit": {"kind": "signal", "signal": 9}})
    );
    assert_eq!(
        json_of(&state(
            ServiceRun::NotRunning { last_exit: None },
            Definition::Current
        ))["run"],
        json!({"state": "not_running", "last_exit": null})
    );
    assert_eq!(
        json_of(&state(ServiceRun::Unknown, Definition::Current))["run"],
        json!({"state": "unknown"})
    );
    assert_eq!(
        json_of(&state(
            ServiceRun::ManagerFailed {
                invocation: Invocation::new("launchctl", ["print", "gui/501/job"]),
                exit: ProgramExit::Code(1),
                stderr: "denied".to_owned(),
            },
            Definition::Current
        ))["run"],
        json!({"state": "manager_failed", "program": "launchctl",
               "arguments": ["print", "gui/501/job"],
               "exit": {"kind": "code", "code": 1}, "stderr": "denied"})
    );
    let text = to_json(&state(ServiceRun::Unknown, Definition::Current))
        .unwrap()
        .unwrap();
    assert!(
        text.starts_with("{\"outcome\":\"service_status\""),
        "{text}"
    );
}

#[test]
fn nothing_the_service_commands_do_is_explained_on_stderr_and_every_result_exits_0() {
    let outcomes = [
        installed(Before::Nothing),
        CliOutcome::ServiceInstall(InstallReport::Planned(plan())),
        CliOutcome::ServiceUninstall(UninstallReport::Planned(removal())),
        CliOutcome::ServiceUninstall(UninstallReport::Planned(UninstallPlan::NotInstalled)),
        CliOutcome::ServiceUninstall(UninstallReport::Uninstalled(Uninstalled::NotInstalled)),
        CliOutcome::ServiceStatus(ServiceState::NotInstalled),
        state(ServiceRun::NotRunning { last_exit: None }, differs()),
        state(ServiceRun::Unknown, Definition::Current),
        state(
            ServiceRun::ManagerFailed {
                invocation: Invocation::new("launchctl", ["print", "x"]),
                exit: ProgramExit::Code(1),
                stderr: String::new(),
            },
            Definition::Current,
        ),
    ];
    for outcome in outcomes {
        assert_eq!(stderr_text(&outcome), "", "{outcome:?}");
        assert_eq!(exit_code(&Ok(outcome)), 0);
    }
}

#[test]
fn a_failure_of_the_service_manager_exits_125_and_says_the_command_its_exit_and_its_words() {
    let failed = || {
        CliError::Service(ServiceError::CommandFailed {
            invocation: Invocation::new("launchctl", ["bootstrap", "gui/501", "/f"]),
            exit: ProgramExit::Code(5),
            stderr: "Bootstrap failed: 5: Input/output error\n".to_owned(),
            note: None,
        })
    };

    assert_eq!(exit_code(&Err(failed())), 125);
    let error = failed();
    assert_eq!(
        report(error),
        "lanectl: `launchctl bootstrap gui/501 /f` failed with exit status 5: Bootstrap failed: 5: Input/output error"
    );
    let unsupported = CliError::Service(ServiceError::Unsupported { os: "plan9" });
    assert_eq!(
        report(unsupported),
        "lanectl: no service manager that lanectl can register with is known on plan9"
    );
    let no_home = CliError::Service(ServiceError::NoHome);
    assert!(report(no_home).contains("HOME"));
}

#[test]
fn a_failed_uninstall_says_the_definition_was_left_in_place() {
    let error = CliError::Service(ServiceError::CommandFailed {
        invocation: Invocation::new("launchctl", ["bootout", "gui/501/job"]),
        exit: ProgramExit::Code(5),
        stderr: "Boot-out failed: 5: Input/output error\n".to_owned(),
        note: Some(FailureNote::DefinitionKept {
            file: PathBuf::from("/agents/job.plist"),
        }),
    });

    assert_eq!(
        report(error),
        "lanectl: `launchctl bootout gui/501/job` failed with exit status 5: Boot-out failed: 5: Input/output error; /agents/job.plist was left in place, so the service is still registered"
    );
}

#[test]
fn a_failed_enable_says_the_unit_may_have_been_written_where_the_user_manager_does_not_look() {
    let error = CliError::Service(ServiceError::CommandFailed {
        invocation: Invocation::new("systemctl", ["--user", "enable", "lanectl.service"]),
        exit: ProgramExit::Code(1),
        stderr: "Failed to enable unit: Unit file lanectl.service does not exist.\n".to_owned(),
        note: Some(FailureNote::ConfigHomeMayDiffer),
    });

    let text = report(error);

    assert!(text.contains("does not exist"), "{text}");
    assert!(text.contains("XDG_CONFIG_HOME"), "{text}");
    assert!(text.contains("user manager"), "{text}");
}

fn locations(config: &str, required: bool, state: &str) -> Locations {
    Locations {
        config_file: lanectl::infra::ConfigFile {
            path: PathBuf::from(config),
            required,
        },
        state_dir: PathBuf::from(state),
    }
}

#[test]
fn what_the_service_is_told_is_made_absolute_against_the_working_directory() {
    let here = std::env::current_dir().unwrap();
    let env = Environment::from_pairs([("HOME", "/srv/u")]);

    let request = service_request(
        PathBuf::from("bin/lanectl"),
        &locations("conf/my.toml", true, "var/state"),
        &env,
    )
    .unwrap();

    assert_eq!(request.program, here.join("bin/lanectl"));
    assert_eq!(request.state_dir, here.join("var/state"));
    assert_eq!(
        request.environment.get("LANECTL_CONFIG").unwrap(),
        here.join("conf/my.toml").as_os_str()
    );
    assert_eq!(
        request.environment.get("LANECTL_STATE_DIR").unwrap(),
        here.join("var/state").as_os_str()
    );
    let spec = request.spec().unwrap();
    assert_eq!(spec.program(), here.join("bin/lanectl").to_str().unwrap());
    assert_eq!(
        spec.log(),
        here.join("var/state/daemon.log").to_str().unwrap()
    );
}

#[test]
fn a_path_that_is_absolute_already_is_not_changed() {
    let env = Environment::from_pairs([("HOME", "/srv/u"), ("PATH", "/usr/bin")]);

    let request = service_request(
        PathBuf::from("/opt/bin/lanectl"),
        &locations("/etc/my.toml", true, "/var/state"),
        &env,
    )
    .unwrap();

    assert_eq!(request.program, PathBuf::from("/opt/bin/lanectl"));
    assert_eq!(request.state_dir, PathBuf::from("/var/state"));
    assert_eq!(
        request.environment.get("LANECTL_CONFIG").unwrap(),
        "/etc/my.toml"
    );
    assert!(request.spec().is_ok());
}

#[test]
fn a_settings_file_that_was_not_named_is_not_made_required_by_being_made_absolute() {
    let env = Environment::from_pairs([("HOME", "/srv/u"), ("XDG_CONFIG_HOME", "/xdg")]);

    let request = service_request(
        PathBuf::from("/opt/bin/lanectl"),
        &locations("/xdg/lanectl/config.toml", false, "/var/state"),
        &env,
    )
    .unwrap();

    assert!(!request.environment.contains_key("LANECTL_CONFIG"));
    assert_eq!(request.environment.get("XDG_CONFIG_HOME").unwrap(), "/xdg");
}
