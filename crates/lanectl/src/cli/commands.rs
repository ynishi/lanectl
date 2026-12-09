//! Running one parsed command: read the settings, assemble, call one use case.
//!
//! ```text
//!   Cli ── Environment::from_process ── Locations::resolve ── read_input (the settings file's text, the LANECTL_* variables)
//!       ── settings_from(input, env.protection(), the command line's layer)   the one way settings are built
//!             = layers_from_input ── Settings::layered_with(protection, file, env, the command line's layer)
//!       ── config show (without --daemon)? ───────────────────> ConfigShow
//!       ── config show --daemon? ── client::reach ── none ──> ConfigShowDaemon(NoRecord)   (no store)
//!                                                └─ a daemon ── client::config ──> Shown
//!       ── service? ── local_service(env) ── one service function ──> CliOutcome   (no store)
//!       ── status? ── client::status(state dir) ── the daemon answered ──> Status(its StatusDto)   (no store)
//!                                              └─ no daemon ──> CliError::NoDaemon (exit 125)
//!       ── asks_daemon (run, acquire, release, heartbeat, wait, clean, worktrees, history, log, inbox,
//!          keep, unkeep) ── client::reach(state dir) ── none ──> CliError::NoDaemon (exit 125)
//!             assemble_client (no store) ── App::new(..).through(HttpLanes) ── one use case, or one
//!             client function (release, heartbeat, wait, clean, worktrees, history, log, inbox, keep,
//!             unkeep ──> Shown, what the daemon rendered)
//!       ── daemon, the one command that opens the store:
//!             assemble ── App::new (shared: Arc) ── the use case ── driver.shutdown ──> CliOutcome
//!
//!   daemon:  assemble (the places of the store are made private) ── into_daemon (the line in
//!            memory, read from the store once) ── Boot { version, program, input }
//!            ── instance lock of the state dir ──┬─ held by another ──> AlreadyRunning
//!                                                └─ taken ── server::bind(daemon.listen) ── daemon_addr::write
//!                                                   ── join!(App::daemon(boot) then stopping = true and stop the server,
//!                                                            server::serve(router(Served { status_source, the App as Desk })),
//!                                                            server::end_unclaimed)
//!                                                   ── daemon_addr::remove ── lock dropped ──> Ended
//!   status:  inside the daemon for GET /status:
//!            App::daemon_run ── settings_from(the recorded input, protection, no layer of arguments) ──> Recorded
//!            ── App::status(recorded, the program files) ── StatusDto::from
//!   config show --daemon, inside the daemon for POST /config: the same Recorded ──> the daemon's
//!            settings as lines, or why there are none
//!   clean, worktrees: the daemon runs App::clean (every workspace) / App::remove_worktrees with its
//!            own settings; `--dry-run` only narrows the mode; the first signal of the command is
//!            told to the daemon, which raises the cancel (the removal closes by itself), and the
//!            command ends with the code of a signalled run
//!   keep, unkeep, history --workspace: the directory made absolute against the working directory
//!            (as `service` does for its paths), then asked of the daemon
//!   trailer: `dispatch` runs the command, then, for a command that named its owner (`run`, `acquire`,
//!            `wait --owner`, `keep`, `unkeep`: `owner_choice`), asks the daemon (POST /unread); the
//!            answer is a Trailer, returned beside the CliOutcome and never inside it
//!   log --watch-seq: a place with no event is CliOutcome::NoSuchWatchEvent (exit 1, as `wait` has
//!            for a job that is not there), rendered by the daemon
//!   service: ServiceRequest { the running executable, the state directory, the variables the
//!            service is given } ── service_install | service_uninstall | service_status
//!            over the service manager alone (`--print` is ServiceMode::Print: the plan is
//!            returned and nothing is done)
//! ```
//!
//! # Invariants
//!
//! - What a command says about the notes of its owner is a [`Trailer`] that
//!   [`execute`] returns beside the outcome. It is asked of the daemon in
//!   `dispatch`, and a count that cannot be read is no trailer and a warning.
//!   The exit code and the JSON are made from the outcome alone.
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
//!   none answers: they never read or write the store in its place, and open
//!   none. Only `daemon` opens the store.
//! - `status` asks the daemon, before anything is assembled, and stops with
//!   [`CliError::NoDaemon`] when none can be reached; it never reads the store
//!   itself. The daemon reports with its own settings (it is the caller of the
//!   use case), so the lanes, the waiting jobs, the keeps and the guard and
//!   health blocks are the daemon's. How the settings of the caller differ from
//!   the daemon's is what `config show --daemon` beside `config show` shows.
//! - `config show` without `--daemon` reads only the layers, so it neither
//!   creates the state directory nor opens the store. With `--daemon` it asks
//!   the daemon, which holds the record it shows; with no daemon to ask there is
//!   no running daemon, so there is no record of one, and the store is not
//!   opened to find that out.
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
//! - The daemon, the one command that opens the store, makes its places
//!   private before it records anything ([`assemble`]).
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
    App, Boot, Input, Recorded, RunInput, RunRecord, ServiceMode, ServiceRequest, StatusError,
    Unreadable, config_show, service_install, service_status, service_uninstall,
};
use lanectl::domain::census::Protection;
use lanectl::domain::ids::OwnerQuery;
use lanectl::domain::queue::WaitLimit;
use lanectl::domain::watch::{Mark, ProgramSeen, Withheld};
use lanectl::infra::{
    AssembleError, Assembled, ConfigReadError, Environment, FsPrograms, InstanceLock,
    InstanceLockError, Locations, Placed, assemble, assemble_client, into_daemon,
    layers_from_input, local_service, read_input,
};
use lanectl::infra::{daemon_addr, instance_lock};

