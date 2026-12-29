//! What the project of an application seems to need, as proposed at its
//! last deployment, and what people decided about it.
//!
//! - `GET /v1/apps/:id/needs`: the proposal (variables, storage, services,
//!   resources), each item with its reason and its decision, if any
//!   (viewers and above);
//! - `PUT /v1/apps/:id/needs/:key` `{choice, value?}`: accepts, modifies
//!   (with `value`) or refuses an item (developers and above); it applies
//!   from the next deployment;
//! - `DELETE /v1/apps/:id/needs/:key`: forgets the decision: the item is
//!   proposed again.
//!
//! - `POST /v1/apps/:id/needs/keys`: makes the secrets that only the
//!   application uses (those that sign its sessions…), and accepts them
//!   (developers and above). They are never answered;
//! - `POST /v1/apps/:id/needs/database` `{key}`: makes the database that a
//!   service asks for, and gives it to the application (developers and above
//!   of its organisation).
//!
//! The folder of the application in its repository (`app.root`) is decided the
//! same way, before the first deployment too.
//!
//! Both changes are audited. A secret is never given a value here: it goes
//! in the secrets, and accepting it makes the deployments check it is set.

use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::{DatabaseSpec, Engine};
use hostrix_contracts::prelude::*;
use hostrix_core::ErrorKind;
use hostrix_database::models::{App as AppModel, NeedDecision};
use hostrix_manifest::proposal::{Decision, FOLDER, Proposal, Proposed};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app};
use crate::auth::{Caller, body, caller};
use crate::{ApiError, state};

/// A decision, as answered.
#[derive(Serialize)]
struct DecisionView {
    choice: String,
    value: Option<String>,
    decided_at: DateTime<Utc>,
    decided_by: Option<UserId>,
}

impl From<NeedDecision> for DecisionView {
    fn from(d: NeedDecision) -> Self {
        DecisionView {
            choice: d.choice,
            value: d.value,
            decided_at: d.decided_at,
            decided_by: d.decided_by,
        }
    }
}

/// An item of the proposal, with its decision.
#[derive(Serialize)]
struct NeedView {
    #[serde(flatten)]
    item: Proposed,
    decision: Option<DecisionView>,
    /// The database that answers it, for a service this server can run.
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<OwnDatabase>,
}

/// The database that answers a service an application talks to.
#[derive(Serialize)]
struct OwnDatabase {
    engine: Engine,
    /// The one given to it; none yet: it can be made.
    name: Option<String>,
    /// Whether the application has its address.
    ready: bool,
    /// Whether this server runs no databases, until it is told to.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    off: bool,
    /// For an application of no organisation, those it may be put in, one of
    /// which is to say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    organizations: Vec<String>,
}

/// The engine that answers the service `key`: what every client of the
/// service talks to, and the lightest.
fn engine_for(key: &str) -> Option<Engine> {
    match key {
        "service.postgresql" => Some(Engine::Postgresql),
        "service.mysql" => Some(Engine::Mariadb),
        "service.redis" => Some(Engine::Valkey),
        _ => None,
    }
}

/// Where `app` may be put to have a database, by `caller`: nowhere when it is
/// of an organisation already.
async fn homes_for(req: &Request, caller: &Caller, app: AppId) -> HostrixResult<Vec<String>> {
    let organizations = state(req).stores.organizations();
    if organizations.home_of(app).await?.is_some() {
        return Ok(Vec::new());
    }
    let all = organizations.list().await?.into_iter();
    let allowed = all.filter(|one| {
        let place = Place::organization(one.id);
        caller.access.allows(Permission::ManageApps, &place)
    });
    Ok(allowed.map(|one| one.name).collect())
}

