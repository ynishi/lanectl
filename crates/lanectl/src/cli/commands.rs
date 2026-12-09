//! Running one parsed command: read the settings, assemble, call one use case.
//!
//! ```text
//!   Cli ── Environment::from_process ── Locations::resolve ── read_input (the settings file's text, the LANECTL_* variables)
//!       ── settings_from(input, env.protection(), the command line's layer)   the one way settings are built
//!             = layers_from_input ── Settings::layered_with(protection, file, env, the command line's layer)
//!       ── config show (without --daemon)? ───────────────────> ConfigShow
//!       ── service? ── local_service(env) ── one service function ──> CliOutcome   (no store)
//!       ── status? ── client::status(state dir) ── the daemon answered ──> Status(its StatusDto)   (no store)
//!       ── asks_daemon: Only (run, acquire, release, heartbeat, wait) or Holds (clean, worktrees)
//!             ── client::reach(state dir) ── none ──> CliError::NoDaemon (exit 125)
//!             Only:  assemble_client (no store) ── App::new(..).through(HttpLanes) ── one use case
//!                    (release, heartbeat, wait: client::release / heartbeat / wait ──> Shown, what the daemon rendered)
//!             Holds: assemble ── App::new(..).through(HttpLanes): the holds are the daemon's, the rest the store's
//!       ── assemble(purpose) ── App::new (shared: Arc) ── one use case ── driver.shutdown ──> CliOutcome
//!
//!   daemon:  assemble(Purpose::Daemon: the places of the store are made private) ── into_daemon (the line in
//!            memory, read from the store once) ── Boot { version, program, input }
//!            ── instance lock of the state dir ──┬─ held by another ──> AlreadyRunning
//!                                                └─ taken ── server::bind(daemon.listen) ── daemon_addr::write
//!                                                   ── join!(App::daemon(boot) then stopping = true and stop the server,
//!                                                            server::serve(router(Served { status_source, the App as Desk })),
//!                                                            server::end_unclaimed)
//!                                                   ── daemon_addr::remove ── lock dropped ──> Ended
//!   status:  no daemon reached (client::Asked::NoDaemon), and inside the daemon for GET /status:
//!            App::daemon_run ── settings_from(the recorded input, protection, no layer of arguments) ──> Recorded
//!            ── App::status(recorded, the settings of this call, the program files) ── StatusDto::from
//!   config show --daemon: the same Recorded ──> the daemon's settings as lines, or why there are none
//!   clean:   App::clean over every workspace (CleanScope::All); `--dry-run` only narrows the mode;
//!            the first signal raises the cleaning's cancel (it closes by itself) and the command
//!            ends with the code of a signalled run
//!   keep, unkeep: the directory made absolute against the working directory (as `service` does
//!            for its paths), then App::keep / App::unkeep
//!   trailer: `dispatch` runs the command, then, for a command that named its owner (`run`, `acquire`,
//!            `wait --owner`, `keep`, `unkeep`: `owner_choice`), asks App::unread before the store is
//!            closed (a client of the daemon asks the daemon: POST /unread); the answer is a Trailer,
//!            returned beside the CliOutcome and never inside it
//!   inbox, log --watch-seq: App::inbox / App::log_watch_event; a place with no event is
//!            CliOutcome::NoSuchWatchEvent (exit 1, as `wait` has for a job that is not there)
//!   service: ServiceRequest { the running executable, the state directory, the variables the
//!            service is given } ── service_install | service_uninstall | service_status
//!            over the service manager alone (`--print` is ServiceMode::Print: the plan is
//!            returned and nothing is done)
//! ```
//!
//! # Invariants
//!
//! - What a command says about the notes of its owner is a [`Trailer`] that
//!   [`execute`] returns beside the outcome. It is read in `dispatch`, before the
//!   store is closed, and a count that cannot be read is no trailer and a
//!   warning. The exit code and the JSON are made from the outcome alone.
//! - Which adapter answers which port is `assemble`'s decision (and, for the
//!   service manager, `local_service`'s); nothing here names an adapter.
//! - What `service` reads from the process (the path of the running `lanectl`
//!   and the environment) is read here and handed over as values; the use case
//!   and the adapters read neither.
//! - `service` is handled before the store is assembled, as `config` is: it
//!   builds the service manager and nothing else, so it neither creates the
//!   state directory nor opens or migrates the store, `--print` writes nothing,
//!   and `uninstall` works when the store is locked or damaged.
//! - `daemon` takes the instance lock of the state directory before the use
//!   case and keeps it until the use case has returned. The lock alone decides
//!   whether this daemon may run; a daemon that finds it held says so and
//!   exits 0.
//! - Only the daemon that holds the lock binds the server and writes
//!   `daemon.addr`, and it does both before the use case starts: a server that
//!   cannot start is a failure of `daemon`, and the use case is not run. The
//!   server is told to stop when the use case has returned, so the daemon ends
//!   on its signal as it did; the file is removed before the lock is dropped.
//! - The commands that are clients of the daemon ([`asks_daemon`]) reach it
//!   before anything is assembled and stop with [`CliError::NoDaemon`] when
//!   none answers: they never take a slot or a hold from the store in its
//!   place. `run`, `acquire`, `release`, `heartbeat` and `wait` open no store.
//! - `status` asks the daemon first, before anything is assembled; only when
//!   no daemon can be reached does it read the store itself (see the `client`
//!   module). That direct path is temporary: it goes once every command asks
//!   the daemon. A daemon that answers reports with its own settings (it is the
//!   caller of the use case), so the lanes, the waiting jobs and the keeps are
//!   the daemon's, and the settings it shows for its guard and health blocks are
//!   compared with its own: the line says `settings: the daemon's, the same as
//!   this call reads`. How the settings of the caller differ from the daemon's is
//!   what `config show --daemon` shows.
//! - `config show` without `--daemon` reads only the layers, so it neither
//!   creates the state directory nor opens the store. With `--daemon` it is
//!   assembled like any command that reads the store (the same `assemble`, which
//!   migrates the store as it does for them), because the record it shows is in
//!   the store.
//! - Settings are built in one function, [`settings_from`], for the settings of
//!   this call and for the settings of a daemon, built again from the input it
//!   recorded: the daemon's layer of the command line is empty because `lanectl
//!   daemon` takes no argument that is a setting (a test holds this), so it is
//!   not recorded and the record is rebuilt with an empty one. A record that
//!   cannot be built into settings keeps the error of the step that failed
//!   (`Unreadable`), and is never replaced by the settings of this call.
//! - What the census must keep out of ([`Environment::protection`]: the home
//!   from `HOME` on a platform that has such places) is read from the
//!   environment here and handed to the settings as a value; it is no layer and
//!   no part of the recorded input. The settings refuse a scan root in such a
//!   place, and the use case passes the same value to the walk.
//! - Whether a command is the daemon, which makes the places of the store
//!   private before it records anything, is decided in one place ([`purpose`]).
//! - The store's thread is shut down after the use case, whatever its result.
//!   A failure to close the store is a warning: the result was already
//!   recorded, and it must not hide what became of the work.
//!
//! # Errors
//!
//! Every failure is a [`CliError`]; see there for what each means.

