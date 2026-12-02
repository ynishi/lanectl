//! Starting programs, and the two ways a step of a gate can stop.

use std::io;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Why a step did not go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The step ran and the result is bad.
    Fail(String),
    /// The step could not be run here, so nothing is known.
    NotRun(String),
}

/// A step of a gate: it goes on, or says why it stopped.
pub type Step<T = ()> = Result<T, Stop>;

/// The step stops with a failure.
pub fn fail<T>(message: impl Into<String>) -> Step<T> {
    Err(Stop::Fail(message.into()))
}

/// The command line of `command`, as it is shown.
pub fn describe(command: &Command) -> String {
    let mut parts = vec![command.get_program().to_string_lossy().into_owned()];
    parts.extend(
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned()),
    );
    parts.join(" ")
}

/// Runs `command` with the output of this process; a bad exit is a failure.
pub fn run(command: &mut Command) -> Step {
    eprintln!("+ {}", describe(command));
    let status = command.status().map_err(|error| {
        Stop::Fail(format!(
            "`{}` could not be started: {error}",
            describe(command)
        ))
    })?;
    if status.success() {
        Ok(())
    } else {
        fail(format!("`{}` failed: {status}", describe(command)))
    }
}

/// Runs `command` and gives what it wrote to its standard output; a bad exit is
/// a failure.
pub fn capture(command: &mut Command) -> Step<String> {
    eprintln!("+ {}", describe(command));
    let output = command.stderr(Stdio::inherit()).output().map_err(|error| {
        Stop::Fail(format!(
            "`{}` could not be started: {error}",
            describe(command)
        ))
    })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        fail(format!("`{}` failed: {}", describe(command), output.status))
    }
}

/// Starts `command` and waits at most `limit` for it; `None` when it did not
/// finish, in which case it has been killed.
pub fn finishes_within(command: &mut Command, limit: Duration) -> io::Result<Option<ExitStatus>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= limit {
            // Best effort: the child may have exited between the two calls.
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_finishes_gives_its_status() {
        let status = finishes_within(&mut Command::new("true"), Duration::from_secs(10)).unwrap();
        assert!(status.is_some_and(|status| status.success()));
    }

    #[test]
    fn a_command_that_does_not_finish_in_time_is_killed_and_gives_none() {
        let mut sleep = Command::new("sleep");
        sleep.arg("30");
        let started = Instant::now();
        let status = finishes_within(&mut sleep, Duration::from_millis(200)).unwrap();
        assert_eq!(status, None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_program_that_is_not_there_is_not_found() {
        let error = finishes_within(
            &mut Command::new("lanectl-xtask-no-such-program"),
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_bad_exit_is_a_failure_that_names_the_command() {
        let Err(Stop::Fail(message)) = run(&mut Command::new("false")) else {
            panic!("false must fail");
        };
        assert!(message.contains("false"), "{message}");
    }

    #[test]
    fn the_output_of_a_command_is_captured() {
        let mut echo = Command::new("echo");
        echo.arg("hello");
        assert_eq!(capture(&mut echo), Ok("hello\n".to_owned()));
    }
}
