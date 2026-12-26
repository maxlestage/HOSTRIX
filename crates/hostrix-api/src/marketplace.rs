//! What is installed in one click (`hostrix_marketplace`).
//!
//! - `GET /v1/catalog` (`refresh`): the services and the infrastructures
//!   there are; `GET /v1/catalog/:service` (`version`): one, with its files
//!   and what it would do;
//! - `GET`, `POST /v1/organizations/:org/installations`: what an
//!   organisation has installed, and one more;
//! - `GET …/:installation`: one, with what goes away with it;
//!   `DELETE …?confirm=NAME` (`keep_data`): takes it away;
//! - `POST …/:installation/update`, `rollback`, `retry`;
//! - `GET /v1/plugin-offers`, `POST /v1/plugin-offers/:name`: the plugins the
//!   publishers offer, and one brought here, to be approved as any other.
//!
//! What is asked is written, answered (202), then done: `state` and `error`
//! say how far it is. Audited; the value of a setting is never repeated.

use std::collections::BTreeMap;

use hostrix_contracts::installation::{InstallationState, InstalledDatabase};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{Installation, Organization};
use hostrix_marketplace::{
    Catalogue, Home, Marketplace, Order, PluginOffer, Removal, before_of, databases_of,
};
use hostrix_permissions::Permission;
use hostrix_templates::check::Report;
use hostrix_templates::service::{Service, infrastructure};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body, caller, require};
use crate::openapi::operation;
use crate::organizations::{on_org, project_named};
use crate::{ApiError, record, state};

fn marketplace(req: &Request) -> Result<Marketplace, ApiError> {
    let marketplace = state(req).marketplace.clone();
    Ok(marketplace.ok_or_else(|| {
        HostrixError::Unavailable("this server installs nothing from the catalogue".into())
    })?)
}

#[derive(Debug, Default, Deserialize)]
struct Refresh {
    #[serde(default)]
    refresh: bool,
}

async fn catalogue(req: Request) -> Result<Json<Catalogue>, ApiError> {
    caller(&req).await?;
    let query: Refresh = req.query_as().unwrap_or_default();
    Ok(Json(marketplace(&req)?.catalogue(query.refresh).await?))
}

#[derive(Debug, Default, Deserialize)]
struct Version {
    version: Option<String>,
}

/// One version of a service, to be read before it is installed.
#[derive(Serialize)]
struct ChosenView {
    #[serde(flatten)]
    service: Service,
    publisher: Option<String>,
    versions: Vec<String>,
    /// What to give back to install this and nothing else.
    digest: String,
    /// What it would do.
    report: Report,
    /// Its files.
    files: BTreeMap<String, String>,
}

async fn one_service(req: Request) -> Result<Json<ChosenView>, ApiError> {
    caller(&req).await?;
    let marketplace = marketplace(&req)?;
    let query: Version = req.query_as().unwrap_or_default();
    let name = req.param("service").unwrap_or_default();
    let chosen = marketplace.choose(name, query.version.as_deref()).await?;
    Ok(Json(ChosenView {
        service: chosen.edition.service()?.clone(),
        publisher: chosen.publisher,
        versions: marketplace.versions(name),
        digest: chosen.edition.digest(),
        report: chosen.report,
        files: chosen.edition.files().clone(),
    }))
}

/// What it was before its last update.
#[derive(Serialize)]
struct BeforeView {
    version: String,
    at: chrono::DateTime<chrono::Utc>,
}

#[derive(Serialize)]
struct InstallationView {
    id: InstallationId,
    name: String,
    /// Its application.
    app: AppId,
    /// The service it is; null for a project to replace by a repository.
    service: Option<String>,
    title: String,
    /// The infrastructure it came with, and its name.
    infrastructure: Option<String>,
    publisher: Option<String>,
    version: String,
    /// A later version there is.
    newer: Option<String>,
    state: InstallationState,
    /// Why the last thing asked was not done.
    error: Option<String>,
    databases: Vec<InstalledDatabase>,
    /// What it may go back to.
    before: Option<BeforeView>,
    /// Where it answers.
    url: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
}

async fn view(req: &Request, one: Installation) -> HostrixResult<InstallationView> {
    let newer = state(req).marketplace.as_ref().and_then(|marketplace| {
        let versions = marketplace.versions(one.service.as_deref()?);
        let newest = versions.into_iter().next()?;
        hostrix_update::is_newer(&newest, &one.version).then_some(newest)
    });
    let domains = state(req).stores.domains().of_app(one.app).await?;
    Ok(InstallationView {
        databases: databases_of(&one)?,
        before: before_of(&one)?.map(|before| BeforeView {
            version: before.version,
            at: before.at,
        }),
        url: domains
            .first()
            .map(|domain| format!("https://{}", domain.hostname)),
        id: one.id,
        name: one.name,
        app: one.app,
        service: one.service,
        title: one.title,
        infrastructure: one.infrastructure,
        publisher: one.publisher,
        version: one.version,
        newer,
        state: one.state,
        error: one.error,
        created_at: one.created_at,
    })
}