use std::path::Path;
use std::sync::Arc;

use lanectl::app::ports::{
    CleanTools, Cleaner, Clock, ContainerEngine, DiskLedgerProbe, IdSource, Lanes,
    OutputClockReader, Probe, ProcessStopper, ProcessTable, ProgramFiles, Runner, Signals, Store,
    WorkspaceFinder, WorkspaceInspector, Worktrees,
};
use lanectl::app::settings::{PartialSettings, Settings, SettingsError, SourcedSettings};
use lanectl::app::{
    App, Boot, CancelSwitch, CleanCancel, CleanEnd, CleanRequest, Input, LogReport, Recorded,
    RunInput, RunRecord, ServiceMode, ServiceRequest, Unreadable, WorktreeRequest, config_show,
    service_install, service_status, service_uninstall,
};
use lanectl::domain::census::Protection;
use lanectl::domain::cleanup::{CleanScope, Urgency};
use lanectl::domain::history::LogLine;
use lanectl::domain::ids::{OwnerQuery, WorkspaceKey};
use lanectl::domain::job::Signal;
use lanectl::domain::queue::WaitLimit;
use lanectl::domain::watch::{Mark, ProgramSeen, Withheld};
use lanectl::domain::worktree::ProjectName;
use lanectl::infra::{
    AssembleError, Assembled, ConfigReadError, Environment, FsPrograms, InstanceLock,
    InstanceLockError, Locations, Placed, Purpose, assemble, assemble_client, into_daemon,
    layers_from_input, local_service, read_input,
};
use lanectl::infra::{daemon_addr, instance_lock};
use tokio::sync::watch;

use super::args::{Cli, Command, ConfigCommand, ServiceCommand};
use super::client::{self, Asked, Daemon, HttpLanes};
use super::desk::Desk;
use super::error::CliError;
use super::exit::{CliOutcome, DaemonConfig, DaemonOutcome};
use super::notices::{StderrNotices, say_text};
use super::server::{self, Life, ServeError, Served, StatusAnswer, StatusSource};
use super::trailer::{OwnerChoice, Trailer};

/// The use cases, shared by a command and, for `daemon`, its server.
type SharedApp<S, C, I, P, R, G, W, H, L, K, T> = Arc<App<S, C, I, P, R, G, W, H, L, K, T>>;

