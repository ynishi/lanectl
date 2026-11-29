//! Running one parsed command: read the settings, assemble, call one use case.
//!
//! ```text
//!   Cli ── Environment::from_process ── Locations::resolve ── read_layers (file, env)
//!       ── Settings::layered(file, env, the command line's layer)
//!       ── config show? ──────────────────────────────────────> ConfigShow
//!       ── service? ── local_service(env) ── one service function ──> CliOutcome   (no store)
//!       ── assemble ── App::new ── one use case ── driver.shutdown ──> CliOutcome
//!
//!   daemon:  assemble ── instance lock of the state dir ──┬─ held by another ──> AlreadyRunning
//!                                                         └─ taken ── App::daemon ── lock dropped ──> Ended
//!   clean:   App::clean over every workspace (CleanScope::All); `--dry-run` only narrows the mode;
//!            the first signal raises the cleaning's cancel (it closes by itself) and the command
//!            ends with the code of a signalled run
//!   keep, unkeep: the directory made absolute against the working directory (as `service` does
//!            for its paths), then App::keep / App::unkeep
//!   service: ServiceRequest { the running executable, the state directory, the variables the
//!            service is given } ── service_install | service_uninstall | service_status
//!            over the service manager alone (`--print` is ServiceMode::Print: the plan is
//!            returned and nothing is done)
//! ```
//!
//! # Invariants
//!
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
//! - `config show` reads only the layers, so it neither creates the state
//!   directory nor opens the store.
//! - The store's thread is shut down after the use case, whatever its result.
//!   A failure to close the store is a warning: the result was already
//!   recorded, and it must not hide what became of the work.
//!
//! # Errors
//!
//! Every failure is a [`CliError`]; see there for what each means.

use std::path::Path;

use lanectl::app::ports::{
    CleanTools, Cleaner, Clock, IdSource, OutputClockReader, Probe, ProcessStopper, ProcessTable,
    Runner, Signals, Store, WorkspaceFinder, WorkspaceInspector, Worktrees,
};
use lanectl::app::settings::{Settings, SourcedSettings};
use lanectl::app::{
    App, CleanCancel, CleanEnd, CleanRequest, ServiceMode, ServiceRequest, WorktreeRequest,
    config_show, service_install, service_status, service_uninstall,
};
use lanectl::domain::cleanup::CleanScope;
use lanectl::domain::job::Signal;
use lanectl::domain::worktree::ProjectName;
use lanectl::infra::instance_lock;
use lanectl::infra::{
    Assembled, Environment, InstanceLockError, Locations, assemble, local_service, read_layers,
};

use super::args::{Cli, Command, ConfigCommand, ServiceCommand};
use super::error::CliError;
use super::exit::{CliOutcome, DaemonOutcome};
use super::notices::StderrNotices;

/// Runs the command `cli` asks for.
///
/// # Errors
///
/// [`CliError`] when the settings, the adapters or the use case fail.
pub async fn execute(cli: Cli, env: Environment) -> Result<CliOutcome, CliError> {
    let locations = Locations::resolve(&env)?;
    let layers = read_layers(&env, &locations).await?;
    let sourced = Settings::layered(layers.file, layers.env, cli.settings_layer())?;
    if let Command::Config { action } = cli.command {
        return Ok(show_config(&sourced, action));
    }
    if let Command::Service { action } = cli.command {
        return service(&locations, &env, action).await;
    }
    let Assembled { ports, driver } = assemble(sourced.settings(), &locations).await?;
    let app = App::new(ports, sourced.settings().clone());
    let result = dispatch(&app, &sourced, &locations, &env, cli.command).await;
    drop(app);
    if let Err(error) = driver.shutdown().await {
        tracing::warn!("the store could not be closed cleanly: {error}");
    }
    result
}

fn show_config(sourced: &SourcedSettings, action: ConfigCommand) -> CliOutcome {
    match action {
        ConfigCommand::Show { origin } => CliOutcome::ConfigShow(config_show(sourced, origin)),
    }
}

