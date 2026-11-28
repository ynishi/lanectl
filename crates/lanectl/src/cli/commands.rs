//! Running one parsed command: read the settings, assemble, call one use case.
//!
//! ```text
//!   Cli ── Environment::from_process ── Locations::resolve ── read_layers (file, env)
//!       ── Settings::layered(file, env, the command line's layer)
//!       ── config show? ──────────────────────────────────────> ConfigShow
//!       ── assemble ── App::new ── one use case ── driver.shutdown ──> CliOutcome
//!
//!   daemon:  assemble ── instance lock of the state dir ──┬─ held by another ──> AlreadyRunning
//!                                                         └─ taken ── App::daemon ── lock dropped ──> Ended
//!   clean:   App::clean over every workspace (CleanScope::All); `--dry-run` only narrows the mode
//! ```
//!
//! # Invariants
//!
//! - Which adapter answers which port is `assemble`'s decision; nothing here
//!   names an adapter.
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
    Cleaner, Clock, IdSource, Probe, ProcessStopper, ProcessTable, Runner, Signals, Store,
    WorkspaceInspector,
};
use lanectl::app::settings::{Settings, SourcedSettings};
use lanectl::app::{App, CleanRequest, config_show};
use lanectl::domain::cleanup::CleanScope;
use lanectl::infra::instance_lock;
use lanectl::infra::{Assembled, Environment, InstanceLockError, Locations, assemble, read_layers};

use super::args::{Cli, Command, ConfigCommand};
use super::error::CliError;
use super::exit::{CliOutcome, DaemonOutcome};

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
    let Assembled { ports, driver } = assemble(sourced.settings(), &locations).await?;
    let app = App::new(ports, sourced.settings().clone());
    let result = dispatch(&app, &sourced, &locations, cli.command).await;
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
async fn run_daemon<S, C, I, P, R, G, W, H, L, K>(
    app: &App<S, C, I, P, R, G, W, H, L, K>,
    state_dir: &Path,
) -> Result<DaemonOutcome, CliError>
where
    S: Store,
    C: Clock,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector,
    H: Probe,
    L: Cleaner,
    K: ProcessStopper,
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

async fn dispatch<S, C, I, P, R, G, W, H, L, K>(
    app: &App<S, C, I, P, R, G, W, H, L, K>,
    sourced: &SourcedSettings,
    locations: &Locations,
    command: Command,
) -> Result<CliOutcome, CliError>
where
    S: Store,
    C: Clock,
    I: IdSource,
    P: ProcessTable,
    R: Runner,
    G: Signals,
    W: WorkspaceInspector,
    H: Probe,
    L: Cleaner,
    K: ProcessStopper,
{
    Ok(match command {
        Command::Run(args) => {
            let request = args.into_request(std::process::id())?;
            CliOutcome::Run(app.run(request).await?)
        }
        Command::Acquire(args) => CliOutcome::Acquire(app.acquire(args.into_request()?).await?),
        Command::Release(args) => CliOutcome::Release(app.release(args.lease, args.result).await?),
        Command::Heartbeat(args) => CliOutcome::Heartbeat(app.heartbeat(args.lease).await?),
        Command::Status => CliOutcome::Status(app.status().await?),
        Command::Daemon => CliOutcome::Daemon(run_daemon(app, &locations.state_dir).await?),
        Command::Clean(args) => {
            let request = CleanRequest {
                scope: CleanScope::All,
                dry_run: args.dry_run,
            };
            CliOutcome::Clean(app.clean(request).await?)
        }
        Command::Config { action } => show_config(sourced, action),
    })
}
