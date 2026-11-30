//! The service port on macOS: a LaunchAgent of the user, loaded with
//! `launchctl`.
//!
//! ```text
//!   install    <dir>/local.lanectl.daemon.plist  <── render(spec)
//!              launchctl bootout   gui/<uid>/local.lanectl.daemon   (passed over only when it says the job is not loaded)
//!              launchctl print     gui/<uid>/local.lanectl.daemon   (asked every 250 ms, for up to 10 s, until it says
//!                                                                    the job is not loaded: bootout returns before the job has ended)
//!              launchctl bootstrap gui/<uid> <the plist>            (RunAtLoad starts it)
//!   uninstall  the plist there? ── no ──> nothing to do
//!                               └─ yes ─> launchctl bootout gui/<uid>/local.lanectl.daemon
//!                                         (passed over only when it says the job is not loaded;
//!                                          any other failure stops here and the plist stays),
//!                                         then the plist is removed
//!   status     the plist ── read ──> Registered::compare (the plist is read back by `read_back`;
//!                                    the `PATH` it gives is not compared) ──> Current | Differs { what }
//!              launchctl print gui/<uid>/local.lanectl.daemon ──> parse_print ──> ServiceRun
//!                  (exit 113: not loaded; any other failure: ServiceRun::ManagerFailed)
//! ```
//!
//! The flows are the shared ones of the [`service_run`] module; this
//! module gives them the file, the text, the steps and the command that asks.
//!
//! # The job
//!
//! | key | value | why |
//! |---|---|---|
//! | `Label` | `local.lanectl.daemon` | the one name of the job |
//! | `ProgramArguments` | the program, `daemon` | the daemon runs in the foreground |
//! | `EnvironmentVariables` | the spec's | the places in effect and `PATH` |
//! | `StandardOutPath`, `StandardErrorPath` | `<state dir>/daemon.log` | one log for both |
//! | `RunAtLoad` | true | it starts when loaded, and at every login |
//! | `KeepAlive` | `{ SuccessfulExit = false }` | it is started again only after a failure, so the "already running" exit 0 and a clean stop do not loop |
//! | `ThrottleInterval` | 30 | a daemon that fails at once is not started more often than that |
//! | `ProcessType` | `Background` | it is not interactive work |
//!
//! # Invariants
//!
//! - The job is a LaunchAgent of the user's `gui/<uid>` domain, in the user's
//!   `$HOME/Library/LaunchAgents`: nothing needs root, and nothing is written outside
//!   the home directory and the state directory.
//! - launchd does not promise one instance. The job does not daemonize, and the
//!   lock of the state directory is what keeps a second daemon from running.
//! - [`read_back`] reads only a property list that [`render`] could have
//!   written (the program of the job and the variables it is given, in the
//!   shape `render` writes them), and gives `None` for any other text, so a
//!   file edited by hand is never read as facts it does not state.
//! - [`render`], [`read_back`] and [`parse_print`] are pure and the same on every platform; only
//!   the choice of this adapter for the machine is made per platform, in
//!   [`assemble`](super::assemble()). The directory of the definition, the user
//!   id and the command runner are given to [`LaunchdService::new`], so a test
//!   passes a temporary directory and a runner that runs nothing.
//! - Every value written into the property list is XML-escaped.
//! - What `launchctl print` says is read defensively: only the properties at
//!   the top level of its answer count, a word it does not know is
//!   [`ServiceRun::Unknown`], and nothing is guessed from a part of it. A
//!   `launchctl print` that fails, other than by saying the job is not loaded,
//!   is [`ServiceRun::ManagerFailed`], not `Unknown`.
//! - `launchctl bootout` of a job that is not loaded ends with exit status 113
//!   ("Could not find service") or, on newer systems, with exit status 3 and
//!   "No such process"; those two are [`BOOTOUT_ABSENT`]. Every other end of it
//!   is a failure (no desktop session, a refusal): an `uninstall` stops there
//!   and keeps the plist, so the job is never left loaded without a definition
//!   to remove it by.
//! - An `uninstall` does not wait for the job to be gone after its `bootout`:
//!   nothing after it needs the label free (the plist's removal does not), and
//!   the next `install` waits for it by itself.
//! - The two answers above are written down from what `launchctl` is known to
//!   say; they could not be tested against the real tool, only against the
//!   fake runner of the tests.
//!
//! # Errors
//!
//! See [`ServiceError`]. An `install` that replaces a loaded job does not load
//! the new one until `launchctl print` says the old one is gone, because
//! `launchctl bootout` returns before the job has ended and a `bootstrap` of the
//! same label then fails with exit status 5. A job that is still there after 10
//! seconds is [`ServiceError::StillRegistered`] and `bootstrap` is not run. A
//! `bootstrap` that fails after that, or a `print` that fails while waiting,
//! says that the old job was taken out first and this definition was not loaded,
//! and that `service status` tells the state now; running `install` again is
//! safe. A `launchctl
//! bootout` that fails during an `uninstall` leaves the plist where it is; fix
//! what it said (usually: run it from the user's desktop session) and run
//! `uninstall` again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::config_toml::Environment;
use super::service_run::{self, CommandRunner, StateProbe, write_definition};
use crate::app::ports::{
    Absent, Clock, DefinitionFormat, FailureNote, Installed, Invocation, ProgramExit, ServiceError,
    ServiceFacts, ServiceManager, ServicePlan, ServiceRun, ServiceSpec, ServiceState, ServiceStep,
    SpecError, StateReader, UninstallPlan, Uninstalled,
};
use crate::domain::time::Span;

