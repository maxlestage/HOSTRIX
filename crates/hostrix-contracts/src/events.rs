//! What happens in HOSTRIX, as events: a deployment step, a line of a build, an
//! instance that crashes… The layers publish them through an [`EventSink`]; the
//! bus of `hostrix-events` delivers them to the dashboard, the alerts and the logs.

use serde::{Deserialize, Serialize};

use crate::model::InstanceState;
use hostrix_core::clock::{Clock, Timestamp};
use hostrix_core::id::{
    AppId, BuildId, DeploymentId, EventId, InstanceId, OrganizationId, ReleaseId, SnapshotId,
};

/// One thing that happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Its identifier, ordered by time.
    pub id: EventId,
    /// When it happened.
    pub at: Timestamp,
    /// The application concerned, if any.
    pub app: Option<AppId>,
    /// What happened.
    #[serde(flatten)]
    pub kind: EventKind,
}

impl Event {
    /// An event happening now, according to `clock`.
    pub fn new(clock: &dyn Clock, app: Option<AppId>, kind: EventKind) -> Self {
        Self {
            id: EventId::new(),
            at: clock.now(),
            app,
            kind,
        }
    }
}

/// The state of a step of a deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// It started.
    Running,
    /// It finished well.
    Succeeded,
    /// It failed.
    Failed,
    /// It was not needed.
    Skipped,
}

/// How serious an alert is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// For information.
    Info,
    /// Needs attention soon.
    Warning,
    /// Needs attention now.
    Critical,
}

