//! # Hostrix hostrix-monitor
//!
//! What is wrong on the server, in one report, checked every minute. Each
//! check says what kind of trouble it looks for ([`Fault`]) and since when it
//! is as it is:
//!
//! - **each application** with a release: its instances running against
//!   those its release asks for (none that is well: critical; fewer:
//!   warning), a crash loop (critical), and for those unhealthy, whether
//!   they accept a connection (**HTTP**) or not (**TCP**);
//! - **its answers**: the share of its requests that fail at the proxy over
//!   5 minutes (10 %: warning, half: critical);
//! - **the memory** of the server over 3 minutes (90 %: warning, 95 %:
//!   critical), and of the instances against their limit;
//! - **the processors** at 95 % for 10 minutes (warning);
//! - **the disk** of the data: past 90 % (warning), 95 % (critical);
//! - **the proxy**: its ports answer, each domain of a running application is
//!   routed, to instances that are alive (critical);
//! - **each certificate**: past its end or within 7 days (critical), within
//!   21 days (warning: the renewal should have happened), failed or its files
//!   missing (warning);
//! - **the backups of an application** that has a policy of its own: late,
//!   failed, or not on every destination;
//! - **the backups**: none configured (warning), the last one older than
//!   twice their interval, failed, or not restorable (critical);
//! - **corruption**: the database, the audit log and the artifacts running,
//!   read again every day (critical);
//! - **each node**: lost (critical), held out after an incident (warning);
//! - **each plugin** installed or that a channel names: failing, or held
//!   until a person decides (warning); one a person disabled is fine;
//! - **the rules people add** ([`rules`]): a measure of the server or of an
//!   application that stays at a level for a while.
//!
//! [`Monitor::check`] answers the [`Report`]; [`Monitor::run`] publishes an
//! alert when a subject gets worse (once, not at every check) and says
//! when it is fine again.

mod faults;
pub mod rules;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::model::InstanceState;
use hostrix_contracts::ports::Proxy;
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::clock::Clock;
use hostrix_core::id::AppId;
use hostrix_database::models::TlsStatus;
use hostrix_database::stores::Stores;
use hostrix_runtime::{Instance, Instances, is_alive};
use serde::{Deserialize, Serialize};

pub use faults::{Fault, Integrity, Symptom};

/// How a subject is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Fine.
    Ok,
    /// Needs attention soon.
    Warning,
    /// Needs attention now.
    Critical,
}

/// One thing checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What (`app shop`, `certificate shop.com`, `backups`, `disk`).
    pub subject: String,
    /// What kind of trouble it looks for, or found.
    pub fault: Fault,
    /// What exactly is seen; `None` when it is fine.
    pub symptom: Option<Symptom>,
    /// The application it is about, if any.
    pub app: Option<AppId>,
    /// How it is.
    pub level: Level,
    /// What is seen.
    pub message: String,
    /// Since when it is at this level, as far as this monitor saw.
    pub since: DateTime<Utc>,
}

/// The state of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// When it was checked.
    pub at: DateTime<Utc>,
    /// The worst of the checks.
    pub level: Level,
    /// Every check, the worst first.
    pub checks: Vec<Check>,
}

/// What the monitor knows of the backups.
pub trait BackupSource: Send + Sync {
    /// How the last backups went.
    fn state(&self) -> hostrix_backup::BackupState;
    /// How often they are meant to run.
    fn every(&self) -> Duration;
}

impl BackupSource for hostrix_backup::Backups {
    fn state(&self) -> hostrix_backup::BackupState {
        hostrix_backup::Backups::state(self)
    }

    fn every(&self) -> Duration {
        hostrix_backup::Backups::every(self)
    }
}

/// A plugin, as whoever runs it sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSeen {
    /// Its name.
    pub name: String,
    /// Why it does not run until a person decides: revoked, changed since
    /// it was approved, not configured whole, or not installed though a
    /// channel uses it. Not that a person disabled it: that is as they want.
    pub held: Option<String>,
    /// Why it does not do its work: its last run failed, its package is
    /// damaged, or nothing can isolate it.
    pub failing: Option<String>,
    /// How it is when neither (`1.0.0, enabled`, `1.0.0, disabled`).
    pub said: String,
}

/// What the monitor knows of the plugins.
pub trait PluginSource: Send + Sync {
    /// The plugins installed, and those a channel names; each once.
    fn plugins(&self) -> Vec<PluginSeen>;
}

