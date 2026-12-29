//! A deployment, shown on its commit in GitHub: a check run `HOSTRIX · shop
//! (production)` that goes from queued to each step, then to success or
//! failure. When the App may not write checks (no `checks: write`
//! permission), a commit status is written instead. The address of a preview
//! is said in its pull request, in one comment kept up to date.
//!
//! [`CheckReporter`] follows the deployment events of the bus; it learns
//! the repository and commit of a deployment from a [`Deployments`] source
//! (the database, in `hostrixd`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::prelude::*;
use serde_json::{Value, json};

use crate::{GitHubApp, Method, api_error};

/// GitHub cuts the text of a check run beyond this.
const MAX_TEXT: usize = 60_000;

/// What GitHub needs to know about a deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentTarget {
    /// The repository (`owner/name`).
    pub repository: String,
    /// The commit deployed.
    pub commit: String,
    /// The application.
    pub app: String,
    /// The environment (`production`).
    pub environment: String,
    /// The page of the deployment in the dashboard, if HOSTRIX has an address.
    pub details_url: Option<String>,
    /// The pull request it is a preview of, when it answers somewhere.
    pub preview: Option<PreviewTarget>,
}

/// The preview of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewTarget {
    /// The number of the pull request.
    pub number: u64,
    /// Where it answers.
    pub url: String,
}

/// How many pages of a hundred comments are read to find the one to change.
const COMMENT_PAGES: usize = 10;

/// Where the reporter learns what a deployment is.
#[async_trait::async_trait]
pub trait Deployments: Send + Sync {
    /// The repository and commit of `deployment`; `None` when it does not
    /// come from GitHub.
    async fn target(&self, deployment: DeploymentId) -> HostrixResult<Option<DeploymentTarget>>;
}

/// How a deployment is shown on its commit.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    /// As a check run.
    Check { installation: u64, run: u64 },
    /// As commit statuses (the App may not write checks).
    Status { installation: u64 },
}

#[derive(Debug, Clone)]
struct Report {
    target: DeploymentTarget,
    shown: Shown,
}

fn cut(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_string();
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

impl GitHubApp {
    /// The installation of the App that covers `repository`.
    pub async fn installation_for(&self, repository: &str) -> HostrixResult<u64> {
        if hostrix_core::repository::host(repository).is_some() {
            return Err(HostrixError::not_found("GitHub repository", repository));
        }
        let path = format!("/repos/{repository}/installation");
        let answer = self.as_app(Method::Get, path, None).await?;
        if answer.status != 200 {
            return Err(api_error(
                &answer,
                &format!("the installation of {repository}"),
            ));
        }
        answer.body["id"].as_u64().ok_or_else(|| {
            HostrixError::Unavailable("GitHub sent an installation without an id".into())
        })
    }

    /// Creates a check run on `commit`; its id.
    pub async fn create_check_run(
        &self,
        installation: u64,
        repository: &str,
        body: Value,
    ) -> HostrixResult<u64> {
        let path = format!("/repos/{repository}/check-runs");
        let answer = self
            .request(installation, Method::Post, &path, Some(body))
            .await?;
        if answer.status != 201 {
            return Err(api_error(&answer, &format!("a check run on {repository}")));
        }
        answer.body["id"].as_u64().ok_or_else(|| {
            HostrixError::Unavailable("GitHub sent a check run without an id".into())
        })
    }

    /// Changes a check run.
    pub async fn update_check_run(
        &self,
        installation: u64,
        repository: &str,
        run: u64,
        body: Value,
    ) -> HostrixResult<()> {
        let path = format!("/repos/{repository}/check-runs/{run}");
        let answer = self
            .request(installation, Method::Patch, &path, Some(body))
            .await?;
        if answer.status != 200 {
            return Err(api_error(
                &answer,
                &format!("check run {run} on {repository}"),
            ));
        }
        Ok(())
    }

    /// Says `text` in the pull request `number`, in the comment this App
    /// wrote with `mark` before, or in a new one.
    pub async fn say_in_pull_request(
        &self,
        installation: u64,
        repository: &str,
        number: u64,
        mark: &str,
        text: &str,
    ) -> HostrixResult<()> {
        let what = format!("a comment on {repository}#{number}");
        let base = format!("/repos/{repository}/issues");
        // Hidden in what people read.
        let mark = format!("<!-- {mark} -->");
        let mut written = None;
        for page in 1..=COMMENT_PAGES {
            let path = format!("{base}/{number}/comments?per_page=100&page={page}");
            let answer = self.request(installation, Method::Get, &path, None).await?;
            if answer.status != 200 {
                return Err(api_error(&answer, &what));
            }
            let comments = answer.body.as_array().cloned().unwrap_or_default();
            written = comments
                .iter()
                .find(|c| {
                    // Anyone may write the mark: ours is by this App.
                    self.is(&c["performed_via_github_app"])
                        && c["body"].as_str().is_some_and(|b| b.starts_with(&mark))
                })
                .and_then(|c| c["id"].as_u64());
            if written.is_some() || comments.len() < 100 {
                break;
            }
        }
        let (method, path, done) = match written {
            Some(id) => (Method::Patch, format!("{base}/comments/{id}"), 200),
            None => (Method::Post, format!("{base}/{number}/comments"), 201),
        };
        let body = json!({ "body": format!("{mark}\n{text}") });
        let answer = self
            .request(installation, method, &path, Some(body))
            .await?;
        if answer.status != done {
            return Err(api_error(&answer, &what));
        }
        Ok(())
    }

    /// Writes a commit status: `state` is `pending`, `success`, `failure` or `error`.
    pub async fn commit_status(
        &self,
        installation: u64,
        repository: &str,
        commit: &str,
        body: Value,
    ) -> HostrixResult<()> {
        let path = format!("/repos/{repository}/statuses/{commit}");
        let answer = self
            .request(installation, Method::Post, &path, Some(body))
            .await?;
        if answer.status != 201 {
            return Err(api_error(
                &answer,
                &format!("a status on {repository}@{commit}"),
            ));
        }
        Ok(())
    }
}

/// Shows the deployments on their commits.
pub struct CheckReporter {
    github: GitHubApp,
    deployments: Arc<dyn Deployments>,
    clock: SharedClock,
    reports: Mutex<HashMap<DeploymentId, Report>>,
}

impl std::fmt::Debug for CheckReporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckReporter")
            .field("following", &self.reports().len())
            .finish_non_exhaustive()
    }
}

