//! `service install | uninstall | status`: registering the daemon with the
//! service manager of the user, and asking how it is.
//!
//! ```text
//!   service_install    ServiceRequest ──> ServiceSpec ──┬─ Print ──> plan_install   ──> InstallReport::Planned
//!                                                       └─ Apply ──> install        ──> InstallReport::Installed
//!   service_uninstall  plan_uninstall ──> UninstallPlan ─┬─ Print ──> UninstallReport::Planned(plan)
//!                      (reads the definition file)       └─ Apply ──> uninstall(&plan) ──> UninstallReport::Uninstalled
//!   service_status     ServiceRequest ──> ServiceSpec ──> status ──> ServiceState
//! ```
//!
//! # Invariants
//!
//! - These are functions of a [`ServiceManager`] and nothing else, not methods
//!   of [`App`](super::App): registering the daemon needs no store, so it must
//!   not have to open one (a store that is locked or damaged does not stop
//!   `uninstall`), and the caller builds the one port it needs.
//! - The use cases decide nothing about the service: what is written, which
//!   commands run and whether the service runs are the [`ServiceManager`]'s.
//!   They build the [`ServiceSpec`] from what the entry read and hand it over.
//! - Printing and applying go through the same plan, made once by the port: an
//!   install's by [`ServiceManager::plan_install`] (and `install` carries it
//!   out), an uninstall's by [`ServiceManager::plan_uninstall`], whose value is
//!   what `Print` returns and what `Apply` hands to [`ServiceManager::uninstall`].
//!   What `--print` shows is what a real call does; with nothing installed both
//!   say so. In the mode [`ServiceMode::Print`] nothing is written and nothing
//!   is run (making the plan of an uninstall reads the definition file).
//! - Nothing is recorded in the store: the service manager is the record of
//!   whether the daemon is installed, and `status` reads it from there.
//! - What the entry read (the program, the state directory, the variables) is
//!   given as values; this module reads no environment.
//!
//! # Errors
//!
//! These use cases fail only with the port's own [`ServiceError`]; each of its
//! variants says what to fix.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use super::ports::{
    Installed, ServiceError, ServiceManager, ServicePlan, ServiceSpec, ServiceState, UninstallPlan,
    Uninstalled,
};

/// What the entry read for the service commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRequest {
    /// The absolute path of the running `lanectl`, which the service runs.
    pub program: PathBuf,
    /// The state directory in effect; the daemon's log goes in it.
    pub state_dir: PathBuf,
    /// The variables the service is given, by name: the places in effect and
    /// `PATH` (the module doc of the [`ServiceManager`] port says why those).
    pub environment: BTreeMap<String, OsString>,
}

impl ServiceRequest {
    /// The spec the service manager is told.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Spec`] when a path is not absolute or something cannot
    /// be written into a definition.
    pub fn spec(&self) -> Result<ServiceSpec, ServiceError> {
        Ok(ServiceSpec::new(
            &self.program,
            &self.state_dir,
            &self.environment,
        )?)
    }
}

/// Whether a use case does its work or only says what it would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceMode {
    /// Write the definition and run the manager's commands.
    Apply,
    /// Write nothing and run nothing: return the plan.
    Print,
}

/// What `service install` did or would do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum InstallReport {
    /// The plan, in the mode [`ServiceMode::Print`].
    Planned(ServicePlan),
    /// The service was installed and started.
    Installed(Installed),
}

/// What `service uninstall` did or would do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum UninstallReport {
    /// The plan, in the mode [`ServiceMode::Print`]: the same value a real run
    /// carries out.
    Planned(UninstallPlan),
    /// The service was removed, or there was none.
    Uninstalled(Uninstalled),
}

/// Installs the daemon as a service of the user and starts it, replacing a
/// definition that is there; or, in the mode [`ServiceMode::Print`], returns
/// the plan without doing anything.
///
/// # Errors
///
/// [`ServiceError`]: see the port.
pub async fn service_install(
    manager: &impl ServiceManager,
    request: &ServiceRequest,
    mode: ServiceMode,
) -> Result<InstallReport, ServiceError> {
    let spec = request.spec()?;
    match mode {
        ServiceMode::Print => manager.plan_install(&spec).map(InstallReport::Planned),
        ServiceMode::Apply => manager.install(&spec).await.map(InstallReport::Installed),
    }
}

/// Stops the service and removes its definition; or, in the mode
/// [`ServiceMode::Print`], returns the plan without doing anything. Both go
/// through the same plan, which is empty when nothing is installed.
///
/// # Errors
///
/// [`ServiceError`]: see the port.
pub async fn service_uninstall(
    manager: &impl ServiceManager,
    mode: ServiceMode,
) -> Result<UninstallReport, ServiceError> {
    let plan = manager.plan_uninstall().await?;
    match mode {
        ServiceMode::Print => Ok(UninstallReport::Planned(plan)),
        ServiceMode::Apply => manager
            .uninstall(&plan)
            .await
            .map(UninstallReport::Uninstalled),
    }
}

/// Whether the service is installed and running, and whether its definition
/// is the one this lanectl would write now. It changes nothing.
///
/// # Errors
///
/// [`ServiceError`]: see the port.
pub async fn service_status(
    manager: &impl ServiceManager,
    request: &ServiceRequest,
) -> Result<ServiceState, ServiceError> {
    let spec = request.spec()?;
    manager.status(&spec).await
}