async fn views(req: &Request, all: Vec<Installation>) -> HostrixResult<Vec<InstallationView>> {
    let mut views = Vec::new();
    for one in all {
        views.push(view(req, one).await?);
    }
    Ok(views)
}

async fn list(req: Request) -> Result<Json<Vec<InstallationView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    let all = marketplace(&req)?.list(Some(organization.id)).await?;
    Ok(Json(views(&req, all).await?))
}

async fn note(
    req: &Request,
    by: UserId,
    action: &'static str,
    of: (&Organization, &str),
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(by), action)
        .target(format!("{}/{}", of.0.name, of.1))
        .details(details);
    record(req, entry).await;
}

/// What to install: a service or an infrastructure.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    #[serde(default)]
    service: Option<String>,
    #[serde(default)]
    infrastructure: Option<String>,
    name: String,
    project: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    settings: BTreeMap<String, Secret<String>>,
}

async fn install(req: Request) -> Result<Response, ApiError> {
    // Its databases are of the whole organisation.
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let marketplace = marketplace(&req)?;
    let wanted: Wanted = body(&req).await?;
    let (_, project) = project_named(
        &req,
        &caller,
        &organization.name,
        &wanted.project,
        Permission::ManageApps,
    )
    .await?;
    let by = caller.who.user.id;
    let home = Home {
        organization: organization.id,
        project: project.id,
        by,
    };
    let name = wanted.name.clone();
    let made = match (wanted.service, wanted.infrastructure) {
        (Some(service), None) => {
            let order = Order {
                service,
                version: wanted.version,
                digest: wanted.digest,
                name: wanted.name,
                settings: wanted.settings,
            };
            vec![marketplace.install(home, order).await?]
        }
        (None, Some(what)) => {
            if wanted.version.is_some() || wanted.digest.is_some() || !wanted.settings.is_empty() {
                return Err(HostrixError::invalid(
                    "an infrastructure takes no `version`, no `digest` and no `settings`",
                )
                .into());
            }
            let what = infrastructure(&what)?;
            marketplace.install_all(home, &what, &wanted.name).await?
        }
        _ => {
            return Err(HostrixError::invalid(
                "say what to install: `service` or `infrastructure`",
            )
            .into());
        }
    };
    let (made, told): (Vec<_>, Vec<_>) = made
        .into_iter()
        .map(|one| (one.installation, one.told))
        .unzip();
    let details = serde_json::json!({
        "project": project.name,
        "installed": made.iter().map(|one| serde_json::json!({
            "name": one.name, "service": one.service, "version": one.version,
            "publisher": one.publisher, "digest": one.digest,
        })).collect::<Vec<_>>(),
    });
    note(&req, by, "service.install", (&organization, &name), details).await;
    let shown = views(&req, made).await?.into_iter().zip(told);
    let shown: Vec<_> = shown
        .map(|(installation, told)| NewView {
            installation,
            told: told
                .into_iter()
                .map(|(name, value)| (name, value.expose().clone()))
                .collect(),
        })
        .collect();
    Ok((202, Json(shown)).into_response())
}

/// Something that was just installed.
#[derive(Serialize)]
struct NewView {
    #[serde(flatten)]
    installation: InstallationView,
    /// What HOSTRIX made to sign in with: answered this once.
    told: BTreeMap<String, String>,
}

/// Who asks, their organisation, and the installation of the path.
async fn installed(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization, Marketplace, Installation), ApiError> {
    let (caller, organization) = on_org(req, permission).await?;
    let marketplace = marketplace(req)?;
    let wanted = req.param("installation").unwrap_or_default();
    let mut all = marketplace.list(Some(organization.id)).await?.into_iter();
    let one = all
        .find(|one| one.name == wanted || one.id.to_string() == wanted)
        .ok_or_else(|| HostrixError::not_found("installation", wanted))?;
    Ok((caller, organization, marketplace, one))
}

#[derive(Serialize)]
struct WholeView {
    #[serde(flatten)]
    installation: InstallationView,
    /// What goes away with it.
    removal: Removal,
}

