//! A lanectl process whose stderr is read as it is written, so a test can wait
//! for what it says before it acts.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use super::{Ran, Sandbox};

/// How long a test waits for the process to say something.
const DEADLINE: Duration = Duration::from_secs(60);

/// A lanectl process with a thread that reads its stderr line by line.
pub struct Reading {
    child: Child,
    lines: Receiver<String>,
    said: String,
}

impl Reading {
    /// Starts lanectl with `args` in `sandbox`.
    pub fn start(sandbox: &Sandbox, args: &[&str]) -> Self {
        let mut child = super::busy::spawn(&mut sandbox.command(args)).unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let (send, lines) = channel();
        std::thread::spawn(move || {
            loop {
                let mut line = String::new();
                match stderr.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if send.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            child,
            lines,
            said: String::new(),
        }
    }

    /// Reads stderr until a line has `part`, which the process says before it
    /// does anything else. Panics, showing what it said, if the process ends
    /// first or a minute passes.
    pub fn until_it_says(&mut self, part: &str) {
        let deadline = Instant::now() + DEADLINE;
        while !self.said.contains(part) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => self.said.push_str(&line),
                Err(RecvTimeoutError::Timeout) => {
                    panic!("it did not say {part:?} within a minute: {}", self.said)
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("it ended before saying {part:?}: {}", self.said)
                }
            }
        }
    }

    /// Sends the signal `name` (`"TERM"`) to the process.
    pub fn signal(&self, name: &str) {
        let sent = Command::new("kill")
            .args([&format!("-{name}"), &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    }

    /// Waits for the end, and returns what it printed in all. Kills the process
    /// and panics after a minute, so a hang is a failure and not a stuck run.
    pub fn finish(mut self) -> Ran {
        let mut out = self.child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut stdout = String::new();
            out.read_to_string(&mut stdout).unwrap();
            stdout
        });
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("it did not end within a minute: {}", self.said);
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let stdout = reader.join().unwrap();
        while let Ok(line) = self.lines.recv() {
            self.said.push_str(&line);
        }
        Ran {
            code: status.code().unwrap(),
            stdout,
            stderr: std::mem::take(&mut self.said),
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
