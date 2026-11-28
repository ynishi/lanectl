//! A service manager that registers nothing: it records what it was asked and
//! answers as the test says, so no test reaches launchd, systemd or a file of
//! the home directory.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use lanectl_core::app::ports::{
    Before, Installed, Invocation, ServiceError, ServiceManager, ServicePlan, ServiceSpec,
    ServiceState, ServiceStep, UninstallPlan, Uninstalled,
};

/// What the use case asked the port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    PlanInstall(ServiceSpec),
    PlanUninstall,
    Install(ServiceSpec),
    Uninstall(UninstallPlan),
    Status(ServiceSpec),
}

struct State {
    calls: Vec<Call>,
    plan: ServicePlan,
    uninstall_plan: UninstallPlan,
    installed: Installed,
    uninstalled: Uninstalled,
    state: ServiceState,
    failure: Option<ServiceError>,
}

/// The service manager the use cases run on in a test.
#[derive(Clone)]
pub struct ScriptedService(Arc<Mutex<State>>);

impl Default for ScriptedService {
    fn default() -> Self {
        let plan = ServicePlan {
            steps: vec![ServiceStep::run(
                Invocation::new("manager", ["do"]),
                &[],
                None,
            )],
        };
        Self(Arc::new(Mutex::new(State {
            calls: Vec::new(),
            uninstall_plan: UninstallPlan::Remove {
                file: PathBuf::from("/fake/job"),
                plan: plan.clone(),
            },
            plan,
            installed: Installed {
                file: PathBuf::from("/fake/job"),
                before: Before::Nothing,
            },
            uninstalled: Uninstalled::NotInstalled,
            state: ServiceState::NotInstalled,
            failure: None,
        })))
    }
}

impl ScriptedService {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// What the port was asked, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    /// The install plan the port makes from now on.
    pub fn plan_is(&self, plan: ServicePlan) {
        self.state().plan = plan;
    }

    /// The uninstall plan the port makes from now on.
    pub fn uninstall_plan_is(&self, plan: UninstallPlan) {
        self.state().uninstall_plan = plan;
    }

    /// What `install` answers from now on.
    pub fn installs(&self, installed: Installed) {
        self.state().installed = installed;
    }

    /// What `uninstall` answers from now on.
    pub fn uninstalls(&self, uninstalled: Uninstalled) {
        self.state().uninstalled = uninstalled;
    }

    /// What `status` answers from now on.
    pub fn is(&self, state: ServiceState) {
        self.state().state = state;
    }

    /// Makes the next call fail with `error`.
    pub fn fail_next(&self, error: ServiceError) {
        self.state().failure = Some(error);
    }

    fn record(&self, call: Call) -> Result<(), ServiceError> {
        let mut state = self.state();
        state.calls.push(call);
        state.failure.take().map_or(Ok(()), Err)
    }
}

impl ServiceManager for ScriptedService {
    fn plan_install(&self, spec: &ServiceSpec) -> Result<ServicePlan, ServiceError> {
        self.record(Call::PlanInstall(spec.clone()))?;
        Ok(self.state().plan.clone())
    }

    fn plan_uninstall(&self) -> impl Future<Output = Result<UninstallPlan, ServiceError>> + Send {
        let answer = self
            .record(Call::PlanUninstall)
            .map(|()| self.state().uninstall_plan.clone());
        async move { answer }
    }

    fn install(
        &self,
        spec: &ServiceSpec,
    ) -> impl Future<Output = Result<Installed, ServiceError>> + Send {
        let answer = self
            .record(Call::Install(spec.clone()))
            .map(|()| self.state().installed.clone());
        async move { answer }
    }

    fn uninstall(
        &self,
        plan: &UninstallPlan,
    ) -> impl Future<Output = Result<Uninstalled, ServiceError>> + Send {
        let answer = self
            .record(Call::Uninstall(plan.clone()))
            .map(|()| self.state().uninstalled.clone());
        async move { answer }
    }

    fn status(
        &self,
        spec: &ServiceSpec,
    ) -> impl Future<Output = Result<ServiceState, ServiceError>> + Send {
        let answer = self
            .record(Call::Status(spec.clone()))
            .map(|()| self.state().state.clone());
        async move { answer }
    }
}
