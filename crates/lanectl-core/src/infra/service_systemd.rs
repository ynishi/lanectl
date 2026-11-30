//! The service port on Linux: a `--user` unit of systemd, driven with
//! `systemctl --user`.
//!
//! ```text
//!   install    <dir>/lanectl.service  <── render(spec)
//!              systemctl --user daemon-reload
//!              systemctl --user enable  lanectl.service
//!              systemctl --user restart lanectl.service     (starts it; starts it again when it ran)
//!   uninstall  the unit file there? ── no ──> nothing to do
//!                                  └─ yes ─> systemctl --user disable --now lanectl.service
//!                                            (passed over only when it says the unit is not loaded;
//!                                             any other failure stops here and the unit file stays)
//!                                            the unit file is removed
//!                                            systemctl --user daemon-reload
//!   status     the unit file ── read ──> Registered::compare (the unit is read back by `read_back`;
//!                                         the `PATH` it gives is not compared) ──> Current | Differs { what }
//!              systemctl --user show lanectl.service --property=.. ──> parse_show ──> ServiceRun
//!                  (a `show` that fails: ServiceRun::ManagerFailed)
//! ```
//!
//! The flows are the shared ones of [`service_run`]; this
//! module gives them the file, the text, the steps and the command that asks.
//!
//! # The unit
//!
//! | line | value | why |
//! |---|---|---|
//! | `ExecStart=` | the program, `daemon`, each word quoted when it needs it | the daemon runs in the foreground |
//! | `Environment=` | one line for each variable of the spec | the places in effect and `PATH` |
//! | `Restart=` | `on-failure` | it is started again only after a failure, so the "already running" exit 0 and a clean stop do not loop |
//! | `RestartSec=` | 30 | a daemon that fails at once is not started more often than that |
//! | `StandardOutput=`, `StandardError=` | `append:<state dir>/daemon.log` | one log for both |
//! | `WantedBy=` | `default.target` | it starts with the user's session |
//!
//! # Invariants
//!
//! - The unit is a `--user` unit in `$XDG_CONFIG_HOME/systemd/user` (by default
//!   `$HOME/.config/systemd/user`): nothing needs root, and the system's units are
//!   never touched.
//! - No step of a unit's plan waits for a job to be gone: `restart` stops and
//!   starts the unit in one call that returns when both are done, and
//!   `disable --now` returns when the unit has stopped. The shared flows take a
//!   clock for the plans that do wait (launchd's), so the real one is passed here
//!   and never used.
//! - systemd does not promise one instance of a program that something else
//!   also starts; the daemon takes the lock of the state directory, and a second
//!   one exits 0.
//! - [`read_back`] reads only a unit that [`render`] could have written (the
//!   program of `ExecStart=` and the `Environment=` lines, with the quoting
//!   `render` writes), and gives `None` for any other text, so a unit edited by
//!   hand is never read as facts it does not state.
//! - [`render`], [`read_back`] and [`parse_show`] are pure and the same on every platform, and
//!   are tested on all of them; only the choice of this adapter for the machine
//!   is made per platform, in [`assemble`](super::assemble()). The directory of
//!   the unit and the command runner are given to [`SystemdService::new`].
//! - What is written is quoted for systemd's own rules and not the shell's: a
//!   word with a character outside a safe set is put in double quotes, with
//!   `\`, `"` and `%` escaped (systemd expands `%` as a specifier), and in
//!   `ExecStart=` also `$` (systemd expands `$NAME` there); `Environment=` does
//!   not expand `$`, so it is left as it is.
//! - What `systemctl show` says is read defensively: a state it does not say
//!   plainly is [`ServiceRun::Unknown`], and so is a property that is missing
//!   where the answer needs it (a missing `ExecMainCode` is not "never ran").
//!   `ActiveState=activating` with `SubState=auto-restart` is the daemon that
//!   ended and waits `RestartSec` to be started again: not running, with the
//!   last exit it had. `activating` in any other sub-state (it is starting) is
//!   `Unknown`: it is neither running nor stopped yet.
//! - `systemctl disable --now` of a unit that is not loaded ends with exit
//!   status 5 and says "not loaded" ([`DISABLE_ABSENT`]); only that is passed
//!   over. Every other end of it (no user bus, a refusal) is a failure: an
//!   `uninstall` stops there and keeps the unit file, so the service is never
//!   left running without a definition to remove it by.
//! - The answers above, and the properties of `systemctl show`, are written
//!   down from what systemd is documented and known to say; they could not be
//!   tested against the real tool, only against the fake runner of the tests.
//! - The unit file is written under the `XDG_CONFIG_HOME` of the shell that
//!   runs `install`, while `systemctl --user` looks where the user manager's own
//!   environment says; when the two differ the unit is not found, and the error
//!   of `systemctl --user enable` says so.
//!
//! # Errors
//!
//! See [`ServiceError`]. `systemctl --user` needs the user's systemd instance
//! and the session's bus (`XDG_RUNTIME_DIR`); where there is none (a bare
//! `su`, a container) a command fails with what `systemctl` says, and `status`
//! answers [`ServiceRun::ManagerFailed`] with it. An `uninstall` whose
//! `disable --now` fails leaves the unit file where it is; fix what `systemctl`
//! said and run it again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::clock_tokio::TokioClock;
use super::config_toml::Environment;
use super::service_run::{self, CommandRunner, StateProbe, write_definition};
use crate::app::ports::{
    Absent, CONFIG_HOME_VARIABLE, DefinitionFormat, FailureNote, Installed, Invocation,
    ProgramExit, ServiceError, ServiceFacts, ServiceManager, ServicePlan, ServiceRun, ServiceSpec,
    ServiceState, ServiceStep, StateReader, UninstallPlan, Uninstalled,
};

