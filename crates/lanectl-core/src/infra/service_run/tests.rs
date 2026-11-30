//! The steps of a plan, carried out in a temporary directory with a runner
//! that runs nothing.

use std::collections::BTreeMap;

use super::fake::{FakeClock, FakeCommands};
use super::*;
use crate::app::ports::{Before, Definition, Differs, FailureNote, PathNow, ServiceFacts};

/// The exits that mean "it was not there" for the steps of these tests.
const NOT_THERE: &[Absent] = &[Absent::code(113), Absent::code_saying(3, "No such process")];

/// The program of the spec of these tests.
const PROGRAM: &str = "/abs/path/bin/lanectl";

fn spec() -> ServiceSpec {
    ServiceSpec::new(
        Path::new(PROGRAM),
        Path::new("/abs/path/state"),
        &BTreeMap::new(),
    )
    .unwrap()
}

/// A text that reads back as the program of the spec and no variable, whatever
/// it says.
fn read_back(_: &str) -> Option<ServiceFacts> {
    Some(ServiceFacts {
        program: PROGRAM.to_owned(),
        environment: BTreeMap::new(),
    })
}

fn render_text(_: &ServiceSpec) -> String {
    "text".to_owned()
}

fn render_other(_: &ServiceSpec) -> String {
    "other".to_owned()
}

fn render_newer(_: &ServiceSpec) -> String {
    "newer".to_owned()
}

/// A format that writes "text".
const TEXT: DefinitionFormat = DefinitionFormat {
    render: render_text,
    read_back,
};

/// A format that writes "other".
const OTHER: DefinitionFormat = DefinitionFormat {
    render: render_other,
    read_back,
};

/// A format that writes "newer".
const NEWER: DefinitionFormat = DefinitionFormat {
    render: render_newer,
    read_back,
};

fn run_step(command: &str, absent: &'static [Absent]) -> ServiceStep {
    ServiceStep::run(Invocation::new(command, ["arg"]), absent, None)
}

#[tokio::test]
async fn the_steps_are_carried_out_in_order() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("a").join("b");
    let file = dir.join("job.plist");
    let commands = FakeCommands::default();
    let plan = ServicePlan {
        steps: vec![
            ServiceStep::CreateDir { path: dir.clone() },
            ServiceStep::WriteFile {
                path: file.clone(),
                content: "content\n".to_owned(),
            },
            run_step("first", &[]),
            run_step("second", &[]),
        ],
    };

    carry_out(&plan, &commands, &FakeClock::default())
        .await
        .unwrap();

    assert_eq!(tokio::fs::read_to_string(&file).await.unwrap(), "content\n");
    assert_eq!(commands.calls(), ["first arg", "second arg"]);
}

#[tokio::test]
async fn a_file_is_replaced_whole_and_no_temporary_file_is_left() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("job.plist");
    tokio::fs::write(&file, "old and longer than the new one")
        .await
        .unwrap();
    let plan = ServicePlan {
        steps: vec![ServiceStep::WriteFile {
            path: file.clone(),
            content: "new".to_owned(),
        }],
    };

    carry_out(&plan, &FakeCommands::default(), &FakeClock::default())
        .await
        .unwrap();

    assert_eq!(tokio::fs::read_to_string(&file).await.unwrap(), "new");
    let mut names = Vec::new();
    let mut entries = tokio::fs::read_dir(root.path()).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        names.push(entry.file_name());
    }
    assert_eq!(names, ["job.plist"]);
}

