//! The definition of the command line: the one description of the commands.
//!
//! Everything a user can type is a type here, and clap's derive makes the
//! parser, the help text, the list of commands and the checks of the values
//! from them. The short help is the doc comment of each item; a long help that
//! states a number (a default, a limit, an exit code) is read from
//! [`help`](super::help), which takes the number from where it is decided. A
//! name, an id, a priority and a length of time is parsed straight into the domain's
//! validated type, so a value that reaches a use case has already been checked
//! by the domain's own constructor.
//!
//! ```text
//!   lanectl run [..] [--wait-timeout SECS|none] -- <command>...
//!   lanectl acquire --owner NAME (--pid PID | --ttl SECS) [--wait [--wait-timeout SECS|none]] <what>
//!   lanectl release --lease ID [--result TEXT]
//!   lanectl heartbeat --lease ID
//!   lanectl status
//!   lanectl history [--since LENGTH] [--owner NAME] [--workspace DIR] [--limit N]
//!   lanectl log [--since LENGTH] [--kind KIND]... [--job ID] [--limit N]
//!   lanectl log --watch-seq SEQ
//!   lanectl inbox --owner NAME [--peek] [--all]
//!   lanectl wait (--job ID | --lease ID | --owner NAME) [--wait-timeout SECS|none]
//!   lanectl daemon
//!   lanectl clean [--dry-run]
//!   lanectl worktrees [--project NAME] [--dry-run]
//!   lanectl keep <DIR> [--until TIME | --idle SECS] [--owner NAME]
//!   lanectl unkeep <DIR> [--owner NAME]
//!   lanectl service install [--print]
//!   lanectl service uninstall [--print]
//!   lanectl service status
//!   lanectl config show [--origin] [--daemon]
//! ```
//!
//! # Invariants
//!
//! - `--class` and `--priority` belong to the one request, so they go to the
//!   use case. `--wait-timeout` overrides a setting for the call, so it is also
//!   the command-line layer of the settings ([`Cli::settings_layer`]) when it
//!   is a number of seconds; the request carries the limit itself, which is
//!   what the use case reads, so that `none` (no limit) can be said at all.
//! - `--wait-timeout` is read by one parser ([`wait_limit`]) for `run`,
//!   `acquire --wait` and `wait`: a number of seconds, or `none`. The setting
//!   `timing.wait_timeout` stays in seconds: a wait with no limit is asked for
//!   by the call, every time.
//! - Numbers are checked by the range of their parser: a priority fits an
//!   `i8`, a length of time is at least one second and at most a year, a pid is
//!   at least 1, a limit of records is from 1 to 1000.
//! - `--since` is a length (`90s`, `15m`, `2h`, `3d`), not a time: the use case
//!   turns it into a time with its own clock.
//! - `--owner` is read in one of two ways. Where it says who asks (`run`,
//!   `acquire`, `keep`) it is an [`OwnerName`], which refuses the form
//!   `run-<number>`. Where it names an owner to look for (`history`, `wait`,
//!   `unkeep`, `inbox`) it is an [`OwnerQuery`], which accepts any name.
//!   Whether a command named its owner, for the last line about unread notes, is
//!   decided from the `Option` of the argument alone (see [`trailer`](super::trailer)).
//! - `log --watch-seq` is not a filter: it names the one event at a place of the
//!   record, so clap refuses it together with `--since`, `--kind`, `--job` and
//!   `--limit`.
//! - `keep --until` is an RFC 3339 time (see [`until`]), checked as the
//!   argument is read. `keep --idle` is a number of seconds, at least one, and
//!   clap refuses it together with `--until`: a keep ends in one way at most.
//!   `keep` and `unkeep` name their owner `user` unless
//!   `--owner` says otherwise: a name without the process id, so that
//!   `unkeep` can take back what `keep` declared.
//!
//! # Errors
//!
//! A wrong argument is a [`CliError::Usage`], which exits 125.

use std::path::PathBuf;

use clap::builder::TypedValueParser as _;
use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use lanectl::app::settings::{PartialSettings, PartialTiming};
use lanectl::app::{
    AcquireHolder, AcquireRequest, FreeSpaceRequest, HistoryRequest, InboxMode, InboxRequest,
    KeepRequest, LogRequest, RunRequest, UnkeepRequest, WaitMode, WatchRequest,
};
use lanectl::domain::cleanup::KeepEnd;
use lanectl::domain::health::FREE_WINDOW;
use lanectl::domain::history::{DEFAULT_BACK, LogFilter, LogKind, RecordLimit};
use lanectl::domain::ids::{
    InvalidName, JobId, LeaseId, OwnerName, OwnerQuery, RecipeName, ResourceClass,
};
use lanectl::domain::job::{CommandLine, Priority};
use lanectl::domain::queue::{HoldLimit, WaitLimit};
use lanectl::domain::time::{Span, Timestamp};
use lanectl::domain::watch::Seq;
use lanectl::domain::watched::Watched;
use lanectl::domain::worktree::ProjectName;

use super::error::CliError;
use super::help;
use super::until;

/// The longest length of time an argument may give, in seconds (one year).
const MAX_SECS: u64 = 31_536_000;

/// Build/Test lane manager for local coding agents.
#[derive(Debug, Parser)]
#[command(name = "lanectl", version, propagate_version = true)]
#[command(long_about = help::cli())]
#[command(subcommand_required = true, arg_required_else_help = true)]
#[command(after_long_help = help::agent())]
pub struct Cli {
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// What lanectl does.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Take a slot, run a command in it, and give the slot back.
    #[command(long_about = help::run())]
    Run(RunArgs),
    /// Take a slot for work you run yourself; prints the lease id.
    #[command(long_about = help::acquire())]
    Acquire(AcquireArgs),
    /// Give back the slot of a lease made by `acquire`.
    Release(ReleaseArgs),
    /// Tell lanectl that the holder of a lease is still alive.
    Heartbeat(HeartbeatArgs),
    /// Show what each lane holds, what the next command will reclaim, who
    /// waits for what, whether the daemon runs, the builds the daemon has
    /// seen outside a lease, and the resources it watches that are running
    /// short.
    ///
    /// While the daemon runs it also says which program the daemon started as
    /// (and whether the file has been replaced since: a daemon that runs an old
    /// program needs to be started again) and which settings its guard and
    /// health parts are built with. A daemon reads its settings once, when it
    /// starts, so an edit to the settings file applies once it has started
    /// again; `config show --daemon` shows what the daemon runs with.
    ///
    /// The daemon answers it; with no daemon running it stops with 125.
    Status,
    /// List the jobs, with how long each waited and ran, oldest queued first.
    #[command(long_about = help::history())]
    History(HistoryArgs),
    /// List what happened, oldest first: the events of jobs and of the daemon.
    #[command(long_about = help::log())]
    Log(LogArgs),
    /// Show the free space of each watched disk over time, and where it fell
    /// most.
    #[command(long_about = help::disk())]
    Disk(DiskArgs),
    /// Read the notes about places you worked in that were removed.
    #[command(long_about = help::inbox())]
    Inbox(InboxArgs),
    /// Wait until other jobs have ended; takes no slot and writes nothing.
    #[command(long_about = help::wait())]
    Wait(WaitArgs),
    /// Run the daemon in the foreground until it gets a signal.
    #[command(long_about = help::daemon())]
    Daemon,
    /// Free disk space by removing regenerable resources (build output,
    /// dependencies, caches); never a worktree, a clone or source.
    #[command(long_about = help::clean())]
    Clean(CleanArgs),
    /// Remove the git worktrees of the projects in the settings that are no
    /// longer used.
    #[command(long_about = help::worktrees())]
    Worktrees(WorktreesArgs),
    /// Keep the build output of a workspace: `clean` never removes it.
    #[command(long_about = help::keep())]
    Keep(KeepArgs),
    /// Take back a keep: `clean` may remove the build output again.
    #[command(long_about = help::unkeep())]
    Unkeep(UnkeepArgs),
    /// Keep the daemon running: register it with launchd (macOS) or systemd
    /// (Linux).
    #[command(long_about = help::service())]
    Service {
        /// What to do with the service.
        #[command(subcommand)]
        action: ServiceCommand,
    },
    /// Show the settings.
    Config {
        /// What to show.
        #[command(subcommand)]
        action: ConfigCommand,
    },
}