fn production() -> String {
    "production".to_owned()
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventKind {
    /// An application was created.
    AppCreated,
    /// An application was deleted.
    AppDeleted,
    /// A deployment was asked for.
    DeploymentQueued {
        /// The deployment.
        deployment: DeploymentId,
        /// The commit deployed.
        commit: String,
    },
    /// A step of a deployment changed.
    DeploymentStep {
        /// The deployment.
        deployment: DeploymentId,
        /// Its number in the workflow (1 to 19).
        step: u8,
        /// Its name.
        name: String,
        /// Its state.
        status: StepStatus,
        /// How long it took, once it is over.
        #[serde(default)]
        duration_ms: Option<u64>,
        /// Why it was skipped or failed.
        #[serde(default)]
        note: Option<String>,
    },
    /// A deployment is live.
    DeploymentSucceeded {
        /// The deployment.
        deployment: DeploymentId,
        /// The release now running.
        release: ReleaseId,
    },
    /// A deployment failed; the previous release keeps running.
    DeploymentFailed {
        /// The deployment.
        deployment: DeploymentId,
        /// Why.
        error: String,
    },
    /// A step of a build changed.
    BuildStep {
        /// The build.
        build: BuildId,
        /// Its number in the pipeline, from 1.
        step: u8,
        /// Its name.
        name: String,
        /// Its state.
        status: StepStatus,
        /// How long it took, once it is over.
        duration_ms: Option<u64>,
    },
    /// A person switched the mode of an application: the running commit is
    /// deployed again in the new mode.
    ModeSwitchRequested {
        /// The mode asked for (`None`: let HOSTRIX choose again).
        mode: Option<crate::model::ExecutionMode>,
        /// The mode before, restored when the switch fails.
        previous: Option<crate::model::ExecutionMode>,
    },
    /// A person asked to go back to an earlier release.
    RollbackRequested {
        /// The version to go back to (`None`: the one before the current).
        to_version: Option<i64>,
        /// Even over a destructive migration.
        #[serde(default)]
        force: bool,
        /// The environment.
        #[serde(default = "production")]
        environment: String,
    },
    /// A person asked to start the release of an environment again.
    RestartRequested {
        /// The environment.
        #[serde(default = "production")]
        environment: String,
    },
    /// A person asked to scale an environment by hand.
    ScaleRequested {
        /// The environment (`production`).
        environment: String,
        /// How many instances; `None`: as many as now.
        instances: Option<u16>,
        /// The memory of each, in MiB; `None`: as now.
        memory_mib: Option<u32>,
        /// The CPU of each, in thousandths of a core; `None`: as now.
        cpu_millis: Option<u32>,
    },
    /// A canary release was watched at a share of the traffic.
    CanaryStep {
        /// The environment.
        environment: hostrix_core::id::EnvironmentId,
        /// The version of the release.
        version: i64,
        /// Its share of the traffic, in percent.
        percent: u32,
        /// The requests it got.
        requests: u64,
        /// Those that failed.
        errors: u64,
        /// The 95th percentile of its latency, in milliseconds.
        p95_ms: Option<u64>,
        /// What follows (`next`, `promoted`, `back`).
        outcome: String,
    },
    /// A repair was asked, started, or ended.
    RepairChanged {
        /// The repair.
        repair: i64,
        /// What is wrong (`app shop`).
        subject: String,
        /// What repairs it (`restart`).
        action: String,
        /// How it is (`asked`, `running`, `done`, `failed`, `refused`,
        /// `expired`, `obsolete`).
        state: String,
    },
    /// An incident began, changed, or ended.
    IncidentChanged {
        /// The incident.
        incident: i64,
        /// What is wrong (`app shop`).
        subject: String,
        /// As bad as it got (`warning`, `critical`).
        level: String,
        /// Whether it is over.
        ended: bool,
    },
    /// A person asked to deploy an environment other than production.
    DeployRequested {
        /// The environment (`staging`).
        environment: String,
        /// The commit; `None`: the tip of the branch the environment
        /// follows.
        commit: Option<String>,
        /// Built again, even when nothing changed in its files.
        #[serde(default)]
        rebuild: bool,
        /// Another service asked for it, at the address given to it.
        #[serde(default)]
        hook: bool,
    },
    /// An environment was deleted: its instances stop.
    EnvironmentDeleted {
        /// The environment.
        environment: hostrix_core::id::EnvironmentId,
        /// Its name.
        name: String,
    },
    /// A node of the cluster changed state.
    NodeChanged {
        /// The node.
        node: String,
        /// `online`, `lost` or `revoked`.
        state: String,
    },
    /// The nodes of a region, or of one of its zones, stopped answering or
    /// answer again.
    RegionChanged {
        /// The region.
        region: String,
        /// Its zone; none: all of it.
        zone: Option<String>,
        /// `active`, `degraded` or `unreachable`.
        state: crate::cloud::ResourceState,
    },
    /// A line written by a build.
    BuildLog {
        /// The build.
        build: BuildId,
        /// The line.
        line: String,
    },
    /// An instance changed state.
    InstanceChanged {
        /// The instance.
        instance: InstanceId,
        /// Its new state.
        state: InstanceState,
    },
    /// The supervisor restarts an instance that crashed, after a delay
    /// that grows with each crash.
    InstanceRestarting {
        /// The instance.
        instance: InstanceId,
        /// Its restart in a row (1 for the first).
        attempt: u32,
        /// How long the supervisor waits before starting it again.
        delay_ms: u64,
    },
    /// An instance crashed too often in too short a time: the supervisor
    /// no longer restarts it.
    CrashLoop {
        /// The instance.
        instance: InstanceId,
        /// How many crashes.
        crashes: u32,
        /// Within how many seconds.
        window_secs: u64,
    },
    /// A domain of an application was added, verified, or removed: its
    /// routes change.
    DomainChanged {
        /// The domain.
        domain: String,
        /// Whether it is verified (false once removed).
        verified: bool,
    },
    /// An environment was closed for works, opened again, or asks its
    /// visitors for another password, or for none.
    SiteChanged {
        /// The environment.
        environment: String,
        /// Whether it is closed now.
        closed: bool,
    },
    /// A certificate was issued or renewed.
    CertificateIssued {
        /// Its domain.
        domain: String,
    },
    /// A backup was made.
    BackupCompleted {
        /// The snapshot saved.
        snapshot: SnapshotId,
    },
    /// Commits or a tag were pushed to a repository.
    GitPushed {
        /// The repository (`owner/name`).
        repository: String,
        /// The branch, when it is one.
        branch: Option<String>,
        /// The tag, when it is one.
        tag: Option<String>,
        /// The commit at the tip.
        commit: String,
        /// Who pushed.
        pusher: String,
        /// The first line of the message of the tip commit.
        message: Option<String>,
        /// Whether this push deploys the application: its branch, with
        /// deployments on push.
        deploy: bool,
    },
    /// A pull request was opened, updated, closed…
    PullRequestChanged {
        /// The repository.
        repository: String,
        /// Its number.
        number: u64,
        /// What happened (`opened`, `synchronize`, `closed`…).
        action: String,
        /// The branch proposed.
        head_branch: String,
        /// Its last commit.
        head_commit: String,
        /// Merged when closed.
        merged: bool,
        /// It comes from a fork: its code is not trusted.
        from_fork: bool,
    },
    /// A release was published.
    ReleasePublished {
        /// The repository.
        repository: String,
        /// Its tag.
        tag: String,
        /// A pre-release.
        prerelease: bool,
    },
    /// What an organisation means to spend this month is spent, or is going
    /// to be: only who may see its bills is told.
    BudgetAlert {
        /// Which one.
        organization: OrganizationId,
        /// What there is to say.
        message: String,
    },
    /// Something is recommended, or what became of it changed: for who may
    /// see what it is about.
    RecommendationChanged {
        /// The recommendation.
        recommendation: i64,
        /// What it is (`oversized`, `cost`).
        what: String,
        /// The organisation it is about, when it is not about an
        /// application.
        organization: Option<OrganizationId>,
        /// How it is (`open`, `applying`, `done`, `failed`, `refused`,
        /// `expired`, `obsolete`).
        state: String,
    },
    /// Something needs attention.
    Alert {
        /// How serious it is.
        severity: Severity,
        /// What it is about.
        message: String,
    },
}

impl EventKind {
    /// The name of every kind.
    pub const NAMES: [&'static str; 32] = [
        "app_created",
        "app_deleted",
        "deployment_queued",
        "deployment_step",
        "deployment_succeeded",
        "deployment_failed",
        "build_step",
        "mode_switch_requested",
        "rollback_requested",
        "restart_requested",
        "scale_requested",
        "canary_step",
        "repair_changed",
        "incident_changed",
        "deploy_requested",
        "environment_deleted",
        "node_changed",
        "region_changed",
        "build_log",
        "instance_changed",
        "instance_restarting",
        "crash_loop",
        "domain_changed",
        "site_changed",
        "certificate_issued",
        "backup_completed",
        "git_pushed",
        "pull_request_changed",
        "release_published",
        "budget_alert",
        "recommendation_changed",
        "alert",
    ];

    /// The stable name of the kind (`deployment_step`…), as written in JSON.
    pub const fn name(&self) -> &'static str {
        match self {
            EventKind::AppCreated => "app_created",
            EventKind::AppDeleted => "app_deleted",
            EventKind::DeploymentQueued { .. } => "deployment_queued",
            EventKind::DeploymentStep { .. } => "deployment_step",
            EventKind::DeploymentSucceeded { .. } => "deployment_succeeded",
            EventKind::DeploymentFailed { .. } => "deployment_failed",
            EventKind::BuildStep { .. } => "build_step",
            EventKind::ModeSwitchRequested { .. } => "mode_switch_requested",
            EventKind::RollbackRequested { .. } => "rollback_requested",
            EventKind::RestartRequested { .. } => "restart_requested",
            EventKind::ScaleRequested { .. } => "scale_requested",
            EventKind::CanaryStep { .. } => "canary_step",
            EventKind::RepairChanged { .. } => "repair_changed",
            EventKind::IncidentChanged { .. } => "incident_changed",
            EventKind::DeployRequested { .. } => "deploy_requested",
            EventKind::EnvironmentDeleted { .. } => "environment_deleted",
            EventKind::NodeChanged { .. } => "node_changed",
            EventKind::RegionChanged { .. } => "region_changed",
            EventKind::BuildLog { .. } => "build_log",
            EventKind::InstanceChanged { .. } => "instance_changed",
            EventKind::InstanceRestarting { .. } => "instance_restarting",
            EventKind::CrashLoop { .. } => "crash_loop",
            EventKind::DomainChanged { .. } => "domain_changed",
            EventKind::SiteChanged { .. } => "site_changed",
            EventKind::CertificateIssued { .. } => "certificate_issued",
            EventKind::BackupCompleted { .. } => "backup_completed",
            EventKind::GitPushed { .. } => "git_pushed",
            EventKind::PullRequestChanged { .. } => "pull_request_changed",
            EventKind::ReleasePublished { .. } => "release_published",
            EventKind::BudgetAlert { .. } => "budget_alert",
            EventKind::RecommendationChanged { .. } => "recommendation_changed",
            EventKind::Alert { .. } => "alert",
        }
    }
}

