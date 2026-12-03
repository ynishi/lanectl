//! Running a program that the test wrote itself, without the "text file busy"
//! race of Linux.
//!
//! The tests of one binary run on threads of one process. While a test has a
//! script open for writing, another thread may start a command: its child
//! holds a copy of the write descriptor until its own `exec` closes it. If the
//! first test runs the script in that moment, Linux refuses with `ETXTBSY`
//! (`ExecutableFileBusy`). The refusal ends as soon as the other child has
//! made its `exec`, so the remedy is to try again for a short time (see
//! rust-lang/rust issue 114554). macOS has no such refusal. Use [`output`] to
//! run a program a test wrote (or copied) to its end, and [`spawn`] to start
//! one and go on. The sandbox starts every lanectl through [`spawn`], since a
//! test may hand it a copy of lanectl it has just written.

use std::io;
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

/// How long a run is tried again while the file is busy.
const LIMIT: Duration = Duration::from_secs(2);

/// How long to wait between two tries.
const PAUSE: Duration = Duration::from_millis(10);

/// Runs `command` to its end and returns what it printed, as
/// [`Command::output`] does, but tries again for up to two seconds while the
/// program file is busy. Any other error, and the busy error once the time is
/// over, is returned as it is.
pub fn output(command: &mut Command) -> io::Result<Output> {
    retry_for(LIMIT, || command.output())
}

/// Starts `command` and returns the child, as [`Command::spawn`] does, but
/// tries again for up to two seconds while the program file is busy. Any other
/// error, and the busy error once the time is over, is returned as it is.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    retry_for(LIMIT, || command.spawn())
}

/// Calls `attempt` until it gives anything but `ExecutableFileBusy`, or until
/// `limit` has passed since the first call.
fn retry_for<T>(limit: Duration, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + limit;
    loop {
        match attempt() {
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(PAUSE);
            }
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> io::Error {
        io::Error::from(io::ErrorKind::ExecutableFileBusy)
    }

    #[test]
    fn a_program_that_does_not_exist_is_reported_at_once() {
        let started = Instant::now();
        let error = output(&mut Command::new("lanectl-test-no-such-program")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(started.elapsed() < LIMIT, "{:?}", started.elapsed());
    }

    #[test]
    fn a_program_that_runs_gives_its_output() {
        let out = output(Command::new("echo").arg("hello")).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hello\n");
    }

    #[test]
    fn a_program_that_is_started_can_be_waited_for() {
        let mut child = spawn(Command::new("true").stdout(std::process::Stdio::null())).unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn a_program_that_cannot_be_started_is_reported_at_once() {
        let started = Instant::now();
        let error = spawn(&mut Command::new("lanectl-test-no-such-program")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(started.elapsed() < LIMIT, "{:?}", started.elapsed());
    }

    #[test]
    fn a_busy_file_is_tried_again_until_it_is_free() {
        let mut calls = 0;
        let result = retry_for(Duration::from_secs(10), || {
            calls += 1;
            if calls < 3 { Err(busy()) } else { Ok(calls) }
        });
        assert_eq!(result.unwrap(), 3);
    }

    #[test]
    fn a_file_that_stays_busy_is_given_up_after_the_limit() {
        let mut calls = 0;
        let started = Instant::now();
        let result: io::Result<()> = retry_for(Duration::from_millis(100), || {
            calls += 1;
            Err(busy())
        });
        assert_eq!(
            result.unwrap_err().kind(),
            io::ErrorKind::ExecutableFileBusy
        );
        assert!(calls > 1);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn another_error_is_not_tried_again() {
        let mut calls = 0;
        let result: io::Result<()> = retry_for(Duration::from_secs(10), || {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 1);
    }
}
