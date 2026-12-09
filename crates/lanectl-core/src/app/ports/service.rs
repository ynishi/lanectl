//! The port that registers the daemon with the service manager of the user.
//!
//! ```text
//!   ServiceSpec ──plan_install──> ServicePlan ──┬─ printed        (`--print`: nothing is written or run)
//!                                               └─ carried out    install ──> Installed
//!   (the file)  ──plan_uninstall─> UninstallPlan ─┬─ printed
//!                                                 └─ carried out  uninstall(plan) ──> Uninstalled
//!   ServiceSpec ──status──────────────────────────────────────> ServiceState
//!
//!   ServicePlan   = [ CreateDir | WriteFile | RemoveFile | Run(command, what "was not there" looks like, note)
//!                     | AwaitGone(command, what "was not there" looks like, how long, how often) ]...
//!   UninstallPlan = NotInstalled                       the definition file is not there: nothing to do
//!                 | Remove { file, ServicePlan }       it is: stop the service, remove the file
//! ```
//!
//! # Invariants
//!
//! - What is registered is a job of the user, never of the system: nothing here
//!   needs more rights than the user has, and an adapter never asks for them.
//! - The service runs `<program> daemon` in the foreground and does not put
//!   itself in the background; whether more than one daemon runs is decided by
//!   the lock of the state directory, not by the service manager (see
//!   [`crate::infra::instance_lock`]).
//! - [`ServiceSpec`] is what the service is told: the program, its arguments,
//!   the environment it gets and the file its output goes to. A service manager
//!   starts a program with an environment of its own, so the spec carries what
//!   the installing shell had decided: the state directory and the settings file
//!   in effect (`LANECTL_STATE_DIR`, and `LANECTL_CONFIG` or `XDG_CONFIG_HOME`),
//!   so the daemon uses the same places, and `PATH`, because the commands a
//!   health rule runs on an alert are found through it. Other `LANECTL_*`
//!   variables of the shell are not carried: the settings file is where a setting
//!   lives for the daemon. A change of any of these takes effect when `install`
//!   is run again.
//! - The adapter makes a plan first, and the call that does the work carries
//!   out that same plan: `install` the [`ServicePlan`] of `plan_install`,
//!   `uninstall` the [`UninstallPlan`] it is given, which is what
//!   `plan_uninstall` returned. What a caller prints to show what would happen
//!   is that value, so a dry run and a real run differ only in whether the plan
//!   is carried out. Making a plan writes nothing and runs nothing; the plan of
//!   an uninstall is decided from whether the definition file is there, so
//!   making it reads that file, and with nothing installed the plan says so
//!   ([`UninstallPlan::NotInstalled`]) and has no step.
//! - `install` is idempotent: it replaces the definition and starts the service
//!   again, so a new program path or environment takes effect. `uninstall`
//!   stops the service and removes the definition; when there is none it is a
//!   success that says so ([`Uninstalled::NotInstalled`]).
//! - A step that runs the manager's tool may be passed over only when the tool
//!   itself says the thing was not there (the job is not loaded): the step
//!   carries what that answer looks like ([`Absent`]) as data. Every other
//!   failure stops the plan before the steps after it, so a definition is never
//!   removed while the service it defines still runs, and "absent" is never
//!   taken for "failed".
//! - A manager's call that removes a job may return before the job has ended,
//!   and a job that is loaded while the old one is still there fails. So a plan
//!   that removes a job and then loads one has an [`ServiceStep::AwaitGone`]
//!   between them: the manager is asked about the job, its answer is read into a
//!   [`Presence`], and [`Presence::next`] is the one place that decides whether
//!   to go on, to ask again or to stop. The wait is a time limit in the plan,
//!   waited with the clock port; a job that has not gone by then is
//!   [`ServiceError::StillRegistered`] and the new one is not loaded.
//! - Whether the definition on disk is what would be written now is decided in
//!   one place, [`Registered::compare`]; [`Before`] and [`Definition`] come from
//!   it. [`Registered::Same`] still means that `install` would write the same
//!   bytes, except for the `PATH`, which is the one of the shell that ran
//!   `install` and is not compared (it is part of what the daemon's commands
//!   are given, and need not be the `PATH` of the shell that asks). A
//!   difference says which way it differs ([`Differs`]) as far as the facts an
//!   adapter reads back from its own text ([`DefinitionFormat::read_back`]) can
//!   say, and is [`Differs::Other`] when they say nothing or the text cannot be
//!   read back.
//! - [`ServiceManager::status`] never guesses: a state the platform's answer
//!   does not say is [`ServiceRun::Unknown`], and a manager's command that ran
//!   and failed is [`ServiceRun::ManagerFailed`], which is not the same thing.
//! - The methods that do something are `async` and do not block the polling
//!   thread; an adapter moves file work to a thread meant for it. Dropping a
//!   future before it resolves may leave a plan half carried out (the file
//!   written and the service not started): the use case does not drop them, and
//!   running `install` again completes it.
//!
//! # Errors
//!
//! [`ServiceError::Unsupported`]: the platform has no service manager lanectl
//! can register with. [`ServiceError::NoHome`]: the directory of the definition
//! is inside the home directory, which is not known; set `HOME`.
//! [`ServiceError::Spec`]: something the spec was made from cannot be written
//! into a definition (not an absolute path, not text, a control character).
//! [`ServiceError::File`]: a directory or the definition could not be made,
//! written, read or removed; it names the path and keeps why.
//! [`ServiceError::CommandNotRun`]: the manager's program (`launchctl`,
//! `systemctl`) could not be started. [`ServiceError::CommandFailed`]: it ran
//! and failed; the error carries the command, the exit status and what it said
//! on stderr, and a note when the step knows what that failure means for the
//! user (for an uninstall: the definition was left in place, so the service is
//! still registered; for `systemctl --user enable`: the unit may have been
//! written where the user manager does not look; for the load of a new job after
//! the old one was taken out: nothing is registered now). [`ServiceError::StillRegistered`]:
//! the removed job did not go in time. Fix what the tool said and run
//! the command again; both `install` and `uninstall` can be run again.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::SourceError;
use crate::domain::time::Span;

