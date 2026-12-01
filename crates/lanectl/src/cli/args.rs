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
//!   lanectl [--json] run [..] [--wait-timeout SECS|none] -- <command>...
//!   lanectl [--json] acquire --owner NAME (--pid PID | --ttl SECS) [--wait [--wait-timeout SECS|none]] <what>
//!   lanectl [--json] release --lease ID [--result TEXT]
//!   lanectl [--json] heartbeat --lease ID
//!   lanectl [--json] status
//!   lanectl [--json] history [--since LENGTH] [--owner NAME] [--workspace DIR] [--limit N]
//!   lanectl [--json] log [--since LENGTH] [--kind KIND]... [--job ID] [--limit N]
//!   lanectl [--json] log --watch-seq SEQ
//!   lanectl [--json] inbox --owner NAME [--peek] [--all]
//!   lanectl [--json] wait (--job ID | --lease ID | --owner NAME) [--wait-timeout SECS|none]
//!   lanectl [--json] daemon
//!   lanectl [--json] clean [--dry-run]
//!   lanectl [--json] worktrees [--project NAME] [--dry-run]
//!   lanectl [--json] keep <DIR> [--until TIME] [--owner NAME]
//!   lanectl [--json] unkeep <DIR> [--owner NAME]
//!   lanectl [--json] service install [--print]
//!   lanectl [--json] service uninstall [--print]
//!   lanectl [--json] service status
//!   lanectl [--json] config show [--origin] [--daemon]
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
//!   argument is read. `keep` and `unkeep` name their owner `user` unless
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
    AcquireHolder, AcquireRequest, HistoryRequest, InboxMode, InboxRequest, KeepRequest,
    LogRequest, RunRequest, UnkeepRequest, WaitMode, WatchRequest,
};
use lanectl::domain::history::{DEFAULT_BACK, LogFilter, LogKind, RecordLimit};
use lanectl::domain::ids::{
    InvalidName, JobId, LeaseId, OwnerName, OwnerQuery, RecipeName, ResourceClass,
};
use lanectl::domain::job::{CommandLine, Priority};
use lanectl::domain::queue::WaitLimit;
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
///
/// A slot on a lane is taken before heavy work starts and given back when it
/// ends, so builds and test runs of several agents wait their turn instead of
/// competing. Exit codes: 0 success; 1 a lease could not be released or
/// renewed, `wait` found no record of what it was asked to follow, or `log
/// --watch-seq` found no event at that place; 2 `acquire` found no free slot,
/// or `wait` found nothing to watch because the job had ended already; 3 no
/// slot can come by waiting (no lane runs the class); 124 the wait for a slot
/// (or for jobs, in `wait`) ran out; 125
/// lanectl itself failed; 126 and 127 the command could not be started; 128+n
/// ended by signal n; otherwise the code of the command run by `run`.
#[derive(Debug, Parser)]
#[command(name = "lanectl", version, propagate_version = true)]
#[command(subcommand_required = true, arg_required_else_help = true)]
#[command(after_long_help = help::agent())]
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
    #[command(long_about = help::run())]
    Run(RunArgs),
    /// Take a slot for work you run yourself; prints the lease id.
    ///
    /// Give the slot back with `release --lease ID`. While the work runs, the
    /// slot is held as long as the process given by `--pid` exists, or as long
    /// as `heartbeat --lease ID` arrives within the `--ttl`.
    ///
    /// With `--wait` it waits in line when no slot is free, and stderr says
    /// why as `run` does, until `--wait-timeout` seconds have passed
    /// (`timing.wait_timeout` by default; `none` never gives up because of
    /// time). Without `--wait`, a slot that is not free is refused at once, and
    /// `--wait-timeout` is a usage error.
    ///
    /// Exit codes: 0 a slot is held and its lease id is printed; 2 no slot is
    /// free now and `--wait` was not given; 3 no slot can come by waiting,
    /// because no lane runs the class (with or
    /// without `--wait`); 124 the wait ran out; 125 lanectl itself failed or
    /// the place in the line was lost; 128+n ended by signal n.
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
    /// starts, so those are the settings it recorded then, not the ones this
    /// call reads; the lines say which settings differ. A daemon that left no
    /// record (one of an older lanectl, or one that could not keep its record
    /// private) is shown with the settings of this call, and the line says so.
    Status,
    /// List the jobs, with how long each waited and ran, oldest queued first.
    #[command(long_about = help::history())]
    History(HistoryArgs),
    /// List what happened, oldest first: the events of jobs and of the daemon.
    #[command(long_about = help::log())]
    Log(LogArgs),
    /// Read the notes about places you worked in that were removed.
    #[command(long_about = help::inbox())]
    Inbox(InboxArgs),
    /// Wait until other jobs have ended; takes no slot and writes nothing.
    ///
    /// Name what to follow with exactly one of `--job ID`, `--lease ID` (the job
    /// that lease was granted to) and `--owner NAME` (the jobs asked for under
    /// that name). The jobs followed are those that had not ended when `wait`
    /// began: a job that NAME asks for later is not followed. It ends when they
    /// all have, and prints one line for each, as `history` does. A job whose
    /// process is gone counts as ended (the line says how). While it waits,
    /// stderr says so when it begins and every `timing.wait_notice_every`
    /// seconds.
    ///
    /// The wait ends after `--wait-timeout` seconds (`timing.wait_timeout` by
    /// default); `none` never gives up because of time.
    ///
    /// It is for the end of a job that another session runs. The end of a
    /// `run` you started in the background is learned from the shell (`wait $!`
    /// gives its exit code). `--owner` may find an old job of the same name when
    /// a name is used again.
    ///
    /// Exit codes: 0 it watched the jobs and every one has ended, whatever its
    /// own result (the `outcome` of each line says how); 2 there was nothing to
    /// watch, because the last job had ended already (its line is printed and
    /// stderr says so); 1 no job was ever asked for under that name, or no such
    /// id; 124 the time ran out; 125 lanectl itself failed; 128+n ended by
    /// signal n.
    Wait(WaitArgs),
    /// Run the daemon in the foreground until it gets a signal.
    ///
    /// It is meant to be started by the service manager of the platform
    /// (launchd, systemd) and does not put itself in the background. Only one
    /// runs per state directory: a second one prints that a daemon already runs
    /// and exits 0, so a service manager that restarts on failure does not loop.
    /// Once at start and then at every `timing.daemon_tick` it frees the slots
    /// of holders that are gone, so they do not wait for the next command.
    ///
    /// It reads its settings once, when it starts, and records in the store what
    /// they were built from (the text of the settings file and the `LANECTL_*`
    /// variables) and which program it runs, so that `lanectl status` and
    /// `lanectl config show --daemon` can say what it runs with. That record may
    /// hold a token, so the state directory and the store are made readable by
    /// their owner only first: a daemon started in a state directory that others
    /// can read makes it private (and says so in its log); one that cannot, or
    /// whose directory belongs to another user, still runs and records nothing.
    ///
    /// It also watches for builds that run outside a lease: at every
    /// `timing.guard_tick` it reads the process table and records each heavy
    /// build (a `cargo build`, a Gradle run) that is neither a process of a
    /// lease's holder nor below one, and, for a lease with no process, is not in
    /// the workspace of that lease. A build outside a lease for
    /// `guard.confirm_after` is flagged. The guard only records (`guard.mode`
    /// `shadow`, the default) and stops nothing; `off` turns it off. With
    /// `guard.mode` `enforce` it also asks a flagged build to stop (SIGTERM,
    /// then SIGKILL after `guard.stop_grace`), and with `guard.stop_scope`
    /// `tree` the processes below it too: read what it recorded in
    /// `shadow` before you turn that on.
    /// `lanectl status` shows what it found and how many builds ran below each
    /// lease.
    ///
    /// It also watches the disk, the memory and the swap, and the resident
    /// memory of groups of processes, but only those the settings file has a
    /// rule for (`[health.disk]`, `[health.memory]`, `[health.swap]`,
    /// `[health.processes.<name>]`); with none written it reads nothing. A resource that is
    /// past its limit for the rule's `hold` is recorded as an alert, again
    /// every `health.repeat_after` while it lasts, and once more when it has
    /// recovered. A read that takes longer than `timing.probe_timeout` is given
    /// up and counts as a read that failed, which is recorded once and leaves
    /// the state as it was; a resource that was never read is shown as not read,
    /// not as ok. The commands a rule lists in `on_alert` run as the user the
    /// daemon runs as, from the daemon, one alert's commands at a time; an
    /// alert that comes while another's commands still run is skipped and
    /// recorded as skipped. They come only from your own settings file, never
    /// from a repository.
    ///
    /// It runs the `[[health.schedule]]` entries of the settings, each every
    /// `every` seconds: commands, `{ do = "clean" }` and `{ do = "worktrees" }`.
    /// It also runs, for each event of the daemon that a `[[notify.push]]` rule
    /// names, that rule's command (every `notify.every` seconds, one at a time;
    /// the command reads the event with `lanectl log --watch-seq`); with no rule
    /// written it does nothing of this.
    ///
    /// SIGINT, SIGTERM or SIGHUP ends the daemon with exit code 0, and
    /// `lanectl status` shows whether it runs. A command that is running then
    /// is sent SIGTERM and killed when `timing.signal_grace` has passed. A
    /// cleaning that is still running then (a disk alert's `{ do = "clean" }`)
    /// is given up after the same time, with a note on stderr; the workspace it
    /// holds is released by itself.
    Daemon,
    /// Remove the build output of workspaces nobody is using.
    ///
    /// Removes only the directories a recipe names as output (`target` beside a
    /// `Cargo.toml`, `build` and `.gradle` of Gradle, `bin` and `obj` of .NET,
    /// and what a recipe's `artifacts` setting lists), only beside the marker
    /// file that recipe names, in the workspace or in a directory below it where
    /// the marker stands, and only from workspaces that have been idle for
    /// `cleanup.idle_after`: the workspaces lanectl has run a job in, and the
    /// git work trees (a directory with a `.git`) under the directories
    /// `cleanup.roots` lists, which is empty unless you write it.
    /// `node_modules`, source files and the workspace itself are never removed.
    /// A workspace with a lease or a waiting job, or in which (or in one that
    /// overlaps it) a build or its daemon runs, is left alone, and so is a
    /// directory that is a link, on another volume, or lacks a valid
    /// CACHEDIR.TAG when the recipe asks for one. While a workspace is cleaned,
    /// jobs for it wait.
    ///
    /// A workspace is idle when its last job, and the time the build output of
    /// a recipe with `output_clock = "trusted"` (the built-in cargo recipe) was
    /// last written, are both older than that. A work tree no job of lanectl
    /// was run in is left alone unless every build system found in it is
    /// trusted, because nothing else says it is not in use. A keep on a
    /// directory inside a workspace is gone around: the rest of the workspace
    /// is cleaned, and so is it around another work tree inside it.
    ///
    /// With the default `cleanup.mode = "dry_run"` nothing is removed: the
    /// command prints what it would remove, and which workspaces it keeps and
    /// why. To remove, set `cleanup.mode = "on"` in the settings file.
    /// `--dry-run` shows what would be removed without removing it when the
    /// mode is `on`; `cleanup.mode = "off"` does nothing. The command line can
    /// not turn the mode up.
    ///
    /// A recipe, or the work trees under a directory, can be cleaned by a
    /// program you name in the settings file instead (`clean.tool`,
    /// `[[cleanup.targets]]`): it is run under the same hold, once for the
    /// workspace or once for each place, never in a directory that holds a
    /// keep or another work tree, and `--dry-run` says which program with which
    /// arguments would run and starts nothing. The work of one workspace has a
    /// time budget (`cleanup.work_budget`). After the workspaces, each sweep
    /// of `[[cleanup.sweeps]]` (a program for what belongs to no workspace) runs
    /// only when no build runs anywhere on the machine and every workspace
    /// lanectl knows could be held, and a job for any of them waits while it
    /// runs; the output says why a sweep did not run. The first SIGINT, SIGTERM
    /// or SIGHUP
    /// cancels the cleaning: it finishes the directory it is removing or asks
    /// the tool to end, releases every hold, starts no other workspace or sweep
    /// and exits 128 plus the signal number.
    ///
    /// Exits 0 when it ran, also when nothing was removed or a tool failed,
    /// and 125 when lanectl itself failed.
    Clean(CleanArgs),
    /// Remove the git worktrees of the projects in the settings that are no
    /// longer used.
    #[command(long_about = help::worktrees())]
    Worktrees(WorktreesArgs),
    /// Keep the build output of a workspace: `clean` never removes it.
    ///
    /// Say it for a workspace whose build output must stay (a checkout you are
    /// about to build in, a target directory you reuse). `clean` leaves a
    /// workspace alone when a keep names it or a directory that contains it.
    /// A keep that names a directory inside a workspace leaves only that
    /// directory alone: the rest of the workspace is cleaned around it, and an
    /// output directory that holds it is not removed. The directory need not
    /// exist yet. A keep lasts until you take it back with `lanectl unkeep`, or
    /// until `--until`.
    ///
    /// `DIR` is made absolute against the current directory. A keep is one
    /// word of one owner about one directory: the same owner keeping the same
    /// directory again replaces its own keep (a new `--until`), and another
    /// owner's keep of it stands beside it. `--owner` names the owner and is
    /// `user` when left out, the same name `unkeep` uses, so `lanectl unkeep
    /// DIR` takes back what `lanectl keep DIR` said. The keeps in force are
    /// listed by `lanectl status`; `cleanup.keep` in the settings file names
    /// directories that are always kept.
    ///
    /// Exits 0 when the keep was declared, and 125 when lanectl itself failed
    /// (also for an `--until` that is already past).
    Keep(KeepArgs),
    /// Take back a keep: `clean` may remove the build output again.
    ///
    /// Removes only the keep of the owner (`--owner`, `user` when left out) on
    /// the directory, which is the one `lanectl keep` made. It says which
    /// other keeps still name the directory (another owner's, or a line of
    /// `cleanup.keep`), because those still stand. Taking back a keep that
    /// does not exist is a success, and it says so.
    ///
    /// Exits 0 when it ran, also when there was no keep to remove, and 125 when
    /// lanectl itself failed.
    Unkeep(UnkeepArgs),
    /// Keep the daemon running: register it with launchd (macOS) or systemd
    /// (Linux).
    ///
    /// `service install` makes `lanectl daemon` a service of your own user:
    /// a LaunchAgent (`$HOME/Library/LaunchAgents/local.lanectl.daemon.plist`) on
    /// macOS, a `--user` unit (`$XDG_CONFIG_HOME/systemd/user/lanectl.service`)
    /// on Linux. It starts at once and at every login, is started again only
    /// after it failed (not after a clean stop, or when another daemon already
    /// runs), and writes its output to `daemon.log` in the state directory.
    /// Nothing needs root, and nothing outside your home directory and the
    /// state directory is written (`daemon.log` goes in the state directory,
    /// which is under your home unless `LANECTL_STATE_DIR` says otherwise).
    ///
    /// The service gets the places in effect when you install it
    /// (`LANECTL_STATE_DIR`, and `LANECTL_CONFIG` or `XDG_CONFIG_HOME`) and your
    /// `PATH`, which the commands of a health rule are found through. Other
    /// `LANECTL_*` variables are not carried: write a setting in the settings
    /// file. It runs the `lanectl` that you installed it with, so run `service
    /// install` again after you move or upgrade lanectl, or change one of those;
    /// `service status` says when the definition is out of date. Installing
    /// again is always safe: it replaces the definition and starts the service
    /// again.
    ///
    /// `--print` (on `install` and `uninstall`) writes nothing and runs
    /// nothing: it prints the file, its content and the commands that would
    /// run.
    ///
    /// Exits 0 when the command ran: also for `--print`, for an `uninstall`
    /// with nothing installed and for a `status` of a service that is not
    /// installed or not running. Exits 125 when lanectl itself failed: an
    /// unknown home directory, a platform without launchd or systemd, a file
    /// that cannot be written, or the manager's own command failing (its exit
    /// status and message are printed).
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
    /// starts, and is not compared with the `PATH` of the shell that asks; `--json`
    /// shows it.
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
    /// With `--daemon`, the settings the running daemon was started with, built
    /// again from what it recorded when it started (the text of the settings
    /// file and the `LANECTL_*` variables it had), in the same form. A daemon
    /// reads its settings once, so these are not the settings of this call when
    /// the file or the environment changed since. Like every command, it needs
    /// the settings of this call to be readable (a settings file that is refused
    /// fails it, even though they are not what it shows). It opens the store, and says
    /// so when there is no record (no daemon of this version recorded one, or
    /// it did not record its input) or the record cannot be read.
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
    /// Only show what would be removed, even when `cleanup.mode` is `on`.
    #[arg(long)]
    pub dry_run: bool,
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
    /// has no end when left out.
    #[arg(long, value_name = "TIME", value_parser = until::parse)]
    pub until: Option<Timestamp>,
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
        })
    }
}