/// Runs the daemon while holding the lock of the state directory. A lock that
/// another daemon holds is an outcome, not a failure: nothing is started.
async fn run_daemon<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    state_dir: &Path,
) -> Result<DaemonOutcome, CliError>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe,
    L: Cleaner + OutputClockReader + CleanTools,
    K: ProcessStopper,
    T: Worktrees,
{
    let lock = match instance_lock::acquire(state_dir).await {
        Ok(lock) => lock,
        Err(InstanceLockError::AlreadyRunning { .. }) => {
            return Ok(DaemonOutcome::AlreadyRunning {
                state_dir: state_dir.to_path_buf(),
            });
        }
        Err(error) => return Err(error.into()),
    };
    let ended = app.daemon().await;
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
async fn clean_until_signalled<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    dry_run: bool,
) -> Result<CliOutcome, CliError>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    G: Signals,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe,
    L: Cleaner + OutputClockReader + CleanTools,
{
    let (switch, cancel) = CleanCancel::new();
    let clean = app.clean(CleanRequest {
        scope: CleanScope::All,
        dry_run,
        cancel,
    });
    tokio::pin!(clean);
    let mut signalled: Option<Signal> = None;
    let report = loop {
        tokio::select! {
            biased;
            done = &mut clean => break done?,
            signal = app.ports().signals.next(), if signalled.is_none() => {
                switch.raise();
                signalled = Some(signal);
            }
        }
    };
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
/// while it closes.
async fn worktrees_until_signalled<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    project: Option<ProjectName>,
    dry_run: bool,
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
    tokio::pin!(run);
    let mut signalled: Option<Signal> = None;
    let report = loop {
        tokio::select! {
            biased;
            done = &mut run => break done?,
            signal = app.ports().signals.next(), if signalled.is_none() => {
                switch.raise();
                signalled = Some(signal);
            }
        }
    };
    Ok(match (report.end, signalled) {
        (CleanEnd::Cancelled, Some(signal)) => CliOutcome::WorktreesCancelled { report, signal },
        (CleanEnd::Cancelled | CleanEnd::Finished, _) => CliOutcome::Worktrees(report),
    })
}

async fn dispatch<S, C, I, P, R, G, W, H, L, K, T>(
    app: &App<S, C, I, P, R, G, W, H, L, K, T>,
    sourced: &SourcedSettings,
    locations: &Locations,
    env: &Environment,
    command: Command,
) -> Result<CliOutcome, CliError>
where
    S: Store,
    C: Clock,
    I: IdSource,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector + WorkspaceFinder,
    H: Probe,
    L: Cleaner + OutputClockReader + CleanTools,
    K: ProcessStopper,
    T: Worktrees,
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
        Command::Release(args) => CliOutcome::Release(app.release(args.lease, args.result).await?),
        Command::Heartbeat(args) => CliOutcome::Heartbeat(app.heartbeat(args.lease).await?),
        Command::Status => CliOutcome::Status(app.status().await?),
        Command::History(args) => {
            CliOutcome::History(app.history(args.into_request(made_absolute)).await?)
        }
        Command::Log(args) => CliOutcome::Log(app.log(args.into_request()).await?),
        Command::Wait(args) => {
            let request = args.into_request()?;
            let watched = request.watched.clone();
            let report = app.wait(request, &StderrNotices).await?;
            CliOutcome::Wait { watched, report }
        }
        Command::Daemon => CliOutcome::Daemon(run_daemon(app, &locations.state_dir).await?),
        Command::Clean(args) => clean_until_signalled(app, args.dry_run).await?,
        Command::Worktrees(args) => {
            worktrees_until_signalled(app, args.project, args.dry_run).await?
        }
        Command::Keep(args) => {
            let request = args.into_request(made_absolute)?;
            CliOutcome::Keep(app.keep(request).await?)
        }
        Command::Unkeep(args) => {
            let request = args.into_request(made_absolute)?;
            CliOutcome::Unkeep(app.unkeep(request).await?)
        }
        Command::Service { action } => service(locations, env, action).await?,
        Command::Config { action } => show_config(sourced, action),
    })
}