/// The argument that makes the program run the daemon.
pub const DAEMON_ARGUMENT: &str = "daemon";

/// The file the daemon's output goes to, inside the state directory.
pub const LOG_FILE: &str = "daemon.log";

/// The variable that names the settings file.
pub const SETTINGS_FILE_VARIABLE: &str = "LANECTL_CONFIG";

/// The variable that names the state directory.
pub const STATE_DIR_VARIABLE: &str = "LANECTL_STATE_DIR";

/// The variable that decides where the default settings file is.
pub const CONFIG_HOME_VARIABLE: &str = "XDG_CONFIG_HOME";

/// The variables of a spec whose value is a path, and what that path is called
/// in an error. A spec holds only absolute paths, so each of these that is
/// there must be one.
const PATH_VARIABLES: [(&str, &str); 3] = [
    (SETTINGS_FILE_VARIABLE, "settings file"),
    (STATE_DIR_VARIABLE, "state directory"),
    (CONFIG_HOME_VARIABLE, "configuration directory"),
];

/// Why a [`ServiceSpec`] could not be made.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpecError {
    /// A path that must be absolute is not.
    #[error("the {what} is not an absolute path: {path}")]
    NotAbsolute {
        /// What the path is.
        what: &'static str,
        /// The path as given.
        path: PathBuf,
    },
    /// A value cannot be written into a definition: it is not text, or it has
    /// a control character, which neither a property list nor a unit file can
    /// hold.
    #[error("the {what} cannot be written into a service definition: {shown}")]
    Unrepresentable {
        /// What the value is.
        what: String,
        /// The value, with what is not text replaced.
        shown: String,
    },
    /// A name that is not one of an environment variable.
    #[error("{name:?} is not the name of an environment variable")]
    BadVariableName {
        /// The name as given.
        name: String,
    },
}

/// What the service manager is told to run.
///
/// Every value is text without a control character, and every path (the
/// program, the state directory, and the settings file and the other places in
/// the environment) is absolute, so rendering a definition from it cannot fail
/// and the daemon a service manager starts, in a directory of its own, finds
/// the same files the installing shell meant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    program: String,
    arguments: Vec<String>,
    environment: BTreeMap<String, String>,
    log: String,
}