/// Watches the server.
pub struct Monitor {
    stores: Stores,
    instances: Instances,
    activity: hostrix_contracts::activity::Activity,
    supervisor: Option<hostrix_supervisor::Supervisor>,
    backups: Option<Arc<dyn BackupSource>>,
    app_backups: Option<hostrix_backup::AppBackups>,
    plugins: Option<Arc<dyn PluginSource>>,
    metrics: Option<Arc<hostrix_metrics::Metrics>>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    started: DateTime<Utc>,
    levels: Mutex<HashMap<String, (Level, DateTime<Utc>)>>,
    proxy: Option<Proxied>,
    traffic: Mutex<HashMap<AppId, faults::Traffic>>,
    integrity: Option<Integrity>,
    /// The last report made by watching.
    reports: tokio::sync::watch::Sender<Option<Arc<Report>>>,
    /// When it was last read again, and what was damaged.
    damages: Mutex<Option<(DateTime<Utc>, Vec<faults::Damage>)>>,
    /// The rules people added.
    rules: Vec<rules::Rule>,
    /// Where the backups of the server go.
    copies: Vec<hostrix_contracts::model::KeptIn>,
}

/// The proxy, and where it is meant to listen.
struct Proxied {
    proxy: Arc<dyn Proxy>,
    http: u16,
    https: Option<u16>,
}

/// How often what is kept is read again.
const READ_AGAIN: Duration = Duration::from_secs(24 * 3600);

/// How long before what looks wrong at the proxy is looked at again: a
/// deployment may be changing it right now.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

impl std::fmt::Debug for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Monitor").finish_non_exhaustive()
    }
}

fn check(
    fault: Fault,
    subject: String,
    app: Option<AppId>,
    level: Level,
    message: String,
) -> Check {
    Check {
        subject,
        fault,
        symptom: None,
        app,
        level,
        message,
        // Known once the whole report is made.
        since: DateTime::<Utc>::MIN_UTC,
    }
}

impl Check {
    /// The same, showing `symptom` when it is not fine.
    fn showing(mut self, symptom: Symptom) -> Self {
        self.symptom = (self.level > Level::Ok).then_some(symptom);
        self
    }
}

/// `part` of `whole`, in percent.
#[allow(clippy::cast_precision_loss)]
fn percent(part: u64, whole: u64) -> f64 {
    part as f64 / whole.max(1) as f64 * 100.0
}

impl Monitor {
    /// One that `activity` says asleep is well: its next request starts it.
    pub fn with_activity(mut self, activity: hostrix_contracts::activity::Activity) -> Self {
        self.activity = activity;
        self
    }

    /// Watches what `stores` holds and `instances` runs.
    pub fn new(
        stores: Stores,
        instances: Instances,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Monitor {
            started: clock.now(),
            stores,
            instances,
            activity: Default::default(),
            supervisor: None,
            backups: None,
            app_backups: None,
            plugins: None,
            metrics: None,
            events,
            clock,
            levels: Mutex::default(),
            proxy: None,
            traffic: Mutex::default(),
            integrity: None,
            reports: tokio::sync::watch::Sender::new(None),
            damages: Mutex::default(),
            rules: Vec::new(),
            copies: Vec::new(),
        }
    }

    /// The same, checking `rules` too (on what the metrics kept).
    pub fn with_rules(mut self, rules: Vec<rules::Rule>) -> Self {
        self.rules = rules;
        self
    }

    /// Each report made by watching, as it is made.
    pub fn reports(&self) -> tokio::sync::watch::Receiver<Option<Arc<Report>>> {
        self.reports.subscribe()
    }

    /// The same, knowing the crash loops of `supervisor`.
    pub fn with_supervisor(mut self, supervisor: hostrix_supervisor::Supervisor) -> Self {
        self.supervisor = Some(supervisor);
        self
    }

    /// The same, knowing the backups.
    pub fn with_backups(mut self, backups: Arc<dyn BackupSource>) -> Self {
        self.backups = Some(backups);
        self
    }

    /// The same, knowing the backups of the applications that have a
    /// policy of their own.
    pub fn with_app_backups(mut self, backups: hostrix_backup::AppBackups) -> Self {
        self.app_backups = Some(backups);
        self
    }

    /// The same, knowing where the backups of the server go.
    pub fn with_copies(mut self, copies: Vec<hostrix_contracts::model::KeptIn>) -> Self {
        self.copies = copies;
        self
    }

    /// The same, knowing the plugins.
    pub fn with_plugins(mut self, plugins: Arc<dyn PluginSource>) -> Self {
        self.plugins = Some(plugins);
        self
    }

    /// The same, trying `proxy` on its ports, and knowing where it sends
    /// the requests and how they are answered.
    pub fn with_proxy(mut self, proxy: Arc<dyn Proxy>, http: u16, https: Option<u16>) -> Self {
        self.proxy = Some(Proxied { proxy, http, https });
        self
    }

    /// The same, reading again every day what is kept.
    pub fn with_integrity(mut self, integrity: Integrity) -> Self {
        self.integrity = Some(integrity);
        self
    }