/// The databases given to `app`: the variable of each, its name, and whether
/// it has its address.
async fn given_to(req: &Request, app: AppId) -> HostrixResult<Vec<(String, String, bool)>> {
    let Some(databases) = &state(req).databases else {
        return Ok(Vec::new());
    };
    let mut given = Vec::new();
    for database in databases.list(None).await? {
        let spec: DatabaseSpec = database.spec()?;
        if let Some(variable) = spec.apps.get(&app) {
            let ready = spec.seen.given.get(&app) == Some(variable);
            given.push((variable.clone(), database.name.clone(), ready));
        }
    }
    Ok(given)
}

#[derive(Serialize)]
struct Needs {
    /// The commit the proposal was read from; `None` before a deployment.
    commit: Option<String>,
    proposed_at: Option<DateTime<Utc>>,
    items: Vec<NeedView>,
    /// Decisions whose item is no longer proposed: kept, in case it comes
    /// back.
    unused: Vec<String>,
}

/// The latest proposal for `app`, and the commit it was read from.
async fn latest(
    req: &Request,
    app: AppId,
) -> HostrixResult<Option<(Proposal, String, DateTime<Utc>)>> {
    let Some(record) = state(req).stores.needs().proposal(app).await? else {
        return Ok(None);
    };
    let proposal: Proposal = serde_json::from_str(&record.body)
        .map_err(|e| HostrixError::other(format!("the stored proposal does not read: {e}")))?;
    Ok(Some((proposal, record.commit, record.created_at)))
}