/// `value` as text a definition can hold.
fn text(what: impl Into<String>, value: &OsStr) -> Result<String, SpecError> {
    match value.to_str() {
        Some(text) if !text.chars().any(char::is_control) => Ok(text.to_owned()),
        _ => Err(SpecError::Unrepresentable {
            what: what.into(),
            shown: format!("{:?}", value.to_string_lossy()),
        }),
    }
}

/// `path` as an absolute path that a definition can hold.
fn absolute(what: &'static str, path: &Path) -> Result<String, SpecError> {
    if !path.is_absolute() {
        return Err(SpecError::NotAbsolute {
            what,
            path: path.to_path_buf(),
        });
    }
    text(what, path.as_os_str())
}

/// Whether `name` can name an environment variable of a definition.
fn is_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl ServiceSpec {
    /// The spec of the daemon: `program daemon`, with `environment`, writing to
    /// [`LOG_FILE`] in `state_dir`.
    ///
    /// # Errors
    ///
    /// [`SpecError`] when `program` or `state_dir` is not an absolute path, when
    /// a variable of the environment that holds a path (the settings file, the
    /// state directory, the configuration directory) does not hold an absolute
    /// one, or when a path, a variable name or a value cannot be written into a
    /// definition.
    pub fn new(
        program: &Path,
        state_dir: &Path,
        environment: &BTreeMap<String, OsString>,
    ) -> Result<Self, SpecError> {
        let program = absolute("program", program)?;
        let log = absolute("state directory", &state_dir.join(LOG_FILE))?;
        let environment = environment
            .iter()
            .map(|(name, value)| {
                if !is_variable_name(name) {
                    return Err(SpecError::BadVariableName { name: name.clone() });
                }
                if let Some((_, what)) = PATH_VARIABLES.iter().find(|(known, _)| known == name) {
                    absolute(what, Path::new(value))?;
                }
                text(format!("variable {name}"), value).map(|value| (name.clone(), value))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            program,
            arguments: vec![DAEMON_ARGUMENT.to_owned()],
            environment,
            log,
        })
    }

    /// The absolute path of the program to run.
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The arguments of the program.
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    /// The variables the program gets, by name.
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.environment
    }

    /// The absolute path of the file that takes the program's standard output
    /// and standard error.
    pub fn log(&self) -> &str {
        &self.log
    }

    /// The directory of the log file.
    pub fn log_dir(&self) -> Option<&Path> {
        Path::new(&self.log).parent()
    }

    /// This spec with the variable `name` set to `value`, or left out when
    /// `value` is `None`. Nothing else changes. It is for comparing a spec with
    /// a definition that was written with another value of that variable; the
    /// result is not written anywhere.
    #[must_use]
    pub fn with_variable(&self, name: &str, value: Option<&str>) -> Self {
        let mut environment = self.environment.clone();
        match value {
            Some(value) => {
                environment.insert(name.to_owned(), value.to_owned());
            }
            None => {
                environment.remove(name);
            }
        }
        Self {
            environment,
            ..self.clone()
        }
    }
}

/// How a program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ProgramExit {
    /// It exited with this status.
    Code(i32),
    /// A signal with this number ended it.
    Signal(i32),
}

impl fmt::Display for ProgramExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(code) => write!(f, "exit status {code}"),
            Self::Signal(signal) => write!(f, "signal {signal}"),
        }
    }
}

/// A program and its arguments, as the service manager's tool is run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Invocation {
    /// The program, as found through `PATH`.
    pub program: String,
    /// Its arguments.
    pub arguments: Vec<String>,
}

impl Invocation {
    /// `program` with `arguments`.
    pub fn new<A: Into<String>>(
        program: impl Into<String>,
        arguments: impl IntoIterator<Item = A>,
    ) -> Self {
        Self {
            program: program.into(),
            arguments: arguments.into_iter().map(Into::into).collect(),
        }
    }
}

impl fmt::Display for Invocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.program)?;
        for argument in &self.arguments {
            write!(f, " {argument}")?;
        }
        Ok(())
    }
}