/// What `service` does.
#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Register the daemon with the service manager and start it.
    ///
    /// Writes the definition and loads it. When one is there it is replaced and
    /// the service is started again, so a moved or upgraded lanectl takes
    /// effect. With `--print`, nothing is written or run.
    Install(PrintArgs),
    /// Stop the daemon service and remove its definition.
    ///
    /// Succeeds, saying so, when nothing is installed. With `--print`, nothing
    /// is written or run, and with nothing installed it says so as well. When
    /// the manager's command that stops the service fails (other than by
    /// saying the service was not loaded), the definition is left in place and
    /// the command fails.
    Uninstall(PrintArgs),
    /// Say whether the service is installed and running, and whether its
    /// definition is the one this lanectl would write now.
    ///
    /// Changes nothing. A definition that is out of date is reported with how
    /// it differs (the program, a variable, or something else in the file) and
    /// the hint to run `service install` again. The `PATH` the definition gives
    /// is the one of the shell that ran `install`, for the commands the daemon
    /// starts, and is not compared with the `PATH` of the shell that asks.
    Status,
}

/// The arguments of `service install` and `service uninstall`.
#[derive(Debug, Args)]
pub struct PrintArgs {
    /// Write nothing and run nothing: print the path and the content of the
    /// definition and the commands that would run.
    #[arg(long)]
    pub print: bool,
}

/// What `config` does.
#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Show the effective settings.
    ///
    /// One line per setting, `key = value`, in key order. The value is the one
    /// that applies after the settings file, the environment and the command
    /// line are laid over the built-in defaults.
    ///
    /// With `--daemon`, the settings the running daemon runs with, as it
    /// answers them, in the same form. A daemon reads its settings once, when
    /// it starts, so these are not the settings of this call when the file or
    /// the environment changed since. Like every command, it needs the settings
    /// of this call to be readable (a settings file that is refused fails it,
    /// even though they are not what it shows). It opens no store; with no
    /// daemon to ask it says so, shows no setting and exits 0.
    #[command(after_long_help = help::settings())]
    Show {
        /// Also show which layer each value came from: the built-in default, the
        /// settings file, the environment, or the command line.
        #[arg(long)]
        origin: bool,
        /// Show the settings the running daemon was started with, not the ones
        /// this call reads.
        #[arg(long)]
        daemon: bool,
    },
}

/// What a request for a slot is about; shared by `run` and `acquire`.
#[derive(Debug, Args)]
pub struct RequestArgs {
    /// The class of slot to take, instead of the one the recipes give.
    #[arg(long, value_name = "CLASS", value_parser = name::<ResourceClass>)]
    pub class: Option<ResourceClass>,
    /// How urgent the request is; a higher value goes first.
    #[arg(long, value_name = "N", allow_negative_numbers = true, value_parser = priority(), help = help::priority())]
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
    /// The name the run is asked for under. The default is `run-<pid>`, so a
    /// name of the form `run-<number>` is refused: it is the one lanectl gives.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerName>)]
    pub owner: Option<OwnerName>,
    /// Give up waiting for a slot after this many seconds, or never with
    /// `none`. The default comes from the settings.
    #[arg(long, value_name = "SECS|none", value_parser = wait_limit)]
    pub wait_timeout: Option<WaitLimit>,
    /// Stop the command and give the slot back after it has held the slot
    /// this many seconds, or never with `none`. The default is the setting
    /// `max_hold.<class>`.
    #[arg(long, value_name = "SECS|none", value_parser = hold_limit)]
    pub max_hold: Option<HoldLimit>,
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
    /// The name the slot is asked for under. A name of the form
    /// `run-<number>` is refused: it is the one lanectl gives.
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
    /// Give up waiting after this many seconds, or never with `none`. The
    /// default comes from the settings. Needs `--wait`.
    #[arg(long, requires = "wait", value_name = "SECS|none", value_parser = wait_limit)]
    pub wait_timeout: Option<WaitLimit>,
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

/// The arguments of `clean`.
#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Only show what would be taken, in the order of deletion, with the band
    /// of each (a reclaim stops in it as soon as the disk has what is wanted);
    /// nothing is removed.
    #[arg(long)]
    pub dry_run: bool,
    /// Only show every resource in the scope of `[space]` in its band, and
    /// what is never taken, with why; nothing is removed.
    #[arg(long, conflicts_with = "dry_run")]
    pub survey: bool,
    /// With `--survey`: measure the space each resource takes too. It reads
    /// every file of every resource, so it is the slow survey.
    #[arg(long, requires = "survey")]
    pub sizes: bool,
    /// Reclaim at the critical pressure: every band may be taken, not only
    /// what is stale or idle.
    #[arg(long, conflicts_with = "survey")]
    pub critical: bool,
}

/// The arguments of `worktrees`.
#[derive(Debug, Args)]
pub struct WorktreesArgs {
    /// Only this project of `[worktrees.projects]`; every project when left
    /// out.
    #[arg(long, value_name = "NAME", value_parser = project_name)]
    pub project: Option<ProjectName>,
    /// Only show what would be removed, even when the mode of a project is
    /// `on`.
    #[arg(long)]
    pub dry_run: bool,
}

