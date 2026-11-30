//! What the service adapters share: running the manager's tool, carrying out a
//! [`ServicePlan`], and the flows `install`, `uninstall` and `status` have the
//! same shape in.
//!
//! ```text
//!   carry_out(plan, runner)   for each step, in order:
//!       CreateDir   create_dir_all           ┐
//!       WriteFile   a temporary file, rename │  on the blocking pool
//!       RemoveFile  remove_file              ┘
//!       Run         CommandRunner::run ── started? ── no ──> CommandNotRun
//!                                          └─ exit 0 ─────> next step
//!                                             ended as one of the step's `absent` ──> next step
//!                                             anything else ──> CommandFailed (with the step's note)
//!       AwaitGone   read_presence(probe) ── Presence::next ──┬─ Go ──────> next step
//!                                                            ├─ Ask ─────> Clock::sleep(every), ask again
//!                                                            ├─ GiveUp ──> StillRegistered (after `within`)
//!                                                            └─ Refused ─> CommandFailed
//!
//!   the flows, each adapter gives only what is its own (the file, the rendered text, the steps, the
//!   command that asks for the state and how its answer is read):
//!       install(file, spec, format, plan)  read the file ── Registered::compare ──> Before ── carry_out
//!       plan_uninstall(file, steps)        read the file ── there? ── no ──> NotInstalled
//!                                                                  └─ yes ─> Remove { file, steps }
//!       uninstall(plan)                    NotInstalled ──> nothing run | Remove ──> carry_out ──> Removed
//!       status(file, spec, format, probe)  read the file ── Registered::compare ──> Definition (+ what it reads back)
//!                                          probe command ── exit 0: parse | absent: not running | else: ManagerFailed
//!
//!   CommandRunner   ProcessCommands (the real one: tokio::process, stdin closed)
//! ```
//!
//! # Invariants
//!
//! - The adapters never start a program or touch a file except through this
//!   module, so a test that passes a fake [`CommandRunner`] and a temporary
//!   directory cannot reach the real service manager or the real home.
//! - A file is written to a temporary file beside it and renamed over it, so a
//!   service manager that reads the file at that moment sees the old content or
//!   the new one, not half of it.
//! - A step that fails stops the plan; the steps before it stay done and the
//!   steps after it do not run. A `Run` is passed over only when it ended as
//!   one of the [`Absent`] answers its step carries (the tool's own "it was not
//!   there"); any other exit, and any signal, is a failure. A command that could
//!   not be started is a failure too, whatever the step carries.
//! - Whether the definition on disk is the same as what would be written is
//!   decided by [`Registered::compare`] and nowhere here. The adapter gives it
//!   how it writes a definition and reads one back ([`DefinitionFormat`]).
//! - Blocking file work runs on the blocking pool, never on the async runtime.
//! - What the manager says about a job is read in one place, `read_presence`,
//!   into a [`Presence`]; `status` and the wait for a removed job both use it,
//!   and neither reads the tool's answer itself. The wait is paced by the
//!   [`Clock`] port, so a test passes a clock that does not wait.
//!
//! # Errors
//!
//! [`ServiceError::File`], [`ServiceError::CommandNotRun`] and
//! [`ServiceError::CommandFailed`], as the port describes them.

use std::fs;
use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use crate::app::ports::{
    Absent, Clock, DefinitionFormat, FailureNote, FileAction, Installed, Invocation, Next,
    Presence, ProgramExit, Registered, ServiceError, ServicePlan, ServiceRun, ServiceSpec,
    ServiceState, ServiceStep, SourceError, StateReader, UninstallPlan, Uninstalled,
};
use crate::domain::time::Span;

/// What a program printed and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// How it ended.
    pub exit: ProgramExit,
    /// Its standard output.
    pub stdout: String,
    /// Its standard error.
    pub stderr: String,
}

/// Runs a program to its end.
pub trait CommandRunner: Send + Sync {
    /// Runs `invocation` and returns what it printed and how it ended. A
    /// program that ran and failed is an `Ok`; an `Err` is a program that
    /// could not be started.
    fn run(
        &self,
        invocation: &Invocation,
    ) -> impl Future<Output = Result<CommandOutput, SourceError>> + Send;
}