    /// The same, knowing the load and the disk from `metrics`.
    pub fn with_metrics(mut self, metrics: Arc<hostrix_metrics::Metrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Checks everything now.
    pub async fn check(&self) -> HostrixResult<Report> {
        let now = self.clock.now();
        let mut checks = Vec::new();
        let apps = self.stores.apps().list().await?;
        checks.extend(self.check_rules(&apps));
        for app in apps {
            checks.extend(self.check_app(&app).await?);
            checks.extend(self.check_traffic(&app));
            checks.extend(self.check_app_backups(&app).await?);
            checks.extend(self.check_recovery(Some(&app)).await?);
            checks.extend(self.check_residency(&app).await?);
            for domain in self.stores.domains().of_app(app.id).await? {
                if let Some(found) = self.check_certificate(&domain, now).await {
                    checks.push(found);
                }
            }
        }
        checks.extend(self.check_proxy().await?);
        checks.extend(self.check_nodes().await?);
        checks.extend(self.check_plugins());
        checks.extend(self.check_recovery(None).await?);
        checks.push(match self.check_restores().await? {
            Some(broken) => broken,
            None => self.check_backups(now),
        });
        checks.extend(self.check_host());
        checks.extend(self.check_damages());
        {
            let levels = self.levels.lock().unwrap_or_else(PoisonError::into_inner);
            for c in &mut checks {
                c.since = levels
                    .get(&c.subject)
                    .filter(|(level, _)| *level == c.level)
                    .map_or(now, |(_, since)| *since);
            }
        }
        checks.sort_by(|a, b| {
            b.level
                .cmp(&a.level)
                .then_with(|| a.subject.cmp(&b.subject))
        });
        Ok(Report {
            at: now,
            level: checks.iter().map(|c| c.level).max().unwrap_or(Level::Ok),
            checks,
        })
    }

    /// Whether the data of `app` is still only in the countries it asks for:
    /// the configuration may have changed since its deployment.
    async fn check_residency(
        &self,
        app: &hostrix_database::models::App,
    ) -> HostrixResult<Option<Check>> {
        use hostrix_contracts::cloud::{
            Filter, LOCAL_REGION, RegionSpec, ResourceKind, ResourceStore as _,
        };
        let environment = self.stores.environments().production(app.id).await?;
        let Some(current) = environment.current_release else {
            return Ok(None);
        };
        let release = self.stores.releases().get(current).await?;
        let Ok(frozen) = hostrix_release::ReleaseConfig::parse(&release.config) else {
            return Ok(None);
        };
        if frozen.placement.countries.is_empty() {
            return Ok(None);
        }
        let regions = Filter::kind(ResourceKind::Region);
        let regions = self.stores.resources().list(&regions).await?;
        let here = match regions.iter().find(|r| r.name == LOCAL_REGION) {
            Some(region) => region.spec::<RegionSpec>()?.country,
            None => None,
        };
        let leaks = frozen.placement.leaks(here.as_deref(), &self.copies);
        Ok(leaks.map(|why| {
            check(
                Fault::Backup,
                format!("data of {}", app.name),
                Some(app.id),
                Level::Critical,
                why,
            )
            .showing(Symptom::DataAbroad)
        }))
    }

    async fn check_app(&self, app: &hostrix_database::models::App) -> HostrixResult<Vec<Check>> {
        let environment = self.stores.environments().production(app.id).await?;
        let Some(current) = environment.current_release else {
            return Ok(Vec::new());
        };
        let release = self.stores.releases().get(current).await?;
        let config = hostrix_release::ReleaseConfig::parse(&release.config).ok();
        let wanted = config
            .as_ref()
            .map_or(1, |c| usize::from(c.instances.max(1)));
        let subject = format!("app {}", app.name);
        let instances: Vec<_> = self
            .instances
            .of_app(app.id)
            .into_iter()
            .filter(|i| i.release == current && i.process.is_none())
            .collect();
        let looping = self.supervisor.as_ref().is_some_and(|s| {
            instances.iter().any(|i| {
                s.get(i.id)
                    .is_some_and(|w| w.phase == hostrix_supervisor::Phase::GaveUp)
            })
        });
        let running = instances
            .iter()
            .filter(|i| i.status.state == InstanceState::Running)
            .count();
        let unhealthy: Vec<&Instance> = instances
            .iter()
            .filter(|i| i.status.state == InstanceState::Unhealthy)
            .collect();
        let version = release.version;
        let quarantine = self.stores.apps().quarantined(app.id).await?;
        let (fault, symptom, level, message) = if let Some(quarantine) = quarantine {
            (
                Fault::Process,
                Symptom::Quarantined,
                Level::Critical,
                format!(
                    "v{version} is left stopped since {}: {}. Deploy, roll back or restart it once \
                     looked at",
                    quarantine.since.format("%Y-%m-%d %H:%M UTC"),
                    quarantine.reason
                ),
            )
        } else if running == 0 && self.activity.at_rest(app.id) {
            (
                Fault::Process,
                Symptom::Stopped,
                Level::Ok,
                format!("v{version}: asleep until the next request"),
            )
        } else if looping && running > 0 {
            // The others still serve: they are not to be stopped for it.
            (
                Fault::Process,
                Symptom::Missing,
                Level::Warning,
                format!(
                    "v{version}: {running} of {wanted} instances run, another crashes in a loop"
                ),
            )
        } else if looping {
            (
                Fault::Process,
                Symptom::CrashLoop,
                Level::Critical,
                format!("v{version} crashes in a loop"),
            )
        } else if running == 0 && unhealthy.is_empty() {
            (
                Fault::Process,
                Symptom::Stopped,
                Level::Critical,
                format!("v{version}: no instance runs ({wanted} wanted)"),
            )
        } else if !unhealthy.is_empty() {
            // It runs, but is not well: does it still accept a connection?
            let mut deaf = Vec::new();
            for instance in &unhealthy {
                if !faults::accepts(instance.port).await {
                    deaf.push(instance.port.to_string());
                }
            }
            let of = format!("v{version}: {} of {wanted} instance(s)", unhealthy.len());
            let level = if running == 0 {
                Level::Critical
            } else {
                Level::Warning
            };
            if deaf.is_empty() {
                (
                    Fault::Http,
                    Symptom::WrongAnswer,
                    level,
                    format!("{of} answer wrongly to the health check"),
                )
            } else {
                (
                    Fault::Tcp,
                    Symptom::NoConnection,
                    level,
                    format!(
                        "{of} unhealthy, no connection accepted on port {}",
                        deaf.join(", ")
                    ),
                )
            }
        } else if running < wanted {
            (
                Fault::Process,
                Symptom::Missing,
                Level::Warning,
                format!("v{version}: {running} of {wanted} instances run"),
            )
        } else {
            (
                Fault::Process,
                Symptom::Missing,
                Level::Ok,
                format!("v{version}: {running} instance(s) running"),
            )
        };
        let mut checks = vec![check(fault, subject, Some(app.id), level, message).showing(symptom)];
        checks.extend(
            config
                .and_then(|c| c.limits.memory_mib)
                .and_then(|limit| self.check_limit(app, limit)),
        );
        Ok(checks)
    }

    /// The memory of the instances of `app` against the `limit` of each, in
    /// MiB: past it, they are killed.
    fn check_limit(&self, app: &hostrix_database::models::App, limit: u32) -> Option<Check> {
        let points: Vec<_> = self
            .metrics
            .as_ref()?
            .app(app.id, faults::MEMORY_OVER * 2)
            .points
            .iter()
            .filter(|p| p.instances > 0)
            .map(|p| {
                let allowed = (u64::from(limit) << 20) * p.instances as u64;
                (p.at, percent(p.memory_bytes, allowed))
            })
            .collect();
        let used = faults::lasting(&points, faults::MEMORY_OVER)?;
        (used >= 90.0).then(|| {
            check(
                Fault::Memory,
                format!("memory {}", app.name),
                Some(app.id),
                Level::Warning,
                format!("each instance uses {used:.0} % of its {limit} MiB: past it, it is killed"),
            )
            .showing(Symptom::NearLimit)
        })
    }

    /// The answers of `app`, as the proxy counted them at the last looks.
    fn check_traffic(&self, app: &hostrix_database::models::App) -> Option<Check> {
        let seen = self
            .traffic
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&app.id)?
            .recent();
        let level = faults::traffic_level(&seen)?;
        Some(
            check(
                Fault::Http,
                format!("requests {}", app.name),
                Some(app.id),
                level,
                format!(
                    "{:.1} % of its last {} requests failed",
                    seen.error_percent(),
                    seen.requests
                ),
            )
            .showing(Symptom::RequestsFail),
        )
    }

