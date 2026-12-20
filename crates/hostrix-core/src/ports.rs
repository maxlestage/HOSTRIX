//! The interfaces between the layers of HOSTRIX.
//!
//! Each layer implements one of these traits in its own crate (the detector in
//! `hostrix-detector`, the native runtime in `hostrix-native`…) and uses the
//! others only through them. So the crates do not depend on each other, the
//! binaries choose the implementations, and the tests replace any of them with
//! a fake: a runtime that starts nothing, a proxy that only remembers its routes.

use std::path::Path;

use async_trait::async_trait;

use crate::error::HostrixResult;
use crate::id::InstanceId;
use crate::model::{
    Artifact, BuildRequest, Checkout, Detection, HealthCheck, HealthReport, InstanceSpec,
    InstanceStatus, Route,
};

/// Where the output of a build or of an instance goes, line by line.
pub trait LogSink: Send + Sync {
    /// Writes one line.
    fn line(&self, line: &str);
}

/// A sink that drops everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullLogs;

impl LogSink for NullLogs {
    fn line(&self, _line: &str) {}
}

/// Gets the source of an application.
#[async_trait]
pub trait SourceFetcher: Send + Sync {
    /// Checks out `repository` (`owner/name`) at `reference` (a branch, a tag or a commit).
    async fn checkout(&self, repository: &str, reference: &str) -> HostrixResult<Checkout>;
}

/// Recognizes the technology of a project.
pub trait Detector: Send + Sync {
    /// What the project in `dir` is, or `None` when this detector does not recognize it.
    fn detect(&self, dir: &Path) -> HostrixResult<Option<Detection>>;
}

/// Builds a project into an artifact.
#[async_trait]
pub trait Builder: Send + Sync {
    /// Builds, writing the output to `logs`.
    async fn build(&self, request: &BuildRequest, logs: &dyn LogSink) -> HostrixResult<Artifact>;
}

/// Starts and stops instances (native processes or containers).
#[async_trait]
pub trait Runtime: Send + Sync {
    /// Starts an instance; it is `Starting` until its health check passes.
    async fn start(&self, spec: &InstanceSpec, logs: &dyn LogSink)
    -> HostrixResult<InstanceStatus>;

    /// Stops an instance, gracefully then by force after `grace_secs`.
    async fn stop(&self, instance: InstanceId, grace_secs: u32) -> HostrixResult<InstanceStatus>;

    /// The current status of an instance.
    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus>;
}

/// Checks that an instance answers.
#[async_trait]
pub trait HealthChecker: Send + Sync {
    /// Runs `check` against the instance listening on `port`.
    async fn check(&self, check: &HealthCheck, port: u16) -> HostrixResult<HealthReport>;
}

/// The reverse proxy in front of the applications.
#[async_trait]
pub trait Proxy: Send + Sync {
    /// Adds or replaces the route of a domain, without dropping open connections.
    async fn set_route(&self, route: Route) -> HostrixResult<()>;

    /// Removes the route of a domain.
    async fn remove_route(&self, domain: &str) -> HostrixResult<()>;

    /// Every route.
    async fn routes(&self) -> HostrixResult<Vec<Route>>;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::error::HostrixError;
    use crate::id::AppId;

    /// A proxy that only remembers its routes, as the tests of other layers will use.
    #[derive(Default)]
    struct MemoryProxy(Mutex<BTreeMap<String, Route>>);

    #[async_trait]
    impl Proxy for MemoryProxy {
        async fn set_route(&self, route: Route) -> HostrixResult<()> {
            let mut routes = self.0.lock().map_err(|_| HostrixError::other("poisoned"))?;
            routes.insert(route.domain.clone(), route);
            Ok(())
        }

        async fn remove_route(&self, domain: &str) -> HostrixResult<()> {
            let mut routes = self.0.lock().map_err(|_| HostrixError::other("poisoned"))?;
            routes
                .remove(domain)
                .map(|_| ())
                .ok_or_else(|| HostrixError::not_found("route", domain))
        }

        async fn routes(&self) -> HostrixResult<Vec<Route>> {
            let routes = self.0.lock().map_err(|_| HostrixError::other("poisoned"))?;
            Ok(routes.values().cloned().collect())
        }
    }

    struct CargoDetector;

    impl Detector for CargoDetector {
        fn detect(&self, dir: &Path) -> HostrixResult<Option<Detection>> {
            Ok(dir.join("Cargo.toml").exists().then(|| Detection {
                stack: crate::model::Stack::Rust,
                framework: None,
                confidence: 90,
                reasons: vec!["Cargo.toml".into()],
            }))
        }
    }

    #[tokio::test]
    async fn implementations_are_used_through_trait_objects() {
        let proxy: Arc<dyn Proxy> = Arc::new(MemoryProxy::default());
        let app = AppId::new();
        proxy
            .set_route(Route {
                domain: "shop.example.com".into(),
                app,
                upstreams: vec!["127.0.0.1:41001".into()],
                force_https: true,
            })
            .await
            .unwrap();
        assert_eq!(proxy.routes().await.unwrap().len(), 1);
        proxy.remove_route("shop.example.com").await.unwrap();
        let err = proxy.remove_route("shop.example.com").await.unwrap_err();
        assert_eq!(err.kind(), crate::error::ErrorKind::NotFound);

        let detectors: Vec<Box<dyn Detector>> = vec![Box::new(CargoDetector)];
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let found = detectors[0].detect(here).unwrap().unwrap();
        assert_eq!(found.stack.label(), "Rust");
        NullLogs.line("ignored");
    }

    #[test]
    fn model_serializes_with_stable_names() {
        let check = HealthCheck::Http {
            path: "/health".into(),
        };
        assert_eq!(
            serde_json::to_string(&check).unwrap(),
            r#"{"type":"http","path":"/health"}"#
        );
        assert_eq!(
            serde_json::to_string(&crate::model::Stack::Dotnet).unwrap(),
            r#""dotnet""#
        );
    }
}
