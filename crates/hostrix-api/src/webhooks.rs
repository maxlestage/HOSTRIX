//! The webhooks of GitHub.
//!
//! - `POST /v1/webhooks/github`: a delivery of the GitHub App. Its signature
//!   (`X-Hub-Signature-256`, the webhook secret of the configuration) is
//!   checked before anything else; its identifier (`X-GitHub-Delivery`) is
//!   noted, and the same delivery received again is not handled twice.
//!
//! What it is about becomes HOSTRIX events, one per application connected
//! to the repository (or one without application when none is):
//! `git_pushed` (with `deploy` when the push is on the branch of an
//! application that deploys on push), `pull_request_changed`,
//! `release_published`. An installation removed or suspended drops its token.
//!
//! Answers: `202` accepted, `200` for a `ping` or a delivery already
//! received, `401` for a wrong signature, `503` when no GitHub App is
//! connected.

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::App as AppModel;
use hostrix_webhooks::{Delivery, GitHubEvent, MAX_BODY_BYTES, SIGNATURE_HEADER};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::Serialize;

use crate::{ApiError, ApiState, state};

/// The answer to a delivery.
#[derive(Debug, Serialize)]
struct Received {
    status: &'static str,
    delivery: String,
    event: String,
    /// How many HOSTRIX events it became.
    published: usize,
}

/// Publishes `kind` for each application of `apps`, or once without one.
fn publish_for(
    state: &ApiState,
    apps: &[AppModel],
    kind: impl Fn(&AppModel) -> EventKind,
    none: EventKind,
) -> usize {
    let clock = state.stores.clock().as_ref();
    if apps.is_empty() {
        state.events.publish(Event::new(clock, None, none));
        return 1;
    }
    for app in apps {
        state
            .events
            .publish(Event::new(clock, Some(app.id), kind(app)));
    }
    apps.len()
}

/// Writes in the audit log that GitHub said `action` about `repository`,
/// once for each application it concerns: what a push or a pull request
/// sets off (a deployment, a preview) is traced back to who pushed.
async fn audit_for(
    state: &ApiState,
    apps: &[AppModel],
    action: &str,
    repository: &str,
    details: impl Fn(&AppModel) -> serde_json::Value,
) -> HostrixResult<()> {
    for app in apps {
        let entry = NewEntry::new(Actor::Webhook("github".into()), action)
            .target(repository.to_owned())
            .app(app.id)
            .details(details(app));
        state.stores.audit().record(entry).await?;
    }
    Ok(())
}