/// How the manager's tool says that what a command acts on was not there (a
/// job that is not loaded), as opposed to a command that failed.
///
/// A command whose exit and words match none of its step's `Absent` is a
/// failure, whatever its exit status: only the manager's own "not there" answer
/// lets a plan go on, so a manager that cannot be reached, or that refuses, is
/// never taken for one that has nothing to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Absent {
    /// The way the command ended.
    pub exit: ProgramExit,
    /// Words its standard error must also hold, when the exit alone does not
    /// say it (the same exit status means other things too).
    pub stderr_contains: Option<&'static str>,
}

impl Absent {
    /// The command ended with exit status `code`, whatever it said.
    pub const fn code(code: i32) -> Self {
        Self {
            exit: ProgramExit::Code(code),
            stderr_contains: None,
        }
    }

    /// The command ended with exit status `code` and its standard error holds
    /// `words`.
    pub const fn code_saying(code: i32, words: &'static str) -> Self {
        Self {
            exit: ProgramExit::Code(code),
            stderr_contains: Some(words),
        }
    }

    /// Whether a command that ended as `exit` and said `stderr` is this answer.
    pub fn says(&self, exit: ProgramExit, stderr: &str) -> bool {
        self.exit == exit
            && self
                .stderr_contains
                .is_none_or(|words| stderr.contains(words))
    }
}

/// What a step knows about the meaning of its own failure, for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum FailureNote {
    /// The plan stopped before it removed the definition: the service is still
    /// registered, and the file is where it was.
    DefinitionKept {
        /// The definition file that was left.
        file: PathBuf,
    },
    /// `systemctl --user` looks for units where the user manager's own
    /// environment says (`XDG_CONFIG_HOME`), and the unit was written where the
    /// installing shell's said; when the two differ the unit is not found.
    ConfigHomeMayDiffer,
    /// A step after the old job was taken out failed, so the new definition was
    /// not loaded. What is registered now is not known (another `install` may
    /// have loaded the label meanwhile): `service status` says.
    PreviousRemoved,
}

impl fmt::Display for FailureNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DefinitionKept { file } => write!(
                f,
                "; {} was left in place, so the service is still registered",
                file.display()
            ),
            Self::PreviousRemoved => f.write_str(
                "; the registration from before, if there was one, was taken out first, and \
                 this definition was not loaded: check the state now with \
                 `lanectl service status`, and `lanectl service install` can be run again",
            ),
            Self::ConfigHomeMayDiffer => f.write_str(
                "; the unit file was written under the XDG_CONFIG_HOME of this shell, and \
                 `systemctl --user` looks where the user manager's own environment says: when \
                 the two differ the unit is not found",
            ),
        }
    }
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ServiceStep {
    /// Makes the directory and its parents, when missing.
    CreateDir {
        /// The directory.
        path: PathBuf,
    },
    /// Writes the file, replacing one that is there.
    WriteFile {
        /// The file.
        path: PathBuf,
        /// What it holds afterwards.
        content: String,
    },
    /// Removes the file; one that is not there is not a failure.
    RemoveFile {
        /// The file.
        path: PathBuf,
    },
    /// Runs the manager's tool. A command that ends with exit status 0 is done;
    /// one that ends as an entry of `absent` says what it acted on was not
    /// there, and the plan goes on; any other end is a failure that stops the
    /// plan.
    Run {
        /// The program and its arguments.
        invocation: Invocation,
        /// What the tool's "it was not there" answer looks like.
        absent: &'static [Absent],
        /// What a failure of it means for the user, when the step knows.
        note: Option<FailureNote>,
    },
    /// Asks the manager, again and again, until the job it was told to remove
    /// is gone: the removal call returns before the job has ended, and loading
    /// the new job while the old one is still there fails. The answer is read
    /// as a [`Presence`] and decided by [`Presence::next`]; past `within` the
    /// plan stops.
    AwaitGone {
        /// The command that asks about the job.
        probe: Invocation,
        /// What the tool's "the job is not loaded" answer looks like.
        absent: &'static [Absent],
        /// Reads the standard output of an answer that ended with exit status 0.
        reader: StateReader,
        /// How long the job may take to go.
        within: Span,
        /// How long to wait between two questions.
        every: Span,
    },
}

