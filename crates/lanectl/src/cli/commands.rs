//! Running one parsed command: read the settings, assemble, call one use case.
//!
//! ```text
//!   Cli ── Environment::from_process ── Locations::resolve ── read_layers (file, env)
//!       ── Settings::layered(file, env, the command line's layer)
//!       ── config show? ──────────────────────────────────────> ConfigShow
//!       ── assemble ── App::new ── one use case ── driver.shutdown ──> CliOutcome
//! ```
//!
//! # Invariants
//!
//! - Which adapter answers which port is `assemble`'s decision; nothing here
//!   names an adapter.
//! - `config show` reads only the layers, so it neither creates the state
//!   directory nor opens the store.
//! - The store's thread is shut down after the use case, whatever its result.
//!   A failure to close the store is a warning: the result was already
//!   recorded, and it must not hide what became of the work.
//!
//! # Errors
//!
//! Every failure is a [`CliError`]; see there for what each means.

use lanectl::app::ports::{
    Clock, IdSource, ProcessTable, Runner, Signals, Store, WorkspaceInspector,
};
use lanectl::app::settings::{Settings, SourcedSettings};
use lanectl::app::{App, config_show};
use lanectl::infra::{Assembled, Environment, Locations, assemble, read_layers};

use super::args::{Cli, Command, ConfigCommand};
use super::error::CliError;
use super::exit::CliOutcome;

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
    let result = dispatch(&app, &sourced, cli.command).await;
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

async fn dispatch<S, C, I, P, R, G, W>(
    app: &App<S, C, I, P, R, G, W>,
    sourced: &SourcedSettings,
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
        Command::Config { action } => show_config(sourced, action),
    })
}