/// The label of the job, and the name of its file without the extension.
pub const LABEL: &str = "local.lanectl.daemon";

/// The seconds launchd waits before it starts a job again.
const THROTTLE_INTERVAL: u32 = 30;

/// What `launchctl` exits with for a job that is not loaded.
const EXIT_NOT_LOADED: i32 = 113;

/// What `launchctl print` says for a job that is not loaded.
const PRINT_ABSENT: &[Absent] = &[Absent::code(EXIT_NOT_LOADED)];

/// How what `launchctl print` says is read.
const PRINT_READER: StateReader = StateReader::new("launchctl print", parse_print);

/// What `launchctl bootout` says for a job that is not loaded: the exit status
/// `launchctl` has for a service it cannot find, and, on newer systems,
/// "Boot-out failed: 3: No such process". Nothing else is "not loaded".
pub const BOOTOUT_ABSENT: &[Absent] = &[
    Absent::code(EXIT_NOT_LOADED),
    Absent::code_saying(3, "No such process"),
];

/// The `state` words of `launchctl print` that mean the job is not running.
const NOT_RUNNING_STATES: [&str; 3] = ["not running", "waiting", "spawn scheduled"];

/// How long an `install` waits for the job it unloaded to be gone from launchd
/// before it loads the new one.
const GONE_WITHIN: Span = Span::from_secs(10);

/// How long an `install` waits between two questions about that job.
const GONE_EVERY: Span = Span::from_micros(250_000);

/// A LaunchAgent of the user.
#[derive(Debug, Clone)]
pub struct LaunchdService<R, C> {
    dir: Option<PathBuf>,
    uid: u32,
    runner: R,
    clock: C,
}

impl<R, C> LaunchdService<R, C> {
    /// A service that keeps its definition in `dir` (`None` when the home
    /// directory is not known), for the user `uid`, and runs `launchctl`
    /// through `runner`, waiting by `clock`.
    pub fn new(dir: Option<PathBuf>, uid: u32, runner: R, clock: C) -> Self {
        Self {
            dir,
            uid,
            runner,
            clock,
        }
    }

    fn dir(&self) -> Result<&Path, ServiceError> {
        self.dir.as_deref().ok_or(ServiceError::NoHome)
    }

    fn file(&self) -> Result<PathBuf, ServiceError> {
        Ok(self.dir()?.join(format!("{LABEL}.plist")))
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    fn target(&self) -> String {
        format!("{}/{LABEL}", self.domain())
    }

    fn launchctl<const N: usize>(arguments: [String; N]) -> Invocation {
        Invocation::new("launchctl", arguments)
    }

    /// The step that unloads the job; it goes on when the job was not loaded.
    fn bootout(&self, note: Option<FailureNote>) -> ServiceStep {
        ServiceStep::run(
            Self::launchctl(["bootout".to_owned(), self.target()]),
            BOOTOUT_ABSENT,
            note,
        )
    }

    /// The question about the job: what `status` asks, and what an `install`
    /// asks until the job it unloaded is gone.
    fn print(&self) -> Invocation {
        Self::launchctl(["print".to_owned(), self.target()])
    }

    /// The step that waits for the unloaded job to be gone: `bootout` returns
    /// before the job has ended, and `bootstrap` of the same label while it is
    /// still there fails.
    fn await_gone(&self) -> ServiceStep {
        ServiceStep::AwaitGone {
            probe: self.print(),
            absent: PRINT_ABSENT,
            reader: PRINT_READER,
            within: GONE_WITHIN,
            every: GONE_EVERY,
        }
    }
}

/// The directory a user's LaunchAgents are kept in: `$HOME/Library/LaunchAgents`.
/// `None` when `HOME` is not an absolute path.
pub fn launch_agents_dir(env: &Environment) -> Option<PathBuf> {
    env.path("HOME")
        .filter(|home| home.is_absolute())
        .map(|home| home.join("Library").join("LaunchAgents"))
}

/// `path` as text for a command line.
fn path_text(what: &str, path: &Path) -> Result<String, SpecError> {
    path.to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| SpecError::Unrepresentable {
            what: what.to_owned(),
            shown: format!("{:?}", path.to_string_lossy()),
        })
}