/// Runs the command `cli` asks for.
///
/// # Errors
///
/// [`CliError`] when the settings, the adapters or the use case fail.
pub async fn execute(cli: Cli, env: Environment) -> Result<(CliOutcome, Trailer), CliError> {
    let locations = Locations::resolve(&env)?;
    let input = read_input(&env, &locations).await?;
    let sourced = settings_from(&input, env.protection(), cli.settings_layer())?;
    if let Command::Config {
        action: ConfigCommand::Show {
            origin,
            daemon: false,
        },
    } = &cli.command
    {
        return Ok((
            CliOutcome::ConfigShow(config_show(&sourced, *origin)),
            Trailer::Nothing,
        ));
    }
    if let Command::Service { action } = cli.command {
        return Ok((service(&locations, &env, action).await?, Trailer::Nothing));
    }
    if matches!(cli.command, Command::Status)
        && let Asked::Answered(answer) = client::status(&locations.state_dir).await?
    {
        return Ok((CliOutcome::Status(Box::new(answer)), Trailer::Nothing));
    }
    let daemon = match asks_daemon(&cli.command) {
        Asks::Nothing => None,
        Asks::Only | Asks::Holds => Some(reached(&locations.state_dir).await?),
    };
    if let (Asks::Only, Some(daemon)) = (asks_daemon(&cli.command), &daemon) {
        // Everything this command needs is the daemon's: no store is opened.
        let ports = assemble_client(sourced.settings(), &locations)?;
        let lanes: Arc<dyn Lanes> = Arc::new(HttpLanes::new(daemon.clone()));
        let app = Arc::new(App::new(ports, sourced.clone()).through(lanes));
        let called = Called {
            sourced: &sourced,
            input: &input,
            placed: Placed::NotChecked,
            files: &FsPrograms,
            locations: &locations,
            env: &env,
            daemon: Some(daemon),
            lock: None,
            lost_holds: None,
        };
        return dispatch(&app, &called, cli.command).await;
    }
    let Assembled {
        ports,
        driver,
        files,
        placed,
    } = assemble(sourced.settings(), &locations, purpose(&cli.command)).await?;
    // `clean` and `worktrees` take their holds from the daemon.
    let lanes = daemon
        .as_ref()
        .map(|daemon| Arc::new(HttpLanes::new(daemon.clone())));
    let called = Called {
        sourced: &sourced,
        input: &input,
        placed,
        files: &files,
        locations: &locations,
        env: &env,
        daemon: daemon.as_ref(),
        lock: None,
        lost_holds: lanes.as_ref().map(|lanes| lanes.lost_holds()),
    };
    let result = if matches!(cli.command, Command::Daemon) {
        // The daemon keeps the line in its memory, read from the store once,
        // and only once it holds the instance lock: a daemon that is still
        // finishing may be writing the line until it lets the lock go.
        let state_dir = &locations.state_dir;
        let opened = locked_then(state_dir, || async {
            into_daemon(ports)
                .await
                .map_err(|error| CliError::from(AssembleError::Store(error)))
        })
        .await;
        match opened {
            Ok(Some((lock, ports))) => {
                // Shared, because the daemon's server answers from the same
                // `App` while the daemon runs.
                let app = Arc::new(App::new(ports, sourced.clone()));
                let held = std::sync::Mutex::new(Some(lock));
                let called = Called {
                    lock: Some(&held),
                    ..called
                };
                dispatch(&app, &called, cli.command).await
            }
            Ok(None) => Ok((
                CliOutcome::Daemon(DaemonOutcome::AlreadyRunning {
                    state_dir: state_dir.clone(),
                }),
                Trailer::Nothing,
            )),
            Err(error) => Err(error),
        }
    } else {
        let app = App::new(ports, sourced.clone());
        let app = match lanes {
            Some(lanes) => app.through(lanes),
            None => app,
        };
        dispatch(&Arc::new(app), &called, cli.command).await
    };
    if let Err(error) = driver.shutdown().await {
        tracing::warn!("the store could not be closed cleanly: {error}");
    }
    result
}

/// What a command asks of the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asks {
    /// Nothing: it reads or writes the store itself.
    Nothing,
    /// Everything: `run`, `acquire`, `release`, `heartbeat` and `wait`. They
    /// open no store.
    Only,
    /// Its holds: `clean` and `worktrees`, which do the rest on the store.
    Holds,
}

/// The one place that says which commands are clients of the daemon.
fn asks_daemon(command: &Command) -> Asks {
    match command {
        Command::Run(_)
        | Command::Acquire(_)
        | Command::Release(_)
        | Command::Heartbeat(_)
        | Command::Wait(_) => Asks::Only,
        Command::Clean(_) | Command::Worktrees(_) => Asks::Holds,
        Command::Status
        | Command::History(_)
        | Command::Log(_)
        | Command::Inbox(_)
        | Command::Daemon
        | Command::Keep(_)
        | Command::Unkeep(_)
        | Command::Service { .. }
        | Command::Config { .. } => Asks::Nothing,
    }
}

/// The daemon of `state_dir`, or the error that says how to start one.
async fn reached(state_dir: &Path) -> Result<Daemon, CliError> {
    client::reach(state_dir)
        .await?
        .ok_or_else(|| CliError::NoDaemon {
            state_dir: state_dir.to_path_buf(),
        })
}

/// What the places of the store are looked at for: the one decision of whether
/// a command is a daemon (which records what its settings were built from, and so
/// makes its places private first).
fn purpose(command: &Command) -> Purpose {
    match command {
        Command::Daemon => Purpose::Daemon,
        _ => Purpose::Other,
    }
}

/// Why settings could not be put together from an input: the step that failed,
/// as the error of that step.
#[derive(Debug, thiserror::Error)]
pub(super) enum BuildError {
    /// The settings file or the variables could not be read as layers.
    #[error(transparent)]
    Layers(#[from] ConfigReadError),
    /// The layers were refused.
    #[error(transparent)]
    Settings(#[from] SettingsError),
}

impl From<BuildError> for CliError {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::Layers(error) => Self::ConfigRead(error),
            BuildError::Settings(error) => Self::Settings(error),
        }
    }
}

impl From<BuildError> for Unreadable {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::Layers(error) => Self::Input(Box::new(error)),
            BuildError::Settings(error) => Self::Settings(error),
        }
    }
}