    /// Notes what the proxy counted of each application, for
    /// [`Monitor::check_traffic`].
    async fn look_at_traffic(&self) -> HostrixResult<()> {
        let Some(proxied) = &self.proxy else {
            return Ok(());
        };
        let now = self.clock.now();
        let mut looked = Vec::new();
        for app in self.stores.apps().list().await? {
            let upstreams: Vec<String> = self
                .instances
                .of_app(app.id)
                .into_iter()
                .filter(|i| i.process.is_none() && is_alive(i.status.state))
                .map(|i| format!("127.0.0.1:{}", i.port))
                .collect();
            let Some(counted) = proxied.proxy.upstream_stats(&upstreams).await? else {
                return Ok(());
            };
            let counted: BTreeMap<_, _> = upstreams.into_iter().zip(counted).collect();
            looked.push((app.id, counted));
        }
        let mut traffic = self.traffic.lock().unwrap_or_else(PoisonError::into_inner);
        traffic.retain(|app, _| looked.iter().any(|(id, _)| id == app));
        for (app, counted) in looked {
            traffic.entry(app).or_default().note(now, counted);
        }
        Ok(())
    }

    async fn check_proxy(&self) -> HostrixResult<Option<Check>> {
        let Some(proxied) = &self.proxy else {
            return Ok(None);
        };
        let mut wrong = self.proxy_wrong(proxied).await?;
        if !wrong.is_empty() {
            tokio::time::sleep(LOOK_AGAIN).await;
            wrong = self.proxy_wrong(proxied).await?;
        }
        let (level, message) = if wrong.is_empty() {
            (Level::Ok, "answers, every domain routed".to_owned())
        } else {
            let said: Vec<&str> = wrong.iter().map(|(_, why)| why.as_str()).collect();
            (Level::Critical, said.join("; "))
        };
        // Its ports first: without them, the routes matter little.
        let symptom = wrong
            .iter()
            .map(|(symptom, _)| *symptom)
            .min()
            .unwrap_or(Symptom::ProxyDown);
        Ok(Some(
            check(Fault::Proxy, "proxy".into(), None, level, message).showing(symptom),
        ))
    }