impl ServiceStep {
    /// A step that runs `invocation`, which may go on when it ends as one of
    /// `absent`, and says `note` when it fails.
    pub fn run(
        invocation: Invocation,
        absent: &'static [Absent],
        note: Option<FailureNote>,
    ) -> Self {
        Self::Run {
            invocation,
            absent,
            note,
        }
    }
}

/// How the standard output of a successful question about a job is read: a
/// function of the adapter, with a name. Two readers are the same when their
/// names are (function addresses say nothing), so an adapter gives each of its
/// readers one name.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct StateReader {
    name: &'static str,
    #[cfg_attr(feature = "infra", serde(skip))]
    parse: fn(&str) -> ServiceRun,
}

impl StateReader {
    /// The reader `parse`, called `name`.
    pub const fn new(name: &'static str, parse: fn(&str) -> ServiceRun) -> Self {
        Self { name, parse }
    }

    /// What `output` says about the job.
    pub fn read(&self, output: &str) -> ServiceRun {
        (self.parse)(output)
    }
}

impl fmt::Debug for StateReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("StateReader").field(&self.name).finish()
    }
}

impl PartialEq for StateReader {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for StateReader {}

/// What the manager says about whether a job is still registered.
///
/// An adapter reads its tool's answer into this; what to do about it is decided
/// by [`Presence::next`] and nowhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    /// The manager says the job is not loaded.
    Gone,
    /// The manager answered about a job that is there.
    Loaded(ServiceRun),
    /// The question was asked and the tool failed, so nothing is known.
    Unanswered {
        /// How the command ended.
        exit: ProgramExit,
        /// What it said on standard error.
        stderr: String,
    },
}

/// What to do after one answer of the manager about a job that was removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The job is gone: the plan goes on.
    Go,
    /// It is still there and there is time left: wait, then ask again.
    Ask,
    /// It is still there and the time is up.
    GiveUp {
        /// What the manager still says about it.
        remains: ServiceRun,
    },
    /// The manager could not be asked: its failure is the plan's.
    Refused {
        /// How the command ended.
        exit: ProgramExit,
        /// What it said on standard error.
        stderr: String,
    },
}

impl Presence {
    /// What to do now, `waited` after the removal was asked for, when the job
    /// may take `within` to go. The time is up when `waited` has reached
    /// `within`.
    pub fn next(self, waited: Span, within: Span) -> Next {
        match self {
            Self::Gone => Next::Go,
            Self::Unanswered { exit, stderr } => Next::Refused { exit, stderr },
            Self::Loaded(remains) if waited >= within => Next::GiveUp { remains },
            Self::Loaded(_) => Next::Ask,
        }
    }
}

/// What registering the service does, as a value.
///
/// The steps run in order. The same plan is what `--print` shows and what a
/// real run carries out, so the two cannot differ.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ServicePlan {
    /// The steps, in the order they are carried out.
    pub steps: Vec<ServiceStep>,
}

/// What unregistering the service does, as a value: decided from whether the
/// definition file is there.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum UninstallPlan {
    /// There is no definition file: nothing is stopped, nothing is removed.
    NotInstalled,
    /// There is one: stop the service and remove it.
    Remove {
        /// The definition file.
        file: PathBuf,
        /// The steps: the service is stopped first, and the file is removed
        /// only after that.
        plan: ServicePlan,
    },
}

/// What a definition file says it runs: the facts of a spec that an adapter can
/// read back from the text it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct ServiceFacts {
    /// The program the definition runs.
    pub program: String,
    /// The variables the definition gives it, by name.
    pub environment: BTreeMap<String, String>,
}

/// How an adapter writes a definition, and reads back what it wrote.
#[derive(Debug, Clone, Copy)]
pub struct DefinitionFormat {
    /// The text of the definition for a spec.
    pub render: fn(&ServiceSpec) -> String,
    /// What a text this adapter wrote says; `None` for a text that is not one
    /// it could have written (a file edited by hand, or of another tool).
    pub read_back: fn(&str) -> Option<ServiceFacts>,
}