/// The settings that `input` and the command line's layer `args` make: the one
/// way settings are built, for the settings of this call and, from what the
/// daemon recorded, for the settings of the daemon.
///
/// The daemon has no argument that is a setting (`lanectl daemon` takes none, so
/// its [`Cli::settings_layer`] is empty), so what it recorded has no layer of
/// arguments and its settings are built with an empty one.
///
/// `protection` is what the census must keep out of on this machine, which the
/// environment of this process says ([`Environment::protection`]): it is not a
/// setting and is not in the input, so a record is checked against the places of
/// the machine that reads it.
fn settings_from(
    input: &RunInput,
    protection: Protection,
    args: PartialSettings,
) -> Result<SourcedSettings, BuildError> {
    let layers = layers_from_input(input)?;
    Ok(Settings::layered_with(
        protection,
        layers.file,
        layers.env,
        args,
    )?)
}

/// What the daemon recorded of itself (`run`, from [`App::daemon_run`] or
/// [`App::running_daemon_run`]), with its settings built again from the input
/// it recorded; `Recorded::None` when there is no record.
fn recorded(record: Option<RunRecord>, protection: &Protection) -> Recorded {
    let Some(RunRecord { run, input }) = record else {
        return Recorded::None;
    };
    let run = Box::new(run);
    match &input {
        Input::Withheld(reason) => {
            let reason = *reason;
            Recorded::Withheld { run, reason }
        }
        // The daemon's layer of the command line is empty (see `settings_from`).
        Input::Recorded(input) => {
            let built = settings_from(input, protection.clone(), PartialSettings::default());
            match built {
                Ok(sourced) => Recorded::Read {
                    run,
                    sourced: Box::new(sourced),
                },
                Err(error) => Recorded::Unreadable {
                    run,
                    why: error.into(),
                },
            }
        }
    }
}

/// What `daemon` starts with: this program and its version, and what the
/// settings were built from, or why that is not recorded.
///
/// A daemon does not depend on being able to say what it runs: when its own
/// file cannot be named, a line in the log says so and it starts all the same,
/// recording the path as far as it is known (the first word of its command line)
/// with a mark that says the file could not be looked at.
pub(super) async fn boot<F: ProgramFiles>(input: &RunInput, placed: Placed, files: &F) -> Boot {
    let program = match files.here().await {
        Ok(program) => program,
        Err(error) => {
            tracing::warn!(%error, "the daemon could not name its own program file");
            ProgramSeen {
                shown: std::env::args().next().unwrap_or_default(),
                mark: Mark::Unread,
            }
        }
    };
    let input = match placed {
        Placed::Private => Input::Recorded(input.clone()),
        Placed::Withheld(reason) => Input::Withheld(reason),
        // Not a result a daemon's `assemble` gives. A place that was not looked
        // at is not known to be private, so nothing is recorded into it.
        Placed::NotChecked => Input::Withheld(Withheld::CouldNotTighten),
    };
    Boot {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        program,
        input,
    }
}

/// `config show --daemon`: the settings the running daemon was started with,
/// or why they are not shown. A daemon that has stopped has no record to show
/// (as in `status`).
async fn show_daemon_config<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    protection: &Protection,
    origin: bool,
) -> Result<CliOutcome, CliError>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
{
    let shown = match recorded(app.running_daemon_run().await?, protection) {
        Recorded::None => DaemonConfig::NoRecord,
        Recorded::Withheld { reason, .. } => DaemonConfig::Withheld(reason),
        Recorded::Unreadable { why, .. } => DaemonConfig::Unreadable(why),
        Recorded::Read { sourced, .. } => DaemonConfig::Lines(config_show(&sourced, origin)),
    };
    Ok(CliOutcome::ConfigShowDaemon(shown))
}

/// What `GET /status` of the daemon's server calls: what `status` runs when no
/// daemon answers it, here run by the daemon, with the daemon's settings and
/// record.
fn status_source<S, C, I, P, R, G, W, H, L, K, T, F>(
    app: &SharedApp<S, C, I, P, R, G, W, H, L, K, T>,
    files: &F,
    protection: Protection,
) -> StatusSource
where
    S: Store + 'static,
    C: Clock + 'static,
    I: 'static,
    P: ProcessTable + 'static,
    R: 'static,
    G: 'static,
    W: 'static,
    H: 'static,
    L: 'static,
    K: 'static,
    T: 'static,
    F: ProgramFiles + Clone + 'static,
    App<S, C, I, P, R, G, W, H, L, K, T>: Send + Sync,
{
    let app = Arc::clone(app);
    let files = files.clone();
    Arc::new(move || -> StatusAnswer {
        let app = Arc::clone(&app);
        let files = files.clone();
        let protection = protection.clone();
        Box::pin(async move {
            let recorded = recorded(app.daemon_run().await?, &protection);
            app.status(recorded, &files).await
        })
    })
}