/// Turns what GitHub says into HOSTRIX events; how many.
async fn act(state: &ApiState, event: GitHubEvent) -> HostrixResult<usize> {
    // Those that may know of it: the App tells of repositories that are not for
    // everybody.
    let apps = |repository: String, public: bool| async move {
        let mut told = Vec::new();
        for app in state.stores.apps().by_repository(&repository).await? {
            if public || state.stores.apps().repository_given(&app).await? {
                told.push(app);
            } else {
                tracing::warn!(app = %app.name, %repository, "not told: connected by someone the repository is not for");
            }
        }
        HostrixResult::Ok(told)
    };
    Ok(match event {
        GitHubEvent::Push(push) => {
            let apps = apps(push.repository.clone(), push.public).await?;
            let kind = |deploy: bool| EventKind::GitPushed {
                repository: push.repository.clone(),
                branch: push.branch.clone(),
                tag: push.tag.clone(),
                commit: push.after.clone(),
                pusher: push.pusher.clone(),
                message: push.message.clone(),
                deploy,
            };
            let deploys = |app: &AppModel| {
                app.auto_deploy
                    && !push.deleted
                    && push.branch.as_deref() == Some(app.branch.as_str())
            };
            audit_for(state, &apps, "github.push", &push.repository, |app| {
                serde_json::json!({
                    "branch": push.branch,
                    "tag": push.tag,
                    "commit": push.after,
                    "pusher": push.pusher,
                    "forced": push.forced,
                    "deleted": push.deleted,
                    "deploy": deploys(app),
                })
            })
            .await?;
            publish_for(state, &apps, |app| kind(deploys(app)), kind(false))
        }
        GitHubEvent::PullRequest(pr) => {
            let apps = apps(pr.repository.clone(), pr.public).await?;
            audit_for(state, &apps, "github.pull_request", &pr.repository, |_| {
                serde_json::json!({
                    "number": pr.number,
                    "action": pr.action,
                    "branch": pr.head_branch,
                    "commit": pr.head_commit,
                    "merged": pr.merged,
                    "from_fork": pr.from_fork,
                })
            })
            .await?;
            let kind = EventKind::PullRequestChanged {
                repository: pr.repository,
                number: pr.number,
                action: pr.action,
                head_branch: pr.head_branch,
                head_commit: pr.head_commit,
                merged: pr.merged,
                from_fork: pr.from_fork,
            };
            publish_for(state, &apps, |_| kind.clone(), kind.clone())
        }
        GitHubEvent::Release(release)
            if matches!(release.action.as_str(), "published" | "released") =>
        {
            let apps = apps(release.repository.clone(), release.public).await?;
            audit_for(
                state,
                &apps,
                "github.release",
                &release.repository,
                |_| serde_json::json!({ "tag": release.tag, "prerelease": release.prerelease }),
            )
            .await?;
            let kind = EventKind::ReleasePublished {
                repository: release.repository,
                tag: release.tag,
                prerelease: release.prerelease,
            };
            publish_for(state, &apps, |_| kind.clone(), kind.clone())
        }
        GitHubEvent::Installation {
            action,
            id,
            account,
        } => {
            if matches!(action.as_str(), "deleted" | "suspend")
                && let Some(github) = &state.github
            {
                github.forget(id);
            }
            if matches!(
                action.as_str(),
                "created" | "deleted" | "suspend" | "unsuspend"
            ) {
                let entry = NewEntry::new(
                    Actor::Webhook("github".into()),
                    format!("github.installation.{action}"),
                )
                .target(account)
                .details(serde_json::json!({ "installation": id }));
                state.stores.audit().record(entry).await?;
            }
            0
        }
        GitHubEvent::Release(_) | GitHubEvent::Ping | GitHubEvent::Other(_) => 0,
    })
}

async fn github(mut req: Request) -> Result<Response, ApiError> {
    let state = state(&req);
    let secret = state
        .webhook_secret
        .clone()
        .or_else(|| state.github_link.as_ref()?.webhook_secret());
    let Some(secret) = secret else {
        return Err(ApiError(HostrixError::Unavailable(
            "no GitHub App is connected to this HOSTRIX".into(),
        )));
    };
    // Nobody makes this server read a large body without a signature.
    if let Err(e) = hostrix_webhooks::signature(req.header(SIGNATURE_HEADER)) {
        tracing::warn!(error = %e, ip = ?crate::client_ip(&req), "GitHub delivery refused");
        return Err(e.into());
    }
    req.set_body_limit(MAX_BODY_BYTES);
    let body = match req.bytes().await {
        Ok(body) => body,
        Err(e) => return Ok(e.into_response()),
    };
    let delivery =
        Delivery::from_github(secret.expose().as_bytes(), |name| req.header(name), &body)
            .inspect_err(|e| {
                tracing::warn!(error = %e, ip = ?crate::client_ip(&req), "GitHub delivery refused");
            })?;
    let event = GitHubEvent::from_delivery(&delivery)?;
    // Known by its identifier, and by its body: the signature does not cover
    // the first.
    let deliveries = state.stores.deliveries();
    let mut first = true;
    for id in [
        &delivery.id,
        &format!("body:{}", hostrix_webhooks::fingerprint(&body)),
    ] {
        first &= deliveries.record("github", id, &delivery.event).await?;
    }
    let answer = |code: u16, status, published| {
        (
            code,
            Json(Received {
                status,
                delivery: delivery.id.clone(),
                event: delivery.event.clone(),
                published,
            }),
        )
            .into_response()
    };
    if !first {
        tracing::info!(delivery = %delivery.id, event = %delivery.event, "GitHub delivery already received");
        return Ok(answer(200, "duplicate", 0));
    }
    let ping = event == GitHubEvent::Ping;
    let published = act(state, event).await?;
    tracing::info!(delivery = %delivery.id, event = %delivery.event, published, "GitHub delivery received");
    Ok(if ping {
        answer(200, "pong", 0)
    } else {
        answer(202, "accepted", published)
    })
}

/// Adds the routes of the webhooks.
pub fn routes(app: &mut App) {
    app.post("/v1/webhooks/github", github)
        .doc(crate::openapi::operation("POST", "/v1/webhooks/github"));
}