async fn show(req: Request) -> Result<Json<WholeView>, ApiError> {
    let (_, _, marketplace, one) = installed(&req, Permission::ViewApps).await?;
    let removal = marketplace.removal(&one).await?;
    Ok(Json(WholeView {
        installation: view(&req, one).await?,
        removal,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct Leaving {
    confirm: Option<String>,
    #[serde(default)]
    keep_data: bool,
}

async fn remove(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, marketplace, one) = installed(&req, Permission::DeleteApps).await?;
    let query: Leaving = req.query_as().unwrap_or_default();
    if query.confirm.as_deref() != Some(one.name.as_str()) {
        return Err(HostrixError::invalid(format!(
            "repeat its name to take it away: ?confirm={}",
            one.name
        ))
        .into());
    }
    crate::billing::leaves(&req, one.app).await;
    marketplace.remove(one.id, query.keep_data).await?;
    let details = serde_json::json!({ "service": one.service, "data_kept": query.keep_data });
    let by = caller.who.user.id;
    note(
        &req,
        by,
        "service.remove",
        (&organization, &one.name),
        details,
    )
    .await;
    Ok(Response::new().status(202))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct To {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    digest: Option<String>,
}

async fn update(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, marketplace, one) = installed(&req, Permission::ManageApps).await?;
    let to: To = body(&req).await?;
    let now = marketplace
        .update(one.id, to.version.as_deref(), to.digest.as_deref())
        .await?;
    let details = serde_json::json!({ "from": one.version, "digest": now.next });
    let by = caller.who.user.id;
    note(
        &req,
        by,
        "service.update",
        (&organization, &one.name),
        details,
    )
    .await;
    Ok((202, Json(view(&req, now).await?)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Back {
    /// With its data as it was then: what was written since is lost.
    #[serde(default)]
    data: bool,
}

async fn rollback(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, marketplace, one) = installed(&req, Permission::DeleteApps).await?;
    let back: Back = body(&req).await?;
    let now = marketplace.go_back(one.id, back.data).await?;
    let details = serde_json::json!({ "from": one.version, "data": back.data });
    let by = caller.who.user.id;
    note(
        &req,
        by,
        "service.rollback",
        (&organization, &one.name),
        details,
    )
    .await;
    Ok((202, Json(view(&req, now).await?)).into_response())
}

async fn retry(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, marketplace, one) = installed(&req, Permission::ManageApps).await?;
    let now = marketplace.retry(one.id).await?;
    let by = caller.who.user.id;
    let details = serde_json::json!({ "version": one.version });
    note(
        &req,
        by,
        "service.retry",
        (&organization, &one.name),
        details,
    )
    .await;
    Ok((202, Json(view(&req, now).await?)).into_response())
}

async fn plugin_offers(req: Request) -> Result<Json<Vec<PluginOffer>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let query: Refresh = req.query_as().unwrap_or_default();
    Ok(Json(marketplace(&req)?.plugins(query.refresh).await))
}

#[derive(Serialize)]
struct Brought {
    #[serde(flatten)]
    offer: PluginOffer,
    /// What to approve it with (`POST /v1/plugins`).
    digest: String,
}

async fn bring_plugin(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManagePlugins).await?;
    let marketplace = marketplace(&req)?;
    let plugins = state(&req).plugins.clone().ok_or_else(|| {
        HostrixError::Unavailable("this server does not run external plugins".into())
    })?;
    let wanted: Version = body(&req).await?;
    let name = req.param("name").unwrap_or_default();
    let (offer, bytes) = marketplace.plugin(name, wanted.version.as_deref()).await?;
    let digest = plugins.receive(bytes).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "plugin.bring")
        .target(offer.name.clone())
        .details(serde_json::json!({
            "version": offer.version, "publisher": offer.publisher, "digest": digest,
        }));
    record(&req, entry).await;
    Ok((201, Json(Brought { offer, digest })).into_response())
}

/// Adds the routes of the catalogue.
pub fn routes(app: &mut App) {
    const ALL: &str = "/v1/organizations/:org/installations";
    const ONE: &str = "/v1/organizations/:org/installations/:installation";
    app.get("/v1/catalog", catalogue)
        .doc(operation("GET", "/v1/catalog"));
    app.get("/v1/catalog/:service", one_service)
        .doc(operation("GET", "/v1/catalog/:service"));
    app.get(ALL, list).doc(operation("GET", ALL));
    app.post(ALL, install).doc(operation("POST", ALL));
    app.get(ONE, show).doc(operation("GET", ONE));
    app.delete(ONE, remove).doc(operation("DELETE", ONE));
    app.post(
        "/v1/organizations/:org/installations/:installation/update",
        update,
    )
    .doc(operation(
        "POST",
        "/v1/organizations/:org/installations/:installation/update",
    ));
    app.post(
        "/v1/organizations/:org/installations/:installation/rollback",
        rollback,
    )
    .doc(operation(
        "POST",
        "/v1/organizations/:org/installations/:installation/rollback",
    ));
    app.post(
        "/v1/organizations/:org/installations/:installation/retry",
        retry,
    )
    .doc(operation(
        "POST",
        "/v1/organizations/:org/installations/:installation/retry",
    ));
    app.get("/v1/plugin-offers", plugin_offers)
        .doc(operation("GET", "/v1/plugin-offers"));
    app.post("/v1/plugin-offers/:name", bring_plugin)
        .doc(operation("POST", "/v1/plugin-offers/:name"));
}