/// Runs the daemon while holding the lock of the state directory, with its
/// server beside it. The lock is `held` when the entry took it before it read
/// the line (see [`locked_then`]); otherwise it is taken here. A lock that
/// another daemon holds is an outcome, not a failure: nothing is started. A
/// server that cannot be bound, or whose address cannot be written, is a
/// failure, and the daemon is not started.
async fn run_daemon<S, C, I, P, R, G, W, H, L, K, T>(
    app: &SharedApp<S, C, I, P, R, G, W, H, L, K, T>,
    state_dir: &Path,
    held: Option<InstanceLock>,
    status: StatusSource,
    boot: Boot,
) -> Result<DaemonOutcome, CliError>
where
    S: Store + 'static,
    C: Clock + 'static,
    I: IdSource + 'static,
    P: ProcessTable + 'static,
    R: Runner + 'static,
    G: Signals + 'static,
    W: WorkspaceInspector + WorkspaceFinder + 'static,
    H: Probe + DiskLedgerProbe + 'static,
    L: Cleaner + OutputClockReader + CleanTools + ContainerEngine + 'static,
    K: ProcessStopper + 'static,
    T: Worktrees + 'static,
    App<S, C, I, P, R, G, W, H, L, K, T>: Send + Sync,
{
    let lock = match held {
        Some(lock) => lock,
        None => match instance_lock::acquire(state_dir).await {
            Ok(lock) => lock,
            Err(InstanceLockError::AlreadyRunning { .. }) => {
                return Ok(DaemonOutcome::AlreadyRunning {
                    state_dir: state_dir.to_path_buf(),
                });
            }
            Err(error) => return Err(error.into()),
        },
    };
    let bound = server::bind(app.settings().daemon().listen()).await?;
    daemon_addr::write(state_dir, bound.addr())
        .await
        .map_err(ServeError::Addr)?;
    let (stopping, life_stopping) = tokio::sync::watch::channel(false);
    let desk: Arc<dyn Desk> = Arc::clone(app) as Arc<dyn Desk>;
    let served = Served::new(
        status,
        desk,
        Life {
            grace: server::RETURN_GRACE,
            ping: server::PING,
            stopping: life_stopping,
        },
    );
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = server::serve(bound, server::router(served.clone()), async move {
        // A sender dropped without a word stops the server as well.
        let _ = stopped.await;
    });
    let unclaimed = server::end_unclaimed(served);
    let daemon = async {
        let ended = app.daemon(boot).await;
        // The streams end first, ending nothing (their leases and holds stay
        // for the next daemon), so the server can stop.
        stopping.send_replace(true);
        // The server may have ended on its own; then nobody is told.
        let _ = stop.send(());
        ended
    };
    let (ended, served, ()) = tokio::join!(daemon, serving, unclaimed);
    if let Err(error) = served {
        tracing::warn!(%error, "the daemon's server failed while it ran");
    }
    if let Err(error) = daemon_addr::remove(state_dir).await {
        tracing::warn!(%error, "the address of the daemon's server could not be removed");
    }
    drop(lock);
    Ok(DaemonOutcome::Ended(ended?))
}

/// What the service commands need to know of this process: the program the
/// service is to run, and the places and variables it is given.
///
/// The paths are made absolute against the working directory first: a service
/// manager starts the daemon in a directory of its own, so a relative
/// `LANECTL_STATE_DIR` or `LANECTL_CONFIG`, or a `lanectl` started by a relative
/// path, would name another place there.
///
/// `program` is the path of the running `lanectl`, as the process reports it.
pub(super) fn service_request(
    program: std::path::PathBuf,
    locations: &Locations,
    env: &Environment,
) -> Result<ServiceRequest, CliError> {
    let mut places = locations.clone();
    places.state_dir = made_absolute(places.state_dir);
    places.config_file.path = made_absolute(places.config_file.path);
    Ok(ServiceRequest {
        program: made_absolute(program),
        state_dir: places.state_dir.clone(),
        environment: places.service_environment(env),
    })
}

/// `path` made absolute against the working directory, or as it is when that
/// cannot be done (the spec then says the path is not absolute).
fn made_absolute(path: std::path::PathBuf) -> std::path::PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

/// The path of the running `lanectl`.
fn running_program() -> Result<std::path::PathBuf, CliError> {
    std::env::current_exe().map_err(CliError::Program)
}

/// The mode a `--print` flag asks for.
fn service_mode(print: bool) -> ServiceMode {
    if print {
        ServiceMode::Print
    } else {
        ServiceMode::Apply
    }
}

/// Runs a `service` command over the service manager of the platform, which is
/// the only port it builds: no state directory is made and no store is opened.
async fn service(
    locations: &Locations,
    env: &Environment,
    action: ServiceCommand,
) -> Result<CliOutcome, CliError> {
    let manager = local_service(env);
    Ok(match action {
        ServiceCommand::Install(args) => {
            let request = service_request(running_program()?, locations, env)?;
            let mode = service_mode(args.print);
            CliOutcome::ServiceInstall(service_install(&manager, &request, mode).await?)
        }
        ServiceCommand::Uninstall(args) => CliOutcome::ServiceUninstall(
            service_uninstall(&manager, service_mode(args.print)).await?,
        ),
        ServiceCommand::Status => {
            let request = service_request(running_program()?, locations, env)?;
            CliOutcome::ServiceStatus(service_status(&manager, &request).await?)
        }
    })
}