/// The owner `keep` and `unkeep` use when `--owner` is left out. It is one
/// name and not one that holds the process id (as the default owner of `run`
/// does), so that `unkeep` finds what `keep` declared.
pub const DEFAULT_KEEP_OWNER: &str = "user";

/// The arguments of `keep`.
#[derive(Debug, Args)]
pub struct KeepArgs {
    /// The directory whose build output stays. Relative to the current
    /// directory when not absolute; it need not exist.
    #[arg(value_name = "DIR")]
    pub dir: PathBuf,
    /// Keep it until this time, as `2026-12-01T09:30:00Z` (RFC 3339, the form
    /// `status` prints; a UTC offset such as `+09:00` is accepted). The keep
    /// has no end when neither this nor `--idle` is given.
    #[arg(long, value_name = "TIME", value_parser = until::parse)]
    pub until: Option<Timestamp>,
    /// Keep it until the directory has gone this many seconds without work
    /// of lanectl in it (a job or a lease in a workspace the keep covers);
    /// the daemon then removes the keep. Keeping it again starts the count
    /// again. Not with `--until`.
    #[arg(long, value_name = "SECS", value_parser = seconds(), conflicts_with = "until")]
    pub idle: Option<Span>,
    /// Who asks. The default is `user`; `unkeep` needs the same name. A name
    /// of the form `run-<number>` is refused: it is the one lanectl gives.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerName>)]
    pub owner: Option<OwnerName>,
}

/// The arguments of `unkeep`.
#[derive(Debug, Args)]
pub struct UnkeepArgs {
    /// The directory `keep` was given, or any other way of naming the same
    /// place (a link to it, for instance).
    #[arg(value_name = "DIR")]
    pub dir: PathBuf,
    /// Whose keep to take back. The default is `user`, as for `keep`; to take
    /// back a keep another owner declared, name that owner.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerQuery>)]
    pub owner: Option<OwnerQuery>,
}

/// The arguments of `heartbeat`.
#[derive(Debug, Args)]
pub struct HeartbeatArgs {
    /// The lease whose holder is alive, as printed by `acquire`.
    #[arg(long, value_name = "ID", value_parser = lease_id)]
    pub lease: LeaseId,
}

/// The arguments of `history`.
#[derive(Debug, Args)]
pub struct HistoryArgs {
    /// How far back to look for jobs that ended, as a length.
    #[arg(long, value_name = "LENGTH", value_parser = lookback, help = help::history_since())]
    pub since: Option<Span>,
    /// Only the jobs asked for under this name.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerQuery>)]
    pub owner: Option<OwnerQuery>,
    /// Only the jobs of this workspace directory.
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// At most this many jobs that ended, the newest first.
    #[arg(long, value_name = "N", value_parser = record_limit, help = help::history_limit())]
    pub limit: Option<RecordLimit>,
}

/// The arguments of `disk`.
#[derive(Debug, Args)]
pub struct DiskArgs {
    /// How far back to look, as a length.
    #[arg(long, value_name = "LENGTH", value_parser = lookback, help = help::disk_since())]
    pub since: Option<Span>,
}

impl DiskArgs {
    /// The request for the use case: the whole window the series keeps when
    /// no length is given.
    pub fn into_request(self) -> FreeSpaceRequest {
        FreeSpaceRequest {
            back: self.since.unwrap_or(FREE_WINDOW),
        }
    }
}

/// The arguments of `log`.
#[derive(Debug, Args)]
pub struct LogArgs {
    /// How far back to look, as a length.
    #[arg(long, value_name = "LENGTH", value_parser = lookback, help = help::log_since())]
    pub since: Option<Span>,
    /// Only this kind of event; repeat it for several.
    #[arg(long = "kind", value_name = "KIND", value_parser = log_kind())]
    pub kinds: Vec<LogKind>,
    /// Only the events of this job (and none of the daemon's).
    #[arg(long, value_name = "ID", value_parser = job_id)]
    pub job: Option<JobId>,
    /// At most this many events, the newest first.
    #[arg(long, value_name = "N", value_parser = record_limit, help = help::log_limit())]
    pub limit: Option<RecordLimit>,
    /// Only the one event of the daemon at this place of the record, whenever
    /// it happened. Not with `--since`, `--kind`, `--job` or `--limit`.
    #[arg(
        long,
        value_name = "SEQ",
        value_parser = watch_seq(),
        conflicts_with_all = ["since", "kinds", "job", "limit"],
    )]
    pub watch_seq: Option<Seq>,
}

/// The arguments of `inbox`.
#[derive(Debug, Args)]
pub struct InboxArgs {
    /// Whose inbox: the name given to `run --owner`, `acquire --owner` or
    /// `keep --owner`.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerQuery>)]
    pub owner: OwnerQuery,
    /// Print the unread notes and mark none read.
    #[arg(long)]
    pub peek: bool,
    /// Print the newest notes, read or not, and mark none read.
    #[arg(long, help = help::all())]
    pub all: bool,
}

/// What `wait` follows: exactly one of the three.
#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
pub struct WatchedArgs {
    /// Follow this job.
    #[arg(long, value_name = "ID", value_parser = job_id)]
    pub job: Option<JobId>,
    /// Follow the job this lease was granted to, as printed by `acquire`.
    #[arg(long, value_name = "ID", value_parser = lease_id)]
    pub lease: Option<LeaseId>,
    /// Follow the jobs asked for under this name.
    #[arg(long, value_name = "NAME", value_parser = name::<OwnerQuery>)]
    pub owner: Option<OwnerQuery>,
}

/// The arguments of `wait`.
#[derive(Debug, Args)]
pub struct WaitArgs {
    /// What to follow.
    #[command(flatten)]
    pub watched: WatchedArgs,
    /// Give up waiting after this many seconds, or never with `none`. The
    /// default comes from the settings.
    #[arg(long, value_name = "SECS|none", value_parser = wait_limit)]
    pub wait_timeout: Option<WaitLimit>,
}

/// A name of the domain, checked by the domain's own constructor.
fn name<T>(raw: &str) -> Result<T, InvalidName>
where
    T: for<'a> TryFrom<&'a str, Error = InvalidName>,
{
    T::try_from(raw)
}

/// A project name, checked by the domain's own constructor.
fn project_name(raw: &str) -> Result<ProjectName, lanectl::domain::worktree::InvalidProjectName> {
    ProjectName::new(raw)
}

fn lease_id(raw: &str) -> Result<LeaseId, String> {
    uuid::Uuid::parse_str(raw)
        .map(LeaseId::new)
        .map_err(|error| format!("not a lease id: {error}"))
}

fn priority() -> impl clap::builder::TypedValueParser<Value = Priority> {
    clap::value_parser!(i8).map(Priority::new)
}

