//! The interfaces between the layers of HOSTRIX.
//!
//! Each layer implements one of these traits in its own crate (the detector in
//! `hostrix-detector`, the native runtime in `hostrix-native`…) and uses the
//! others only through them. The source and the build have their own crates
//! (`hostrix-repository`, `hostrix-build`), used directly. So the crates do not depend on each other, the
//! binaries choose the implementations, and the tests replace any of them with
//! a fake: a runtime that starts nothing, a proxy that only remembers its routes.

use std::path::Path;

use async_trait::async_trait;

use crate::model::{
    Detection, ExecutionMode, HealthCheck, HealthReport, InstanceSpec, InstanceStatus, Route,
    RouteChange,
};
use crate::node::HealthWatch;
use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId, ReleaseId};
use serde::{Deserialize, Serialize};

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

/// Recognizes the technology of a project.
pub trait Detector: Send + Sync {
    /// What the project in `dir` is, or `None` when this detector does not recognize it.
    fn detect(&self, dir: &Path) -> HostrixResult<Option<Detection>>;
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

    /// The instances that a previous run of HOSTRIX started and that are still
    /// here: nothing tracks them, nothing would ever stop them. None (this
    /// default) when what the runtime starts ends with HOSTRIX.
    async fn left(&self) -> HostrixResult<Vec<Left>> {
        Ok(Vec::new())
    }

    /// Tracks again the instance of `spec`, one of [`Runtime::left`], without
    /// touching it: `None` when it does not run, or not as `spec` would be
    /// started now.
    async fn take_back(&self, spec: &InstanceSpec) -> HostrixResult<Option<InstanceStatus>> {
        let _ = spec;
        Ok(None)
    }

    /// Whether an instance runs on another machine. Its health is then
    /// checked there ([`Runtime::wait_healthy`], [`Runtime::keep`]), and
    /// [`Runtime::status`] says it.
    fn elsewhere(&self, instance: InstanceId) -> bool {
        let _ = instance;
        false
    }

    /// The machine an instance runs on, when it is another one.
    fn machine(&self, instance: InstanceId) -> Option<String> {
        let _ = instance;
        None
    }

    /// Waits until an instance on another machine is healthy.
    async fn wait_healthy(&self, instance: InstanceId, watch: &HealthWatch) -> HostrixResult<()> {
        let _ = watch;
        Err(HostrixError::Unavailable(format!(
            "the instance {instance} runs on this machine"
        )))
    }

    /// Checks the health of an instance on another machine from now on, and
    /// has it kept there if that machine restarts.
    fn keep(&self, spec: &InstanceSpec, watch: &HealthWatch) {
        let _ = (spec, watch);
    }

    /// Runs `command`, a health check of its application, where the instance
    /// runs and with its rights: what a project asks for never runs with
    /// those of HOSTRIX. A runtime that cannot says so (this default).
    async fn command_check(&self, instance: InstanceId, command: &str) -> CommandCheck {
        let _ = (instance, command);
        CommandCheck::Impossible(
            "a command cannot be run inside this instance: give the health check a path, or \
             tcp = true"
                .to_owned(),
        )
    }

    /// What an instance on another machine uses: its CPU in percent of one,
    /// its memory in bytes.
    fn usage(&self, instance: InstanceId) -> Option<(f64, u64)> {
        let _ = instance;
        None
    }
}

/// An instance that outlived the run of HOSTRIX that started it
/// ([`Runtime::left`]). What is not known was not written by this version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    /// The instance.
    pub instance: InstanceId,
    /// How it runs.
    pub mode: ExecutionMode,
    /// Its application.
    #[serde(default)]
    pub app: Option<AppId>,
    /// The release it runs.
    #[serde(default)]
    pub release: Option<ReleaseId>,
    /// The port it listens on.
    #[serde(default)]
    pub port: Option<u16>,
    /// The background process it is; `None` for a web instance.
    #[serde(default)]
    pub process: Option<String>,
}

/// What a health check that is a command gave ([`Runtime::command_check`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandCheck {
    /// It ended well.
    Passed,
    /// It did not; why.
    Failed(String),
    /// No command is run in such an instance, now or later; why.
    Impossible(String),
    /// The instance is a process of HOSTRIX, with the same rights: the command
    /// may be run beside it.
    Beside,
}

/// Checks that an instance answers.
#[async_trait]
pub trait HealthChecker: Send + Sync {
    /// Runs `check` against the instance listening on `port`.
    async fn check(&self, check: &HealthCheck, port: u16) -> HostrixResult<HealthReport>;
}