/// The name of the unit.
pub const UNIT: &str = "lanectl.service";

/// The seconds systemd waits before it starts the service again.
const RESTART_SEC: u32 = 30;

/// The characters a word may have without being quoted.
const SAFE: &str = "_./:@+=,-";

/// The properties `status` asks for.
const PROPERTIES: &str = "LoadState,ActiveState,SubState,MainPID,ExecMainCode,ExecMainStatus";

/// What `systemctl disable --now` says for a unit that is not loaded: exit
/// status 5, and that it is not loaded. Nothing else is "not there".
pub const DISABLE_ABSENT: &[Absent] = &[Absent::code_saying(5, "not loaded")];

/// A `--user` unit.
#[derive(Debug, Clone)]
pub struct SystemdService<R> {
    dir: Option<PathBuf>,
    runner: R,
}

impl<R> SystemdService<R> {
    /// A service that keeps its unit in `dir` (`None` when neither
    /// `XDG_CONFIG_HOME` nor the home directory is known), and runs `systemctl`
    /// through `runner`.
    pub fn new(dir: Option<PathBuf>, runner: R) -> Self {
        Self { dir, runner }
    }

    fn dir(&self) -> Result<&Path, ServiceError> {
        self.dir.as_deref().ok_or(ServiceError::NoHome)
    }

    fn file(&self) -> Result<PathBuf, ServiceError> {
        Ok(self.dir()?.join(UNIT))
    }
}

/// The directory of the user's units: `$XDG_CONFIG_HOME/systemd/user`, else
/// `$HOME/.config/systemd/user`. A variable counts only when it is an absolute
/// path. `None` when neither is.
pub fn user_unit_dir(env: &Environment) -> Option<PathBuf> {
    let absolute = |name| env.path(name).filter(|path| path.is_absolute());
    absolute(CONFIG_HOME_VARIABLE)
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .map(|config| config.join("systemd").join("user"))
}

/// `word` as one word of an `ExecStart=` or `Environment=` line.
///
/// `expands_dollar` is true where systemd expands `$NAME`.
fn quoted(word: &str, expands_dollar: bool) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || SAFE.contains(c));
    if plain {
        return word.to_owned();
    }
    let mut out = String::with_capacity(word.len() + 2);
    out.push('"');
    for c in word.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' if expands_dollar => out.push_str("$$"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The unit file for `spec`.
pub fn render(spec: &ServiceSpec) -> String {
    let mut exec = vec![quoted(spec.program(), true)];
    exec.extend(spec.arguments().iter().map(|word| quoted(word, true)));
    let mut unit = String::from(
        "[Unit]\nDescription=lanectl daemon: the build and test lane manager for local coding agents\n\n[Service]\n",
    );
    unit.push_str(&format!("ExecStart={}\n", exec.join(" ")));
    for (name, value) in spec.environment() {
        unit.push_str(&format!(
            "Environment={}\n",
            quoted(&format!("{name}={value}"), false)
        ));
    }
    unit.push_str(&format!("Restart=on-failure\nRestartSec={RESTART_SEC}\n"));
    // The path after `append:` is the rest of the line, so it is not quoted;
    // `%` is still a specifier.
    let log = spec.log().replace('%', "%%");
    unit.push_str(&format!(
        "StandardOutput=append:{log}\nStandardError=append:{log}\n\n[Install]\nWantedBy=default.target\n"
    ));
    unit
}

/// The words of `text` as [`quoted`] wrote them, separated by spaces, or
/// `None` when `text` is not made of words that `quoted` could have written
/// (an unclosed quote, an escape it does not write).
fn unquoted_words(text: &str, expands_dollar: bool) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if_eq(&' ').is_some() {}
        let Some(first) = chars.peek().copied() else {
            return Some(words);
        };
        let mut word = String::new();
        if first == '"' {
            chars.next();
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        escaped @ ('\\' | '"') => word.push(escaped),
                        _ => return None,
                    },
                    '%' => {
                        if chars.next()? != '%' {
                            return None;
                        }
                        word.push('%');
                    }
                    '$' if expands_dollar => {
                        if chars.next()? != '$' {
                            return None;
                        }
                        word.push('$');
                    }
                    other => word.push(other),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| *c != ' ') {
                word.push(c);
            }
        }
        words.push(word);
    }
}