impl CheckReporter {
    /// A reporter writing through `github`.
    pub fn new(github: GitHubApp, deployments: Arc<dyn Deployments>, clock: SharedClock) -> Self {
        Self {
            github,
            deployments,
            clock,
            reports: Mutex::default(),
        }
    }

    fn reports(&self) -> std::sync::MutexGuard<'_, HashMap<DeploymentId, Report>> {
        self.reports.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many deployments are being shown.
    pub fn following(&self) -> usize {
        self.reports().len()
    }

    fn name(target: &DeploymentTarget) -> String {
        format!("HOSTRIX · {} ({})", target.app, target.environment)
    }

    async fn begin(&self, deployment: DeploymentId) -> HostrixResult<Option<Report>> {
        if !self.github.is_connected() {
            return Ok(None);
        }
        let Some(target) = self.deployments.target(deployment).await? else {
            return Ok(None);
        };
        let installation = match self.github.installation_for(&target.repository).await {
            Ok(id) => id,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                tracing::debug!(repository = %target.repository, "the GitHub App is not installed there");
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let mut body = json!({
            "name": Self::name(&target),
            "head_sha": target.commit,
            "status": "queued",
            "external_id": deployment.to_string(),
            "output": { "title": "Queued", "summary": "The deployment waits for its turn." }
        });
        if let Some(url) = &target.details_url {
            body["details_url"] = json!(url);
        }
        let shown = match self
            .github
            .create_check_run(installation, &target.repository, body)
            .await
        {
            Ok(run) => Shown::Check { installation, run },
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                tracing::info!(repository = %target.repository, "no permission to write checks: commit statuses instead");
                Shown::Status { installation }
            }
            Err(e) => return Err(e),
        };
        let report = Report { target, shown };
        self.reports().insert(deployment, report.clone());
        if matches!(report.shown, Shown::Status { .. }) {
            self.status(&report, "pending", "Queued").await?;
        }
        Ok(Some(report))
    }

