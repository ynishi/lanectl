//! What the end-to-end tests of lanectl share: the sandbox lanectl runs in, and
//! the isolation a machine test asks for.
//!
//! ```text
//!   lanectl (dev-dependency: its tests)  ──┐
//!   lanectl-core (dev: its file tests)   ──┤
//!   lanectl-machine-tests (dev)          ──┼──> lanectl-test-support ──> tempfile
//!   xtask (spells the environment names) ──┘
//! ```
//!
//! One [`Sandbox`] is one temporary directory holding the settings file, the
//! state directory and a home, and every variable lanectl reads points into it,
//! so a test never touches the user's own settings or store and two tests never
//! share a store. The settings file shortens every interval and deadline, so
//! no test waits for real time. The modules are [`fence`] (a sandbox that sees
//! no build but the test's own), [`marker`] (what a test puts on its own
//! processes), [`reading`] (a process whose stderr is read as it is written),
//! [`busy`] (running a program the test wrote itself) and [`isolation`] (the
//! environment a machine test is run in).
//!
//! # Invariants
//!
//! - The crate depends on no lanectl crate. It runs the `lanectl` program it is
//!   given the path of and never links the library, so a change to the library
//!   cannot change what a test measures it with. The program is an argument
//!   because `env!("CARGO_BIN_EXE_lanectl")` exists only in the tests of the
//!   package that has the binary.
//! - The environment names of the isolation are spelled in [`isolation`] and
//!   nowhere else.
//! - This is test code: a failing assertion is how it reports, so it may
//!   `unwrap`, `expect` and `panic`.

#![warn(missing_docs)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

pub mod busy;
pub mod fence;
pub mod isolation;
pub mod marker;
pub mod reading;

/// The settings file of a sandbox: short intervals, one `build` slot. A test
/// that writes the whole settings file itself (as [`fence::sandbox`] does) starts
/// from this text when it needs the short intervals.
pub const CONFIG: &str = "\
[timing]
heartbeat_interval = 0.2
heartbeat_within = 5
poll_interval = 0.1
waiter_stale_after = 5
wait_timeout = 10
signal_grace = 1
daemon_tick = 1
";

/// What one run of lanectl printed and returned.
#[derive(Debug)]
pub struct Ran {
    /// The exit code.
    pub code: i32,
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
}

/// A lanectl process that is killed when the guard is dropped, so a failed
/// assertion does not leave one running.
pub struct Guard(Option<Child>);

impl Guard {
    /// The process id of the running process.
    pub fn id(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }

