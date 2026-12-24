//! The routes of the users and of the audit log (admins and owners).
//!
//! - `GET /v1/users`: every user.
//! - `POST /v1/users` `{email, name, role, password}`: a new user.
//! - `PATCH /v1/users/:id` `{name?, role?, disabled?}`: changes a user.
//! - `POST /v1/users/:id/totp/reset`: turns off the two-factor authentication
//!   of someone who lost both their phone and their recovery codes.
//! - `DELETE /v1/users/:id/identity`: forgets who a user is at the provider
//!   people sign in with, and ends their sessions.
//! - `GET /v1/users/:id/access`: what a user may do: their role, and the roles
//!   given to them on one application or environment.
//! - `POST /v1/users/:id/lock`: disables a user and ends their sessions, for
//!   whoever watches over security too; turning them back on is changing
//!   them (`PATCH`).
//! - `GET /v1/audit?limit=&before=&app=&action=`: the audit log, newest
//!   first; with `app`, for whoever reads the audit of that application.
//! - `GET /v1/audit/integrity`: the whole chain read again, and checked
//!   against its copy kept apart from the database.

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, AuditEntry, AuditHead, AuditQuery, NewEntry};
use hostrix_database::models::Role;
use hostrix_permissions::{Permission, Place, permissions_of};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{
    Caller, GivenView, UserView, body, caller, given_views, require, require_role,
    session_principal,
};
use crate::{ApiError, state};