/// `text` for the inside of an XML element.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Adds `<string>text</string>` at `depth` tabs.
fn string(plist: &mut String, depth: usize, text: &str) {
    let tabs = "\t".repeat(depth);
    plist.push_str(&format!("{tabs}<string>{}</string>\n", escape(text)));
}

/// The property list of the job for `spec`.
pub fn render(spec: &ServiceSpec) -> String {
    let mut plist = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n",
    );
    plist.push_str("\t<key>Label</key>\n");
    string(&mut plist, 1, LABEL);
    plist.push_str("\t<key>ProgramArguments</key>\n\t<array>\n");
    string(&mut plist, 2, spec.program());
    for argument in spec.arguments() {
        string(&mut plist, 2, argument);
    }
    plist.push_str("\t</array>\n");
    if !spec.environment().is_empty() {
        plist.push_str("\t<key>EnvironmentVariables</key>\n\t<dict>\n");
        for (name, value) in spec.environment() {
            plist.push_str(&format!("\t\t<key>{}</key>\n", escape(name)));
            string(&mut plist, 2, value);
        }
        plist.push_str("\t</dict>\n");
    }
    for key in ["StandardOutPath", "StandardErrorPath"] {
        plist.push_str(&format!("\t<key>{key}</key>\n"));
        string(&mut plist, 1, spec.log());
    }
    plist.push_str(
        "\t<key>RunAtLoad</key>\n\t<true/>\n\
         \t<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>\n",
    );
    plist.push_str(&format!(
        "\t<key>ThrottleInterval</key>\n\t<integer>{THROTTLE_INTERVAL}</integer>\n"
    ));
    plist.push_str("\t<key>ProcessType</key>\n");
    string(&mut plist, 1, "Background");
    plist.push_str("</dict>\n</plist>\n");
    plist
}

/// `text` as it was before [`escape`]. `&amp;` goes last so that the text of an
/// entity that was itself escaped is not read twice.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The text of `<tag>text</tag>` at `tabs` tabs, as it was before [`escape`];
/// `None` for any other line.
fn element(line: &str, tabs: usize, tag: &str) -> Option<String> {
    let indent = "\t".repeat(tabs);
    line.strip_prefix(indent.as_str())?
        .strip_prefix(format!("<{tag}>").as_str())?
        .strip_suffix(format!("</{tag}>").as_str())
        .map(unescape)
}

/// What a property list that [`render`] wrote says: the program of the job and
/// the variables it is given. `None` for a text that is not one `render` could
/// have written (the lines of those two properties are not in its shape, or the
/// program is not there).
pub fn read_back(text: &str) -> Option<ServiceFacts> {
    let mut lines = text.lines();
    let mut program = None;
    let mut environment = None;
    while let Some(line) = lines.next() {
        match line {
            "\t<key>ProgramArguments</key>" => {
                if lines.next()? != "\t<array>" {
                    return None;
                }
                program = Some(element(lines.next()?, 2, "string")?);
            }
            "\t<key>EnvironmentVariables</key>" => {
                if lines.next()? != "\t<dict>" {
                    return None;
                }
                let mut variables = BTreeMap::new();
                loop {
                    let line = lines.next()?;
                    if line == "\t</dict>" {
                        break;
                    }
                    let name = element(line, 2, "key")?;
                    let value = element(lines.next()?, 2, "string")?;
                    variables.insert(name, value);
                }
                environment = Some(variables);
            }
            _ => {}
        }
    }
    Some(ServiceFacts {
        program: program?,
        environment: environment.unwrap_or_default(),
    })
}

/// How this adapter writes its definition and reads one back.
const FORMAT: DefinitionFormat = DefinitionFormat { render, read_back };