/// One way a definition file differs from what would be written now.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Differs {
    /// It runs another program.
    Program {
        /// The program the definition runs.
        installed: String,
        /// The program that would be written now.
        now: String,
    },
    /// A variable it gives the program has another value, or is there on one
    /// side only.
    Environment {
        /// The variable.
        name: String,
        /// Its value in the definition, `None` when the definition does not
        /// give it.
        installed: Option<String>,
        /// Its value now, `None` when it would not be given now.
        now: Option<String>,
    },
    /// The text differs in a way the facts do not explain (the arguments, the
    /// log, the rest of the template, a hand edit), or could not be read back.
    Other,
}

/// What the definition file on disk is, next to what would be written now.
///
/// This is the one place that decides it: [`Before`] (what an install replaced)
/// and [`Definition`] (what status found) are read off it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registered {
    /// There is no definition file.
    Nothing,
    /// There is one, and it is what would be written now, byte for byte, when
    /// the `PATH` it gives is the one it has.
    Same {
        /// Whether the `PATH` it gives is the one of now. Not a difference for
        /// `status`; an `install` that writes the definition again says that it
        /// changed.
        path: PathNow,
    },
    /// There is one, and it differs.
    Different {
        /// What the facts of the file explain; [`Differs::Other`] alone when
        /// they explain nothing, or the file could not be read back.
        what: Vec<Differs>,
    },
}

/// Whether the `PATH` a definition gives is the `PATH` of now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum PathNow {
    /// The same (or neither gives one).
    Same,
    /// Another, or only one of them gives one.
    Differs,
}

/// The variable whose value `compare` does not hold against the one of now.
const PATH_VARIABLE: &str = "PATH";

impl Registered {
    /// Compares the `existing` text of the definition file, `None` when there
    /// is no file, with what `format` would write for `spec` now.
    ///
    /// `PATH` is not compared. It is the `PATH` of the shell that ran `install`,
    /// for the commands the daemon starts, and need not be the `PATH` of the
    /// shell that asks; so the text that would be written now is made with the
    /// `PATH` the file has (or none, when it has none), and is then compared
    /// byte for byte. The differences listed are the ones the file's facts
    /// explain (the program, the other variables); when they explain none, the
    /// difference is [`Differs::Other`].
    pub fn compare(existing: Option<&str>, spec: &ServiceSpec, format: &DefinitionFormat) -> Self {
        let Some(text) = existing else {
            return Self::Nothing;
        };
        let Some(facts) = (format.read_back)(text) else {
            return Self::Different {
                what: vec![Differs::Other],
            };
        };
        let aligned = spec.with_variable(
            PATH_VARIABLE,
            facts.environment.get(PATH_VARIABLE).map(String::as_str),
        );
        if (format.render)(&aligned) == text {
            let path =
                if facts.environment.get(PATH_VARIABLE) == spec.environment().get(PATH_VARIABLE) {
                    PathNow::Same
                } else {
                    PathNow::Differs
                };
            return Self::Same { path };
        }
        let mut what = Vec::new();
        if facts.program != spec.program() {
            what.push(Differs::Program {
                installed: facts.program.clone(),
                now: spec.program().to_owned(),
            });
        }
        let names: BTreeSet<&String> = facts
            .environment
            .keys()
            .chain(spec.environment().keys())
            .filter(|name| name.as_str() != PATH_VARIABLE)
            .collect();
        for name in names {
            let installed = facts.environment.get(name);
            let now = spec.environment().get(name);
            if installed != now {
                what.push(Differs::Environment {
                    name: name.clone(),
                    installed: installed.cloned(),
                    now: now.cloned(),
                });
            }
        }
        if what.is_empty() {
            what.push(Differs::Other);
        }
        Self::Different { what }
    }

    /// How the definition reads for `status`; `None` when there is none.
    pub fn definition(self) -> Option<Definition> {
        match self {
            Self::Nothing => None,
            Self::Same { .. } => Some(Definition::Current),
            Self::Different { what } => Some(Definition::Differs { what }),
        }
    }
}