/// What a unit file that [`render`] wrote says: the program of the service and
/// the variables it is given. `None` for a text that is not one `render` could
/// have written (no `ExecStart=` line, or a line of those two kinds that is not
/// in the shape `render` writes).
pub fn read_back(text: &str) -> Option<ServiceFacts> {
    let mut program = None;
    let mut environment = BTreeMap::new();
    for line in text.lines() {
        if let Some(exec) = line.strip_prefix("ExecStart=") {
            program = Some(unquoted_words(exec, true)?.into_iter().next()?);
        } else if let Some(assignment) = line.strip_prefix("Environment=") {
            let words = unquoted_words(assignment, false)?;
            let [word] = words.as_slice() else {
                return None;
            };
            let (name, value) = word.split_once('=')?;
            environment.insert(name.to_owned(), value.to_owned());
        }
    }
    Some(ServiceFacts {
        program: program?,
        environment,
    })
}

/// How this adapter writes its definition and reads one back.
const FORMAT: DefinitionFormat = DefinitionFormat { render, read_back };

/// The `key=value` lines of an answer of `systemctl show`.
fn properties(output: &str) -> Vec<(&str, &str)> {
    output
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect()
}

/// How the service ended last, from `ExecMainCode` (what kind of end) and
/// `ExecMainStatus` (the exit status or the signal). `None` when either is
/// missing, is not a plain number, or the kind is not one that is known.
fn last_exit(code: Option<&str>, status: Option<&str>) -> Option<Option<ProgramExit>> {
    let status: i32 = status?.parse().ok()?;
    match code?.parse::<u32>().ok()? {
        // 0: the service has not run.
        0 => Some(None),
        // CLD_EXITED
        1 => Some(Some(ProgramExit::Code(status))),
        // CLD_KILLED, CLD_DUMPED
        2 | 3 => Some(Some(ProgramExit::Signal(status))),
        _ => None,
    }
}

/// What the answer of `systemctl --user show lanectl.service --property=..`
/// says about the service.
///
/// Anything that is not understood is [`ServiceRun::Unknown`].
pub fn parse_show(output: &str) -> ServiceRun {
    let properties = properties(output);
    let property = |name: &str| {
        properties
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value)
    };
    let not_running = || {
        last_exit(property("ExecMainCode"), property("ExecMainStatus"))
            .map_or(ServiceRun::Unknown, |last_exit| ServiceRun::NotRunning {
                last_exit,
            })
    };
    match (property("ActiveState"), property("SubState")) {
        (Some("active"), _) => property("MainPID")
            .and_then(|pid| pid.parse::<u32>().ok())
            .filter(|pid| *pid > 0)
            .map_or(ServiceRun::Unknown, |pid| ServiceRun::Running { pid }),
        (Some("inactive" | "failed"), _) => not_running(),
        // The daemon ended and systemd waits `RestartSec` to start it again.
        (Some("activating"), Some("auto-restart")) => not_running(),
        _ => ServiceRun::Unknown,
    }
}

/// `systemctl --user` with `arguments`.
fn systemctl(arguments: &[&str]) -> Invocation {
    Invocation::new(
        "systemctl",
        std::iter::once("--user")
            .chain(arguments.iter().copied())
            .map(str::to_owned),
    )
}

/// A step that runs `systemctl --user` with `arguments`: it is a failure
/// unless it ends with exit status 0 or as one of `absent`.
fn run(absent: &'static [Absent], note: Option<FailureNote>, arguments: &[&str]) -> ServiceStep {
    ServiceStep::run(systemctl(arguments), absent, note)
}

impl<R: CommandRunner> ServiceManager for SystemdService<R> {
    fn plan_install(&self, spec: &ServiceSpec) -> Result<ServicePlan, ServiceError> {
        let mut steps = write_definition(self.dir()?, spec, self.file()?, render(spec));
        steps.push(run(&[], None, &["daemon-reload"]));
        steps.push(run(
            &[],
            Some(FailureNote::ConfigHomeMayDiffer),
            &["enable", UNIT],
        ));
        steps.push(run(&[], None, &["restart", UNIT]));
        Ok(ServicePlan { steps })
    }

    async fn plan_uninstall(&self) -> Result<UninstallPlan, ServiceError> {
        let file = self.file()?;
        let steps = vec![
            run(
                DISABLE_ABSENT,
                Some(FailureNote::DefinitionKept { file: file.clone() }),
                &["disable", "--now", UNIT],
            ),
            ServiceStep::RemoveFile { path: file.clone() },
            run(&[], None, &["daemon-reload"]),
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
            &TokioClock,
        )
        .await
    }

    async fn uninstall(&self, plan: &UninstallPlan) -> Result<Uninstalled, ServiceError> {
        service_run::uninstall(plan, &self.runner, &TokioClock).await
    }

    async fn status(&self, spec: &ServiceSpec) -> Result<ServiceState, ServiceError> {
        let probe = StateProbe {
            invocation: systemctl(&["show", UNIT, &format!("--property={PROPERTIES}")]),
            absent: &[],
            reader: StateReader::new("systemctl show", parse_show),
        };
        service_run::status(self.file()?, spec, &FORMAT, &probe, &self.runner).await
    }
}

#[cfg(test)]
mod tests;
