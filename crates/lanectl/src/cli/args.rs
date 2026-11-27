//! The definition of the command line: the one description of the commands.
//!
//! Everything a user can type is a type here, and clap's derive makes the
//! parser, the help text, the list of commands and the checks of the values
//! from them. The help text is the doc comment of each item. A name, an id, a
//! priority and a length of time is parsed straight into the domain's
//! validated type, so a value that reaches a use case has already been checked
//! by the domain's own constructor.
//!
//! ```text
//!   lanectl [--json] run [..] -- <command>...
//!   lanectl [--json] acquire --owner NAME (--pid PID | --ttl SECS) [--wait [--wait-timeout SECS]] <what>
//!   lanectl [--json] release --lease ID [--result TEXT]
//!   lanectl [--json] heartbeat --lease ID
//!   lanectl [--json] status
//!   lanectl [--json] config show [--origin]
//! ```
//!
//! # Invariants
//!
//! - `--class` and `--priority` belong to the one request, so they go to the
//!   use case. `--wait-timeout` overrides a setting for the call, so it is the
//!   command-line layer of the settings ([`Cli::settings_layer`]).
//! - Numbers are checked by the range of their parser: a priority fits an
//!   `i8`, a length of time is at least one second and at most a year, a pid is
//!   at least 1.
//!
//! # Errors
//!
//! A wrong argument is a [`CliError::Usage`], which exits 125.

use std::path::PathBuf;

use clap::builder::TypedValueParser as _;
use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use lanectl::app::settings::{PartialSettings, PartialTiming};
use lanectl::app::{AcquireHolder, AcquireRequest, RunRequest, WaitMode};
use lanectl::domain::ids::{InvalidName, LeaseId, OwnerName, RecipeName, ResourceClass};
use lanectl::domain::job::{CommandLine, Priority};
use lanectl::domain::time::Span;

use super::error::CliError;

/// The longest length of time an argument may give, in seconds (one year).
const MAX_SECS: u64 = 31_536_000;

/// Build/Test lane manager for local coding agents.
///
/// A slot on a lane is taken before heavy work starts and given back when it
/// ends, so builds and test runs of several agents wait their turn instead of
/// competing. Exit codes: 0 success; 1 a lease could not be released or
/// renewed; 2 `acquire` found no free slot; 124 the wait for a slot ran out; 125
/// lanectl itself failed; 126 and 127 the command could not be started; 128+n
/// ended by signal n; otherwise the code of the command run by `run`.
#[derive(Debug, Parser)]
#[command(name = "lanectl", version, propagate_version = true)]
#[command(subcommand_required = true, arg_required_else_help = true)]
pub struct Cli {
    /// Print the result as one JSON object on stdout.
    #[arg(long, global = true)]
    pub json: bool,
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// What lanectl does.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Take a slot, run a command in it, and give the slot back.
    ///
    /// Waits in line when no slot is free. The command's own output goes to
    /// this process's stdout and stderr.
    Run(RunArgs),
    /// Take a slot for work you run yourself; prints the lease id.
    ///
    /// Give the slot back with `release --lease ID`. While the work runs, the
    /// slot is held as long as the process given by `--pid` exists, or as long
    /// as `heartbeat --lease ID` arrives within the `--ttl`.
    Acquire(AcquireArgs),
    /// Give back the slot of a lease made by `acquire`.
    Release(ReleaseArgs),
    /// Tell lanectl that the holder of a lease is still alive.
    Heartbeat(HeartbeatArgs),
    /// Show what each lane holds, what the next command will reclaim, and who
    /// waits for what.
    Status,
    /// Show the settings.
    Config {
        /// What to show.
        #[command(subcommand)]
        action: ConfigCommand,
    },
}

/// What `config` does.
#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Show the effective settings.
    Show {
        /// Also show which layer each value came from: the built-in default, the
        /// settings file, the environment, or the command line.
        #[arg(long)]
        origin: bool,
    },
}

/// What a request for a slot is about; shared by `run` and `acquire`.
#[derive(Debug, Args)]
pub struct RequestArgs {
    /// The class of slot to take, instead of the one the recipes give.
    #[arg(long, value_name = "CLASS", value_parser = name::<ResourceClass>)]
    pub class: Option<ResourceClass>,
    /// How urgent the request is, from -128 to 127; a higher value goes first.
    /// The default comes from the settings.
    #[arg(long, value_name = "N", allow_negative_numbers = true, value_parser = priority())]
    pub priority: Option<Priority>,
    /// The workspace directory. The default is the current directory.
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// A recipe to apply, by name; repeat it for several. When none is named,
    /// the recipes whose marker files are found in the workspace apply.
    #[arg(long = "recipe", value_name = "NAME", value_parser = name::<RecipeName>)]
    pub recipes: Vec<RecipeName>,
}

