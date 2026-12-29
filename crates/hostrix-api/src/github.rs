//! The GitHub App, its repositories, and their connection to applications.
//!
//! - `GET /v1/github`: whether an App is connected, which, and what prevents
//!   it when one cannot be.
//! - `POST /v1/github/connect` `{organization?}`: begins to make the App, from
//!   the browser: the form it sends to GitHub.
//! - `POST /v1/github/finish` `{state, code}`: ends it, with what GitHub sent
//!   the browser back with. Everything works at once, without a restart.
//! - `POST /v1/github/here`: has GitHub send the pushes to this HOSTRIX, when
//!   they go elsewhere (`sends_to`).
//! - `DELETE /v1/github`: forgets the App made this way.
//! - `GET /v1/github/repositories`: every repository the App reaches, with
//!   the applications connected to each.
//! - `PUT /v1/apps/:id/repository` `{repository, branch?}`: connects a
//!   repository the App reaches, or one that anybody reads, on GitHub or
//!   elsewhere; the branch is its default one unless given.
//! - `DELETE /v1/apps/:id/repository`: disconnects it.
//!
//! Without a GitHub App, the repositories it would reach answer `503`.

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::App as AppModel;
use hostrix_github::{Begun, GitHubApp, Link, LinkedApp};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::apps::{AppView, audit, caller_and_app, on_app};
use crate::auth::{Caller, body, require, require_somewhere};
use crate::{ApiError, record, state};

fn github(req: &Request) -> Result<&'static GitHubApp, ApiError> {
    state(req)
        .github
        .as_ref()
        .filter(|github| github.is_connected())
        .ok_or_else(no_app)
}

fn no_app() -> ApiError {
    ApiError(HostrixError::Unavailable(
        "no GitHub App is connected to this HOSTRIX".into(),
    ))
}

/// The connection made from the dashboard; none when the App is that of the
/// configuration.
fn link(req: &Request) -> Result<&'static Link, ApiError> {
    state(req).github_link.as_deref().ok_or_else(|| {
        ApiError(HostrixError::Conflict(
            "the GitHub App of this HOSTRIX is that of its configuration ([github] in hostrix.toml): \
             change it there"
                .into(),
        ))
    })
}

#[derive(Debug, Serialize)]
struct GithubView {
    connected: bool,
    /// Where the App comes from: `dashboard` or `configuration`.
    from: Option<&'static str>,
    app: Option<LinkedApp>,
    /// Where one chooses the repositories it reaches.
    install_url: Option<String>,
    /// Why none can be connected from the dashboard.
    obstacle: Option<String>,
    /// Where GitHub sends the pushes, when it is not here.
    sends_to: Option<String>,
}

impl GithubView {
    fn of(app: LinkedApp, from: &'static str) -> Self {
        Self {
            connected: true,
            from: Some(from),
            install_url: (!app.html_url.is_empty()).then(|| app.install_url()),
            app: Some(app),
            obstacle: None,
            sends_to: None,
        }
    }
}