use super::args::{Cli, Command, ConfigCommand, ServiceCommand};
use super::client::{self, Asked, Daemon, HttpLanes};
use super::desk::Desk;
use super::error::CliError;
use super::exit::{CliOutcome, DaemonConfig, DaemonOutcome};
use super::notices::{StderrNotices, say_text};
use super::server::{
    self, ConfigAnswer, ConfigSource, Life, ServeError, Served, StatusAnswer, StatusSource,
};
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
        action: ConfigCommand::Show { origin, daemon },
    } = &cli.command
    {
        let shown = config_shown(&sourced, &locations.state_dir, *origin, *daemon).await?;
        return Ok((shown, Trailer::Nothing));
    }
    if let Command::Service { action } = cli.command {
        return Ok((service(&locations, &env, action).await?, Trailer::Nothing));
    }
    if matches!(cli.command, Command::Status) {
        let shown = status_asked(&locations.state_dir).await?;
        return Ok((shown, Trailer::Nothing));
    }
    if asks_daemon(&cli.command) {
        // Everything this command needs is the daemon's: no store is opened.
        let daemon = reached(&locations.state_dir).await?;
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
            daemon: Some(&daemon),
            lock: None,
        };
        return dispatch(&app, &called, cli.command).await;
    }
    // Only `daemon` is left: the one command that opens the store. Its places
    // are made private before it records anything.
    let Assembled {
        ports,
        driver,
        files,
        placed,
    } = assemble(sourced.settings(), &locations).await?;
    let called = Called {
        sourced: &sourced,
        input: &input,
        placed,
        files: &files,
        locations: &locations,
        env: &env,
        daemon: None,
        lock: None,
    };
    // The daemon keeps the line in its memory, read from the store once, and
    // only once it holds the instance lock: a daemon that is still finishing
    // may be writing the line until it lets the lock go.
    let state_dir = &locations.state_dir;
    let opened = locked_then(state_dir, || async {
        into_daemon(ports)
            .await
            .map_err(|error| CliError::from(AssembleError::Store(error)))
    })
    .await;
    let result = match opened {
        Ok(Some((lock, ports))) => {
            // Shared, because the daemon's server answers from the same `App`
            // while the daemon runs.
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
    };
    if let Err(error) = driver.shutdown().await {
        tracing::warn!("the store could not be closed cleanly: {error}");
    }
    result
}