#[tokio::test]
async fn a_command_that_fails_stops_the_plan_with_its_exit_and_what_it_said() {
    let commands = FakeCommands::default();
    commands.answer("first", ProgramExit::Code(5), "", "Bootstrap failed\n");
    let plan = ServicePlan {
        steps: vec![run_step("first", &[]), run_step("second", &[])],
    };

    let result = carry_out(&plan, &commands, &FakeClock::default()).await;

    match result {
        Err(ServiceError::CommandFailed {
            invocation,
            exit,
            stderr,
            note,
        }) => {
            assert_eq!(invocation.to_string(), "first arg");
            assert_eq!(exit, ProgramExit::Code(5));
            assert_eq!(stderr, "Bootstrap failed\n");
            assert_eq!(note, None);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(commands.calls(), ["first arg"], "the second did not run");
}

#[tokio::test]
async fn a_failure_carries_the_note_of_its_step() {
    let commands = FakeCommands::default();
    commands.answer("first", ProgramExit::Code(5), "", "no\n");
    let note = FailureNote::DefinitionKept {
        file: PathBuf::from("/agents/job.plist"),
    };
    let plan = ServicePlan {
        steps: vec![ServiceStep::run(
            Invocation::new("first", ["arg"]),
            NOT_THERE,
            Some(note.clone()),
        )],
    };

    let error = carry_out(&plan, &commands, &FakeClock::default())
        .await
        .unwrap_err();

    assert!(
        matches!(&error, ServiceError::CommandFailed { note: Some(got), .. } if *got == note),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "`first arg` failed with exit status 5: no; /agents/job.plist was left in place, so the service is still registered"
    );
}

#[tokio::test]
async fn a_command_that_says_what_it_acts_on_was_not_there_does_not_stop_the_plan() {
    let commands = FakeCommands::default();
    commands.answer(
        "first",
        ProgramExit::Code(3),
        "",
        "Boot-out failed: 3: No such process",
    );
    commands.answer("second", ProgramExit::Code(113), "", "");
    let plan = ServicePlan {
        steps: vec![
            run_step("first", NOT_THERE),
            run_step("second", NOT_THERE),
            run_step("third", &[]),
        ],
    };

    carry_out(&plan, &commands, &FakeClock::default())
        .await
        .unwrap();

    assert_eq!(commands.calls(), ["first arg", "second arg", "third arg"]);
}

#[tokio::test]
async fn any_other_end_of_a_command_is_a_failure_even_where_absence_is_allowed() {
    let others = [
        (ProgramExit::Code(3), "Boot-out failed: 3: something else"),
        (ProgramExit::Code(3), ""),
        (ProgramExit::Code(1), "No such process"),
        (ProgramExit::Code(5), "Input/output error"),
        (ProgramExit::Code(112), ""),
        (ProgramExit::Signal(9), "No such process"),
        (ProgramExit::Signal(113), ""),
    ];
    for (exit, said) in others {
        let commands = FakeCommands::default();
        commands.answer("first", exit, "", said);
        let plan = ServicePlan {
            steps: vec![run_step("first", NOT_THERE), run_step("second", &[])],
        };

        let result = carry_out(&plan, &commands, &FakeClock::default()).await;

        assert!(
            matches!(&result, Err(ServiceError::CommandFailed { exit: got, .. }) if *got == exit),
            "{exit:?} {said:?}: {result:?}"
        );
        assert_eq!(
            commands.calls(),
            ["first arg"],
            "{exit:?}: the plan stopped"
        );
    }
}

#[test]
fn an_absent_answer_is_an_exit_and_the_words_that_must_go_with_it() {
    let any_words = Absent::code(113);
    let with_words = Absent::code_saying(3, "No such process");

    assert!(any_words.says(ProgramExit::Code(113), ""));
    assert!(any_words.says(ProgramExit::Code(113), "whatever"));
    assert!(!any_words.says(ProgramExit::Code(0), ""));
    assert!(!any_words.says(ProgramExit::Signal(113), ""));
    assert!(with_words.says(
        ProgramExit::Code(3),
        "Boot-out failed: 3: No such process\n"
    ));
    assert!(!with_words.says(
        ProgramExit::Code(3),
        "Boot-out failed: 3: Input/output error"
    ));
    assert!(!with_words.says(ProgramExit::Code(4), "No such process"));
}

#[tokio::test]
async fn a_command_that_cannot_be_started_is_a_failure_even_where_absence_is_allowed() {
    let commands = FakeCommands::default();
    commands.cannot_start("first");
    let plan = ServicePlan {
        steps: vec![run_step("first", NOT_THERE)],
    };

    let result = carry_out(&plan, &commands, &FakeClock::default()).await;

    assert!(
        matches!(&result, Err(ServiceError::CommandNotRun { invocation, .. }) if invocation.program == "first"),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_file_that_is_not_there_is_removed_without_complaint() {
    let root = tempfile::tempdir().unwrap();
    let present = root.path().join("present");
    tokio::fs::write(&present, "x").await.unwrap();
    let plan = ServicePlan {
        steps: vec![
            ServiceStep::RemoveFile {
                path: present.clone(),
            },
            ServiceStep::RemoveFile {
                path: root.path().join("absent"),
            },
        ],
    };

    carry_out(&plan, &FakeCommands::default(), &FakeClock::default())
        .await
        .unwrap();

    assert!(!present.exists());
}

#[tokio::test]
async fn a_file_operation_that_fails_names_the_operation_and_the_path() {
    let root = tempfile::tempdir().unwrap();
    let blocker = root.path().join("a-file");
    tokio::fs::write(&blocker, "").await.unwrap();
    let below = blocker.join("sub");
    let plan = ServicePlan {
        steps: vec![ServiceStep::CreateDir {
            path: below.clone(),
        }],
    };

    let result = carry_out(&plan, &FakeCommands::default(), &FakeClock::default()).await;

    match result {
        Err(ServiceError::File { action, path, .. }) => {
            assert_eq!(action, FileAction::CreateDir);
            assert_eq!(path, below);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn reading_a_file_that_is_not_there_is_none_and_one_that_is_gives_its_text() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("job.plist");
    assert_eq!(read_if_present(&file).await.unwrap(), None);
    tokio::fs::write(&file, "text").await.unwrap();
    assert_eq!(
        read_if_present(&file).await.unwrap().as_deref(),
        Some("text")
    );
}

#[tokio::test]
async fn the_real_runner_reports_an_exit_status_and_what_the_program_printed() {
    let ok = ProcessCommands
        .run(&Invocation::new("sh", ["-c", "echo out; echo err >&2"]))
        .await
        .unwrap();
    assert_eq!(ok.exit, ProgramExit::Code(0));
    assert_eq!(ok.stdout, "out\n");
    assert_eq!(ok.stderr, "err\n");
    let failed = ProcessCommands
        .run(&Invocation::new("sh", ["-c", "exit 7"]))
        .await
        .unwrap();
    assert_eq!(failed.exit, ProgramExit::Code(7));
    let signalled = ProcessCommands
        .run(&Invocation::new("sh", ["-c", "kill -9 $$"]))
        .await
        .unwrap();
    assert_eq!(signalled.exit, ProgramExit::Signal(9));
    let missing = ProcessCommands
        .run(&Invocation::new(
            "lanectl-test-no-such-program",
            Vec::<String>::new(),
        ))
        .await;
    assert!(missing.is_err());
}

fn probe(absent: &'static [Absent]) -> StateProbe {
    StateProbe {
        invocation: Invocation::new("manager", ["print"]),
        absent,
        reader: StateReader::new("test", |text| {
            if text == "up\n" {
                ServiceRun::Running { pid: 7 }
            } else {
                ServiceRun::Unknown
            }
        }),
    }
}

#[tokio::test]
async fn an_install_says_what_the_file_held_by_the_one_comparison_and_then_carries_out_the_plan() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("job");
    let commands = FakeCommands::default();
    let plan = ServicePlan {
        steps: vec![run_step("load", &[])],
    };

    let first = install(
        file.clone(),
        &spec(),
        &TEXT,
        &plan,
        &commands,
        &FakeClock::default(),
    )
    .await
    .unwrap();
    tokio::fs::write(&file, "text").await.unwrap();
    let same = install(
        file.clone(),
        &spec(),
        &TEXT,
        &plan,
        &commands,
        &FakeClock::default(),
    )
    .await
    .unwrap();
    let different = install(
        file.clone(),
        &spec(),
        &OTHER,
        &plan,
        &commands,
        &FakeClock::default(),
    )
    .await
    .unwrap();

    assert_eq!(first.before, Before::Nothing);
    assert_eq!(
        same.before,
        Before::Same {
            path: PathNow::Same
        }
    );
    assert_eq!(
        different.before,
        Before::Different {
            what: vec![Differs::Other]
        }
    );
    assert_eq!(commands.calls().len(), 3);
}

#[tokio::test]
async fn the_plan_of_an_uninstall_is_decided_by_the_file_and_an_unreadable_file_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("job");
    let steps = vec![ServiceStep::RemoveFile { path: file.clone() }];

    let none = plan_uninstall(file.clone(), steps.clone()).await.unwrap();
    tokio::fs::write(&file, "x").await.unwrap();
    let some = plan_uninstall(file.clone(), steps.clone()).await.unwrap();
    let directory = root.path().join("a-directory");
    tokio::fs::create_dir(&directory).await.unwrap();
    let unreadable = plan_uninstall(directory.clone(), steps.clone()).await;

    assert_eq!(none, UninstallPlan::NotInstalled);
    assert_eq!(
        some,
        UninstallPlan::Remove {
            file: file.clone(),
            plan: ServicePlan { steps }
        }
    );
    assert!(
        matches!(&unreadable, Err(ServiceError::File { action: FileAction::Read, path, .. }) if *path == directory),
        "{unreadable:?}: a file that cannot be read is not a file that is absent"
    );
    assert!(file.exists(), "planning removed nothing");
}

#[tokio::test]
async fn carrying_out_an_uninstall_removes_the_file_only_after_the_commands_before_it() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("job");
    tokio::fs::write(&file, "x").await.unwrap();
    let commands = FakeCommands::default();
    commands.answer("stop", ProgramExit::Code(5), "", "refused");
    let plan = UninstallPlan::Remove {
        file: file.clone(),
        plan: ServicePlan {
            steps: vec![
                run_step("stop", NOT_THERE),
                ServiceStep::RemoveFile { path: file.clone() },
            ],
        },
    };

    let refused = uninstall(&plan, &commands, &FakeClock::default()).await;
    assert!(matches!(refused, Err(ServiceError::CommandFailed { .. })));
    assert!(file.exists(), "the definition was not removed");

    commands.answer("stop", ProgramExit::Code(113), "", "");
    let done = uninstall(&plan, &commands, &FakeClock::default())
        .await
        .unwrap();
    assert_eq!(done, Uninstalled::Removed { file: file.clone() });
    assert!(!file.exists());
    assert_eq!(
        uninstall(
            &UninstallPlan::NotInstalled,
            &commands,
            &FakeClock::default(),
        )
        .await
        .unwrap(),
        Uninstalled::NotInstalled
    );
}

#[tokio::test]
async fn status_reads_the_definition_first_and_asks_the_manager_only_when_there_is_one() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("job");
    let commands = FakeCommands::default();
    commands.answer("manager print", ProgramExit::Code(0), "up\n", "");

    let none = status(file.clone(), &spec(), &TEXT, &probe(&[]), &commands)
        .await
        .unwrap();
    assert_eq!(none, ServiceState::NotInstalled);
    assert!(commands.calls().is_empty());

    tokio::fs::write(&file, "text").await.unwrap();
    let current = status(file.clone(), &spec(), &TEXT, &probe(&[]), &commands)
        .await
        .unwrap();
    let differs = status(file.clone(), &spec(), &NEWER, &probe(&[]), &commands)
        .await
        .unwrap();

    assert_eq!(
        current,
        ServiceState::Installed {
            file: file.clone(),
            run: ServiceRun::Running { pid: 7 },
            definition: Definition::Current,
            installed: read_back("text"),
        }
    );
    assert!(matches!(
        differs,
        ServiceState::Installed {
            definition: Definition::Differs { .. },
            ..
        }
    ));
}

#[tokio::test]
async fn a_probe_that_fails_is_told_apart_from_one_that_says_not_loaded_and_from_one_not_understood()
 {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("job");
    tokio::fs::write(&file, "text").await.unwrap();
    let commands = FakeCommands::default();
    let run_of = |state: ServiceState| match state {
        ServiceState::Installed { run, .. } => run,
        ServiceState::NotInstalled => panic!("not installed"),
    };

    commands.answer("manager print", ProgramExit::Code(113), "", "gone");
    let not_loaded = status(file.clone(), &spec(), &TEXT, &probe(NOT_THERE), &commands)
        .await
        .unwrap();
    let failed_where_nothing_is_absent =
        status(file.clone(), &spec(), &TEXT, &probe(&[]), &commands)
            .await
            .unwrap();
    commands.answer("manager print", ProgramExit::Code(2), "", "no session\n");
    let failed = status(file.clone(), &spec(), &TEXT, &probe(NOT_THERE), &commands)
        .await
        .unwrap();
    commands.answer("manager print", ProgramExit::Code(0), "gibberish\n", "");
    let garbled = status(file.clone(), &spec(), &TEXT, &probe(NOT_THERE), &commands)
        .await
        .unwrap();

    assert_eq!(
        run_of(not_loaded),
        ServiceRun::NotRunning { last_exit: None }
    );
    assert!(matches!(
        run_of(failed_where_nothing_is_absent),
        ServiceRun::ManagerFailed {
            exit: ProgramExit::Code(113),
            ..
        }
    ));
    assert_eq!(
        run_of(failed),
        ServiceRun::ManagerFailed {
            invocation: Invocation::new("manager", ["print"]),
            exit: ProgramExit::Code(2),
            stderr: "no session\n".to_owned(),
        }
    );
    assert_eq!(run_of(garbled), ServiceRun::Unknown);
}

#[test]
fn the_steps_that_write_a_definition_make_the_log_directory_only_when_it_is_another_one() {
    let spec = |state: &str| {
        ServiceSpec::new(
            Path::new("/bin/lanectl"),
            Path::new(state),
            &std::collections::BTreeMap::new(),
        )
        .unwrap()
    };
    let file = PathBuf::from("/agents/job");

    let apart = write_definition(
        Path::new("/agents"),
        &spec("/state"),
        file.clone(),
        "x".to_owned(),
    );
    let together = write_definition(
        Path::new("/state"),
        &spec("/state"),
        PathBuf::from("/state/job"),
        "x".to_owned(),
    );

    assert_eq!(
        apart,
        [
            ServiceStep::CreateDir {
                path: PathBuf::from("/agents")
            },
            ServiceStep::CreateDir {
                path: PathBuf::from("/state")
            },
            ServiceStep::WriteFile {
                path: file,
                content: "x".to_owned()
            },
        ]
    );
    assert_eq!(together.len(), 2);
}

/// A clock whose time never moves, as a wall clock that stepped back reads.
struct StuckClock(FakeClock);

impl Clock for StuckClock {
    fn now(&self) -> crate::domain::time::Timestamp {
        crate::domain::time::Timestamp::from_micros(0)
    }

    fn sleep(&self, span: Span) -> impl std::future::Future<Output = ()> + Send {
        self.0.sleep(span)
    }
}

#[tokio::test]
async fn a_wait_for_a_job_to_go_ends_even_when_the_clock_does_not_move() {
    let commands = FakeCommands::default();
    commands.answer("manager print", ProgramExit::Code(0), "up\n", "");
    let clock = FakeClock::default();

    let error = await_gone(
        &probe(&[]),
        Span::from_secs(1),
        Span::from_micros(250_000),
        &commands,
        &StuckClock(clock.clone()),
    )
    .await
    .unwrap_err();

    assert!(
        matches!(&error, ServiceError::StillRegistered { waited, .. } if *waited == Span::from_secs(1)),
        "{error:?}"
    );
    assert_eq!(clock.slept().len(), 4);
}