async fn list_needs(req: Request) -> Result<Json<Needs>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let caller = caller(&req).await?;
    let mut decisions = state(&req).stores.needs().decisions(app.id).await?;
    let (proposal, commit, at) = match latest(&req, app.id).await? {
        Some((proposal, commit, at)) => (proposal, Some(commit), Some(at)),
        None => (Proposal::default(), None, None),
    };
    // Chosen before the first deployment.
    let proposal = if decisions.iter().any(|d| d.key == FOLDER) {
        proposal.with_folder()
    } else {
        proposal
    };
    let given = given_to(&req, app.id).await?;
    // Not yet, on a server that can be told to.
    let off = state(&req).databases.is_none();
    let runs = !off || state(&req).services.is_some();
    let organizations = homes_for(&req, &caller, app.id).await?;
    let items = proposal
        .items
        .into_iter()
        .map(|item| {
            let decision = decisions
                .iter()
                .position(|d| d.key == item.key)
                .map(|at| decisions.remove(at).into());
            let engine = engine_for(&item.key).filter(|_| runs);
            let database = engine.map(|engine| {
                let wanted = decision
                    .as_ref()
                    .and_then(|d: &DecisionView| d.value.as_ref());
                let wanted = wanted.unwrap_or(&item.value);
                let own = given.iter().find(|(variable, ..)| variable == wanted);
                OwnDatabase {
                    engine,
                    name: own.map(|(_, name, _)| name.clone()),
                    ready: own.is_some_and(|(.., ready)| *ready),
                    off,
                    organizations: organizations.clone(),
                }
            });
            NeedView {
                item,
                decision,
                database,
            }
        })
        .collect();
    Ok(Json(Needs {
        commit,
        proposed_at: at,
        items,
        unused: decisions.into_iter().map(|d| d.key).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decide {
    choice: String,
    #[serde(default)]
    value: Option<String>,
}

async fn decide(req: Request) -> Result<Json<NeedView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let key = req.param("key").unwrap_or_default().to_string();
    let input: Decide = body(&req).await?;
    let decision = Decision::from_parts(&input.choice, input.value.as_deref())?;
    let proposal = match latest(&req, app.id).await? {
        Some((proposal, _, _)) => proposal,
        None => Proposal::default(),
    };
    let proposal = proposal.with_folder();
    proposal.check(&key, &decision)?;
    let item = proposal
        .item(&key)
        .cloned()
        .ok_or_else(|| HostrixError::not_found("proposed item", &key))?;
    let value = match &decision {
        Decision::Modified { value } => Some(value.as_str()),
        _ => None,
    };
    let stored = state(&req)
        .stores
        .needs()
        .decide(app.id, &key, decision.choice(), value, Some(who.user.id))
        .await?;
    audit(
        &req,
        who.user.id,
        "need.decide",
        &app,
        serde_json::json!({ "key": key, "choice": decision.choice(), "value": value }),
    )
    .await;
    Ok(Json(NeedView {
        item,
        decision: Some(stored.into()),
        database: None,
    }))
}

#[derive(Serialize)]
struct Made {
    /// The names of the secrets made.
    made: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WantsDatabase {
    /// The item it answers (`service.postgresql`).
    key: String,
    /// The organisation to put the application in, when it is of none.
    #[serde(default)]
    organization: Option<String>,
}

/// The organisation of `app`, whose databases it may be given. One of none is
/// put in the project of its name of the organisation `said`, or of the first
/// one, made for it.
async fn home(
    req: &Request,
    caller: &Caller,
    app: &AppModel,
    said: Option<&str>,
) -> Result<OrganizationId, ApiError> {
    let organizations = state(req).stores.organizations();
    if let Some(home) = organizations.home_of(app.id).await? {
        return Ok(home.organization);
    }
    // As when it is put in a project by hand.
    let access = &caller.access;
    access.check(Permission::ManageAccess, &Place::app(app.id))?;
    let by = caller.who.user.id;
    let organization = match said {
        // One they may not use is not said to exist.
        Some(name) => {
            let known = homes_for(req, caller, app.id).await?;
            if !known.iter().any(|one| one == name) {
                return Err(HostrixError::not_found("organisation", name).into());
            }
            organizations.find(name).await?
        }
        None if organizations.list().await?.is_empty() => {
            access.check(Permission::ManageOrganizations, &Place::INSTALLATION)?;
            let made = organizations.create("home", "Home", Some(by)).await?;
            let said = serde_json::json!({ "title": made.title });
            crate::organizations::audit(req, by, "organization.create", &made, said).await;
            made
        }
        None => {
            return Err(HostrixError::invalid(
                "a database is of an organisation, and the application of none: say in which \
                 `organization` to put it",
            )
            .into());
        }
    };
    let place = Place::organization(organization.id);
    access.check(Permission::ManageApps, &place)?;
    if let Some(most) = organization.max_apps
        && organizations.usage(organization.id).await?.apps >= most
    {
        return Err(HostrixError::Conflict(format!(
            "`{}` may have {most} applications at most: its quota is reached",
            organization.name
        ))
        .into());
    }
    let project = match organizations.project_of(organization.id, &app.name).await {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let made = organizations.create_project(organization.id, &app.name, Some(by));
            let made = made.await?;
            let said = serde_json::json!({ "project": made.name });
            crate::organizations::audit(req, by, "project.create", &organization, said).await;
            made
        }
        found => found?,
    };
    organizations.put(app.id, Some(project.id)).await?;
    let said = serde_json::json!({ "organization": organization.name, "project": project.name });
    audit(req, by, "app.move", app, said).await;
    Ok(organization.id)
}

/// Makes the database that a service of the proposal asks for, gives it to
/// the application, and accepts the item with the variable of its address.
async fn make_database(req: Request) -> Result<Response, ApiError> {
    let (_, app) = on_app(&req, Permission::ManageSecrets).await?;
    let caller = caller(&req).await?;
    let stores = &state(&req).stores;
    let input: WantsDatabase = body(&req).await?;
    let proposal = latest(&req, app.id).await?.map(|(proposal, ..)| proposal);
    let proposal = proposal.unwrap_or_default();
    let item = proposal
        .item(&input.key)
        .ok_or_else(|| HostrixError::not_found("proposed item", &input.key))?;
    let engine = engine_for(&item.key).ok_or_else(|| {
        HostrixError::invalid(format!("{}: HOSTRIX does not run this service", item.key))
    })?;
    let decided = stores.needs().decisions(app.id).await?;
    // The name chosen, when another was.
    let chosen = decided.iter().find(|d| d.key == item.key);
    let chosen = chosen.and_then(|d| d.value.clone());
    let variable = chosen.unwrap_or_else(|| item.value.clone());
    if let Some((_, name, _)) =
        (given_to(&req, app.id).await?.into_iter()).find(|(given, ..)| *given == variable)
    {
        return Err(HostrixError::Conflict(format!(
            "`{name}` gives {variable} to the application already"
        ))
        .into());
    }
    crate::databases::running(&req)?;
    let organization = home(&req, &caller, &app, input.organization.as_deref()).await?;
    let place = Place::organization(organization);
    caller.access.check(Permission::ManageApps, &place)?;
    crate::databases::make_for(&req, &caller, organization, &app, engine, &variable).await?;

    // The variable is asked for as itself too, when the code reads it.
    let by = caller.who.user.id;
    for key in [item.key.clone(), format!("env.{variable}")] {
        if proposal.item(&key).is_none() || decided.iter().any(|d| d.key == key) {
            continue;
        }
        let needs = stores.needs();
        needs
            .decide(app.id, &key, "accepted", None, Some(by))
            .await?;
        let said = serde_json::json!({ "key": key, "choice": "accepted", "value": null });
        audit(&req, by, "need.decide", &app, said).await;
    }
    Ok((202, Json(serde_json::json!({ "variable": variable }))).into_response())
}

/// Makes the keys that only the application uses, and accepts them; one that
/// is there already is only accepted.
async fn make_keys(req: Request) -> Result<Json<Made>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageSecrets).await?;
    let vault = crate::secrets::vault(&req)?;
    let needs = state(&req).stores.needs();
    let decided = needs.decisions(app.id).await?;
    let proposal = latest(&req, app.id).await?;
    let items = proposal.map(|(proposal, _, _)| proposal.items);
    let there: Vec<String> = (vault.list(app.id).await?.into_iter())
        .map(|secret| secret.name)
        .collect();
    let by = Some(who.user.id);
    let mut made = Vec::new();
    for item in items.unwrap_or_default() {
        if !item.own || decided.iter().any(|d| d.key == item.key) {
            continue;
        }
        let Some(name) = item.key.strip_prefix("env.") else {
            continue;
        };
        if !there.iter().any(|known| known == name) {
            let value = hostrix_secrets::made(name)?;
            let version = vault.set(app.id, name, &value, by).await?;
            let said = serde_json::json!({ "name": name, "version": version, "made": true });
            audit(&req, who.user.id, "secret.set", &app, said).await;
            made.push(name.to_owned());
        }
        needs
            .decide(app.id, &item.key, "accepted", None, by)
            .await?;
        let said = serde_json::json!({ "key": item.key, "choice": "accepted", "value": null });
        audit(&req, who.user.id, "need.decide", &app, said).await;
    }
    let said = serde_json::json!({ "made": made });
    audit(&req, who.user.id, "need.keys", &app, said).await;
    Ok(Json(Made { made }))
}

async fn forget(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let key = req.param("key").unwrap_or_default().to_string();
    if !state(&req).stores.needs().forget(app.id, &key).await? {
        return Err(HostrixError::not_found("decision", key).into());
    }
    audit(
        &req,
        who.user.id,
        "need.forget",
        &app,
        serde_json::json!({ "key": key }),
    )
    .await;
    Ok(Response::new().status(204))
}

/// Adds the routes of the needs.
pub fn routes(app: &mut App) {
    app.get("/v1/apps/:id/needs", list_needs)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/needs"));
    app.post("/v1/apps/:id/needs/keys", make_keys)
        .doc(crate::openapi::operation("POST", "/v1/apps/:id/needs/keys"));
    app.post("/v1/apps/:id/needs/database", make_database)
        .doc(crate::openapi::operation(
            "POST",
            "/v1/apps/:id/needs/database",
        ));
    app.put("/v1/apps/:id/needs/:key", decide)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/needs/:key"));
    app.delete("/v1/apps/:id/needs/:key", forget)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/apps/:id/needs/:key",
        ));
}