fn job_id(raw: &str) -> Result<JobId, String> {
    uuid::Uuid::parse_str(raw)
        .map(JobId::new)
        .map_err(|error| format!("not a job id: {error}"))
}

fn seconds() -> impl clap::builder::TypedValueParser<Value = Span> {
    clap::value_parser!(u64)
        .range(1..=MAX_SECS)
        .map(Span::from_secs)
}

/// How long a wait lasts: a number of seconds as `seconds()` takes it, or
/// `none` for a wait that never gives up because of time. The one reading of
/// `--wait-timeout`.
fn wait_limit(raw: &str) -> Result<WaitLimit, String> {
    if raw == "none" {
        return Ok(WaitLimit::Unlimited);
    }
    let secs: u64 = raw
        .parse()
        .map_err(|_| format!("`{raw}` is not a number of seconds or `none`"))?;
    if (1..=MAX_SECS).contains(&secs) {
        Ok(WaitLimit::Within(Span::from_secs(secs)))
    } else {
        Err(format!("{secs} is not in the range 1..={MAX_SECS}"))
    }
}

/// How long a run may hold its slot: whole seconds, or `none`, as a wait
/// limit is written.
fn hold_limit(raw: &str) -> Result<HoldLimit, String> {
    Ok(match wait_limit(raw)? {
        WaitLimit::Within(span) => HoldLimit::Within(span),
        WaitLimit::Unlimited => HoldLimit::Unlimited,
    })
}

/// A length to look back: a whole number and a unit, `s`, `m`, `h` or `d`.
fn lookback(raw: &str) -> Result<Span, String> {
    let unit = raw.chars().last().and_then(|unit| match unit {
        's' => Some(1),
        'm' => Some(60),
        'h' => Some(3600),
        'd' => Some(86_400),
        _ => None,
    });
    let digits = raw
        .get(..raw.len().saturating_sub(1))
        .filter(|count| count.bytes().all(|byte| byte.is_ascii_digit()));
    let (Some(unit), Some(count)) = (unit, digits) else {
        return Err(format!(
            "`{raw}` is not a length such as 90s, 15m, 2h or 3d"
        ));
    };
    let count: u64 = count
        .parse()
        .map_err(|_| format!("`{raw}` is not a length such as 90s, 15m, 2h or 3d"))?;
    let secs = count.saturating_mul(unit);
    if (1..=MAX_SECS).contains(&secs) {
        Ok(Span::from_secs(secs))
    } else {
        Err(format!("`{raw}` is not from 1 second to a year"))
    }
}

fn record_limit(raw: &str) -> Result<RecordLimit, String> {
    let count: usize = raw
        .parse()
        .map_err(|_| format!("`{raw}` is not a number"))?;
    RecordLimit::new(count).map_err(|error| error.to_string())
}

/// A kind of event, one of the names the record keeps; the help lists them.
fn log_kind() -> impl clap::builder::TypedValueParser<Value = LogKind> {
    clap::builder::PossibleValuesParser::new(LogKind::all().map(LogKind::name))
        .try_map(|raw| LogKind::parse(&raw))
}

fn process_id() -> impl clap::builder::TypedValueParser<Value = u32> {
    clap::value_parser!(u32).range(1..)
}

/// The place of an event of the daemon in the record: a number from 1.
fn watch_seq() -> impl clap::builder::TypedValueParser<Value = Seq> {
    clap::value_parser!(i64).range(1..).map(Seq::new)
}

/// A usage error for a state clap's own checks already exclude; returned
/// instead of assumed, so the conversion below has no case that cannot happen.
fn usage(kind: ErrorKind, message: &str) -> CliError {
    CliError::Usage(clap::Error::raw(kind, message))
}

/// `path`, when it is UTF-8: the daemon is asked in JSON, which carries text
/// only, so a path that is not text is refused here, before anything is sent.
///
/// # Errors
///
/// [`CliError::Usage`] naming the path (its bytes that are not UTF-8 shown as
/// `�`).
fn utf8_path(path: PathBuf) -> Result<PathBuf, CliError> {
    if path.to_str().is_some() {
        return Ok(path);
    }
    Err(usage(
        ErrorKind::InvalidUtf8,
        &format!(
            "the path {} is not UTF-8: lanectl takes UTF-8 paths only\n",
            path.to_string_lossy()
        ),
    ))
}