/// The header by which the API knows a request comes from the proxy of
/// HOSTRIX, and so that the address it forwards is the one of the client: a
/// secret of this start of hostrixd, that no application receives.
pub const PROXY_PROOF: &str = "x-hostrix-proxy";

/// The reverse proxy in front of the applications.
#[async_trait]
pub trait Proxy: Send + Sync {
    /// Adds or replaces the route of a domain, without dropping open connections.
    async fn set_route(&self, route: Route) -> HostrixResult<()>;

    /// Makes `change` once it is checked (its addresses, its certificates,
    /// its destinations), at once: all of it, or nothing. What it answers,
    /// given to [`Proxy::restore`], puts back what was there before.
    ///
    /// A proxy that cannot do it at once makes it route by route, and puts
    /// back what it changed when one is refused (this default).
    async fn apply(&self, change: RouteChange) -> HostrixResult<RouteChange> {
        let running = self.routes().await?;
        let mut before = RouteChange::default();
        let domains = change.set.iter().map(|r| &r.domain).chain(&change.remove);
        for domain in domains {
            match running.iter().find(|r| r.domain == *domain) {
                Some(route) => before.set.push(route.clone()),
                None => before.remove.push(domain.clone()),
            }
        }
        for domain in &change.remove {
            if running.iter().any(|r| r.domain == *domain)
                && let Err(error) = self.remove_route(domain).await
            {
                self.restore(before).await?;
                return Err(error);
            }
        }
        for route in change.set {
            if let Err(error) = self.set_route(route).await {
                self.restore(before).await?;
                return Err(error);
            }
        }
        Ok(before)
    }

    /// Puts back what [`Proxy::apply`] answered: it was running, it is not
    /// checked again.
    async fn restore(&self, before: RouteChange) -> HostrixResult<()> {
        let running = self.routes().await?;
        for domain in &before.remove {
            if running.iter().any(|r| r.domain == *domain) {
                self.remove_route(domain).await?;
            }
        }
        for route in before.set {
            self.set_route(route).await?;
        }
        Ok(())
    }

    /// Closes the routes of `domains` for works, their visitors reading
    /// `closed`, or opens them again (`None`); the rest of each stays.
    async fn close(&self, domains: &[String], closed: Option<String>) -> HostrixResult<()> {
        for mut route in self.routes().await? {
            if domains.contains(&route.domain) && route.closed != closed {
                route.closed.clone_from(&closed);
                self.set_route(route).await?;
            }
        }
        Ok(())
    }

    /// Whether it has a certificate to serve `domain` over HTTPS.
    async fn serves_https(&self, domain: &str) -> bool {
        let _ = domain;
        true
    }

    /// Removes the route of a domain.
    async fn remove_route(&self, domain: &str) -> HostrixResult<()>;

    /// Every route.
    async fn routes(&self) -> HostrixResult<Vec<Route>>;

    /// What it saw of each of `upstreams` since it started counting, in the
    /// same order; `None` from a proxy that does not count.
    async fn upstream_stats(
        &self,
        upstreams: &[String],
    ) -> HostrixResult<Option<Vec<crate::model::UpstreamStats>>> {
        let _ = upstreams;
        Ok(None)
    }

    /// What it saw of the requests for each application since it started
    /// counting; `None` from a proxy that does not count.
    async fn traffic(
        &self,
    ) -> HostrixResult<
        Option<std::collections::HashMap<hostrix_core::id::AppId, crate::model::AppTraffic>>,
    > {
        Ok(None)
    }

    /// No longer gives from its cache what `purge` says of `app`; how many
    /// answers it held of it. A proxy without a cache has nothing to do.
    async fn purge(
        &self,
        app: hostrix_core::id::AppId,
        purge: &crate::edge::Purge,
    ) -> HostrixResult<u64> {
        let _ = (app, purge);
        Ok(0)
    }

    /// What its cache and its limits did for `app` since it started
    /// counting; `None` from a proxy that has none.
    async fn cache_counts(
        &self,
        app: hostrix_core::id::AppId,
    ) -> HostrixResult<Option<crate::edge::CacheCounts>> {
        let _ = app;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use super::*;
    use hostrix_core::error::HostrixError;
    use hostrix_core::id::AppId;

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
                weights: Vec::new(),
                paths: Vec::new(),
                balance: Default::default(),
                sticky: false,
                edge: Default::default(),
                access: Default::default(),
                unlisted: false,
                closed: None,
                forward: None,
            })
            .await
            .unwrap();
        assert_eq!(proxy.routes().await.unwrap().len(), 1);
        proxy.remove_route("shop.example.com").await.unwrap();
        let err = proxy.remove_route("shop.example.com").await.unwrap_err();
        assert_eq!(err.kind(), hostrix_core::error::ErrorKind::NotFound);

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