/// The properties at the top level of an answer of `launchctl print`: its
/// `key = value` lines that are indented least, apart from the lines that open
/// a block.
fn top_level(output: &str) -> Vec<(&str, &str)> {
    let fields: Vec<(usize, &str, &str)> = output
        .lines()
        .filter_map(|line| {
            let indent = line.len() - line.trim_start().len();
            let (key, value) = line.trim().split_once(" = ")?;
            (value.trim() != "{").then_some((indent, key.trim(), value.trim()))
        })
        .collect();
    let Some(least) = fields.iter().map(|(indent, ..)| *indent).min() else {
        return Vec::new();
    };
    fields
        .into_iter()
        .filter(|(indent, ..)| *indent == least)
        .map(|(_, key, value)| (key, value))
        .collect()
}

/// How a `last exit code` property reads.
enum Code {
    Never,
    Number(i32),
    Garbled,
}

fn read_code(text: &str) -> Code {
    if text == "(never exited)" {
        return Code::Never;
    }
    // `78: EX_CONFIG` is how newer systems write it: the number comes first.
    let digits = text.split(':').next().unwrap_or_default().trim();
    digits.parse().map_or(Code::Garbled, Code::Number)
}

/// The signal number of a `last terminating signal` property (`Killed: 9`).
fn read_signal(text: &str) -> Option<i32> {
    text.rsplit(':').next()?.trim().parse().ok()
}

/// How the job ended last, from the two properties that may say. `None` when a
/// property that is there cannot be read.
fn last_exit(code: Option<&str>, signal: Option<&str>) -> Option<Option<ProgramExit>> {
    let code = code.map(read_code);
    if let Some(Code::Number(number)) = code {
        return Some(Some(ProgramExit::Code(number)));
    }
    if matches!(code, Some(Code::Garbled)) {
        return None;
    }
    match signal {
        None => Some(None),
        Some(text) => read_signal(text).map(|number| Some(ProgramExit::Signal(number))),
    }
}

/// What the answer of `launchctl print gui/<uid>/<label>` says about the job.
///
/// Anything that is not understood is [`ServiceRun::Unknown`].
pub fn parse_print(output: &str) -> ServiceRun {
    let properties = top_level(output);
    let property = |name: &str| {
        properties
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value)
    };
    match property("state") {
        Some("running") => property("pid")
            .and_then(|pid| pid.parse::<u32>().ok())
            .filter(|pid| *pid > 0)
            .map_or(ServiceRun::Unknown, |pid| ServiceRun::Running { pid }),
        Some(state) if NOT_RUNNING_STATES.contains(&state) => {
            match last_exit(
                property("last exit code"),
                property("last terminating signal"),
            ) {
                Some(last_exit) => ServiceRun::NotRunning { last_exit },
                None => ServiceRun::Unknown,
            }
        }
        _ => ServiceRun::Unknown,
    }
}

impl<R: CommandRunner, C: Clock> ServiceManager for LaunchdService<R, C> {
    fn plan_install(&self, spec: &ServiceSpec) -> Result<ServicePlan, ServiceError> {
        let file = self.file()?;
        let file_text = path_text("definition file", &file)?;
        let mut steps = write_definition(self.dir()?, spec, file, render(spec));
        steps.push(self.bootout(None));
        steps.push(self.await_gone());
        steps.push(ServiceStep::run(
            Self::launchctl(["bootstrap".to_owned(), self.domain(), file_text]),
            &[],
            Some(FailureNote::PreviousRemoved),
        ));
        Ok(ServicePlan { steps })
    }

    async fn plan_uninstall(&self) -> Result<UninstallPlan, ServiceError> {
        let file = self.file()?;
        let steps = vec![
            self.bootout(Some(FailureNote::DefinitionKept { file: file.clone() })),
            ServiceStep::RemoveFile { path: file.clone() },
        ];
        service_run::plan_uninstall(file, steps).await
    }

    async fn install(&self, spec: &ServiceSpec) -> Result<Installed, ServiceError> {
        let plan = self.plan_install(spec)?;
        service_run::install(
            self.file()?,
            spec,
            &FORMAT,
            &plan,
            &self.runner,
            &self.clock,
        )
        .await
    }

    async fn uninstall(&self, plan: &UninstallPlan) -> Result<Uninstalled, ServiceError> {
        service_run::uninstall(plan, &self.runner, &self.clock).await
    }

    async fn status(&self, spec: &ServiceSpec) -> Result<ServiceState, ServiceError> {
        let probe = StateProbe {
            invocation: self.print(),
            absent: PRINT_ABSENT,
            reader: PRINT_READER,
        };
        service_run::status(self.file()?, spec, &FORMAT, &probe, &self.runner).await
    }
}

#[cfg(test)]
mod tests;