/// The arguments of `run`.
#[derive(Debug, Args)]
pub struct RunArgs {
    /// What the request is about.
    #[command(flatten)]
    pub request: RequestArgs,
    /// The name the run is asked for under. The default is `run-<pid>`.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerName>)]
    pub owner: Option<OwnerName>,
    /// Give up waiting for a slot after this many seconds. The default comes
    /// from the settings.
    #[arg(long, value_name = "SECS", value_parser = seconds())]
    pub wait_timeout: Option<Span>,
    /// The command and its arguments, after `--`.
    #[arg(last = true, required = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

/// What keeps an acquired slot held: exactly one of the two.
#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
pub struct HolderArgs {
    /// Hold the slot while the process with this id exists.
    #[arg(long, value_name = "PID", value_parser = process_id())]
    pub pid: Option<u32>,
    /// Hold the slot until this many seconds pass without a `heartbeat`.
    #[arg(long, value_name = "SECS", value_parser = seconds())]
    pub ttl: Option<Span>,
}

/// The arguments of `acquire`.
#[derive(Debug, Args)]
pub struct AcquireArgs {
    /// The name the slot is asked for under.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerName>)]
    pub owner: OwnerName,
    /// What the request is about.
    #[command(flatten)]
    pub request: RequestArgs,
    /// What keeps the slot held.
    #[command(flatten)]
    pub holder: HolderArgs,
    /// Wait for a slot when none is free, instead of refusing at once.
    #[arg(long)]
    pub wait: bool,
    /// Give up waiting after this many seconds. The default comes from the
    /// settings.
    #[arg(long, requires = "wait", value_name = "SECS", value_parser = seconds())]
    pub wait_timeout: Option<Span>,
    /// A short description of the work, shown by `status`.
    #[arg(value_name = "WHAT")]
    pub what: String,
}

/// The arguments of `release`.
#[derive(Debug, Args)]
pub struct ReleaseArgs {
    /// The lease to give back, as printed by `acquire`.
    #[arg(long, value_name = "ID", value_parser = lease_id)]
    pub lease: LeaseId,
    /// What the holder says about its work, kept in the record.
    #[arg(long, value_name = "TEXT")]
    pub result: Option<String>,
}

/// The arguments of `heartbeat`.
#[derive(Debug, Args)]
pub struct HeartbeatArgs {
    /// The lease whose holder is alive, as printed by `acquire`.
    #[arg(long, value_name = "ID", value_parser = lease_id)]
    pub lease: LeaseId,
}

/// A name of the domain, checked by the domain's own constructor.
fn name<T>(raw: &str) -> Result<T, InvalidName>
where
    T: for<'a> TryFrom<&'a str, Error = InvalidName>,
{
    T::try_from(raw)
}

fn lease_id(raw: &str) -> Result<LeaseId, String> {
    uuid::Uuid::parse_str(raw)
        .map(LeaseId::new)
        .map_err(|error| format!("not a lease id: {error}"))
}

fn priority() -> impl clap::builder::TypedValueParser<Value = Priority> {
    clap::value_parser!(i8).map(Priority::new)
}

fn seconds() -> impl clap::builder::TypedValueParser<Value = Span> {
    clap::value_parser!(u64)
        .range(1..=MAX_SECS)
        .map(Span::from_secs)
}

fn process_id() -> impl clap::builder::TypedValueParser<Value = u32> {
    clap::value_parser!(u32).range(1..)
}

/// A usage error for a state clap's own checks already exclude; returned
/// instead of assumed, so the conversion below has no case that cannot happen.
fn usage(kind: ErrorKind, message: &str) -> CliError {
    CliError::Usage(clap::Error::raw(kind, message))
}

impl Cli {
    /// What the command line says about the settings: the layer above the
    /// environment.
    pub fn settings_layer(&self) -> PartialSettings {
        let wait_timeout = match &self.command {
            Command::Run(args) => args.wait_timeout,
            Command::Acquire(args) => args.wait_timeout,
            _ => None,
        };
        PartialSettings {
            timing: PartialTiming {
                wait_timeout,
                ..PartialTiming::default()
            },
            ..PartialSettings::default()
        }
    }
}

impl RunArgs {
    /// The request for the use case. `pid` names the default owner.
    ///
    /// # Errors
    ///
    /// [`CliError`] when the command is empty or the default owner name is
    /// refused.
    pub fn into_request(self, pid: u32) -> Result<RunRequest, CliError> {
        let Some((program, args)) = self.command.split_first() else {
            return Err(usage(
                ErrorKind::MissingRequiredArgument,
                "a command is required after `--`",
            ));
        };
        let owner = match self.owner {
            Some(owner) => owner,
            None => OwnerName::new(format!("run-{pid}"))?,
        };
        Ok(RunRequest {
            command: CommandLine::new(program.clone(), args.to_vec()),
            owner,
            workspace: self.request.workspace,
            recipes: self.request.recipes,
            class: self.request.class,
            priority: self.request.priority,
            wait_timeout: None,
        })
    }
}

impl AcquireArgs {
    /// The request for the use case.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] when neither or both of `--pid` and `--ttl` are
    /// given, which clap's group already refuses.
    pub fn into_request(self) -> Result<AcquireRequest, CliError> {
        let holder = match (self.holder.pid, self.holder.ttl) {
            (Some(pid), None) => AcquireHolder::Process { pid },
            (None, Some(ttl)) => AcquireHolder::Heartbeat { ttl },
            _ => {
                return Err(usage(
                    ErrorKind::ArgumentConflict,
                    "give exactly one of --pid and --ttl",
                ));
            }
        };
        let wait = if self.wait {
            WaitMode::Wait { timeout: None }
        } else {
            WaitMode::No
        };
        Ok(AcquireRequest {
            owner: self.owner,
            what: self.what,
            workspace: self.request.workspace,
            recipes: self.request.recipes,
            class: self.request.class,
            priority: self.request.priority,
            holder,
            wait,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory as _;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("lanectl").chain(args.iter().copied()))
    }

    #[test]
    fn the_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn run_takes_everything_after_the_double_dash_as_the_command() {
        let cli = parse(&["run", "--class", "test", "--", "cargo", "test", "--all"]).unwrap();
        let Command::Run(args) = cli.command else {
            panic!("not run");
        };
        assert_eq!(args.command, ["cargo", "test", "--all"]);
        assert_eq!(args.request.class.unwrap().as_str(), "test");
    }

    #[test]
    fn run_without_a_command_is_a_usage_error() {
        assert!(parse(&["run"]).is_err());
        assert!(parse(&["run", "--class", "build"]).is_err());
    }

    #[test]
    fn acquire_needs_exactly_one_of_pid_and_ttl() {
        let base = ["acquire", "--owner", "a", "work"];
        assert!(parse(&base).is_err());
        assert!(
            parse(&[
                "acquire", "--owner", "a", "--pid", "5", "--ttl", "9", "work"
            ])
            .is_err()
        );
        assert!(parse(&["acquire", "--owner", "a", "--pid", "5", "work"]).is_ok());
        assert!(parse(&["acquire", "--owner", "a", "--ttl", "9", "work"]).is_ok());
    }

    #[test]
    fn a_wait_timeout_on_acquire_needs_wait() {
        let without = [
            "acquire",
            "--owner",
            "a",
            "--ttl",
            "9",
            "--wait-timeout",
            "3",
            "w",
        ];
        assert!(parse(&without).is_err());
        let with = [
            "acquire",
            "--owner",
            "a",
            "--ttl",
            "9",
            "--wait",
            "--wait-timeout",
            "3",
            "w",
        ];
        assert!(parse(&with).is_ok());
    }

    #[test]
    fn a_value_the_domain_refuses_is_a_usage_error() {
        assert!(parse(&["run", "--class", "has space", "--", "x"]).is_err());
        assert!(parse(&["run", "--owner", "", "--", "x"]).is_err());
        assert!(parse(&["release", "--lease", "not-a-uuid"]).is_err());
    }

    #[test]
    fn numbers_are_checked_by_their_range() {
        assert!(parse(&["run", "--priority", "-128", "--", "x"]).is_ok());
        assert!(parse(&["run", "--priority", "127", "--", "x"]).is_ok());
        assert!(parse(&["run", "--priority", "128", "--", "x"]).is_err());
        assert!(parse(&["run", "--wait-timeout", "0", "--", "x"]).is_err());
        assert!(parse(&["acquire", "--owner", "a", "--pid", "0", "w"]).is_err());
    }

    #[test]
    fn the_wait_timeout_is_a_layer_of_the_settings_and_nothing_else_is() {
        let cli = parse(&["run", "--wait-timeout", "7", "--priority", "2", "--", "x"]).unwrap();
        let layer = cli.settings_layer();
        assert_eq!(layer.timing.wait_timeout, Some(Span::from_secs(7)));
        assert_eq!(layer.default_priority, None);
        let other = parse(&["status"]).unwrap().settings_layer();
        assert_eq!(other, PartialSettings::default());
    }

    #[test]
    fn json_is_accepted_before_and_after_the_command_name() {
        assert!(parse(&["--json", "status"]).unwrap().json);
        assert!(parse(&["status", "--json"]).unwrap().json);
        assert!(
            parse(&["config", "show", "--origin", "--json"])
                .unwrap()
                .json
        );
    }

    #[test]
    fn the_default_owner_of_a_run_is_named_after_the_process() {
        let cli = parse(&["run", "--", "true"]).unwrap();
        let Command::Run(args) = cli.command else {
            panic!("not run");
        };
        let request = args.into_request(4242).unwrap();
        assert_eq!(request.owner.as_str(), "run-4242");
        assert_eq!(request.command.program(), "true");
    }

    #[test]
    fn acquire_maps_its_holder_and_wait() {
        let cli = parse(&["acquire", "--owner", "a", "--ttl", "9", "--wait", "w"]).unwrap();
        let Command::Acquire(args) = cli.command else {
            panic!("not acquire");
        };
        let request = args.into_request().unwrap();
        assert_eq!(
            request.holder,
            AcquireHolder::Heartbeat {
                ttl: Span::from_secs(9)
            }
        );
        assert_eq!(request.wait, WaitMode::Wait { timeout: None });
        assert_eq!(request.what, "w");
    }
}