impl Cli {
    /// What the command line says about the settings: the layer above the
    /// environment.
    pub fn settings_layer(&self) -> PartialSettings {
        let limit = match &self.command {
            Command::Run(args) => args.wait_timeout,
            Command::Acquire(args) => args.wait_timeout,
            _ => None,
        };
        // The setting is in seconds: a wait with no limit is not a setting.
        let wait_timeout = match limit {
            Some(WaitLimit::Within(span)) => Some(span),
            Some(WaitLimit::Unlimited) | None => None,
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
    /// [`CliError`] when the command is empty.
    pub fn into_request(self, pid: u32) -> Result<RunRequest, CliError> {
        let Some((program, args)) = self.command.split_first() else {
            return Err(usage(
                ErrorKind::MissingRequiredArgument,
                "a command is required after `--`",
            ));
        };
        let owner = match self.owner {
            Some(owner) => owner,
            None => OwnerName::unnamed_run(pid),
        };
        Ok(RunRequest {
            command: CommandLine::new(program.clone(), args.to_vec()),
            owner,
            workspace: self.request.workspace,
            recipes: self.request.recipes,
            class: self.request.class,
            priority: self.request.priority,
            wait_timeout: self.wait_timeout,
            max_hold: self.max_hold,
        })
    }
}

impl HistoryArgs {
    /// The request for the use case. `absolute` makes the workspace absolute
    /// against the working directory; the entry passes it, as `keep` does.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] when the workspace is not a UTF-8 path.
    pub fn into_request(
        self,
        absolute: fn(PathBuf) -> PathBuf,
    ) -> Result<HistoryRequest, CliError> {
        Ok(HistoryRequest {
            back: self.since.unwrap_or(DEFAULT_BACK),
            limit: self.limit.unwrap_or_default(),
            owner: self.owner,
            workspace: self.workspace.map(absolute).map(utf8_path).transpose()?,
        })
    }
}

impl InboxArgs {
    /// The request for the use case.
    pub fn into_request(self) -> InboxRequest {
        let mode = match (self.all, self.peek) {
            (true, _) => InboxMode::All,
            (false, true) => InboxMode::Peek,
            (false, false) => InboxMode::Take,
        };
        InboxRequest {
            owner: self.owner,
            mode,
        }
    }
}

impl LogArgs {
    /// The request for the use case.
    pub fn into_request(self) -> LogRequest {
        LogRequest {
            back: self.since.unwrap_or(DEFAULT_BACK),
            limit: self.limit.unwrap_or_default(),
            filter: LogFilter {
                job: self.job,
                kinds: self.kinds.into_iter().collect(),
            },
        }
    }
}

impl WaitArgs {
    /// The request for the use case.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] when none or several of `--job`, `--lease` and
    /// `--owner` are given, which clap's group already refuses.
    pub fn into_request(self) -> Result<WatchRequest, CliError> {
        let watched = match (self.watched.job, self.watched.lease, self.watched.owner) {
            (Some(job), None, None) => Watched::Job(job),
            (None, Some(lease), None) => Watched::Lease(lease),
            (None, None, Some(owner)) => Watched::Owner(owner),
            _ => {
                return Err(usage(
                    ErrorKind::ArgumentConflict,
                    "give exactly one of --job, --lease and --owner",
                ));
            }
        };
        Ok(WatchRequest {
            watched,
            wait_timeout: self.wait_timeout,
        })
    }
}

/// The owner a keep is declared and taken back under: the one named, or
/// [`DEFAULT_KEEP_OWNER`].
fn keep_owner(named: Option<OwnerName>) -> Result<OwnerName, CliError> {
    match named {
        Some(owner) => Ok(owner),
        None => Ok(OwnerName::new(DEFAULT_KEEP_OWNER)?),
    }
}

impl KeepArgs {
    /// The request for the use case. `absolute` makes the directory absolute
    /// against the working directory; the entry passes it, as `service` does
    /// for its paths.
    ///
    /// # Errors
    ///
    /// [`CliError::Name`] when the default owner name is refused;
    /// [`CliError::Usage`] when the directory is not a UTF-8 path.
    pub fn into_request(self, absolute: fn(PathBuf) -> PathBuf) -> Result<KeepRequest, CliError> {
        // Clap refuses `--until` with `--idle`, so at most one is given.
        let end = match (self.until, self.idle) {
            (Some(until), _) => KeepEnd::At(until),
            (None, Some(idle)) => KeepEnd::Idle(idle),
            (None, None) => KeepEnd::Never,
        };
        Ok(KeepRequest {
            path: utf8_path(absolute(self.dir))?,
            owner: keep_owner(self.owner)?,
            end,
        })
    }
}

impl UnkeepArgs {
    /// The request for the use case; see [`KeepArgs::into_request`].
    ///
    /// # Errors
    ///
    /// [`CliError::Name`] when the default owner name is refused;
    /// [`CliError::Usage`] when the directory is not a UTF-8 path.
    pub fn into_request(self, absolute: fn(PathBuf) -> PathBuf) -> Result<UnkeepRequest, CliError> {
        let owner = match self.owner {
            Some(owner) => owner,
            None => OwnerQuery::new(DEFAULT_KEEP_OWNER)?,
        };
        Ok(UnkeepRequest {
            path: utf8_path(absolute(self.dir))?,
            owner,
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
            WaitMode::Wait {
                timeout: self.wait_timeout,
            }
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

    fn long_help(path: &[&str]) -> String {
        let mut command = Cli::command();
        for name in path {
            command = command
                .find_subcommand(name)
                .unwrap_or_else(|| panic!("no command {name}"))
                .clone();
        }
        command.render_long_help().to_string()
    }

    #[test]
    fn the_help_alone_tells_an_agent_how_to_wrap_a_command() {
        let help = long_help(&[]);
        for part in [
            "lanectl run -- ",
            "lanectl acquire --owner",
            "lanectl release --lease",
            "124",
            "lanectl status",
            "lanectl config show --help",
        ] {
            assert!(help.contains(part), "{part} missing:\n{help}");
        }
    }

    #[test]
    fn the_help_of_config_show_names_the_places_and_the_variables() {
        let help = long_help(&["config", "show"]);
        for part in [
            "$LANECTL_CONFIG",
            "$XDG_CONFIG_HOME/lanectl/config.toml",
            "$HOME/.config/lanectl/config.toml",
            "$LANECTL_STATE_DIR",
            "$XDG_STATE_HOME/lanectl",
            "$HOME/.local/state/lanectl",
            "LANECTL_TIMING_WAIT_TIMEOUT",
            "[lanes.local]",
            "[recipes.cargo]",
            "[health.disk]",
            "[health.swap]",
            "[health.pressure]",
            "[daemon]",
            "listen = \"127.0.0.1:0\"",
            "LANECTL_",
            "come only from this file",
        ] {
            assert!(help.contains(part), "{part} missing:\n{help}");
        }
    }

    #[test]
    fn the_help_of_config_show_lists_every_key_an_environment_variable_can_write() {
        let help = long_help(&["config", "show"]);
        let listed = lanectl::infra::config_toml::environment_settings();
        assert!(!listed.is_empty());
        for setting in listed {
            assert!(
                help.lines().any(|line| {
                    let mut words = line.split_whitespace();
                    words.next() == Some(setting.key)
                        && words.next() == Some(setting.variable.as_str())
                        && words.next().is_none()
                }),
                "{} {} missing:\n{help}",
                setting.key,
                setting.variable
            );
        }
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
    fn the_layer_of_the_command_line_of_the_daemon_is_empty() {
        // The daemon records what its settings were built from without a layer
        // of arguments, and a reader builds them again with an empty one: this
        // is what keeps the two the same. A setting that `lanectl daemon` could
        // take as an argument would have to be recorded first.
        let daemon = parse(&["daemon"]).unwrap();
        assert_eq!(daemon.settings_layer(), PartialSettings::default());
    }

    #[test]
    fn config_show_takes_daemon_and_origin_alone_or_together() {
        let show = |args: &[&str]| match parse(args).unwrap().command {
            Command::Config {
                action: ConfigCommand::Show { origin, daemon },
            } => (origin, daemon),
            other => panic!("not config show: {other:?}"),
        };
        assert_eq!(show(&["config", "show"]), (false, false));
        assert_eq!(show(&["config", "show", "--origin"]), (true, false));
        assert_eq!(show(&["config", "show", "--daemon"]), (false, true));
        assert_eq!(
            show(&["config", "show", "--daemon", "--origin"]),
            (true, true)
        );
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
    fn clean_takes_a_dry_run_a_survey_and_a_critical_flag_and_nothing_else() {
        let Command::Clean(plain) = parse(&["clean"]).unwrap().command else {
            panic!("not clean");
        };
        assert!(!plain.dry_run && !plain.survey && !plain.critical);
        let Command::Clean(dry) = parse(&["clean", "--dry-run", "--critical"])
            .unwrap()
            .command
        else {
            panic!("not clean");
        };
        assert!(dry.dry_run && dry.critical);
        let Command::Clean(survey) = parse(&["clean", "--survey"]).unwrap().command else {
            panic!("not clean");
        };
        assert!(survey.survey && !survey.sizes);
        let Command::Clean(sized) = parse(&["clean", "--survey", "--sizes"]).unwrap().command
        else {
            panic!("not clean");
        };
        assert!(sized.survey && sized.sizes);
        assert!(parse(&["clean", "--sizes"]).is_err());
        assert!(parse(&["clean", "--survey", "--dry-run"]).is_err());
        assert!(parse(&["clean", "--workspace", "/x"]).is_err());
        assert!(parse(&["clean", "/x"]).is_err());
    }

    #[test]
    fn the_help_of_clean_says_what_is_taken_in_which_order_and_that_nothing_is_without_space() {
        let help = long_help(&["clean"]);
        for part in [
            "[space]",
            "space.recover_above",
            "stale",
            "idle",
            "recent",
            "kept",
            "claimed",
            "--dry-run",
            "--survey",
            "--sizes",
            "--critical",
            "need_unmet",
            "125",
            "regenerable resources only",
            "A worktree, a clone, source files",
            "never removed",
        ] {
            assert!(help.contains(part), "{part} missing:\n{help}");
        }
        let settings = long_help(&["config", "show"]);
        for part in [
            "[space]",
            "[[space.resources]]",
            "[space.claims]",
            "cleanup.mode",
            "{ do = \"clean\" }",
        ] {
            assert!(settings.contains(part), "{part} missing:\n{settings}");
        }
    }

    #[test]
    fn keep_takes_a_directory_an_until_and_an_owner() {
        let Command::Keep(args) = parse(&["keep", "/work/a"]).unwrap().command else {
            panic!("not keep");
        };
        let request = args.into_request(std::convert::identity).unwrap();
        assert_eq!(request.path, PathBuf::from("/work/a"));
        assert_eq!(request.owner.as_str(), "user");
        assert_eq!(request.end, KeepEnd::Never);
        let named = [
            "keep",
            "work",
            "--until",
            "2023-11-14T22:13:20Z",
            "--owner",
            "agent-1",
        ];
        let Command::Keep(args) = parse(&named).unwrap().command else {
            panic!("not keep");
        };
        let request = args
            .into_request(|dir| PathBuf::from("/cwd").join(dir))
            .unwrap();
        assert_eq!(request.path, PathBuf::from("/cwd/work"));
        assert_eq!(request.owner.as_str(), "agent-1");
        assert_eq!(
            request.end,
            KeepEnd::At(Timestamp::from_micros(1_700_000_000_000_000))
        );
        assert!(parse(&["keep"]).is_err());
        assert!(parse(&["keep", "a", "b"]).is_err());
        assert!(parse(&["keep", "a", "--until", "tomorrow"]).is_err());
        assert!(parse(&["keep", "a", "--owner", "has space"]).is_err());
    }

    #[test]
    fn keep_takes_an_idle_span_in_seconds_and_not_together_with_an_until() {
        let Command::Keep(args) = parse(&["keep", "/work/a", "--idle", "3600"])
            .unwrap()
            .command
        else {
            panic!("not keep");
        };
        let request = args.into_request(std::convert::identity).unwrap();
        assert_eq!(request.end, KeepEnd::Idle(Span::from_secs(3600)));
        for refused in [
            &["keep", "a", "--idle", "0"][..],
            &["keep", "a", "--idle", "-5"],
            &["keep", "a", "--idle", "an hour"],
            &["keep", "a", "--idle"],
        ] {
            assert!(parse(refused).is_err(), "{refused:?}");
        }
        let both = parse(&[
            "keep",
            "a",
            "--idle",
            "60",
            "--until",
            "2023-11-14T22:13:20Z",
        ]);
        let Err(error) = both else {
            panic!("--idle and --until together are a usage error");
        };
        assert_eq!(error.kind(), ErrorKind::ArgumentConflict);
        assert!(parse(&["unkeep", "a", "--idle", "60"]).is_err());
    }

    #[test]
    fn unkeep_takes_a_directory_and_an_owner_and_the_same_default_owner_as_keep() {
        let Command::Unkeep(args) = parse(&["unkeep", "/work/a"]).unwrap().command else {
            panic!("not unkeep");
        };
        let request = args.into_request(std::convert::identity).unwrap();
        assert_eq!(request.path, PathBuf::from("/work/a"));
        assert_eq!(request.owner.as_str(), DEFAULT_KEEP_OWNER);
        let named = parse(&["unkeep", "/work/a", "--owner", "beta"]).unwrap();
        let Command::Unkeep(args) = named.command else {
            panic!("not unkeep");
        };
        assert_eq!(
            args.into_request(std::convert::identity)
                .unwrap()
                .owner
                .as_str(),
            "beta"
        );
        assert!(parse(&["unkeep"]).is_err());
        assert!(parse(&["unkeep", "a", "--until", "2023-11-14T22:13:20Z"]).is_err());
    }

    #[test]
    fn the_help_of_keep_and_unkeep_and_of_the_agent_say_how_a_keep_works() {
        let keep = long_help(&["keep"]);
        for part in [
            "--until",
            "--idle",
            "RFC 3339",
            "--owner",
            "one inside it",
            "band `kept`",
            "only a critical reclaim",
            "lanectl unkeep",
            "cleanup.keep",
            "125",
        ] {
            assert!(keep.contains(part), "{part} missing:\n{keep}");
        }
        let unkeep = long_help(&["unkeep"]);
        for part in ["--owner", "still name", "does not exist is a success"] {
            assert!(unkeep.contains(part), "{part} missing:\n{unkeep}");
        }
        let agent = long_help(&[]);
        for part in ["lanectl keep ", "lanectl unkeep ", "build output must stay"] {
            assert!(agent.contains(part), "{part} missing:\n{agent}");
        }
        let settings = long_help(&["config", "show"]);
        assert!(settings.contains("keep = ["), "{settings}");
    }

    #[test]
    fn max_hold_is_the_runs_own_limit_in_seconds_or_none_and_the_setting_when_left_out() {
        let request = |args: &[&str]| {
            let Command::Run(run) = parse(args).unwrap().command else {
                panic!("not run");
            };
            run.into_request(1).unwrap().max_hold
        };
        assert_eq!(
            request(&["run", "--max-hold", "30", "--", "x"]),
            Some(HoldLimit::Within(Span::from_secs(30)))
        );
        assert_eq!(
            request(&["run", "--max-hold", "none", "--", "x"]),
            Some(HoldLimit::Unlimited)
        );
        assert_eq!(request(&["run", "--", "x"]), None);
        assert!(parse(&["run", "--max-hold", "0", "--", "x"]).is_err());
        assert!(parse(&["run", "--max-hold", "soon", "--", "x"]).is_err());
        let layer = parse(&["run", "--max-hold", "30", "--", "x"])
            .unwrap()
            .settings_layer();
        assert_eq!(layer, PartialSettings::default(), "it is no setting");
    }

    #[test]
    fn none_is_a_wait_timeout_for_run_acquire_and_wait_and_is_no_setting() {
        let Command::Run(run) = parse(&["run", "--wait-timeout", "none", "--", "x"])
            .unwrap()
            .command
        else {
            panic!("not run");
        };
        assert_eq!(run.wait_timeout, Some(WaitLimit::Unlimited));
        let request = run.into_request(1).unwrap();
        assert_eq!(request.wait_timeout, Some(WaitLimit::Unlimited));
        let layer = parse(&["run", "--wait-timeout", "none", "--", "x"])
            .unwrap()
            .settings_layer();
        assert_eq!(layer, PartialSettings::default());

        let acquire = parse(&[
            "acquire",
            "--owner",
            "a",
            "--ttl",
            "9",
            "--wait",
            "--wait-timeout",
            "none",
            "w",
        ])
        .unwrap();
        let Command::Acquire(args) = acquire.command else {
            panic!("not acquire");
        };
        assert_eq!(
            args.into_request().unwrap().wait,
            WaitMode::Wait {
                timeout: Some(WaitLimit::Unlimited)
            }
        );

        let wait = parse(&["wait", "--owner", "a", "--wait-timeout", "none"]).unwrap();
        let Command::Wait(args) = wait.command else {
            panic!("not wait");
        };
        assert_eq!(
            args.into_request().unwrap().wait_timeout,
            Some(WaitLimit::Unlimited)
        );
    }

    #[test]
    fn a_wait_timeout_in_seconds_is_a_limit_in_time_and_anything_else_is_refused() {
        let limit = |text: &str| {
            let cli = parse(&["run", "--wait-timeout", text, "--", "x"])?;
            let Command::Run(args) = cli.command else {
                panic!("not run");
            };
            Ok::<_, clap::Error>(args.wait_timeout)
        };
        assert_eq!(
            limit("90").unwrap(),
            Some(WaitLimit::Within(Span::from_secs(90)))
        );
        for refused in ["0", "-1", "abc", "None", "", "31536001", "1.5"] {
            assert!(limit(refused).is_err(), "{refused:?} was accepted");
        }
    }

    #[test]
    fn a_wait_timeout_of_none_on_acquire_needs_wait_as_a_number_does() {
        let without = [
            "acquire",
            "--owner",
            "a",
            "--ttl",
            "9",
            "--wait-timeout",
            "none",
            "w",
        ];
        assert!(parse(&without).is_err());
    }

    #[test]
    fn wait_follows_exactly_one_of_a_job_a_lease_and_an_owner() {
        let id = "00000000-0000-0000-0000-000000000001";
        assert!(parse(&["wait"]).is_err());
        assert!(parse(&["wait", "--owner", "a", "--job", id]).is_err());
        assert!(parse(&["wait", "--lease", id, "--job", id]).is_err());
        assert!(parse(&["wait", "--job", "not-a-uuid"]).is_err());
        for good in [
            ["wait", "--job", id],
            ["wait", "--lease", id],
            ["wait", "--owner", "a"],
        ] {
            assert!(parse(&good).is_ok(), "{good:?}");
        }
        let Command::Wait(args) = parse(&["wait", "--owner", "a"]).unwrap().command else {
            panic!("not wait");
        };
        let request = args.into_request().unwrap();
        assert_eq!(
            request.watched,
            Watched::Owner(OwnerQuery::new("a").unwrap())
        );
        assert_eq!(request.wait_timeout, None);
    }

    #[test]
    fn a_length_to_look_back_is_a_whole_number_and_a_unit() {
        let since = |text: &str| {
            let cli = parse(&["history", "--since", text])?;
            let Command::History(args) = cli.command else {
                panic!("not history");
            };
            Ok::<_, clap::Error>(args.since)
        };
        assert_eq!(since("90s").unwrap(), Some(Span::from_secs(90)));
        assert_eq!(since("15m").unwrap(), Some(Span::from_secs(900)));
        assert_eq!(since("2h").unwrap(), Some(Span::from_secs(7200)));
        assert_eq!(since("3d").unwrap(), Some(Span::from_secs(259_200)));
        for refused in [
            "", "2", "h", "0s", "-2h", "+2h", "2w", "1.5h", "2 h", "400d", "２h",
        ] {
            assert!(since(refused).is_err(), "{refused:?} was accepted");
        }
    }

    #[test]
    fn disk_looks_back_over_the_whole_window_unless_a_length_is_given() {
        let request = |args: &[&str]| {
            let Command::Disk(disk) = parse(args).unwrap().command else {
                panic!("not disk");
            };
            disk.into_request()
        };
        assert_eq!(request(&["disk"]).back, FREE_WINDOW);
        assert_eq!(
            request(&["disk", "--since", "6h"]).back,
            Span::from_secs(21_600)
        );
        assert!(parse(&["disk", "--since", "6"]).is_err());
    }

    #[test]
    fn history_and_log_default_to_a_day_and_fifty_and_a_limit_is_from_one_to_a_thousand() {
        let Command::History(history) = parse(&["history"]).unwrap().command else {
            panic!("not history");
        };
        let request = history.into_request(|path| path).unwrap();
        assert_eq!(request.back, DEFAULT_BACK);
        assert_eq!(request.back, Span::from_secs(86_400));
        assert_eq!(request.limit.get(), 50);
        let Command::Log(log) = parse(&["log"]).unwrap().command else {
            panic!("not log");
        };
        let request = log.into_request();
        assert_eq!(request.back, DEFAULT_BACK);
        assert_eq!(request.limit.get(), 50);
        assert!(parse(&["history", "--limit", "1000"]).is_ok());
        assert!(parse(&["history", "--limit", "1001"]).is_err());
        assert!(parse(&["log", "--limit", "0"]).is_err());
    }

    #[test]
    fn history_narrows_by_owner_and_workspace_and_the_workspace_is_made_absolute() {
        let Command::History(args) = parse(&["history", "--owner", "a", "--workspace", "w"])
            .unwrap()
            .command
        else {
            panic!("not history");
        };
        let request = args
            .into_request(|path| PathBuf::from("/srv/u").join(path))
            .unwrap();
        assert_eq!(request.owner, Some(OwnerQuery::new("a").unwrap()));
        assert_eq!(request.workspace, Some(PathBuf::from("/srv/u/w")));
    }

    #[cfg(unix)]
    #[test]
    fn keep_unkeep_and_history_refuse_a_path_that_is_not_utf8_before_asking() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let bad = OsStr::from_bytes(b"/work/a\xff");
        let cli = |command: &str, flag: Option<&str>| {
            let mut words = vec![OsStr::new("lanectl"), OsStr::new(command)];
            words.extend(flag.map(OsStr::new));
            words.push(bad);
            Cli::try_parse_from(words).unwrap().command
        };
        let refused = |result: Result<(), CliError>| {
            let Err(CliError::Usage(error)) = result else {
                panic!("not refused as a usage error: {result:?}");
            };
            assert_eq!(error.kind(), ErrorKind::InvalidUtf8);
            let message = error.to_string();
            assert!(message.contains("/work/a\u{fffd}"), "{message}");
            assert!(message.contains("lanectl takes UTF-8 paths"), "{message}");
        };
        let Command::Keep(keep) = cli("keep", None) else {
            panic!("not keep");
        };
        refused(keep.into_request(|path| path).map(drop));
        let Command::Unkeep(unkeep) = cli("unkeep", None) else {
            panic!("not unkeep");
        };
        refused(unkeep.into_request(|path| path).map(drop));
        let Command::History(history) = cli("history", Some("--workspace")) else {
            panic!("not history");
        };
        refused(history.into_request(|path| path).map(drop));
    }

    #[test]
    fn log_takes_kinds_that_exist_and_a_job_and_leaves_out_the_daemon_for_a_job() {
        let id = "00000000-0000-0000-0000-000000000007";
        let cli = parse(&[
            "log",
            "--kind",
            "job_queued",
            "--kind",
            "stray_seen",
            "--job",
            id,
        ])
        .unwrap();
        let Command::Log(args) = cli.command else {
            panic!("not log");
        };
        let request = args.into_request();
        assert_eq!(request.filter.kinds.len(), 2);
        assert!(!request.filter.includes_watch());
        assert!(parse(&["log", "--kind", "queued"]).is_err());
        assert!(parse(&["log", "--job", "x"]).is_err());
    }

    #[test]
    fn the_help_of_log_lists_the_kinds_and_the_help_of_the_agent_names_the_pattern_of_the_background()
     {
        let help = long_help(&["log"]);
        for kind in ["job_queued", "stray_seen", "workspace_unkept"] {
            assert!(help.contains(kind), "{kind} missing:\n{help}");
        }
        let agent = long_help(&[]);
        for part in [
            "--wait-timeout none",
            "wait $!",
            "lanectl wait",
            "lanectl history",
            "lanectl log",
            "ended with 143",
            "lanectl log --kind stop_asked --since 10m",
        ] {
            assert!(agent.contains(part), "{part} missing:\n{agent}");
        }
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
    fn a_name_that_claims_the_default_form_of_a_run_is_refused_where_names_are_claimed() {
        for argv in [
            &["run", "--owner", "run-123", "--", "true"][..],
            &["acquire", "--owner", "run-123", "--pid", "5", "w"][..],
            &["keep", "/work/a", "--owner", "run-123"][..],
        ] {
            let err = parse(argv).unwrap_err().to_string();
            assert!(
                err.contains("run-<number>") && err.contains("lanectl gives"),
                "{argv:?} gave {err}"
            );
        }
        assert!(parse(&["run", "--owner", "run-x", "--", "true"]).is_ok());
        // `unkeep` names a declaration that is there, so it takes the form.
        let Command::Unkeep(args) = parse(&["unkeep", "/work/a", "--owner", "run-123"])
            .unwrap()
            .command
        else {
            panic!("not unkeep");
        };
        let request = args.into_request(std::convert::identity).unwrap();
        assert_eq!(request.owner.as_str(), "run-123");
    }

    #[test]
    fn a_name_of_the_default_form_of_a_run_can_still_be_asked_about() {
        let Command::Wait(args) = parse(&["wait", "--owner", "run-4242"]).unwrap().command else {
            panic!("not wait");
        };
        let request = args.into_request().unwrap();
        assert_eq!(
            request.watched,
            Watched::Owner(OwnerQuery::new("run-4242").unwrap())
        );
        assert!(parse(&["history", "--owner", "run-4242"]).is_ok());
    }

    #[test]
    fn inbox_needs_an_owner_and_reads_and_marks_unless_asked_not_to() {
        assert!(parse(&["inbox"]).is_err());
        let mode = |argv: &[&str]| {
            let Command::Inbox(args) = parse(argv).unwrap().command else {
                panic!("not inbox");
            };
            args.into_request().mode
        };
        assert_eq!(mode(&["inbox", "--owner", "agent-a"]), InboxMode::Take);
        assert_eq!(
            mode(&["inbox", "--owner", "agent-a", "--peek"]),
            InboxMode::Peek
        );
        assert_eq!(
            mode(&["inbox", "--owner", "agent-a", "--all"]),
            InboxMode::All
        );
        assert_eq!(
            mode(&["inbox", "--owner", "agent-a", "--all", "--peek"]),
            InboxMode::All,
            "--all marks nothing either"
        );
        // The owner is one to look for: the default form of a run is accepted.
        assert!(parse(&["inbox", "--owner", "run-4242"]).is_ok());
        assert!(parse(&["inbox", "--owner", "has space"]).is_err());
    }

    #[test]
    fn log_watch_seq_is_a_place_from_one_and_goes_with_no_filter() {
        let Command::Log(args) = parse(&["log", "--watch-seq", "7"]).unwrap().command else {
            panic!("not log");
        };
        assert_eq!(args.watch_seq, Some(Seq::new(7)));
        for refused in [
            &["log", "--watch-seq", "7", "--since", "1h"][..],
            &["log", "--watch-seq", "7", "--kind", "worktree_removed"],
            &[
                "log",
                "--watch-seq",
                "7",
                "--job",
                "00000000-0000-0000-0000-000000000001",
            ],
            &["log", "--watch-seq", "7", "--limit", "5"],
        ] {
            let error = parse(refused).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::ArgumentConflict, "{refused:?}");
        }
        assert!(parse(&["log", "--watch-seq", "0"]).is_err());
        assert!(parse(&["log", "--watch-seq", "x"]).is_err());
    }

    #[test]
    fn the_help_says_how_an_owner_reads_its_notes_and_how_a_push_command_reads_an_event() {
        let log = long_help(&["log"]);
        assert!(log.contains("--watch-seq"), "{log}");
        assert!(log.contains("LANECTL_PUSH_EXE"), "{log}");
        let inbox = long_help(&["inbox"]);
        assert!(
            inbox.contains("--peek") && inbox.contains("marks nothing"),
            "{inbox}"
        );
        let top = long_help(&[]);
        assert!(top.contains("lanectl inbox --owner"), "{top}");
        let settings = long_help(&["config", "show"]);
        for part in [
            "[[notify.push]]",
            "LANECTL_PUSH_SEQ",
            "--watch-seq",
            "#!/bin/sh",
        ] {
            assert!(settings.contains(part), "{part} missing:\n{settings}");
        }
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