/// Where the layers publish their events.
pub trait EventSink: Send + Sync {
    /// Publishes an event. Never blocks, never fails: nobody listening is fine.
    fn publish(&self, event: Event);
}

/// A sink that drops every event.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoEvents;

impl EventSink for NoEvents {
    fn publish(&self, _event: Event) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use hostrix_core::clock::ManualClock;

    #[test]
    fn serializes_flat_with_a_type() {
        let clock = ManualClock::default();
        let event = Event::new(
            &clock,
            None,
            EventKind::Alert {
                severity: Severity::Critical,
                message: "disk full".into(),
            },
        );
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "alert");
        assert_eq!(json["severity"], "critical");
        assert_eq!(json["at"], "2026-01-01T00:00:00Z");
        assert_eq!(event.kind.name(), "alert");
        let back: Event = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
        NoEvents.publish(back);
    }

    #[test]
    fn every_kind_is_named_once() {
        use hostrix_core::id::{BuildId, DeploymentId, InstanceId, ReleaseId, SnapshotId};
        let kinds = [
            EventKind::AppCreated,
            EventKind::AppDeleted,
            EventKind::DeploymentQueued {
                deployment: DeploymentId::new(),
                commit: "c".into(),
            },
            EventKind::DeploymentStep {
                deployment: DeploymentId::new(),
                step: 1,
                name: "clone".into(),
                status: StepStatus::Running,
                duration_ms: None,
                note: None,
            },
            EventKind::DeploymentSucceeded {
                deployment: DeploymentId::new(),
                release: ReleaseId::new(),
            },
            EventKind::DeploymentFailed {
                deployment: DeploymentId::new(),
                error: "e".into(),
            },
            EventKind::BuildStep {
                build: BuildId::new(),
                step: 1,
                name: "build".into(),
                status: StepStatus::Succeeded,
                duration_ms: Some(1200),
            },
            EventKind::ModeSwitchRequested {
                mode: Some(crate::model::ExecutionMode::Container),
                previous: None,
            },
            EventKind::RollbackRequested {
                to_version: Some(3),
                force: false,
                environment: "production".into(),
            },
            EventKind::RestartRequested {
                environment: "staging".into(),
            },
            EventKind::ScaleRequested {
                environment: "production".into(),
                instances: Some(3),
                memory_mib: None,
                cpu_millis: Some(500),
            },
            EventKind::CanaryStep {
                environment: hostrix_core::id::EnvironmentId::new(),
                version: 4,
                percent: 10,
                requests: 200,
                errors: 1,
                p95_ms: Some(50),
                outcome: "next".into(),
            },
            EventKind::RepairChanged {
                repair: 7,
                subject: "app shop".into(),
                action: "restart".into(),
                state: "done".into(),
            },
            EventKind::IncidentChanged {
                incident: 3,
                subject: "app shop".into(),
                level: "critical".into(),
                ended: false,
            },
            EventKind::DeployRequested {
                environment: "staging".into(),
                commit: None,
                rebuild: true,
                hook: false,
            },
            EventKind::EnvironmentDeleted {
                environment: hostrix_core::id::EnvironmentId::new(),
                name: "staging".into(),
            },
            EventKind::NodeChanged {
                node: "paris-1".into(),
                state: "lost".into(),
            },
            EventKind::RegionChanged {
                region: "paris".into(),
                zone: None,
                state: crate::cloud::ResourceState::Unreachable,
            },
            EventKind::BuildLog {
                build: BuildId::new(),
                line: "l".into(),
            },
            EventKind::InstanceChanged {
                instance: InstanceId::new(),
                state: InstanceState::Running,
            },
            EventKind::InstanceRestarting {
                instance: InstanceId::new(),
                attempt: 2,
                delay_ms: 2000,
            },
            EventKind::CrashLoop {
                instance: InstanceId::new(),
                crashes: 5,
                window_secs: 300,
            },
            EventKind::DomainChanged {
                domain: "shop.com".into(),
                verified: true,
            },
            EventKind::SiteChanged {
                environment: "production".into(),
                closed: true,
            },
            EventKind::CertificateIssued { domain: "d".into() },
            EventKind::BackupCompleted {
                snapshot: SnapshotId::new(),
            },
            EventKind::GitPushed {
                repository: "max/shop".into(),
                branch: Some("main".into()),
                tag: None,
                commit: "c".into(),
                pusher: "max".into(),
                message: None,
                deploy: true,
            },
            EventKind::PullRequestChanged {
                repository: "max/shop".into(),
                number: 1,
                action: "opened".into(),
                head_branch: "f".into(),
                head_commit: "c".into(),
                merged: false,
                from_fork: false,
            },
            EventKind::ReleasePublished {
                repository: "max/shop".into(),
                tag: "v1".into(),
                prerelease: false,
            },
            EventKind::BudgetAlert {
                organization: OrganizationId::new(),
                message: "80 %".into(),
            },
            EventKind::RecommendationChanged {
                recommendation: 5,
                what: "cost".into(),
                organization: Some(OrganizationId::new()),
                state: "open".into(),
            },
            EventKind::Alert {
                severity: Severity::Info,
                message: "m".into(),
            },
        ];
        let names: Vec<&str> = kinds.iter().map(EventKind::name).collect();
        assert_eq!(names, EventKind::NAMES);
    }
}