async fn list_users(req: Request) -> Result<Json<Vec<UserView>>, ApiError> {
    require(&req, Permission::ViewUsers).await?;
    let users = state(&req).stores.users().list().await?;
    Ok(Json(users.iter().map(UserView::from).collect()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewUserBody {
    email: String,
    name: String,
    role: Role,
    password: String,
}

async fn create_user(req: Request) -> Result<Response, ApiError> {
    let Caller { who, access } = require_role(&req, Permission::ManageUsers).await?;
    let input: NewUserBody = body(&req).await?;
    access.check_user_change(input.role, input.role)?;
    let state = state(&req);
    let user = state
        .auth
        .create_user(&input.email, &input.name, input.role, &input.password)
        .await?;
    audit(
        &req,
        who.user.id,
        "user.create",
        &user.email,
        serde_json::json!({ "role": user.role }),
    )
    .await;
    Ok((201, Json(UserView::from(&user))).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeUserBody {
    name: Option<String>,
    role: Option<Role>,
    disabled: Option<bool>,
}

async fn change_user(req: Request) -> Result<Json<UserView>, ApiError> {
    let Caller { who, access } = require_role(&req, Permission::ManageUsers).await?;
    let id: UserId = req.param("id").unwrap_or_default().parse().map_err(|_| {
        ApiError(HostrixError::not_found(
            "user",
            req.param("id").unwrap_or_default(),
        ))
    })?;
    let input: ChangeUserBody = body(&req).await?;
    let stores = &state(&req).stores;
    let mut user = stores.users().get(id).await?;
    let to = input.role.unwrap_or(user.role);
    access.check_user_change(user.role, to)?;
    if to == Role::Owner && hostrix_auth::services::is_service(&user) {
        return Err(ApiError(HostrixError::invalid(
            "a service account does not own the installation",
        )));
    }
    if id == who.user.id && input.disabled == Some(true) {
        return Err(ApiError(HostrixError::invalid(
            "you cannot disable your own account",
        )));
    }
    let before = (user.role, user.disabled);
    if let Some(name) = input.name {
        if name.trim().is_empty() {
            return Err(ApiError(HostrixError::invalid("the name is empty")));
        }
        user.name = name.trim().to_string();
    }
    user.role = to;
    if let Some(disabled) = input.disabled {
        user.disabled = disabled;
    }
    let user = stores.users().update(user).await?;
    if user.disabled && !before.1 {
        stores.sessions().revoke_all(user.id, None).await?;
    }
    audit(
        &req,
        who.user.id,
        "user.update",
        &user.email,
        serde_json::json!({
            "role": { "from": before.0, "to": user.role },
            "disabled": { "from": before.1, "to": user.disabled },
        }),
    )
    .await;
    Ok(Json(UserView::from(&user)))
}

async fn reset_totp(req: Request) -> Result<Response, ApiError> {
    let Caller { who, access } = require_role(&req, Permission::ManageUsers).await?;
    // A token that leaked does not take the second factor of anyone away.
    session_principal(&req).await?;
    let given = req.param("id").unwrap_or_default();
    let id: UserId = given
        .parse()
        .map_err(|_| ApiError(HostrixError::not_found("user", given)))?;
    let state = state(&req);
    let user = state.stores.users().get(id).await?;
    access.check_user_change(user.role, user.role)?;
    if id == who.user.id {
        return Err(ApiError(HostrixError::invalid(
            "your own is turned off with POST /v1/me/totp/disable, with your password and a code",
        )));
    }
    state.auth.reset_totp(id, Actor::User(who.user.id)).await?;
    Ok(Response::new().status(204))
}

async fn unlink_identity(req: Request) -> Result<Response, ApiError> {
    let Caller { who, access } = require_role(&req, Permission::ManageUsers).await?;
    let given = req.param("id").unwrap_or_default();
    let id: UserId = given
        .parse()
        .map_err(|_| ApiError(HostrixError::not_found("user", given)))?;
    let state = state(&req);
    let user = state.stores.users().get(id).await?;
    access.check_user_change(user.role, user.role)?;
    state
        .auth
        .unlink_identity(id, Actor::User(who.user.id))
        .await?;
    Ok(Response::new().status(204))
}

/// What a user may do.
#[derive(Debug, Serialize)]
struct UserAccess {
    user: UserView,
    /// What the role allows on the whole installation.
    permissions: Vec<Permission>,
    /// The roles given on one application or environment, beside it.
    access: Vec<GivenView>,
}

async fn user_access(req: Request) -> Result<Json<UserAccess>, ApiError> {
    require(&req, Permission::ViewUsers).await?;
    let given = req.param("id").unwrap_or_default();
    let id: UserId = given
        .parse()
        .map_err(|_| ApiError(HostrixError::not_found("user", given)))?;
    let state = state(&req);
    let user = state.stores.users().get(id).await?;
    let records = state.stores.grants().of_user(id).await?;
    Ok(Json(UserAccess {
        permissions: permissions_of(user.role),
        access: given_views(state, &records).await?,
        user: UserView::from(&user),
    }))
}

async fn lock_user(req: Request) -> Result<Json<UserView>, ApiError> {
    let Caller { who, access } = require_role(&req, Permission::LockUsers).await?;
    let given = req.param("id").unwrap_or_default();
    let id: UserId = given
        .parse()
        .map_err(|_| ApiError(HostrixError::not_found("user", given)))?;
    let stores = &state(&req).stores;
    let mut user = stores.users().get(id).await?;
    access.check_lock(user.role)?;
    if id == who.user.id {
        return Err(ApiError(HostrixError::invalid(
            "you cannot lock yourself out",
        )));
    }
    let was = user.disabled;
    user.disabled = true;
    let user = stores.users().update(user).await?;
    let ended = stores.sessions().revoke_all(user.id, None).await?;
    audit(
        &req,
        who.user.id,
        "user.lock",
        &user.email,
        serde_json::json!({ "was_disabled": was, "sessions_ended": ended }),
    )
    .await;
    Ok(Json(UserView::from(&user)))
}

async fn audit(
    req: &Request,
    actor: UserId,
    action: &str,
    target: &str,
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(actor), action)
        .target(target.to_string())
        .details(details);
    crate::record(req, entry).await;
}

/// An entry of the audit log as the API shows it.
#[derive(Debug, Serialize)]
struct AuditView {
    seq: i64,
    at: Timestamp,
    actor: serde_json::Value,
    action: String,
    target: Option<String>,
    app: Option<AppId>,
    details: serde_json::Value,
    ip: Option<String>,
    hash: String,
}

impl From<AuditEntry> for AuditView {
    fn from(e: AuditEntry) -> Self {
        let actor = match e.actor() {
            Actor::User(user) => serde_json::json!({ "user": user }),
            Actor::System(name) => serde_json::json!({ "system": name }),
            Actor::Webhook(name) => serde_json::json!({ "webhook": name }),
        };
        Self {
            seq: e.seq,
            at: e.at,
            actor,
            details: serde_json::from_str(&e.details).unwrap_or(serde_json::Value::Null),
            action: e.action,
            target: e.target,
            app: e.app,
            ip: e.ip,
            hash: e.hash,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditParams {
    limit: Option<u64>,
    before: Option<i64>,
    app: Option<AppId>,
    action: Option<String>,
    user: Option<UserId>,
}

async fn list_audit(req: Request) -> Result<Json<Vec<AuditView>>, ApiError> {
    let caller = caller(&req).await?;
    let params: AuditParams = req.query_as().map_err(|e| {
        ApiError(HostrixError::invalid(format!(
            "the query is not understood: {}",
            e.message()
        )))
    })?;
    // The whole log is of the installation; the entries of one application
    // are also for whoever reads the audit there.
    let place = params.app.map_or(Place::INSTALLATION, Place::app);
    caller.access.check(Permission::ViewAudit, &place)?;
    let query = AuditQuery {
        user: params.user,
        app: params.app,
        action: params.action,
        before: params.before,
        limit: params.limit.unwrap_or(100).clamp(1, 500),
    };
    let entries = state(&req).stores.audit().list(&query).await?;
    Ok(Json(entries.into_iter().map(AuditView::from).collect()))
}

/// An entry of the audit log of a region.
#[derive(Debug, Serialize)]
struct CollectedView {
    id: i64,
    cluster: String,
    series: i64,
    entry: AuditView,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CollectedParams {
    limit: Option<u64>,
    before: Option<i64>,
    cluster: Option<String>,
    action: Option<String>,
}

async fn list_collected(req: Request) -> Result<Json<Vec<CollectedView>>, ApiError> {
    let caller = caller(&req).await?;
    caller
        .access
        .check(Permission::ViewAudit, &Place::INSTALLATION)?;
    let params: CollectedParams = req.query_as().map_err(|e| {
        ApiError(HostrixError::invalid(format!(
            "the query is not understood: {}",
            e.message()
        )))
    })?;
    let limit = params.limit.unwrap_or(100).clamp(1, 500);
    let (cluster, action) = (params.cluster.as_deref(), params.action.as_deref());
    let store = state(&req).stores.collected();
    let list = store.list(cluster, action, params.before, limit);
    let views = list.await?.into_iter().map(|one| {
        let entry: AuditEntry = serde_json::from_str(&one.entry)
            .map_err(|e| HostrixError::other(format!("reading an entry collected: {e}")))?;
        Ok(CollectedView {
            id: one.id,
            cluster: one.cluster,
            series: one.series,
            entry: entry.into(),
        })
    });
    Ok(Json(views.collect::<HostrixResult<_>>()?))
}

/// How far the logs of the regions came, and how far all of it went.
#[derive(Debug, Serialize)]
struct CollectionView {
    /// Where the logs are sent; null: they stay here.
    forward: Option<hostrix_security::forward::Going>,
    /// The key that signs what is sent.
    key: Option<KeyView>,
    regions: Vec<RegionLogView>,
}

#[derive(Debug, Serialize)]
struct KeyView {
    id: String,
    pem: String,
}

#[derive(Debug, Serialize)]
struct RegionLogView {
    cluster: String,
    /// Which log of it: 2 and more once it was replaced.
    series: i64,
    upto: i64,
    at: Timestamp,
}

async fn collection(req: Request) -> Result<Json<CollectionView>, ApiError> {
    let caller = caller(&req).await?;
    caller
        .access
        .check(Permission::ViewAudit, &Place::INSTALLATION)?;
    let state = state(&req);
    let (mut forward, mut key) = (None, None);
    if let Some(forwarder) = &state.forwarder {
        forward = Some(forwarder.going().await?);
        let (id, pem) = forwarder.key();
        key = Some(KeyView { id, pem });
    }
    let regions = state.stores.collected().all().await?;
    let regions = regions.into_iter().map(|one| RegionLogView {
        cluster: one.cluster,
        series: one.series,
        upto: one.seq,
        at: one.at,
    });
    Ok(Json(CollectionView {
        forward,
        key,
        regions: regions.collect(),
    }))
}

/// The end of a chain, as the API shows it.
#[derive(Debug, Serialize)]
struct HeadView {
    seq: i64,
    hash: String,
}

impl From<AuditHead> for HeadView {
    fn from(head: AuditHead) -> Self {
        Self {
            seq: head.seq,
            hash: head.hash,
        }
    }
}

/// The copy of the audit log kept apart, as the API shows it.
#[derive(Debug, Serialize)]
struct CopyView {
    /// How many entries it holds.
    entries: u64,
    head: HeadView,
    /// When it was started: what tells it from the copies set aside.
    started: Option<String>,
}

/// What `GET /v1/audit/integrity` answers.
#[derive(Debug, Serialize)]
struct IntegrityView {
    /// Whether the log is whole, and still the one that was copied.
    intact: bool,
    entries: u64,
    head: HeadView,
    /// The copy kept apart from the database; `null` when there is none.
    copy: Option<CopyView>,
    /// What is wrong, when something is.
    problems: Vec<String>,
}

async fn audit_integrity(req: Request) -> Result<Json<IntegrityView>, ApiError> {
    let caller = caller(&req).await?;
    caller
        .access
        .check(Permission::ViewAudit, &Place::INSTALLATION)?;
    let state = state(&req);
    let log = state.stores.audit();
    let mut problems = Vec::new();
    // A broken log is an answer, not an error: only what cannot be read at
    // all is one.
    let mut said = |error: HostrixError| match error.kind() {
        ErrorKind::Conflict => {
            problems.push(error.to_string());
            Ok(())
        }
        _ => Err(ApiError(error)),
    };
    let head = match log.verify().await {
        Ok(verified) => verified.head,
        Err(error) => {
            said(error)?;
            log.head().await?
        }
    };
    let mut copy = None;
    if let Some(archive) = &state.audit_copy {
        match archive.matches(log).await {
            Ok(copied) => {
                copy = Some(CopyView {
                    entries: copied.entries,
                    head: copied.head.into(),
                    started: archive.lineage()?,
                });
            }
            Err(error) => said(error)?,
        }
    }
    Ok(Json(IntegrityView {
        intact: problems.is_empty(),
        entries: u64::try_from(head.seq).unwrap_or_default(),
        head: head.into(),
        copy,
        problems,
    }))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.get("/v1/users", list_users)
        .doc(crate::openapi::operation("GET", "/v1/users"));
    app.post("/v1/users", create_user)
        .doc(crate::openapi::operation("POST", "/v1/users"));
    app.patch("/v1/users/:id", change_user)
        .doc(crate::openapi::operation("PATCH", "/v1/users/:id"));
    app.post("/v1/users/:id/totp/reset", reset_totp)
        .doc(crate::openapi::operation(
            "POST",
            "/v1/users/:id/totp/reset",
        ));
    app.delete("/v1/users/:id/identity", unlink_identity)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/users/:id/identity",
        ));
    app.get("/v1/users/:id/access", user_access)
        .doc(crate::openapi::operation("GET", "/v1/users/:id/access"));
    app.post("/v1/users/:id/lock", lock_user)
        .doc(crate::openapi::operation("POST", "/v1/users/:id/lock"));
    app.get("/v1/audit", list_audit)
        .doc(crate::openapi::operation("GET", "/v1/audit"));
    app.get("/v1/audit/collection", collection)
        .doc(crate::openapi::operation("GET", "/v1/audit/collection"));
    app.get("/v1/audit/regions", list_collected)
        .doc(crate::openapi::operation("GET", "/v1/audit/regions"));
    app.get("/v1/audit/integrity", audit_integrity)
        .doc(crate::openapi::operation("GET", "/v1/audit/integrity"));
}