    /// What is wrong with the proxy, now.
    async fn proxy_wrong(&self, proxied: &Proxied) -> HostrixResult<Vec<(Symptom, String)>> {
        let mut wrong = Vec::new();
        if let Err(why) = faults::speaks_http(proxied.http).await {
            wrong.push((Symptom::ProxyDown, format!("port {} {why}", proxied.http)));
        }
        if let Some(https) = proxied.https
            && !faults::accepts(https).await
        {
            wrong.push((
                Symptom::ProxyDown,
                format!("port {https} accepts no connection"),
            ));
        }
        let routes = proxied.proxy.routes().await?;
        for app in self.stores.apps().list().await? {
            let production = self.stores.environments().production(app.id).await?;
            let mut instances = self.instances.of_app(app.id);
            instances.retain(|i| i.process.is_none());
            // Nothing runs: said for the application itself.
            if !instances.iter().any(|i| {
                i.status.state == InstanceState::Running
                    && Some(i.release) == production.current_release
            }) {
                continue;
            }
            let alive: Vec<String> = instances
                .iter()
                .filter(|i| is_alive(i.status.state))
                .map(|i| format!("127.0.0.1:{}", i.port))
                .collect();
            for domain in self.stores.domains().served(app.id).await? {
                if domain.environment != production.id {
                    continue;
                }
                match routes.iter().find(|r| r.domain == domain.hostname) {
                    None => wrong.push((
                        Symptom::NotRouted,
                        format!("{} is not routed", domain.hostname),
                    )),
                    Some(r) if !r.upstreams.iter().any(|u| alive.contains(u)) => wrong.push((
                        Symptom::NotRouted,
                        format!("{} is routed to instances that are gone", domain.hostname),
                    )),
                    Some(_) => {}
                }
            }
        }
        Ok(wrong)
    }

    async fn check_nodes(&self) -> HostrixResult<Vec<Check>> {
        let mut checks = Vec::new();
        for node in self.stores.nodes().list().await? {
            let held = self.stores.nodes().settings(&node.name).await?;
            let (level, message) = match node.state.as_str() {
                "lost" => (
                    Level::Critical,
                    format!(
                        "not heard from since {}, with {} instance(s)",
                        node.last_seen_at.map_or("ever".into(), |at| at
                            .format("%Y-%m-%d %H:%M UTC")
                            .to_string()),
                        node.instances
                    ),
                ),
                "online" if held.held => {
                    let reason = held.reason.unwrap_or_default();
                    // Drained by a person: as they want it.
                    if reason == "drained" {
                        (Level::Ok, "online, drained".to_owned())
                    } else {
                        (
                            Level::Warning,
                            format!("online, takes no instance until reintegrated: {reason}"),
                        )
                    }
                }
                "online" => (Level::Ok, format!("online, {} instance(s)", node.instances)),
                // Never seen yet, or revoked: nothing is expected of it.
                _ => continue,
            };
            checks.push(
                check(
                    Fault::Node,
                    format!("node {}", node.name),
                    None,
                    level,
                    message,
                )
                .showing(if node.state == "lost" {
                    Symptom::NodeLost
                } else {
                    Symptom::NodeHeld
                }),
            );
        }
        checks.extend(self.check_regions().await?);
        Ok(checks)
    }

    /// The regions and the zones lost whole: one trouble, above those of
    /// each of their nodes.
    async fn check_regions(&self) -> HostrixResult<Vec<Check>> {
        use hostrix_contracts::cloud::{Filter, ResourceKind, ResourceState, ResourceStore as _};
        let resources = self.stores.resources();
        let regions = resources.list(&Filter::kind(ResourceKind::Region)).await?;
        let zones = Filter::kind(ResourceKind::AvailabilityZone);
        let zones = resources.list(&zones).await?;
        let mut checks = Vec::new();
        for region in &regions {
            let mut lost = |place: String| {
                checks.push(
                    check(
                        Fault::Node,
                        place,
                        None,
                        Level::Critical,
                        "none of its nodes is heard from".to_owned(),
                    )
                    .showing(Symptom::RegionLost),
                );
            };
            if region.state == ResourceState::Unreachable {
                lost(format!("region {}", region.name));
                continue;
            }
            for zone in zones.iter().filter(|z| z.parent == Some(region.id)) {
                if zone.state == ResourceState::Unreachable {
                    lost(format!("zone {}/{}", region.name, zone.name));
                }
            }
        }
        Ok(checks)
    }

