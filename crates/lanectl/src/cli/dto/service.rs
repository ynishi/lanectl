//! The JSON of `service install`, `service uninstall` and `service status`.

use lanectl::app::ports::{
    Absent, Before, Definition, Installed, ProgramExit, ServicePlan, ServiceRun, ServiceState,
    ServiceStep, UninstallPlan, Uninstalled,
};
use lanectl::app::{InstallReport, UninstallReport};
use serde::Serialize;

/// One step of a plan.
#[derive(Debug, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub(super) enum StepDto {
    CreateDir {
        path: String,
    },
    WriteFile {
        path: String,
        content: String,
    },
    RemoveFile {
        path: String,
    },
    Run {
        program: String,
        arguments: Vec<String>,
        /// The ends of the command that mean "it was not there"; any other end
        /// but exit status 0 is a failure that stops the plan.
        absent: Vec<AbsentDto>,
    },
    AwaitGone {
        program: String,
        arguments: Vec<String>,
        /// The ends of the command that mean the job is gone.
        absent: Vec<AbsentDto>,
        /// How long the job may take to go, in microseconds.
        within_micros: u64,
        /// How long to wait between two questions, in microseconds.
        every_micros: u64,
    },
}

/// One answer of the manager that means "it was not there".
#[derive(Debug, Serialize)]
pub(super) struct AbsentDto {
    exit: ExitDto,
    stderr_contains: Option<&'static str>,
}

impl From<&Absent> for AbsentDto {
    fn from(absent: &Absent) -> Self {
        Self {
            exit: absent.exit.into(),
            stderr_contains: absent.stderr_contains,
        }
    }
}

impl From<&ServiceStep> for StepDto {
    fn from(step: &ServiceStep) -> Self {
        match step {
            ServiceStep::CreateDir { path } => Self::CreateDir {
                path: path.display().to_string(),
            },
            ServiceStep::WriteFile { path, content } => Self::WriteFile {
                path: path.display().to_string(),
                content: content.clone(),
            },
            ServiceStep::RemoveFile { path } => Self::RemoveFile {
                path: path.display().to_string(),
            },
            ServiceStep::Run {
                invocation, absent, ..
            } => Self::Run {
                program: invocation.program.clone(),
                arguments: invocation.arguments.clone(),
                absent: absent.iter().map(AbsentDto::from).collect(),
            },
            ServiceStep::AwaitGone {
                probe,
                absent,
                within,
                every,
                ..
            } => Self::AwaitGone {
                program: probe.program.clone(),
                arguments: probe.arguments.clone(),
                absent: absent.iter().map(AbsentDto::from).collect(),
                within_micros: within.as_micros(),
                every_micros: every.as_micros(),
            },
        }
    }
}

fn steps(plan: &ServicePlan) -> Vec<StepDto> {
    plan.steps.iter().map(StepDto::from).collect()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BeforeDto {
    Nothing,
    Same,
    Different,
}

impl From<Before> for BeforeDto {
    fn from(before: Before) -> Self {
        match before {
            Before::Nothing => Self::Nothing,
            Before::Same => Self::Same,
            Before::Different => Self::Different,
        }
    }
}

/// The JSON of `service install`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum ServiceInstallDto {
    #[serde(rename = "service_install_plan")]
    Plan { steps: Vec<StepDto> },
    #[serde(rename = "service_installed")]
    Installed { file: String, before: BeforeDto },
}

impl From<&InstallReport> for ServiceInstallDto {
    fn from(report: &InstallReport) -> Self {
        match report {
            InstallReport::Planned(plan) => Self::Plan { steps: steps(plan) },
            InstallReport::Installed(Installed { file, before }) => Self::Installed {
                file: file.display().to_string(),
                before: (*before).into(),
            },
        }
    }
}

/// The JSON of `service uninstall`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(super) enum ServiceUninstallDto {
    #[serde(rename = "service_uninstall_plan")]
    Plan { steps: Vec<StepDto> },
    #[serde(rename = "service_uninstalled")]
    Uninstalled { file: String },
    #[serde(rename = "service_not_installed")]
    NotInstalled,
}

impl From<&UninstallReport> for ServiceUninstallDto {
    fn from(report: &UninstallReport) -> Self {
        match report {
            UninstallReport::Planned(UninstallPlan::Remove { plan, .. }) => {
                Self::Plan { steps: steps(plan) }
            }
            UninstallReport::Planned(UninstallPlan::NotInstalled)
            | UninstallReport::Uninstalled(Uninstalled::NotInstalled) => Self::NotInstalled,
            UninstallReport::Uninstalled(Uninstalled::Removed { file }) => Self::Uninstalled {
                file: file.display().to_string(),
            },
        }
    }
}

/// How a program ended.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum ExitDto {
    Code { code: i32 },
    Signal { signal: i32 },
}

impl From<ProgramExit> for ExitDto {
    fn from(exit: ProgramExit) -> Self {
        match exit {
            ProgramExit::Code(code) => Self::Code { code },
            ProgramExit::Signal(signal) => Self::Signal { signal },
        }
    }
}

/// Whether the installed service runs.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum RunDto {
    Running {
        pid: u32,
    },
    NotRunning {
        last_exit: Option<ExitDto>,
    },
    Unknown,
    ManagerFailed {
        program: String,
        arguments: Vec<String>,
        exit: ExitDto,
        stderr: String,
    },
}

impl From<&ServiceRun> for RunDto {
    fn from(run: &ServiceRun) -> Self {
        match run {
            ServiceRun::Running { pid } => Self::Running { pid: *pid },
            ServiceRun::NotRunning { last_exit } => Self::NotRunning {
                last_exit: last_exit.map(ExitDto::from),
            },
            ServiceRun::Unknown => Self::Unknown,
            ServiceRun::ManagerFailed {
                invocation,
                exit,
                stderr,
            } => Self::ManagerFailed {
                program: invocation.program.clone(),
                arguments: invocation.arguments.clone(),
                exit: (*exit).into(),
                stderr: stderr.clone(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DefinitionDto {
    Current,
    Differs,
}

impl From<Definition> for DefinitionDto {
    fn from(definition: Definition) -> Self {
        match definition {
            Definition::Current => Self::Current,
            Definition::Differs => Self::Differs,
        }
    }
}

/// The JSON of `service status`.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum ServiceStateDto {
    NotInstalled,
    Installed {
        file: String,
        run: RunDto,
        definition: DefinitionDto,
    },
}

/// The envelope of `service status`: `outcome` first, then the state.
#[derive(Debug, Serialize)]
pub(super) struct ServiceStatusDto {
    outcome: &'static str,
    #[serde(flatten)]
    state: ServiceStateDto,
}

impl From<&ServiceState> for ServiceStatusDto {
    fn from(state: &ServiceState) -> Self {
        let state = match state {
            ServiceState::NotInstalled => ServiceStateDto::NotInstalled,
            ServiceState::Installed {
                file,
                run,
                definition,
            } => ServiceStateDto::Installed {
                file: file.display().to_string(),
                run: run.into(),
                definition: (*definition).into(),
            },
        };
        Self {
            outcome: "service_status",
            state,
        }
    }
}