/// What the definition file held before `install` replaced it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Before {
    /// There was none: the service was not installed.
    Nothing,
    /// The same as what was written now, apart from the `PATH` when that
    /// differed (and `install` has written the `PATH` of this shell).
    Same {
        /// Whether the `PATH` it gave was the one written now.
        path: PathNow,
    },
    /// Something else, for instance the definition of an earlier lanectl.
    Different {
        /// How it differed.
        what: Vec<Differs>,
    },
}

impl From<Registered> for Before {
    fn from(registered: Registered) -> Self {
        match registered {
            Registered::Nothing => Self::Nothing,
            Registered::Same { path } => Self::Same { path },
            Registered::Different { what } => Self::Different { what },
        }
    }
}

/// What `install` did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub struct Installed {
    /// The definition file.
    pub file: PathBuf,
    /// What the file held before.
    pub before: Before,
}

/// What `uninstall` did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Uninstalled {
    /// The service was stopped and this definition removed.
    Removed {
        /// The definition file that was removed.
        file: PathBuf,
    },
    /// There was no definition, so there was nothing to do.
    NotInstalled,
}

/// Whether an installed service is running.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ServiceRun {
    /// The service manager runs it as this process.
    Running {
        /// The process id.
        pid: u32,
    },
    /// It is not running.
    NotRunning {
        /// How it ended last, when the manager says.
        last_exit: Option<ProgramExit>,
    },
    /// The manager answered, and what it said is not understood (or does not
    /// say).
    Unknown,
    /// The manager's command ran and failed, so there is no answer to
    /// understand: no desktop session, no user bus, a refusal. This is not
    /// [`ServiceRun::Unknown`], and not "not running" either.
    ManagerFailed {
        /// The command.
        invocation: Invocation,
        /// How it ended.
        exit: ProgramExit,
        /// What it said on standard error.
        stderr: String,
    },
}

/// Whether the definition on disk is what this lanectl would write now.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum Definition {
    /// It is the same, byte for byte, apart from the `PATH` it gives.
    Current,
    /// It differs: another lanectl wrote it (an upgrade moved the program), or
    /// the environment of the installing shell has changed. `install` again
    /// writes the current one.
    Differs {
        /// How it differs.
        what: Vec<Differs>,
    },
}

/// What `status` found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum ServiceState {
    /// There is no definition file.
    NotInstalled,
    /// There is one.
    Installed {
        /// The definition file.
        file: PathBuf,
        /// Whether the service is running.
        run: ServiceRun,
        /// Whether the file is what this lanectl would write now.
        definition: Definition,
        /// What the file says it runs, including the `PATH` it gives (which is
        /// not compared); `None` when it could not be read back.
        installed: Option<ServiceFacts>,
    },
}

/// Which file operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAction {
    /// A directory could not be made.
    CreateDir,
    /// A file could not be written.
    Write,
    /// A file could not be removed.
    Remove,
    /// A file could not be read.
    Read,
}

impl FileAction {
    /// The words for the operation in an error message.
    pub fn words(self) -> &'static str {
        match self {
            Self::CreateDir => "create the directory",
            Self::Write => "write",
            Self::Remove => "remove",
            Self::Read => "read",
        }
    }
}

impl fmt::Display for FileAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