    /// The plugins. Never critical: the applications run without them.
    fn check_plugins(&self) -> Vec<Check> {
        let Some(source) = &self.plugins else {
            return Vec::new();
        };
        let seen = source.plugins().into_iter();
        seen.map(|plugin| {
            // Held first: it will not run again whatever its last run did.
            let (level, message, symptom) = match (plugin.held, plugin.failing) {
                (Some(why), _) => (
                    Level::Warning,
                    format!("does not run until a person decides: {why}"),
                    Symptom::PluginHeld,
                ),
                (None, Some(why)) => (Level::Warning, why, Symptom::PluginDown),
                (None, None) => (Level::Ok, plugin.said, Symptom::PluginDown),
            };
            check(
                Fault::Process,
                format!("plugin {}", plugin.name),
                None,
                level,
                message,
            )
            .showing(symptom)
        })
        .collect()
    }

    /// What was damaged when it was last read: the server as a whole, and
    /// each application whose release is.
    fn check_damages(&self) -> Vec<Check> {
        let damages = self.damages.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((at, damages)) = damages.as_ref() else {
            return Vec::new();
        };
        let of_server: Vec<_> = damages.iter().filter(|d| d.app.is_none()).collect();
        let (level, message) = if of_server.is_empty() {
            (
                Level::Ok,
                format!("sound, read on {}", at.format("%Y-%m-%d %H:%M UTC")),
            )
        } else {
            let said: Vec<&str> = of_server.iter().map(|d| d.what.as_str()).collect();
            (Level::Critical, format!("damaged: {}", said.join("; ")))
        };
        let symptom = of_server
            .iter()
            .map(|d| d.symptom)
            .min()
            .unwrap_or(Symptom::DatabaseDamaged);
        let mut checks = vec![
            check(Fault::Corruption, "integrity".into(), None, level, message).showing(symptom),
        ];
        let mut apps: BTreeMap<&str, (AppId, Vec<&str>)> = BTreeMap::new();
        for damage in damages {
            if let Some((app, name)) = &damage.app {
                apps.entry(name)
                    .or_insert_with(|| (*app, Vec::new()))
                    .1
                    .push(&damage.what);
            }
        }
        for (name, (app, what)) in apps {
            checks.push(
                check(
                    Fault::Corruption,
                    format!("artifact {name}"),
                    Some(app),
                    Level::Critical,
                    format!("damaged: {}", what.join("; ")),
                )
                .showing(Symptom::ArtifactDamaged),
            );
        }
        checks
    }

    /// Reads what is kept again, now.
    pub async fn read_again(&self) {
        if let Some(integrity) = &self.integrity {
            let found = integrity.damages().await;
            *self.damages.lock().unwrap_or_else(PoisonError::into_inner) =
                Some((self.clock.now(), found));
        }
    }

    async fn check_certificate(
        &self,
        domain: &hostrix_database::models::Domain,
        now: DateTime<Utc>,
    ) -> Option<Check> {
        let subject = format!("certificate {}", domain.hostname);
        let found = |symptom, level, message: String| {
            Some(
                check(
                    Fault::Certificate,
                    subject.clone(),
                    Some(domain.app),
                    level,
                    message,
                )
                .showing(symptom),
            )
        };
        if domain.tls == TlsStatus::Active
            && let Some(proxied) = &self.proxy
            && !proxied.proxy.serves_https(&domain.hostname).await
        {
            return found(
                Symptom::CertificateMissing,
                Level::Warning,
                "issued, but not on this server: the domain is served over HTTP".into(),
            );
        }
        match (domain.tls, domain.tls_expires_at) {
            (TlsStatus::Failed, _) => found(
                Symptom::CertificateFailed,
                Level::Warning,
                "could not be issued".into(),
            ),
            (TlsStatus::Active, Some(until)) => {
                let days = (until - now).num_days();
                if until <= now {
                    found(
                        Symptom::CertificateEnds,
                        Level::Critical,
                        format!("expired on {}", until.format("%Y-%m-%d")),
                    )
                } else if days < 7 {
                    found(
                        Symptom::CertificateEnds,
                        Level::Critical,
                        format!("expires in {days} day(s)"),
                    )
                } else if days < 21 {
                    found(
                        Symptom::CertificateEnds,
                        Level::Warning,
                        format!("expires in {days} days: not renewed yet"),
                    )
                } else {
                    found(
                        Symptom::CertificateEnds,
                        Level::Ok,
                        format!("valid {days} more days"),
                    )
                }
            }
            _ => None,
        }
    }

