//! Running one program for its output, under a time limit.
//!
//! ```text
//!   output_within(command, limit)
//!       command ── stdin closed, stdout piped, stderr dropped, its own process group ──> spawn
//!       a thread reads stdout to the end ──> channel
//!       recv_timeout(limit)
//!           text, and the program exited with success ──> Some(text)
//!           text, and the program failed               ──> None
//!           the read failed, or the limit passed       ──> the child is killed and reaped ──> None
//! ```
//!
//! # Invariants
//!
//! - It blocks, for `limit` at most (plus the time to reap the child), so a
//!   caller runs it on the blocking pool and never on the async runtime.
//! - The answer is `None` for every way the question could not be answered
//!   (the program could not be started, was late, failed, or printed what is
//!   not text). The reason is not told: a caller that needs one runs the
//!   program itself.
//! - A program that was late does not outlive the call: it is killed and
//!   reaped here. The thread that reads its output ends when the pipe closes.
//! - Nothing here is `unsafe`, and nothing is kept between calls.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// What `command` printed on its standard output, or `None` when it could not
/// be started, failed, or did not finish within `limit`. The caller names the
/// program and its arguments; this sets the standard streams and the process
/// group. Blocks, for `limit` at most.
pub(super) fn output_within(mut command: Command, limit: Duration) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let Some(mut out) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = out.read_to_string(&mut text);
        // The receiver may be gone when the limit passed.
        let _ = send.send(read.map(|_| text));
    });
    match receive.recv_timeout(limit) {
        Ok(Ok(text)) => {
            let status = child.wait().ok()?;
            status.success().then_some(text)
        }
        Ok(Err(_)) | Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(path: &str, args: &[&str]) -> Command {
        let mut command = Command::new(path);
        command.args(args);
        command
    }

    #[test]
    fn what_a_program_printed_is_given_when_it_succeeded() {
        let text = output_within(program("/bin/echo", &["hello"]), Duration::from_secs(10));
        assert_eq!(text.as_deref(), Some("hello\n"));
    }

    #[test]
    fn a_program_that_failed_gives_nothing() {
        assert_eq!(
            output_within(program("/usr/bin/false", &[]), Duration::from_secs(10)),
            None
        );
    }

    #[test]
    fn a_program_that_does_not_exist_gives_nothing() {
        assert_eq!(
            output_within(
                program("/definitely/not/a/program/for/lanectl", &[]),
                Duration::from_secs(10)
            ),
            None
        );
    }

    #[test]
    fn a_program_that_is_late_is_stopped_and_gives_nothing() {
        let started = std::time::Instant::now();
        let text = output_within(program("/bin/sleep", &["30"]), Duration::from_millis(200));
        assert_eq!(text, None);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the call returned at the limit and did not wait for the program"
        );
    }
}