/// Runs `clean` over every workspace, and cancels it on the first signal
/// (SIGINT, SIGTERM or SIGHUP): the cleaning then closes by itself, as the
/// use case says (the directory being removed is finished or the tool is asked
/// to end, the hold is released, and no workspace after it is started), and the
/// command ends as a run that a signal ended does. A later signal is not acted
/// on while the cleaning closes: it is kept by the signal adapter and nothing
/// more.
///
/// It is cancelled the same way when the daemon's hold on the places it
/// removes is lost (`lost`, the daemon stopped): the command then fails with
/// [`CliError::HoldLost`], whatever the cleaning says.
async fn clean_until_signalled<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    dry_run: bool,
    lost: Option<watch::Receiver<Vec<WorkspaceKey>>>,
) -> Result<CliOutcome, CliError>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    G: Signals,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe + DiskLedgerProbe,
    L: Cleaner + OutputClockReader + CleanTools + ContainerEngine,
{
    let (switch, cancel) = CleanCancel::new();
    let clean = app.clean(CleanRequest {
        scope: CleanScope::All,
        dry_run,
        cancel,
        urgency: Urgency::Routine,
    });
    let (done, stopped) = close_when_stopped(clean, &switch, &app.ports().signals, lost).await;
    let report = stopped.held(done?)?;
    let signalled = stopped.signal;
    Ok(match (report.end, signalled) {
        (CleanEnd::Cancelled, Some(signal)) => CliOutcome::CleanCancelled { report, signal },
        (CleanEnd::Cancelled | CleanEnd::Finished, _) => CliOutcome::Clean(report),
    })
}

/// Runs `worktrees`, and cancels it on the first signal (SIGINT, SIGTERM or
/// SIGHUP): the worktree being removed is finished (git's child leads a
/// process group of its own, so a Ctrl-C at the terminal does not reach it),
/// every hold is released and no worktree after it is started; the command
/// then ends as a run that a signal ended does. A later signal is not acted on
/// while it closes. A lost hold cancels it too, as for `clean`.
async fn worktrees_until_signalled<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    project: Option<ProjectName>,
    dry_run: bool,
    lost: Option<watch::Receiver<Vec<WorkspaceKey>>>,
) -> Result<CliOutcome, CliError>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    G: Signals,
    W: WorkspaceInspector,
    T: Worktrees,
{
    let (switch, cancel) = CleanCancel::new();
    let run = app.remove_worktrees(WorktreeRequest {
        project,
        dry_run,
        cancel,
    });
    let (done, stopped) = close_when_stopped(run, &switch, &app.ports().signals, lost).await;
    let report = stopped.held(done?)?;
    let signalled = stopped.signal;
    Ok(match (report.end, signalled) {
        (CleanEnd::Cancelled, Some(signal)) => CliOutcome::WorktreesCancelled { report, signal },
        (CleanEnd::Cancelled | CleanEnd::Finished, _) => CliOutcome::Worktrees(report),
    })
}

/// What stopped a removal before its own end.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Stopped {
    /// The first signal received, if any.
    pub(super) signal: Option<Signal>,
    /// The places whose hold the daemon lost; empty when none was.
    pub(super) lost: Vec<WorkspaceKey>,
}

impl Stopped {
    /// What the removal ended with, when it kept its holds to the end.
    ///
    /// # Errors
    ///
    /// [`CliError::HoldLost`] naming the places, when a hold was lost.
    pub(super) fn held<O>(&self, done: O) -> Result<O, CliError> {
        if self.lost.is_empty() {
            Ok(done)
        } else {
            Err(CliError::HoldLost {
                left: self.lost.iter().map(ToString::to_string).collect(),
            })
        }
    }
}

/// Waits for `work` to end. On the first signal, and when the daemon's hold on
/// the places it removes is lost (`lost` is told their keys), it raises
/// `switch`: the work then closes by itself (what is being removed is finished
/// and nothing after it is started), and this goes on waiting for it.
pub(super) async fn close_when_stopped<O>(
    work: impl Future<Output = O>,
    switch: &CancelSwitch,
    signals: &impl Signals,
    mut lost: Option<watch::Receiver<Vec<WorkspaceKey>>>,
) -> (O, Stopped) {
    tokio::pin!(work);
    let mut stopped = Stopped::default();
    loop {
        tokio::select! {
            biased;
            done = &mut work => {
                // Every hold lost by the end, not only the first that was told.
                if let Some(lost) = &lost && !stopped.lost.is_empty() {
                    stopped.lost = lost.borrow().clone();
                }
                return (done, stopped);
            }
            signal = signals.next(), if stopped.signal.is_none() => {
                switch.raise();
                stopped.signal = Some(signal);
            }
            told = first_lost(&mut lost), if stopped.lost.is_empty() => {
                switch.raise();
                stopped.lost = told;
            }
        }
    }
}

/// The places of the first holds that are lost; never resolves when none is,
/// or when nothing tells it.
async fn first_lost(lost: &mut Option<watch::Receiver<Vec<WorkspaceKey>>>) -> Vec<WorkspaceKey> {
    if let Some(lost) = lost
        && let Ok(places) = lost.wait_for(|places| !places.is_empty()).await
    {
        return places.clone();
    }
    std::future::pending().await
}