impl HistoryArgs {
    /// The request for the use case. `absolute` makes the workspace absolute
    /// against the working directory; the entry passes it, as `keep` does.
    pub fn into_request(self, absolute: fn(PathBuf) -> PathBuf) -> HistoryRequest {
        HistoryRequest {
            back: self.since.unwrap_or(DEFAULT_BACK),
            limit: self.limit.unwrap_or_default(),
            owner: self.owner,
            workspace: self.workspace.map(absolute),
        }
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
    /// [`CliError::Name`] when the default owner name is refused.
    pub fn into_request(self, absolute: fn(PathBuf) -> PathBuf) -> Result<KeepRequest, CliError> {
        Ok(KeepRequest {
            path: absolute(self.dir),
            owner: keep_owner(self.owner)?,
            until: self.until,
        })
    }
}

impl UnkeepArgs {
    /// The request for the use case; see [`KeepArgs::into_request`].
    ///
    /// # Errors
    ///
    /// [`CliError::Name`] when the default owner name is refused.
    pub fn into_request(self, absolute: fn(PathBuf) -> PathBuf) -> Result<UnkeepRequest, CliError> {
        let owner = match self.owner {
            Some(owner) => owner,
            None => OwnerQuery::new(DEFAULT_KEEP_OWNER)?,
        };
        Ok(UnkeepRequest {
            path: absolute(self.dir),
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
            "LANECTL_",
            "come only from this file",
        ] {
            assert!(help.contains(part), "{part} missing:\n{help}");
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
        let with_json = parse(&["--json", "daemon"]).unwrap();
        assert_eq!(with_json.settings_layer(), PartialSettings::default());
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
        assert!(
            parse(&["config", "show", "--daemon", "--json"])
                .unwrap()
                .json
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
    fn clean_takes_a_dry_run_flag_and_nothing_else() {
        let Command::Clean(plain) = parse(&["clean"]).unwrap().command else {
            panic!("not clean");
        };
        assert!(!plain.dry_run);
        let Command::Clean(dry) = parse(&["clean", "--dry-run"]).unwrap().command else {
            panic!("not clean");
        };
        assert!(dry.dry_run);
        assert!(parse(&["clean", "--workspace", "/x"]).is_err());
        assert!(parse(&["clean", "/x"]).is_err());
        assert!(parse(&["--json", "clean"]).unwrap().json);
    }

    #[test]
    fn the_help_of_clean_says_what_is_removed_and_that_nothing_is_by_default() {
        let help = long_help(&["clean"]);
        for part in [
            "dry_run",
            "nothing is removed",
            "cleanup.mode = \"on\"",
            "--dry-run",
            "cleanup.mode = \"off\"",
            "node_modules",
            "CACHEDIR.TAG",
            "idle_after",
            "cleanup.roots",
            "output_clock",
            "125",
        ] {
            assert!(help.contains(part), "{part} missing:\n{help}");
        }
        let settings = long_help(&["config", "show"]);
        for part in [
            "[cleanup]",
            "artifacts",
            "output_clock",
            "roots",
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
        assert_eq!(request.until, None);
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
            request.until,
            Some(Timestamp::from_micros(1_700_000_000_000_000))
        );
        assert!(parse(&["keep"]).is_err());
        assert!(parse(&["keep", "a", "b"]).is_err());
        assert!(parse(&["keep", "a", "--until", "tomorrow"]).is_err());
        assert!(parse(&["keep", "a", "--owner", "has space"]).is_err());
        assert!(parse(&["--json", "keep", "a"]).unwrap().json);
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
            "RFC 3339",
            "--owner",
            "inside a workspace",
            "cleaned around it",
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
    fn history_and_log_default_to_a_day_and_fifty_and_a_limit_is_from_one_to_a_thousand() {
        let Command::History(history) = parse(&["history"]).unwrap().command else {
            panic!("not history");
        };
        let request = history.into_request(|path| path);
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
        let request = args.into_request(|path| PathBuf::from("/srv/u").join(path));
        assert_eq!(request.owner, Some(OwnerQuery::new("a").unwrap()));
        assert_eq!(request.workspace, Some(PathBuf::from("/srv/u/w")));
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
            inbox.contains("--peek") && inbox.contains("no notes for"),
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