/// What the manager's tool said on stderr, for an error message.
fn said(stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

/// The note of a failed step, for an error message.
fn noted(note: &Option<FailureNote>) -> String {
    note.as_ref().map(ToString::to_string).unwrap_or_default()
}

/// Why the service could not be registered, unregistered or asked about.
#[derive(Debug, Error)]
pub enum ServiceError {
    /// The platform has no service manager lanectl can register with.
    #[error("no service manager that lanectl can register with is known on {os}")]
    Unsupported {
        /// The name of the operating system.
        os: &'static str,
    },
    /// The directory of the definition is inside the home directory, which is
    /// not known.
    #[error("the home directory is not known: HOME is not set to an absolute path")]
    NoHome,
    /// The spec cannot be written into a definition.
    #[error(transparent)]
    Spec(#[from] SpecError),
    /// A file operation failed.
    #[error("could not {action} {path}")]
    File {
        /// What was tried.
        action: FileAction,
        /// The file or directory.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: SourceError,
    },
    /// The tool of the service manager could not be started.
    #[error("`{invocation}` could not be run")]
    CommandNotRun {
        /// The command.
        invocation: Invocation,
        /// Why it could not be started.
        #[source]
        source: SourceError,
    },
    /// The tool of the service manager ran and failed.
    #[error("`{invocation}` failed with {exit}{}{}", said(.stderr), noted(.note))]
    CommandFailed {
        /// The command.
        invocation: Invocation,
        /// How it ended.
        exit: ProgramExit,
        /// What it said on standard error.
        stderr: String,
        /// What the failure means for the user, when the step knew.
        note: Option<FailureNote>,
    },
    /// The job that was told to go is still registered after the time it was
    /// given, so the new one was not loaded.
    #[error(
        "the job that was removed is still registered after {}s: `{invocation}` still finds it ({}); \
         the new definition was not loaded, so no new registration was made: run \
         `lanectl service install` again once the job has gone",
        .waited.as_secs(),
        what_remains(.remains)
    )]
    StillRegistered {
        /// The command that asked.
        invocation: Invocation,
        /// How long the job was waited for.
        waited: Span,
        /// What the manager still says about the job.
        remains: Box<ServiceRun>,
    },
}

/// What is left of a job, for an error message.
fn what_remains(run: &ServiceRun) -> String {
    match run {
        ServiceRun::Running { pid } => format!("it is running as process {pid}"),
        ServiceRun::NotRunning { last_exit: None } => "it is not running".to_owned(),
        ServiceRun::NotRunning {
            last_exit: Some(exit),
        } => format!("it is not running, last exit: {exit}"),
        ServiceRun::Unknown => "its state is not understood".to_owned(),
        ServiceRun::ManagerFailed { .. } => "its state could not be read".to_owned(),
    }
}

/// Registers the daemon with the service manager of the platform.
pub trait ServiceManager: Send + Sync {
    /// What `install` would do for `spec`, without doing it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unsupported`] or [`ServiceError::NoHome`].
    fn plan_install(&self, spec: &ServiceSpec) -> Result<ServicePlan, ServiceError>;

    /// What `uninstall` would do, without doing it: decided from whether the
    /// definition file is there, which is a read and changes nothing.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unsupported`], [`ServiceError::NoHome`], or
    /// [`ServiceError::File`] when the file exists and cannot be read.
    fn plan_uninstall(&self) -> impl Future<Output = Result<UninstallPlan, ServiceError>> + Send;

    /// Carries out the plan of [`plan_install`](Self::plan_install): writes the
    /// definition, replacing one, and starts the service again.
    ///
    /// # Errors
    ///
    /// Any [`ServiceError`]; the steps before the failing one were carried out.
    fn install(
        &self,
        spec: &ServiceSpec,
    ) -> impl Future<Output = Result<Installed, ServiceError>> + Send;

    /// Carries out `plan`, which [`plan_uninstall`](Self::plan_uninstall)
    /// made: stops the service and removes the definition. A plan of
    /// [`UninstallPlan::NotInstalled`] runs nothing and the answer is
    /// [`Uninstalled::NotInstalled`].
    ///
    /// # Errors
    ///
    /// Any [`ServiceError`]; the steps before the failing one were carried out.
    /// A command of the manager that fails, other than by saying the service
    /// was not loaded, stops the plan before the definition is removed.
    fn uninstall(
        &self,
        plan: &UninstallPlan,
    ) -> impl Future<Output = Result<Uninstalled, ServiceError>> + Send;

    /// Whether the service is installed and running, and whether its definition
    /// is the one `spec` would write now. It changes nothing.
    ///
    /// # Errors
    ///
    /// [`ServiceError`] when the definition cannot be read or the manager's tool
    /// cannot be started; an answer of the tool that cannot be understood is
    /// [`ServiceRun::Unknown`], and a command of it that ran and failed is
    /// [`ServiceRun::ManagerFailed`], not an error.
    fn status(
        &self,
        spec: &ServiceSpec,
    ) -> impl Future<Output = Result<ServiceState, ServiceError>> + Send;
}