    /// The backups of `app`, when it has a policy of its own.
    async fn check_app_backups(
        &self,
        app: &hostrix_database::models::App,
    ) -> HostrixResult<Option<Check>> {
        use hostrix_backup::Health;
        let Some(own) = &self.app_backups else {
            return Ok(None);
        };
        let standing = own.standing(app.id).await?;
        let last = standing.backups.first().map_or_else(
            || "none was made yet".to_owned(),
            |b| format!("last made {}", b.taken_at.format("%Y-%m-%d %H:%M UTC")),
        );
        let why = standing.error.unwrap_or_default();
        let (level, message, symptom) = match standing.health {
            Health::Off | Health::Empty => return Ok(None),
            Health::Waiting | Health::Fine => (Level::Ok, last, None),
            Health::Partial => (Level::Warning, format!("{last}, but not to {why}"), None),
            Health::Late => (
                Level::Critical,
                format!("{last}, one is due every {} h", standing.policy.every_hours),
                Some(Symptom::BackupLate),
            ),
            Health::Broken => (Level::Critical, why, Some(Symptom::BackupBroken)),
            Health::Failed => (
                Level::Critical,
                format!("the last backup failed: {why} ({last})"),
                Some(Symptom::BackupFailed),
            ),
        };
        let found = check(
            Fault::Backup,
            format!("backups of {}", app.name),
            Some(app.id),
            level,
            message,
        );
        Ok(Some(match symptom {
            Some(symptom) => found.showing(symptom),
            None => found,
        }))
    }

    /// The objectives of `app` (of the server when `None`): whether what
    /// would be lost now, and the time the last restore took, are within.
    /// Nothing without an objective, nor without any data to lose.
    async fn check_recovery(
        &self,
        app: Option<&hostrix_database::models::App>,
    ) -> HostrixResult<Option<Check>> {
        let Some(own) = &self.app_backups else {
            return Ok(None);
        };
        if let Some(app) = app
            && own.is_empty(app.id)?
        {
            return Ok(None);
        }
        let found = own.recovery(app.map(|app| app.id), 0).await?;
        let (rpo, rto) = (&found.rpo, &found.rto);
        if rpo.objective_hours.is_none() && rto.objective_minutes.is_none() {
            return Ok(None);
        }
        let mut over = Vec::new();
        if let (Some(false), Some(hours), Some(secs)) = (rpo.met, rpo.objective_hours, rpo.now_secs)
        {
            over.push(format!(
                "{} h of data would be lost, {hours} h may be",
                secs / 3600
            ));
        }
        if let (Some(false), Some(allowed), Some(secs)) =
            (rto.met, rto.objective_minutes, rto.last_secs)
        {
            over.push(format!(
                "the last restore took {} min, {allowed} min may pass",
                (secs + 59) / 60
            ));
        }
        let level = match (rpo.met, rto.met) {
            (Some(false), _) => Level::Critical,
            (_, Some(false)) => Level::Warning,
            _ => Level::Ok,
        };
        let check = check(
            Fault::Backup,
            match app {
                Some(app) => format!("recovery of {}", app.name),
                None => "recovery".into(),
            },
            app.map(|app| app.id),
            level,
            if over.is_empty() {
                "within its objectives".into()
            } else {
                over.join("; ")
            },
        );
        Ok(Some(if rpo.met == Some(false) {
            check.showing(Symptom::BackupLate)
        } else {
            check
        }))
    }

    /// A backup of the server that is kept and was found not to restore.
    async fn check_restores(&self) -> HostrixResult<Option<Check>> {
        if self.app_backups.is_none() {
            return Ok(None);
        }
        let checks = self.stores.backups().checks(None).await?;
        Ok(hostrix_backup::checks::broken(&checks).map(|broken| {
            check(
                Fault::Backup,
                "backups".into(),
                None,
                Level::Critical,
                format!(
                    "{} of `{}` does not restore: {}",
                    broken.backup,
                    broken.destination,
                    broken.error.as_deref().unwrap_or_default()
                ),
            )
            .showing(Symptom::BackupBroken)
        }))
    }

    fn check_backups(&self, now: DateTime<Utc>) -> Check {
        let subject = "backups".to_owned();
        let Some(backups) = &self.backups else {
            return check(
                Fault::Backup,
                subject,
                None,
                Level::Warning,
                "no backup destination is configured".into(),
            )
            .showing(Symptom::BackupNone);
        };
        let state = backups.state();
        let late = chrono::Duration::from_std(backups.every() * 2).unwrap_or_default();
        if let Some(Err(why)) = &state.last_drill {
            return check(
                Fault::Backup,
                subject,
                None,
                Level::Critical,
                format!("the last backup does not restore: {why}"),
            )
            .showing(Symptom::BackupBroken);
        }
        if let Some(error) = &state.last_error {
            return check(
                Fault::Backup,
                subject,
                None,
                Level::Critical,
                format!("the last backup failed: {error}"),
            )
            .showing(Symptom::BackupFailed);
        }
        match state.last_success_at {
            Some(at) if now - at > late => check(
                Fault::Backup,
                subject,
                None,
                Level::Critical,
                format!(
                    "the last backup is from {}",
                    at.format("%Y-%m-%d %H:%M UTC")
                ),
            )
            .showing(Symptom::BackupLate),
            Some(at) => check(
                Fault::Backup,
                subject,
                None,
                Level::Ok,
                format!(
                    "last made {}{}",
                    at.format("%Y-%m-%d %H:%M UTC"),
                    if matches!(state.last_drill, Some(Ok(_))) {
                        ", proved to restore"
                    } else {
                        ""
                    }
                ),
            ),
            // None yet since this start: late only once its time is past.
            None if now - self.started > late => check(
                Fault::Backup,
                subject,
                None,
                Level::Critical,
                "no backup was made".into(),
            )
            .showing(Symptom::BackupLate),
            None => check(
                Fault::Backup,
                subject,
                None,
                Level::Ok,
                "the first backup is to come".into(),
            ),
        }
    }