async fn show(req: Request) -> Result<Json<GithubView>, ApiError> {
    require_somewhere(&req, Permission::ManageApps).await?;
    let state = state(&req);
    if let Some(link) = &state.github_link {
        return Ok(Json(match link.app() {
            Some(app) => {
                let mut view = GithubView::of(app, "dashboard");
                view.sends_to = link.sends_elsewhere().await.unwrap_or_else(|error| {
                    tracing::warn!(%error, "GitHub does not say where it sends the pushes");
                    None
                });
                view
            }
            None => GithubView {
                connected: false,
                from: None,
                app: None,
                install_url: None,
                obstacle: link.obstacle().map(str::to_owned),
                sends_to: None,
            },
        }));
    }
    let Some(github) = &state.github else {
        return Ok(Json(GithubView {
            connected: false,
            from: None,
            app: None,
            install_url: None,
            obstacle: Some("this HOSTRIX does not connect to GitHub".to_owned()),
            sends_to: None,
        }));
    };
    // GitHub knows its name; without an answer, it is connected all the same.
    Ok(Json(match github.app().await {
        Ok(app) => GithubView::of(
            LinkedApp {
                id: app.id,
                slug: app.slug,
                name: app.name,
                html_url: app.html_url,
                owner: app.owner.map(|o| o.login).unwrap_or_default(),
            },
            "configuration",
        ),
        Err(error) => {
            tracing::warn!(%error, "the GitHub App does not answer as expected");
            GithubView {
                connected: true,
                from: Some("configuration"),
                app: None,
                install_url: None,
                obstacle: None,
                sends_to: None,
            }
        }
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BeginBody {
    organization: Option<String>,
}

async fn begin(req: Request) -> Result<Json<Begun>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: BeginBody = body(&req).await?;
    Ok(Json(
        link(&req)?.begin(who.user.id, input.organization.as_deref())?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishBody {
    state: String,
    code: String,
}

/// Writes what happened to the App in the audit log.
async fn noted(req: &Request, who: UserId, action: &str, app: &LinkedApp) {
    record(
        req,
        NewEntry::new(Actor::User(who), action)
            .target(app.slug.clone())
            .details(serde_json::json!({ "app": app.id, "name": app.name, "owner": app.owner })),
    )
    .await;
}

async fn finish(req: Request) -> Result<Json<GithubView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: FinishBody = body(&req).await?;
    let app = link(&req)?
        .finish(who.user.id, &input.state, &input.code)
        .await?;
    noted(&req, who.user.id, "github.connect", &app).await;
    Ok(Json(GithubView::of(app, "dashboard")))
}

async fn send_here(req: Request) -> Result<Json<GithubView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let app = link(&req)?.send_here().await?;
    noted(&req, who.user.id, "github.here", &app).await;
    Ok(Json(GithubView::of(app, "dashboard")))
}

async fn forget(req: Request) -> Result<Json<LinkedApp>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let app = link(&req)?.forget().await?;
    noted(&req, who.user.id, "github.disconnect", &app).await;
    Ok(Json(app))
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

/// The branch `name` shows first, and the installation of the GitHub App that
/// reaches it, for an application `app` that takes it; or why it may not.
async fn reached(
    req: &Request,
    caller: &Caller,
    app: &AppModel,
    name: &str,
) -> Result<(String, Option<Option<String>>, Option<u64>), ApiError> {
    let known = state(req).github.as_ref();
    let connected = known.filter(|github| github.is_connected());
    let on_github = hostrix_core::repository::host(name).is_none();
    let reachable = match connected {
        Some(github) if on_github => match github.reachable(name).await {
            Ok(reachable) => Some(reachable),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        },
        _ => None,
    };
    if let Some(reachable) = reachable {
        let its = reachable.repository;
        let mut with = app.clone();
        with.repository = Some(its.full_name.clone());
        // One that is not for this person is as if it were not there.
        if crate::apps::may_have_repository(req, caller, &with).await? {
            if its.archived {
                return Err(ApiError(HostrixError::invalid(format!(
                    "{name} is archived: it receives no pushes"
                ))));
            }
            let branch = Some(Some(its.default_branch));
            return Ok((its.full_name, branch, Some(reachable.installation)));
        }
    }
    // What anybody reads needs no App.
    match crate::repositories::seen(req, caller, name).await {
        Ok(Some(seen)) => Ok((name.to_owned(), Some(seen.default_branch), None)),
        Ok(None) | Err(_) if on_github && connected.is_some() => {
            Err(ApiError(HostrixError::invalid(format!(
                "the GitHub App does not reach {name} for this application: install it on this \
                 repository, or have who administers this HOSTRIX connect it, then try again"
            ))))
        }
        Ok(None) if on_github => Err(no_app()),
        Ok(None) => Ok((name.to_owned(), None, None)),
        Err(error) => Err(error.into()),
    }
}

async fn connect(req: Request) -> Result<Json<AppView>, ApiError> {
    let (caller, mut app) = caller_and_app(&req, Permission::ManageApps).await?;
    caller
        .access
        .check(Permission::ManageApps, &Place::app(app.id))?;
    let who = caller.who.clone();
    let input: ConnectBody = body(&req).await?;
    let name = crate::repositories::tidy(&req, &input.repository)?;
    let (name, shown, installation) = reached(&req, &caller, &app, &name).await?;
    app.branch = match input.branch.as_deref().map(str::trim) {
        Some("") => return Err(ApiError(HostrixError::invalid("the branch is empty"))),
        Some(branch) => branch.to_string(),
        None => shown.flatten().unwrap_or_else(|| "main".to_owned()),
    };
    app.repository = Some(name);
    let app = state(&req).stores.apps().update(app).await?;
    crate::apps::settle_repository(&req, &caller, &app).await?;
    audit(
        &req,
        who.user.id,
        "app.connect",
        &app,
        serde_json::json!({
            "repository": app.repository,
            "branch": app.branch,
            "installation": installation,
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

/// Adds the routes of the App and of its repositories.
pub fn routes(app: &mut App) {
    app.get("/v1/github", show)
        .doc(crate::openapi::operation("GET", "/v1/github"));
    app.post("/v1/github/connect", begin)
        .doc(crate::openapi::operation("POST", "/v1/github/connect"));
    app.post("/v1/github/finish", finish)
        .doc(crate::openapi::operation("POST", "/v1/github/finish"));
    app.post("/v1/github/here", send_here)
        .doc(crate::openapi::operation("POST", "/v1/github/here"));
    app.delete("/v1/github", forget)
        .doc(crate::openapi::operation("DELETE", "/v1/github"));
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