/// The one place that says which commands are clients of the daemon: every
/// command that reads or writes what the daemon keeps. They open no store.
/// `status` asks the daemon too, with `GET /status` alone
/// ([`status_asked`]); `config show --daemon` asks it when there is one.
/// `daemon` is the daemon, and `service` and `config` need nothing it keeps.
fn asks_daemon(command: &Command) -> bool {
    match command {
        Command::Run(_)
        | Command::Acquire(_)
        | Command::Release(_)
        | Command::Heartbeat(_)
        | Command::Wait(_)
        | Command::Clean(_)
        | Command::Worktrees(_)
        | Command::History(_)
        | Command::Log(_)
        | Command::Inbox(_)
        | Command::Keep(_)
        | Command::Unkeep(_) => true,
        Command::Status | Command::Daemon | Command::Service { .. } | Command::Config { .. } => {
            false
        }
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

/// What `status` shows, asked of the daemon of `state_dir` (`GET /status`),
/// or the error that says how to start one: the store is never read in its
/// place.
async fn status_asked(state_dir: &Path) -> Result<CliOutcome, CliError> {
    match client::status(state_dir).await? {
        Asked::Answered(answer) => Ok(CliOutcome::Status(Box::new(answer))),
        Asked::NoDaemon => Err(CliError::NoDaemon {
            state_dir: state_dir.to_path_buf(),
        }),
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

/// What `config show` shows: the settings of this call, or, with `--daemon`,
/// what the daemon answers. With no daemon to ask there is no record of a
/// running daemon to show (as in `status`), and no store is opened.
async fn config_shown(
    sourced: &SourcedSettings,
    state_dir: &Path,
    origin: bool,
    daemon: bool,
) -> Result<CliOutcome, CliError> {
    if !daemon {
        return Ok(CliOutcome::ConfigShow(config_show(sourced, origin)));
    }
    Ok(match client::reach(state_dir).await? {
        None => CliOutcome::ConfigShowDaemon(DaemonConfig::NoRecord),
        Some(daemon) => CliOutcome::Shown(client::config(&daemon, origin).await?),
    })
}

/// `config show --daemon`, run by the daemon: the settings the running daemon
/// was started with, or why they are not shown.
async fn daemon_config<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    protection: &Protection,
    origin: bool,
) -> Result<DaemonConfig, StatusError>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
{
    let run = app.running_daemon_run().await?;
    Ok(match recorded(run, protection) {
        Recorded::None => DaemonConfig::NoRecord,
        Recorded::Withheld { reason, .. } => DaemonConfig::Withheld(reason),
        Recorded::Unreadable { why, .. } => DaemonConfig::Unreadable(why),
        Recorded::Read { sourced, .. } => DaemonConfig::Lines(config_show(&sourced, origin)),
    })
}

/// What `POST /config` of the daemon's server calls: [`daemon_config`], with
/// the daemon's record.
fn config_source<S, C, I, P, R, G, W, H, L, K, T>(
    app: &SharedApp<S, C, I, P, R, G, W, H, L, K, T>,
    protection: Protection,
) -> ConfigSource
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
    App<S, C, I, P, R, G, W, H, L, K, T>: Send + Sync,
{
    let app = Arc::clone(app);
    Arc::new(move |origin| -> ConfigAnswer {
        let app = Arc::clone(&app);
        let protection = protection.clone();
        Box::pin(async move { daemon_config(&app, &protection, origin).await })
    })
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
    config: ConfigSource,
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
        config,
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
    let removals = served.clone();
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
    // A removal whose client hung up keeps no connection open for the server
    // to wait on: it is cancelled by the stop and closes by itself, and the
    // store stays open until it has.
    removals.removals_closed().await;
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

/// Runs the command, and asks the daemon how many notes its owner has not
/// read. The count is a value of its own, never a part of the outcome: see
/// [`Trailer`].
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
    // Only a client of the daemon names an owner (`owner_choice`): `status` and
    // `daemon`, which open the store, name none.
    let trailer = match called.daemon {
        Some(daemon) => Trailer::asked(daemon, choice).await,
        None => Trailer::Nothing,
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
        Command::Status => status_asked(&called.locations.state_dir).await?,
        Command::History(args) => {
            let request = args.into_request(made_absolute)?;
            CliOutcome::Shown(client::history(called.daemon()?, &request).await?)
        }
        Command::Log(args) => CliOutcome::Shown(match args.watch_seq {
            Some(seq) => client::log_event(called.daemon()?, seq).await?,
            None => client::log(called.daemon()?, &args.into_request()).await?,
        }),
        Command::Inbox(args) => {
            CliOutcome::Shown(client::inbox(called.daemon()?, &args.into_request()).await?)
        }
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
            let config = config_source(app, called.env.protection());
            let state_dir = &called.locations.state_dir;
            let lock = called
                .lock
                .and_then(|held| held.lock().ok().and_then(|mut slot| slot.take()));
            CliOutcome::Daemon(run_daemon(app, state_dir, lock, status, config, boot).await?)
        }
        Command::Clean(args) => {
            let signals = &app.ports().signals;
            CliOutcome::Shown(client::clean(called.daemon()?, args.dry_run, signals).await?)
        }
        Command::Worktrees(args) => {
            let signals = &app.ports().signals;
            let daemon = called.daemon()?;
            let project = args.project.as_ref();
            CliOutcome::Shown(client::worktrees(daemon, project, args.dry_run, signals).await?)
        }
        Command::Keep(args) => {
            let request = args.into_request(made_absolute)?;
            CliOutcome::Shown(client::keep(called.daemon()?, &request).await?)
        }
        Command::Unkeep(args) => {
            let request = args.into_request(made_absolute)?;
            CliOutcome::Shown(client::unkeep(called.daemon()?, &request).await?)
        }
        Command::Service { action } => service(called.locations, called.env, action).await?,
        Command::Config {
            action: ConfigCommand::Show { origin, daemon },
        } => {
            let state_dir = &called.locations.state_dir;
            config_shown(called.sourced, state_dir, origin, daemon).await?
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