    /// Waits for the process to end and returns what it printed and returned.
    pub fn finish(mut self) -> Ran {
        finish(self.0.take().unwrap())
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A temporary home, settings file and state directory for lanectl.
pub struct Sandbox {
    /// The daemon of [`Self::served`]; declared first, so it is killed before
    /// the directory it uses is removed.
    daemon: Option<Guard>,
    dir: TempDir,
    program: PathBuf,
}

impl Sandbox {
    /// A sandbox with the short-interval settings file, which runs the lanectl
    /// program at `program`.
    pub fn new(program: impl AsRef<Path>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.toml"), CONFIG).unwrap();
        fs::create_dir(dir.path().join("work")).unwrap();
        Self {
            daemon: None,
            dir,
            program: program.as_ref().to_path_buf(),
        }
    }

    /// This sandbox with a daemon running in it, for the commands that ask the
    /// daemon (`run`, `acquire`, `release`, `heartbeat`, `wait`, `clean`,
    /// `worktrees`, `history`, `disk`, `log`, `inbox`, `keep`, `unkeep`). The daemon
    /// is killed when the sandbox is dropped.
    pub fn served(mut self) -> Self {
        self.daemon = Some(self.start_daemon());
        self
    }

    /// Starts a daemon in this sandbox and returns once it takes connections:
    /// it binds its address before it writes the file that names it.
    pub fn start_daemon(&self) -> Guard {
        let daemon = self.start(&["daemon"]);
        let file = self.path().join("state").join("daemon.addr");
        wait_until("the daemon's address file", || {
            // arch-lint: allow(no-sync-io) reason="a test looks for a file a child process makes; no runtime is involved"
            fs::read_to_string(&file).is_ok_and(|text| text.ends_with('\n'))
        });
        daemon
    }

    /// Stops the daemon of [`Self::served`] (SIGTERM) and starts another, which
    /// reads the settings as they are now.
    pub fn restart_daemon(&mut self) {
        let daemon = self.daemon.take().expect("the sandbox has no daemon");
        let sent = Command::new("kill")
            .args(["-TERM", &daemon.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let stopped = daemon.finish();
        assert_eq!(stopped.code, 0, "{stopped:?}");
        self.daemon = Some(self.start_daemon());
    }

    /// Rewrites the sandbox's settings file with `edit`. A daemon that is
    /// already running reads the change only when it is restarted.
    pub fn edit_config(&self, edit: impl FnOnce(String) -> String) {
        let config = self.path().join("config.toml");
        let text = fs::read_to_string(&config).unwrap();
        fs::write(&config, edit(text)).unwrap();
    }

    /// The lanectl program this sandbox runs.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The sandbox's directory.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The directory lanectl runs in, with no marker file in it.
    pub fn work_dir(&self) -> PathBuf {
        self.path().join("work")
    }

    /// A lanectl command line with this sandbox's environment, not started.
    pub fn command(&self, args: &[&str]) -> Command {
        self.command_of(&self.program, args)
    }

    /// The command line of the lanectl program at `program`, with this
    /// sandbox's environment, not started.
    pub fn command_of(&self, program: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("LANECTL_") {
                command.env_remove(name);
            }
        }
        command
            .args(args)
            .current_dir(self.work_dir())
            .env("LANECTL_CONFIG", self.path().join("config.toml"))
            .env("LANECTL_STATE_DIR", self.path().join("state"))
            .env("HOME", self.path().join("home"))
            .env("XDG_CONFIG_HOME", self.path().join("xdg-config"))
            .env("XDG_STATE_HOME", self.path().join("xdg-state"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Runs lanectl to its end and returns what it printed and returned.
    pub fn lanectl(&self, args: &[&str]) -> Ran {
        finish(busy::spawn(&mut self.command(args)).unwrap())
    }

    /// Starts lanectl and returns at once; the process is killed when the
    /// guard is dropped.
    pub fn start(&self, args: &[&str]) -> Guard {
        self.spawn(self.command(args))
    }

    /// Starts `command`, which a test made with [`Self::command`] or
    /// [`Self::command_of`] and changed, and returns at once; the process is
    /// killed when the guard is dropped.
    pub fn spawn(&self, mut command: Command) -> Guard {
        Guard(Some(busy::spawn(&mut command).unwrap()))
    }

    /// Takes a manual slot held for 10 minutes and returns the lease id.
    pub fn hold(&self, owner: &str) -> String {
        let ran = self.lanectl(&["acquire", "--owner", owner, "--ttl", "600", "holding"]);
        assert_eq!(ran.code, 0, "{ran:?}");
        ran.json()["Granted"]["lease"]
            .as_str()
            .unwrap_or_else(|| panic!("not granted: {ran:?}"))
            .to_owned()
    }

    /// Runs lanectl, asserts that it exits 0, and returns its JSON.
    pub fn json(&self, args: &[&str]) -> Value {
        let ran = self.lanectl(args);
        assert_eq!(ran.code, 0, "{ran:?}");
        ran.json()
    }

    /// The JSON of `status`.
    pub fn status(&self) -> Value {
        self.json(&["status"])
    }

    /// Waits until a daemon answers `status`: only a running daemon does.
    pub fn wait_until_daemon_runs(&self) {
        wait_until("the daemon to be running", || {
            self.lanectl(&["status"]).code == 0
        });
    }
}

/// The process id of the daemon that answered `status`.
pub fn daemon_pid(status: &Value) -> Value {
    status["daemon"]["beat"]["holder"]["evidence"]["processes"]["first"]["pid"].clone()
}

/// The value of `key` among the entries of `config show` (a list of
/// `{"key", "value": {"<Kind>": <value>}, "layer"}`): the value inside its
/// kind, and the layer. Panics if the key is not there.
pub fn setting(entries: &Value, key: &str) -> (Value, Value) {
    let entry = entries
        .as_array()
        .unwrap_or_else(|| panic!("not a list of settings: {entries}"))
        .iter()
        .find(|entry| entry["key"] == key)
        .unwrap_or_else(|| panic!("no setting {key}: {entries}"));
    let value = match &entry["value"] {
        Value::Object(kind) if kind.len() == 1 => kind.values().next().unwrap().clone(),
        other => other.clone(),
    };
    (value, entry["layer"].clone())
}

impl Ran {
    /// Standard output read as one JSON value; panics if it is not one.
    pub fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {self:?}"))
    }

    /// Each line of standard error that lanectl wrote as `lanectl: <json>`,
    /// read as JSON.
    pub fn notes(&self) -> Vec<Value> {
        self.stderr
            .lines()
            .filter_map(|line| line.strip_prefix("lanectl: "))
            .filter_map(|json| serde_json::from_str(json).ok())
            .collect()
    }
}

/// Waits for `child` and returns its output; kills it after a minute, so a
/// hang is a failure and not a stuck test run.
pub fn finish(mut child: Child) -> Ran {
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("lanectl did not end within a minute");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    Ran {
        code: output
            .status
            .code()
            .unwrap_or_else(|| panic!("ended by a signal: {:?}", output.status)),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// Calls `done` every 50 ms until it is true; panics after ten seconds.
pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Replaces in `value` what changes from run to run and is not an id or a
/// time of the text: a number under a key that is `pid` or ends in `_at` by
/// `"[n]"`, and the string under `workspace` by `"[dir]"`.
pub fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                if inner.is_number() && (key == "pid" || key.ends_with("_at")) {
                    *inner = Value::from("[n]");
                } else if inner.is_string() && key == "workspace" {
                    *inner = Value::from("[dir]");
                } else {
                    redact_value(inner);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_value),
        _ => {}
    }
}

/// Replaces what changes from run to run: each distinct id by `[idN]` in order
/// of appearance, a time by `[time]` and the digits after `_micros": ` by
/// `[micros]`, so a snapshot holds only what the command decided.
pub fn redact(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut ids: Vec<String> = Vec::new();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if is_uuid_at(&chars, at) {
            let id: String = chars[at..at + 36].iter().collect();
            let number = match ids.iter().position(|known| *known == id) {
                Some(position) => position + 1,
                None => {
                    ids.push(id);
                    ids.len()
                }
            };
            out.push_str(&format!("[id{number}]"));
            at += 36;
        } else if is_time_at(&chars, at) {
            out.push_str("[time]");
            at += 20;
        } else {
            out.push(chars[at]);
            at += 1;
        }
    }
    redact_micros(&out)
}

fn is_uuid_at(chars: &[char], at: usize) -> bool {
    let Some(window) = chars.get(at..at + 36) else {
        return false;
    };
    window.iter().enumerate().all(|(i, c)| match i {
        8 | 13 | 18 | 23 => *c == '-',
        _ => c.is_ascii_hexdigit(),
    })
}

/// `YYYY-MM-DDTHH:MM:SSZ`.
fn is_time_at(chars: &[char], at: usize) -> bool {
    let Some(window) = chars.get(at..at + 20) else {
        return false;
    };
    window.iter().enumerate().all(|(i, c)| match i {
        4 | 7 => *c == '-',
        10 => *c == 'T',
        13 | 16 => *c == ':',
        19 => *c == 'Z',
        _ => c.is_ascii_digit(),
    })
}

fn redact_micros(text: &str) -> String {
    const KEY: &str = "_micros\": ";
    let mut out = String::new();
    let mut rest = text;
    while let Some(found) = rest.find(KEY) {
        let (head, tail) = rest.split_at(found + KEY.len());
        out.push_str(head);
        let digits = tail.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 {
            out.push_str("[micros]");
        }
        rest = &tail[digits..];
    }
    out.push_str(rest);
    out
}