    /// Says in its pull request where a preview answers.
    async fn preview(&self, report: &Report) -> HostrixResult<()> {
        let target = &report.target;
        let Some(preview) = &target.preview else {
            return Ok(());
        };
        let (Shown::Check { installation, .. } | Shown::Status { installation }) = report.shown;
        let commit = target.commit.get(..7).unwrap_or(&target.commit);
        let text = format!(
            "**{}** answers at {} (commit {commit}). This preview goes when the pull request is \
             closed, or once nothing was pushed to it for a while.",
            target.app, preview.url
        );
        self.github
            .say_in_pull_request(
                installation,
                &target.repository,
                preview.number,
                &format!("hostrix: preview of {}", target.app),
                &text,
            )
            .await
    }

    async fn status(&self, report: &Report, state: &str, description: &str) -> HostrixResult<()> {
        let Shown::Status { installation } = report.shown else {
            return Ok(());
        };
        let mut description = description.to_string();
        // GitHub keeps 140 characters of a status.
        if description.chars().count() > 140 {
            description = description.chars().take(139).collect::<String>() + "…";
        }
        let mut body = json!({
            "state": state,
            "description": description,
            "context": Self::name(&report.target),
        });
        if let Some(url) = &report.target.details_url {
            body["target_url"] = json!(url);
        }
        self.github
            .commit_status(
                installation,
                &report.target.repository,
                &report.target.commit,
                body,
            )
            .await
    }

    async fn update(&self, report: &Report, body: Value) -> HostrixResult<()> {
        match report.shown {
            Shown::Check { installation, run } => {
                self.github
                    .update_check_run(installation, &report.target.repository, run, body)
                    .await
            }
            Shown::Status { .. } => Ok(()),
        }
    }

    /// Shows one event, when it is about a deployment.
    pub async fn handle(&self, event: &Event) -> HostrixResult<()> {
        let now = self.clock.now();
        match &event.kind {
            EventKind::DeploymentQueued { deployment, .. } => {
                self.begin(*deployment).await?;
            }
            EventKind::DeploymentStep {
                deployment,
                step,
                name,
                status,
                ..
            } => {
                if *status != StepStatus::Running {
                    return Ok(());
                }
                let report = self.reports().get(deployment).cloned();
                let Some(report) = (match report {
                    Some(report) => Some(report),
                    None => self.begin(*deployment).await?,
                }) else {
                    return Ok(());
                };
                let title = format!("Step {step}/19: {name}");
                self.update(&report, json!({
                    "status": "in_progress",
                    "started_at": if *step == 1 { Some(now) } else { None },
                    "output": { "title": title, "summary": format!("HOSTRIX is at step {step} of 19: {name}.") }
                }))
                .await?;
                self.status(&report, "pending", &title).await?;
            }
            EventKind::DeploymentSucceeded {
                deployment,
                release,
            } => {
                let Some(report) = self.reports().remove(deployment) else {
                    return Ok(());
                };
                self.update(&report, json!({
                    "status": "completed",
                    "conclusion": "success",
                    "completed_at": now,
                    "output": { "title": "Deployed", "summary": format!("Release `{release}` is live.") }
                }))
                .await?;
                self.status(&report, "success", "Deployed").await?;
                self.preview(&report).await?;
            }
            EventKind::DeploymentFailed { deployment, error } => {
                let Some(report) = self.reports().remove(deployment) else {
                    return Ok(());
                };
                self.update(
                    &report,
                    json!({
                        "status": "completed",
                        "conclusion": "failure",
                        "completed_at": now,
                        "output": {
                            "title": "The deployment failed",
                            "summary": "The previous release keeps running.",
                            "text": cut(error)
                        }
                    }),
                )
                .await?;
                self.status(&report, "failure", &format!("Failed: {error}"))
                    .await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Subscribes to the deployment events of `bus` now, and returns the
    /// task that shows them until the bus is gone.
    pub fn follow(
        self: Arc<Self>,
        bus: &hostrix_events::EventBus,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let filter = hostrix_events::Filter::all()
            .kind("deployment_queued")
            .kind("deployment_step")
            .kind("deployment_succeeded")
            .kind("deployment_failed");
        self.run(bus.every(filter))
    }

    /// Shows the events of `events`. A failure to reach GitHub is logged:
    /// deployments never wait for GitHub.
    pub async fn run(self: Arc<Self>, mut events: hostrix_events::Subscription) {
        while let Some(event) = events.next().await {
            if let Err(e) = self.handle(&event).await {
                tracing::warn!(error = %e, event = event.kind.name(), "could not show the deployment on GitHub");
            }
        }
    }
}
