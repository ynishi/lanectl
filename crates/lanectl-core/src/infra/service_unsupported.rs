//! The service port on a platform that has no service manager lanectl can
//! register with: every call says so.
//!
//! # Invariants
//!
//! - Nothing is written and nothing is run, whatever is asked, so a platform
//!   that is not known cannot be left half registered.
//!
//! # Errors
//!
//! [`ServiceError::Unsupported`] from every method, with the name of the
//! operating system.

use crate::app::ports::{
    Installed, ServiceError, ServiceManager, ServicePlan, ServiceSpec, ServiceState, UninstallPlan,
    Uninstalled,
};

/// The service port of a platform without a service manager lanectl knows.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedService;

/// The error of every call.
fn unsupported() -> ServiceError {
    ServiceError::Unsupported {
        os: std::env::consts::OS,
    }
}

impl ServiceManager for UnsupportedService {
    fn plan_install(&self, _spec: &ServiceSpec) -> Result<ServicePlan, ServiceError> {
        Err(unsupported())
    }

    async fn plan_uninstall(&self) -> Result<UninstallPlan, ServiceError> {
        Err(unsupported())
    }

    async fn install(&self, _spec: &ServiceSpec) -> Result<Installed, ServiceError> {
        Err(unsupported())
    }

    async fn uninstall(&self, _plan: &UninstallPlan) -> Result<Uninstalled, ServiceError> {
        Err(unsupported())
    }

    async fn status(&self, _spec: &ServiceSpec) -> Result<ServiceState, ServiceError> {
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::Path;

    fn spec() -> ServiceSpec {
        ServiceSpec::new(
            Path::new("/bin/lanectl"),
            Path::new("/state"),
            &BTreeMap::new(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn every_call_says_the_platform_is_not_supported() {
        let service = UnsupportedService;
        assert!(matches!(
            service.plan_install(&spec()),
            Err(ServiceError::Unsupported { .. })
        ));
        assert!(matches!(
            service.plan_uninstall().await,
            Err(ServiceError::Unsupported { .. })
        ));
        assert!(matches!(
            service.install(&spec()).await,
            Err(ServiceError::Unsupported { .. })
        ));
        assert!(matches!(
            service.uninstall(&UninstallPlan::NotInstalled).await,
            Err(ServiceError::Unsupported { .. })
        ));
        assert!(matches!(
            service.status(&spec()).await,
            Err(ServiceError::Unsupported { .. })
        ));
    }
}