    /// The disk, the memory and the processors of the server.
    fn check_host(&self) -> Vec<Check> {
        let Some(metrics) = &self.metrics else {
            return Vec::new();
        };
        let history = metrics.host(faults::CPU_OVER * 3 / 2);
        let mut checks = Vec::new();
        if let Some(host) = history.latest.filter(|h| h.disk_total > 0) {
            let used = percent(host.disk_used, host.disk_total);
            let level = if used >= 95.0 {
                Level::Critical
            } else if used >= 90.0 {
                Level::Warning
            } else {
                Level::Ok
            };
            checks.push(
                check(
                    Fault::Disk,
                    "disk".into(),
                    None,
                    level,
                    format!(
                        "{used:.0} % used ({} of {} GiB)",
                        host.disk_used >> 30,
                        host.disk_total >> 30
                    ),
                )
                .showing(Symptom::DiskFull),
            );
        }
        let memory: Vec<_> = history
            .points
            .iter()
            .filter(|p| p.memory_total > 0)
            .map(|p| (p.at, percent(p.memory_used, p.memory_total)))
            .collect();
        if let Some(used) = faults::lasting(&memory, faults::MEMORY_OVER) {
            checks.push(
                check(
                    Fault::Memory,
                    "memory".into(),
                    None,
                    faults::memory_level(used),
                    format!("{used:.0} % used over the last 3 minutes"),
                )
                .showing(Symptom::MemoryShort),
            );
        }
        let cpu: Vec<_> = history
            .points
            .iter()
            .map(|p| (p.at, p.cpu_percent))
            .collect();
        if let Some(used) = faults::lasting(&cpu, faults::CPU_OVER) {
            // Busy is not broken: never critical.
            let level = if used >= 95.0 {
                Level::Warning
            } else {
                Level::Ok
            };
            checks.push(
                check(
                    Fault::Cpu,
                    "processors".into(),
                    None,
                    level,
                    format!("{used:.0} % used at least over the last 10 minutes"),
                )
                .showing(Symptom::Busy),
            );
        }
        checks
    }

    /// The rules people added, on what the metrics kept.
    fn check_rules(&self, apps: &[hostrix_database::models::App]) -> Vec<Check> {
        let Some(metrics) = &self.metrics else {
            return Vec::new();
        };
        let apps: Vec<(AppId, &str)> = apps.iter().map(|a| (a.id, a.name.as_str())).collect();
        rules::check(&self.rules, &apps, metrics.as_ref())
    }

    /// Checks, then alerts on what got worse, and says what is fine again.
    pub async fn watch(&self) -> HostrixResult<Report> {
        if let Err(error) = self.look_at_traffic().await {
            tracing::warn!(%error, "the requests were not looked at");
        }
        let report = self.check().await?;
        let mut levels = self.levels.lock().unwrap_or_else(PoisonError::into_inner);
        for c in &report.checks {
            let before = levels
                .insert(c.subject.clone(), (c.level, c.since))
                .map_or(Level::Ok, |(level, _)| level);
            let severity = match c.level {
                Level::Critical if before < Level::Critical => Some(Severity::Critical),
                Level::Warning if before < Level::Warning => Some(Severity::Warning),
                Level::Ok if before > Level::Ok => Some(Severity::Info),
                _ => None,
            };
            if let Some(severity) = severity {
                self.events.publish(Event::new(
                    self.clock.as_ref(),
                    c.app,
                    EventKind::Alert {
                        severity,
                        message: format!("{}: {}", c.subject, c.message),
                    },
                ));
            }
        }
        // Subjects gone (an application deleted) are forgotten.
        levels.retain(|subject, _| report.checks.iter().any(|c| c.subject == *subject));
        drop(levels);
        self.reports.send_replace(Some(Arc::new(report.clone())));
        Ok(report)
    }

    /// Watches every `every` until `stop` turns true. The first time once
    /// `every` has passed: at start, what ran before is still coming back.
    pub async fn run(
        self: Arc<Self>,
        every: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let reading = tokio::spawn(Arc::clone(&self).keep_reading(every, stop.clone()));
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            if let Err(error) = self.watch().await {
                tracing::warn!(%error, "the server was not checked");
            }
        }
        let _ = reading.await;
    }

    /// Reads what is kept again every day, apart: it takes a while.
    async fn keep_reading(
        self: Arc<Self>,
        first: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + first, READ_AGAIN);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            self.read_again().await;
        }
    }
}

#[cfg(test)]
mod tests;