/// What the entry read and made before the use case, which a command may need.
struct Called<'a, F> {
    /// The settings of this call, with their layers.
    sourced: &'a SourcedSettings,
    /// What the settings were built from.
    input: &'a RunInput,
    /// Whether the places of the store are private (for a daemon).
    placed: Placed,
    /// The program files.
    files: &'a F,
    /// The places of the settings file and of the state directory.
    locations: &'a Locations,
    /// The environment of this process.
    env: &'a Environment,
    /// The daemon, for a command that asks it ([`asks_daemon`]).
    daemon: Option<&'a Daemon>,
    /// For `daemon`: the instance lock it took before it read the line, for
    /// [`run_daemon`] to hold while it runs.
    lock: Option<&'a std::sync::Mutex<Option<InstanceLock>>>,
    /// For `clean` and `worktrees`: the places whose hold the daemon lost
    /// ([`HttpLanes::lost_holds`]).
    lost_holds: Option<watch::Receiver<Vec<WorkspaceKey>>>,
}

/// Takes the instance lock of `state_dir` and, only then, runs `open` (the
/// daemon's read of the line into its memory). `None`, with `open` never run,
/// when another daemon holds the lock.
///
/// # Errors
///
/// [`CliError`] when the lock cannot be taken for another reason, or when
/// `open` fails.
pub(super) async fn locked_then<O, Fut>(
    state_dir: &Path,
    open: impl FnOnce() -> Fut,
) -> Result<Option<(InstanceLock, O)>, CliError>
where
    Fut: std::future::Future<Output = Result<O, CliError>>,
{
    let lock = match instance_lock::acquire(state_dir).await {
        Ok(lock) => lock,
        Err(InstanceLockError::AlreadyRunning { .. }) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let opened = open().await?;
    Ok(Some((lock, opened)))
}

impl<F> Called<'_, F> {
    /// The daemon this command asks. Only a command that [`asks_daemon`] has
    /// one, and `execute` stops before such a command when none answers.
    fn daemon(&self) -> Result<&Daemon, CliError> {
        self.daemon.ok_or_else(|| CliError::NoDaemon {
            state_dir: self.locations.state_dir.clone(),
        })
    }
}

/// Whether a command named its owner, which is what the last line about unread
/// notes is for. The one place that says which commands have one: `run`,
/// `acquire`, `wait --owner`, `keep` and `unkeep`. Each is read from the
/// `Option` of its own `--owner` argument and not from the form of the name.
fn owner_choice(command: &Command) -> OwnerChoice {
    match command {
        Command::Run(args) => OwnerChoice::of(args.owner.as_ref().map(OwnerQuery::from)),
        Command::Acquire(args) => OwnerChoice::of(Some(OwnerQuery::from(&args.owner))),
        Command::Wait(args) => OwnerChoice::of(args.watched.owner.clone()),
        Command::Keep(args) => OwnerChoice::of(args.owner.as_ref().map(OwnerQuery::from)),
        Command::Unkeep(args) => OwnerChoice::of(args.owner.clone()),
        Command::Release(_)
        | Command::Heartbeat(_)
        | Command::Status
        | Command::History(_)
        | Command::Log(_)
        | Command::Inbox(_)
        | Command::Daemon
        | Command::Clean(_)
        | Command::Worktrees(_)
        | Command::Service { .. }
        | Command::Config { .. } => OwnerChoice::Default,
    }
}

/// Runs the command, and reads how many notes its owner has not read, before
/// the store is closed. The count is a value of its own, never a part of the
/// outcome: see [`Trailer`].
async fn dispatch<S, C, I, P, R, G, W, H, L, K, T, F>(
    app: &SharedApp<S, C, I, P, R, G, W, H, L, K, T>,
    called: &Called<'_, F>,
    command: Command,
) -> Result<(CliOutcome, Trailer), CliError>
where
    F: ProgramFiles + Clone + 'static,
    S: Store + 'static,
    C: Clock + 'static,
    I: IdSource + 'static,
    P: ProcessTable + 'static,
    R: Runner + 'static,
    G: Signals + 'static,
    W: WorkspaceInspector + WorkspaceFinder + 'static,
    H: Probe + DiskLedgerProbe + 'static,
    L: Cleaner + OutputClockReader + CleanTools + ContainerEngine + 'static,
    K: ProcessStopper + 'static,
    T: Worktrees + 'static,
    App<S, C, I, P, R, G, W, H, L, K, T>: Send + Sync,
{
    let choice = owner_choice(&command);
    let outcome = run_command(app, called, command).await?;
    let trailer = match called.daemon {
        Some(daemon) => Trailer::asked(daemon, choice).await,
        None => Trailer::of(&**app, choice).await,
    };
    Ok((outcome, trailer))
}