/// Runs programs of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessCommands;

impl CommandRunner for ProcessCommands {
    async fn run(&self, invocation: &Invocation) -> Result<CommandOutput, SourceError> {
        let output = Command::new(&invocation.program)
            .args(&invocation.arguments)
            .stdin(Stdio::null())
            .output()
            .await?;
        let exit = match (output.status.code(), output.status.signal()) {
            (Some(code), _) => ProgramExit::Code(code),
            (None, Some(signal)) => ProgramExit::Signal(signal),
            (None, None) => return Err(Box::new(NeitherCodeNorSignal)),
        };
        Ok(CommandOutput {
            exit,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// A program ended in a way that has neither an exit status nor a signal.
#[derive(Debug, thiserror::Error)]
#[error("the program ended with neither an exit status nor a signal")]
struct NeitherCodeNorSignal;

/// Runs `invocation` and turns a program that could not be started into the
/// port's error.
async fn run_to_output(
    runner: &impl CommandRunner,
    invocation: &Invocation,
) -> Result<CommandOutput, ServiceError> {
    runner
        .run(invocation)
        .await
        .map_err(|source| ServiceError::CommandNotRun {
            invocation: invocation.clone(),
            source,
        })
}

/// How a command of the manager ended, read against the answers that mean
/// "what it acts on was not there".
enum Answer {
    /// Exit status 0.
    Done,
    /// One of the "not there" answers.
    Absent,
    /// Any other end.
    Failed,
}

/// Reads the end of a command. This is the only place that tells the three
/// apart; a step and a state question both go through it.
fn classify(absent: &[Absent], output: &CommandOutput) -> Answer {
    if output.exit == ProgramExit::Code(0) {
        Answer::Done
    } else if absent
        .iter()
        .any(|answer| answer.says(output.exit, &output.stderr))
    {
        Answer::Absent
    } else {
        Answer::Failed
    }
}

/// Carries out the steps of `plan` in order.
///
/// # Errors
///
/// The first step that fails, as [`ServiceError`]; the steps before it stay
/// done.
pub(super) async fn carry_out(
    plan: &ServicePlan,
    runner: &impl CommandRunner,
    clock: &impl Clock,
) -> Result<(), ServiceError> {
    for step in &plan.steps {
        match step {
            ServiceStep::CreateDir { path } => {
                on_pool(FileAction::CreateDir, path, |path| fs::create_dir_all(path)).await?;
            }
            ServiceStep::WriteFile { path, content } => {
                let content = content.clone();
                on_pool(FileAction::Write, path, move |path| {
                    write_replacing(path, &content)
                })
                .await?;
            }
            ServiceStep::RemoveFile { path } => {
                on_pool(FileAction::Remove, path, remove_if_present).await?;
            }
            ServiceStep::Run {
                invocation,
                absent,
                note,
            } => {
                let output = run_to_output(runner, invocation).await?;
                match classify(absent, &output) {
                    Answer::Done => {}
                    Answer::Absent => {
                        tracing::debug!(
                            command = %invocation,
                            exit = %output.exit,
                            "the manager says what the command acts on was not there"
                        );
                    }
                    Answer::Failed => {
                        return Err(ServiceError::CommandFailed {
                            invocation: invocation.clone(),
                            exit: output.exit,
                            stderr: output.stderr,
                            note: note.clone(),
                        });
                    }
                }
            }
            ServiceStep::AwaitGone {
                probe,
                absent,
                reader,
                within,
                every,
            } => {
                let probe = StateProbe {
                    invocation: probe.clone(),
                    absent,
                    reader: *reader,
                };
                await_gone(&probe, *within, *every, runner, clock).await?;
            }
        }
    }
    Ok(())
}

/// The steps that write a definition: its directory, the directory of the log
/// when that is another one, and the file.
pub(super) fn write_definition(
    dir: &Path,
    spec: &ServiceSpec,
    file: PathBuf,
    content: String,
) -> Vec<ServiceStep> {
    let mut steps = vec![ServiceStep::CreateDir {
        path: dir.to_path_buf(),
    }];
    if let Some(log_dir) = spec.log_dir().filter(|log_dir| *log_dir != dir) {
        steps.push(ServiceStep::CreateDir {
            path: log_dir.to_path_buf(),
        });
    }
    steps.push(ServiceStep::WriteFile {
        path: file,
        content,
    });
    steps
}

/// Reads the definition at `file`, carries out `plan` and says what the file
/// held before.
///
/// # Errors
///
/// [`ServiceError`] from the read or from a step of the plan.
pub(super) async fn install(
    file: PathBuf,
    spec: &ServiceSpec,
    format: &DefinitionFormat,
    plan: &ServicePlan,
    runner: &impl CommandRunner,
    clock: &impl Clock,
) -> Result<Installed, ServiceError> {
    let before = Registered::compare(read_if_present(&file).await?.as_deref(), spec, format).into();
    carry_out(plan, runner, clock).await?;
    Ok(Installed { file, before })
}

/// The plan of an uninstall: `steps` when the definition at `file` is there,
/// and nothing when it is not.
///
/// # Errors
///
/// [`ServiceError::File`] when the file exists and cannot be read.
pub(super) async fn plan_uninstall(
    file: PathBuf,
    steps: Vec<ServiceStep>,
) -> Result<UninstallPlan, ServiceError> {
    Ok(match read_if_present(&file).await? {
        None => UninstallPlan::NotInstalled,
        Some(_) => UninstallPlan::Remove {
            file,
            plan: ServicePlan { steps },
        },
    })
}

/// Carries out the plan of an uninstall.
///
/// # Errors
///
/// The first step that fails, as [`ServiceError`]; the definition is removed
/// only when every step before it went through.
pub(super) async fn uninstall(
    plan: &UninstallPlan,
    runner: &impl CommandRunner,
    clock: &impl Clock,
) -> Result<Uninstalled, ServiceError> {
    match plan {
        UninstallPlan::NotInstalled => Ok(Uninstalled::NotInstalled),
        UninstallPlan::Remove { file, plan } => {
            carry_out(plan, runner, clock).await?;
            Ok(Uninstalled::Removed { file: file.clone() })
        }
    }
}

/// The command that asks the manager about the job, and how its answer is read.
pub(super) struct StateProbe {
    /// The command.
    pub invocation: Invocation,
    /// What the tool's "the job is not loaded" answer looks like.
    pub absent: &'static [Absent],
    /// Reads the standard output of an answer that ended with exit status 0;
    /// what it does not understand is [`ServiceRun::Unknown`].
    pub reader: StateReader,
}

/// Asks the manager about the job and reads the answer. This is the only
/// reader of a [`StateProbe`]: `status` and the wait for a removed job both go
/// through it.
async fn read_presence(
    probe: &StateProbe,
    runner: &impl CommandRunner,
) -> Result<Presence, ServiceError> {
    let output = run_to_output(runner, &probe.invocation).await?;
    Ok(match classify(probe.absent, &output) {
        Answer::Done => Presence::Loaded(probe.reader.read(&output.stdout)),
        Answer::Absent => Presence::Gone,
        Answer::Failed => Presence::Unanswered {
            exit: output.exit,
            stderr: output.stderr,
        },
    })
}

/// What the manager says about the job.
async fn run_state(
    probe: &StateProbe,
    runner: &impl CommandRunner,
) -> Result<ServiceRun, ServiceError> {
    Ok(match read_presence(probe, runner).await? {
        Presence::Gone => ServiceRun::NotRunning { last_exit: None },
        Presence::Loaded(run) => run,
        Presence::Unanswered { exit, stderr } => ServiceRun::ManagerFailed {
            invocation: probe.invocation.clone(),
            exit,
            stderr,
        },
    })
}

/// Asks about the job every `every` until the manager says it is gone, for at
/// most `within`; what to do after each answer is [`Presence::next`]'s.
///
/// # Errors
///
/// [`ServiceError::StillRegistered`] when the job is there at the end of
/// `within`, [`ServiceError::CommandFailed`] when the manager could not be
/// asked, and [`ServiceError::CommandNotRun`].
async fn await_gone(
    probe: &StateProbe,
    within: Span,
    every: Span,
    runner: &impl CommandRunner,
    clock: &impl Clock,
) -> Result<(), ServiceError> {
    let started = clock.now();
    // The wall clock can step back, which reads as no time having passed; the
    // spans slept so far bound the wait all the same.
    let mut slept = Span::from_micros(0);
    let waited = |slept: Span| {
        let elapsed = clock.now().since(started);
        if elapsed >= slept { elapsed } else { slept }
    };
    loop {
        let presence = read_presence(probe, runner).await?;
        match presence.next(waited(slept), within) {
            Next::Go => return Ok(()),
            Next::Ask => {
                clock.sleep(every).await;
                slept = Span::from_micros(slept.as_micros().saturating_add(every.as_micros()));
            }
            Next::GiveUp { remains } => {
                return Err(ServiceError::StillRegistered {
                    invocation: probe.invocation.clone(),
                    waited: waited(slept),
                    remains: Box::new(remains),
                });
            }
            Next::Refused { exit, stderr } => {
                return Err(ServiceError::CommandFailed {
                    invocation: probe.invocation.clone(),
                    exit,
                    stderr,
                    note: Some(FailureNote::PreviousRemoved),
                });
            }
        }
    }
}

/// Whether the definition at `file` is there and is what `format` writes for
/// `spec` (apart from the `PATH`), what the file says it runs, and what the
/// manager says about the job. The manager is not asked when there is no
/// definition.
///
/// # Errors
///
/// [`ServiceError`] when the file cannot be read or the tool cannot be started.
pub(super) async fn status(
    file: PathBuf,
    spec: &ServiceSpec,
    format: &DefinitionFormat,
    probe: &StateProbe,
    runner: &impl CommandRunner,
) -> Result<ServiceState, ServiceError> {
    let existing = read_if_present(&file).await?;
    let Some(definition) = Registered::compare(existing.as_deref(), spec, format).definition()
    else {
        return Ok(ServiceState::NotInstalled);
    };
    let installed = existing.as_deref().and_then(format.read_back);
    Ok(ServiceState::Installed {
        file,
        run: run_state(probe, runner).await?,
        definition,
        installed,
    })
}

/// The content of `path`, or `None` when there is no such file.
///
/// # Errors
///
/// [`ServiceError::File`] when the file exists and cannot be read.
async fn read_if_present(path: &Path) -> Result<Option<String>, ServiceError> {
    on_pool(FileAction::Read, path, |path| {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    })
    .await
}

/// Runs blocking file work on the blocking pool, and says which file and
/// which operation on failure.
async fn on_pool<T: Send + 'static>(
    action: FileAction,
    path: &Path,
    work: impl FnOnce(&Path) -> io::Result<T> + Send + 'static,
) -> Result<T, ServiceError> {
    let owned: PathBuf = path.to_path_buf();
    let failed = |source: SourceError| ServiceError::File {
        action,
        path: path.to_path_buf(),
        source,
    };
    match tokio::task::spawn_blocking(move || work(&owned)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(failed(Box::new(error))),
        Err(error) => Err(failed(Box::new(error))),
    }
}

/// Writes `content` to a file beside `path` and renames it over `path`.
fn write_replacing(path: &Path, content: &str) -> io::Result<()> {
    let mut name = path.file_name().map(ToOwned::to_owned).unwrap_or_default();
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    let written = fs::write(&temporary, content).and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        // The write failed already; a leftover temporary file is only litter,
        // and the error to report is the first one.
        if let Err(error) = fs::remove_file(&temporary)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %temporary.display(),
                %error,
                "a temporary definition file could not be removed after a failed write"
            );
        }
    }
    written
}

/// Removes `path`; a file that is not there is done.
fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
pub(super) mod fake;
#[cfg(test)]
mod tests;
