//! The text of `service install`, `service uninstall` and `service status`.
//!
//! ```text
//!   install    installed <file>                                  (a first install)
//!              reinstalled <file> (replaced a different definition)
//!              reinstalled <file> (the definition was the same)
//!   uninstall  uninstalled <file>  |  not installed        (the same two lines whether or not
//!              --print: with nothing installed the plan has no step and says so)
//!   --print    each step in order:
//!                create directory <path>
//!                write <path>:                the content below it, each line indented by 4 spaces
//!                remove <path>
//!                run <command>                and, when the manager has an answer that means "it was
//!                                             not there", `   (not a failure when: <the answers>)`
//!                wait until <command> ends with <the answers> (asked every <span>, for up to <span>)
//!   status     service: not installed
//!              service: running (pid N) | not running[, last exit: ..] | state unknown
//!                       | the manager's command failed: `<command>` ended with <exit>[: <what it said>]
//!              file: <path>
//!              definition: current | differs from what this lanectl would write now; run
//!                          `lanectl service install` again
//! ```

use std::fmt::Write as _;

use lanectl::app::ports::{
    Absent, Before, Definition, Installed, ServicePlan, ServiceRun, ServiceState, ServiceStep,
    UninstallPlan, Uninstalled,
};
use lanectl::app::{InstallReport, UninstallReport};
use lanectl::domain::time::Span;

/// One answer that means "it was not there", in words.
fn absent_text(absent: &Absent) -> String {
    match absent.stderr_contains {
        None => absent.exit.to_string(),
        Some(words) => format!("{} saying {words:?}", absent.exit),
    }
}

/// A length of time in words: whole seconds as `10s`, whole milliseconds as
/// `250ms`, anything else as `1500us`.
fn span_text(span: Span) -> String {
    let micros = span.as_micros();
    if micros.is_multiple_of(1_000_000) {
        format!("{}s", micros / 1_000_000)
    } else if micros.is_multiple_of(1_000) {
        format!("{}ms", micros / 1_000)
    } else {
        format!("{micros}us")
    }
}

/// The steps of a plan, one after the other, as `--print` shows them.
fn plan_text(plan: &ServicePlan) -> String {
    let mut text = String::new();
    for step in &plan.steps {
        match step {
            ServiceStep::CreateDir { path } => {
                let _ = writeln!(text, "create directory {}", path.display());
            }
            ServiceStep::WriteFile { path, content } => {
                let _ = writeln!(text, "write {}:", path.display());
                for line in content.lines() {
                    let _ = writeln!(text, "    {line}");
                }
            }
            ServiceStep::RemoveFile { path } => {
                let _ = writeln!(text, "remove {}", path.display());
            }
            ServiceStep::Run {
                invocation, absent, ..
            } => {
                let allowed = if absent.is_empty() {
                    String::new()
                } else {
                    let answers: Vec<String> = absent.iter().map(absent_text).collect();
                    format!("   (not a failure when: {})", answers.join("; "))
                };
                let _ = writeln!(text, "run {invocation}{allowed}");
            }
            ServiceStep::AwaitGone {
                probe,
                absent,
                within,
                every,
                ..
            } => {
                let answers: Vec<String> = absent.iter().map(absent_text).collect();
                let _ = writeln!(
                    text,
                    "wait until {probe} ends with {} (asked every {}, for up to {})",
                    answers.join("; "),
                    span_text(*every),
                    span_text(*within),
                );
            }
        }
    }
    text
}

/// The text of `service install`.
pub(super) fn install_text(report: &InstallReport) -> String {
    match report {
        InstallReport::Planned(plan) => plan_text(plan),
        InstallReport::Installed(Installed { file, before }) => {
            let file = file.display();
            match before {
                Before::Nothing => format!("installed {file}\n"),
                Before::Different => {
                    format!("reinstalled {file} (replaced a different definition)\n")
                }
                Before::Same => format!("reinstalled {file} (the definition was the same)\n"),
            }
        }
    }
}

/// The text of `service uninstall`.
pub(super) fn uninstall_text(report: &UninstallReport) -> String {
    match report {
        UninstallReport::Planned(UninstallPlan::Remove { plan, .. }) => plan_text(plan),
        UninstallReport::Planned(UninstallPlan::NotInstalled)
        | UninstallReport::Uninstalled(Uninstalled::NotInstalled) => "not installed\n".to_owned(),
        UninstallReport::Uninstalled(Uninstalled::Removed { file }) => {
            format!("uninstalled {}\n", file.display())
        }
    }
}

/// How the service runs, in words.
fn run_text(run: &ServiceRun) -> String {
    match run {
        ServiceRun::Running { pid } => format!("running (pid {pid})"),
        ServiceRun::NotRunning { last_exit: None } => "not running".to_owned(),
        ServiceRun::NotRunning {
            last_exit: Some(exit),
        } => format!("not running, last exit: {exit}"),
        ServiceRun::Unknown => {
            "state unknown (the service manager's answer was not understood)".to_owned()
        }
        ServiceRun::ManagerFailed {
            invocation,
            exit,
            stderr,
        } => {
            let stderr = stderr.trim();
            let said = if stderr.is_empty() {
                String::new()
            } else {
                format!(": {stderr}")
            };
            format!("the manager's command failed: `{invocation}` ended with {exit}{said}")
        }
    }
}

/// The text of `service status`.
pub(super) fn status_text(state: &ServiceState) -> String {
    match state {
        ServiceState::NotInstalled => {
            "service: not installed (`lanectl service install` registers the daemon)\n".to_owned()
        }
        ServiceState::Installed {
            file,
            run,
            definition,
        } => {
            let definition = match definition {
                Definition::Current => "current".to_owned(),
                Definition::Differs => "differs from what this lanectl would write now; run `lanectl service install` again".to_owned(),
            };
            format!(
                "service: {}\nfile: {}\ndefinition: {definition}\n",
                run_text(run),
                file.display()
            )
        }
    }
}