/// `app` is shared because `daemon` hands it to its server too; every other
/// command uses it as it is.
async fn run_command<S, C, I, P, R, G, W, H, L, K, T, F>(
    app: &SharedApp<S, C, I, P, R, G, W, H, L, K, T>,
    called: &Called<'_, F>,
    command: Command,
) -> Result<CliOutcome, CliError>
where
    F: ProgramFiles + Clone + 'static,
    S: Store + 'static,
    C: Clock + 'static,
    I: IdSource + 'static,
    P: ProcessTable + 'static,
    R: Runner + 'static,
    G: Signals + 'static,
    W: WorkspaceInspector + WorkspaceFinder + 'static,
    H: Probe + DiskLedgerProbe + 'static,
    L: Cleaner + OutputClockReader + CleanTools + ContainerEngine + 'static,
    K: ProcessStopper + 'static,
    T: Worktrees + 'static,
    App<S, C, I, P, R, G, W, H, L, K, T>: Send + Sync,
{
    Ok(match command {
        Command::Run(args) => {
            let request = args.into_request(std::process::id())?;
            CliOutcome::Run(app.run_with(request, &StderrNotices).await?)
        }
        Command::Acquire(args) => {
            let request = args.into_request()?;
            CliOutcome::Acquire(app.acquire_with(request, &StderrNotices).await?)
        }
        Command::Release(args) => {
            CliOutcome::Shown(client::release(called.daemon()?, args.lease, args.result).await?)
        }
        Command::Heartbeat(args) => {
            CliOutcome::Shown(client::heartbeat(called.daemon()?, args.lease).await?)
        }
        Command::Status => {
            let recorded = recorded(app.daemon_run().await?, &called.env.protection());
            CliOutcome::status(&app.status(recorded, called.files).await?)
        }
        Command::History(args) => {
            CliOutcome::History(app.history(args.into_request(made_absolute)).await?)
        }
        Command::Log(args) => match args.watch_seq {
            Some(seq) => match app.log_watch_event(seq).await? {
                Some(line) => CliOutcome::Log(LogReport {
                    lines: vec![LogLine::Watch(line)],
                }),
                None => CliOutcome::NoSuchWatchEvent(seq),
            },
            None => CliOutcome::Log(app.log(args.into_request()).await?),
        },
        Command::Inbox(args) => CliOutcome::Inbox(app.inbox(args.into_request()).await?),
        Command::Wait(args) => {
            let mut request = args.into_request()?;
            // The limit is this command's, as `run` and `acquire` make theirs:
            // the daemon's own setting is not the one this command was given.
            request
                .wait_timeout
                .get_or_insert(WaitLimit::Within(app.settings().timing().wait_timeout()));
            let signals = &app.ports().signals;
            CliOutcome::Shown(client::wait(called.daemon()?, &request, say_text, signals).await?)
        }
        Command::Daemon => {
            let boot = boot(called.input, called.placed, called.files).await;
            // The lock the entry took before it read the line (`locked_then`).
            let status = status_source(app, called.files, called.env.protection());
            let state_dir = &called.locations.state_dir;
            let lock = called
                .lock
                .and_then(|held| held.lock().ok().and_then(|mut slot| slot.take()));
            CliOutcome::Daemon(run_daemon(app, state_dir, lock, status, boot).await?)
        }
        Command::Clean(args) => {
            clean_until_signalled(&**app, args.dry_run, called.lost_holds.clone()).await?
        }
        Command::Worktrees(args) => {
            worktrees_until_signalled(
                &**app,
                args.project,
                args.dry_run,
                called.lost_holds.clone(),
            )
            .await?
        }
        Command::Keep(args) => {
            let request = args.into_request(made_absolute)?;
            CliOutcome::Keep(app.keep(request).await?)
        }
        Command::Unkeep(args) => {
            let request = args.into_request(made_absolute)?;
            CliOutcome::Unkeep(app.unkeep(request).await?)
        }
        Command::Service { action } => service(called.locations, called.env, action).await?,
        Command::Config {
            action: ConfigCommand::Show { origin, daemon },
        } => {
            if daemon {
                show_daemon_config(&**app, &called.env.protection(), origin).await?
            } else {
                CliOutcome::ConfigShow(config_show(called.sourced, origin))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;

    fn choice(argv: &[&str]) -> OwnerChoice {
        let cli =
            Cli::try_parse_from(std::iter::once("lanectl").chain(argv.iter().copied())).unwrap();
        owner_choice(&cli.command)
    }

    fn named(name: &str) -> OwnerChoice {
        OwnerChoice::Named(OwnerQuery::new(name).unwrap())
    }

    #[test]
    fn a_command_that_names_its_owner_is_named_whatever_the_form_of_the_name() {
        assert_eq!(
            choice(&["run", "--owner", "agent-a", "--", "true"]),
            named("agent-a")
        );
        assert_eq!(
            choice(&["acquire", "--owner", "agent-a", "--pid", "5", "work"]),
            named("agent-a")
        );
        assert_eq!(choice(&["wait", "--owner", "agent-a"]), named("agent-a"));
        assert_eq!(
            choice(&["keep", "/abs/path", "--owner", "agent-a"]),
            named("agent-a")
        );
        assert_eq!(
            choice(&["unkeep", "/abs/path", "--owner", "agent-a"]),
            named("agent-a")
        );
        // The form of the name is not looked at: this one was written.
        assert_eq!(choice(&["wait", "--owner", "run-4242"]), named("run-4242"));
        assert_eq!(
            choice(&["unkeep", "/abs/path", "--owner", "run-4242"]),
            named("run-4242")
        );
    }

    #[test]
    fn a_command_that_names_no_owner_is_the_default_and_so_is_every_other_command() {
        for argv in [
            &["run", "--", "true"][..],
            &["keep", "/abs/path"],
            &["unkeep", "/abs/path"],
            &["wait", "--job", "00000000-0000-0000-0000-000000000001"],
            &["release", "--lease", "00000000-0000-0000-0000-000000000001"],
            &["status"],
            &["history", "--owner", "agent-a"],
            &["inbox", "--owner", "agent-a"],
            &["log"],
            &["clean"],
            &["worktrees"],
        ] {
            assert_eq!(choice(argv), OwnerChoice::Default, "{argv:?}");
        }
    }
}
