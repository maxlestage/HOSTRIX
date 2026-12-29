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
//!   (developers and above). They are never answered.
//!
//! The folder of the application in its repository (`app.root`) is decided the
//! same way, before the first deployment too.
//!
//! Both changes are audited. A secret is never given a value here: it goes
//! in the secrets, and accepting it makes the deployments check it is set.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::NeedDecision;
use hostrix_manifest::proposal::{Decision, FOLDER, Proposal, Proposed};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app};
use crate::auth::body;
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
    let items = proposal
        .items
        .into_iter()
        .map(|item| {
            let decision = decisions
                .iter()
                .position(|d| d.key == item.key)
                .map(|at| decisions.remove(at).into());
            NeedView { item, decision }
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
    }))
}

#[derive(Serialize)]
struct Made {
    /// The names of the secrets made.
    made: Vec<String>,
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
    app.put("/v1/apps/:id/needs/:key", decide)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/needs/:key"));
    app.delete("/v1/apps/:id/needs/:key", forget)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/apps/:id/needs/:key",
        ));
}
