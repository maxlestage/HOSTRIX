//! The repositories of the GitHub App, and their connection to applications.
//!
//! - `GET /v1/github/repositories`: every repository the App reaches, with
//!   the applications connected to each.
//! - `PUT /v1/apps/:id/repository` `{repository, branch?}`: connects a
//!   repository the App reaches; the branch is its default one unless given.
//! - `DELETE /v1/apps/:id/repository`: disconnects it.
//!
//! Without a GitHub App, these routes answer `503`.

use hostrix_contracts::prelude::*;
use hostrix_github::GitHubApp;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::apps::{AppView, audit, on_app};
use crate::auth::{body, require, require_somewhere};
use crate::{ApiError, state};

fn github(req: &Request) -> Result<&'static GitHubApp, ApiError> {
    state(req).github.as_ref().ok_or_else(|| {
        ApiError(HostrixError::Unavailable(
            "no GitHub App is configured on this HOSTRIX".into(),
        ))
    })
}

#[derive(Debug, Serialize)]
struct RepositoryView {
    #[serde(flatten)]
    reachable: hostrix_github::Reachable,
    /// The applications deployed from it.
    apps: Vec<String>,
}

async fn repositories(req: Request) -> Result<Json<Vec<RepositoryView>>, ApiError> {
    require(&req, Permission::ManageApps).await?;
    let github = github(&req)?;
    let apps = state(&req).stores.apps().list().await?;
    let list = github
        .reachable_repositories()
        .await?
        .into_iter()
        .map(|reachable| RepositoryView {
            apps: apps
                .iter()
                .filter(|a| {
                    a.repository.as_deref() == Some(reachable.repository.full_name.as_str())
                })
                .map(|a| a.name.clone())
                .collect(),
            reachable,
        })
        .collect();
    Ok(Json(list))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectBody {
    repository: String,
    branch: Option<String>,
}

async fn connect(req: Request) -> Result<Json<AppView>, ApiError> {
    // Said before anything is looked up: there is no GitHub App at all.
    require_somewhere(&req, Permission::ManageApps).await?;
    let github = github(&req)?;
    let (who, mut app) = on_app(&req, Permission::ManageApps).await?;
    let input: ConnectBody = body(&req).await?;
    let name = input.repository.trim();
    let reachable = github.reachable(name).await.map_err(|e| match e.kind() {
        ErrorKind::NotFound => ApiError(HostrixError::invalid(format!(
            "the GitHub App does not reach {name}: install it on this repository, then try again"
        ))),
        _ => ApiError(e),
    })?;
    if reachable.repository.archived {
        return Err(ApiError(HostrixError::invalid(format!(
            "{name} is archived: it receives no pushes"
        ))));
    }
    let branch = match input.branch.as_deref().map(str::trim) {
        Some("") => return Err(ApiError(HostrixError::invalid("the branch is empty"))),
        Some(branch) => branch.to_string(),
        None => reachable.repository.default_branch.clone(),
    };
    app.repository = Some(reachable.repository.full_name.clone());
    app.branch = branch;
    let app = state(&req).stores.apps().update(app).await?;
    audit(
        &req,
        who.user.id,
        "app.connect",
        &app,
        serde_json::json!({
            "repository": app.repository,
            "branch": app.branch,
            "installation": reachable.installation,
        }),
    )
    .await;
    Ok(Json(AppView::from(&app)))
}

async fn disconnect(req: Request) -> Result<Json<AppView>, ApiError> {
    let (who, mut app) = on_app(&req, Permission::ManageApps).await?;
    let before = app.repository.take();
    let app = state(&req).stores.apps().update(app).await?;
    audit(
        &req,
        who.user.id,
        "app.disconnect",
        &app,
        serde_json::json!({ "repository": before }),
    )
    .await;
    Ok(Json(AppView::from(&app)))
}

/// Adds the routes of the repositories.
pub fn routes(app: &mut App) {
    app.get("/v1/github/repositories", repositories)
        .doc(crate::openapi::operation("GET", "/v1/github/repositories"));
    app.put("/v1/apps/:id/repository", connect)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/repository"));
    app.delete("/v1/apps/:id/repository", disconnect)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/apps/:id/repository",
        ));
}
