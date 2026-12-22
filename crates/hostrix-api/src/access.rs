//! Who may do what.
//!
//! - `GET /v1/roles`: every role with its permissions, and every permission
//!   with the resource and the action it is about (anyone signed in);
//! - `GET /v1/apps/:id/access`: the roles given on an application and on its
//!   environments, beside the roles of the installation;
//! - `PUT /v1/apps/:id/access/:user` `{role, environment?}`: gives a user a
//!   role on the application, or on one of its environments alone; it
//!   replaces the one they had there;
//! - `DELETE /v1/apps/:id/access/:user?environment=`: takes it back.
//!
//! `:user` is an id or an e-mail address. Whoever manages the access of an
//! application (its admins, and those of the installation) gives and takes
//! back; nobody gives more than they hold there. Audited.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{Environment, GrantRecord, Role, User, scope};
use hostrix_permissions::{Action, Permission, Place, ROLES, Reach, Resource, granted};
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{at_environment, audit, caller_and_app};
use crate::auth::{Caller, body, principal};
use crate::{ApiError, state};

#[derive(Debug, Serialize)]
struct RoleView {
    role: Role,
    permissions: &'static [Permission],
}

#[derive(Debug, Serialize)]
struct PermissionView {
    permission: Permission,
    resource: Resource,
    action: Action,
    /// Whether a role given on one thing carries it (`scoped`), only the
    /// role of the installation does (`installation`), or any role held
    /// (`personal`).
    reach: Reach,
    roles: Vec<Role>,
}

#[derive(Debug, Serialize)]
struct RolesView {
    roles: Vec<RoleView>,
    permissions: Vec<PermissionView>,
}

async fn roles(req: Request) -> Result<Json<RolesView>, ApiError> {
    principal(&req).await?;
    Ok(Json(RolesView {
        roles: ROLES
            .into_iter()
            .map(|role| RoleView {
                role,
                permissions: granted(role),
            })
            .collect(),
        permissions: Permission::ALL
            .into_iter()
            .map(|permission| PermissionView {
                permission,
                resource: permission.resource(),
                action: permission.action(),
                reach: permission.reach(),
                roles: permission.roles(),
            })
            .collect(),
    }))
}

/// A role given on an application or one of its environments.
#[derive(Debug, Serialize)]
struct AccessView {
    user: UserId,
    email: String,
    name: String,
    role: Role,
    /// The environment it is given on alone; `None`: the whole application.
    environment: Option<String>,
    given_at: DateTime<Utc>,
    given_by: Option<UserId>,
}

impl AccessView {
    fn of(grant: &GrantRecord, user: &User, environment: Option<&Environment>) -> Self {
        AccessView {
            user: user.id,
            email: user.email.clone(),
            name: user.name.clone(),
            role: grant.role,
            environment: environment.map(|e| e.name.clone()),
            given_at: grant.created_at,
            given_by: grant.created_by,
        }
    }
}

async fn list_access(req: Request) -> Result<Json<Vec<AccessView>>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageAccess).await?;
    let stores = &state(&req).stores;
    let environments = stores.environments().of_app(app.id).await?;
    // Whoever manages one environment only is shown that one.
    let manages = |environment: Option<EnvironmentId>| {
        let place = match environment {
            Some(environment) => Place::environment(app.id, environment),
            None => Place::app(app.id),
        };
        caller.access.allows(Permission::ManageAccess, &place)
    };
    if !manages(None) && !environments.iter().any(|e| manages(Some(e.id))) {
        caller
            .access
            .check(Permission::ManageAccess, &Place::app(app.id))?;
    }
    let mut views = Vec::new();
    for grant in stores.grants().of_app(app.id).await? {
        let environment = match grant.scope.as_str() {
            scope::ENVIRONMENT => {
                match environments
                    .iter()
                    .find(|e| e.id.to_string() == grant.target)
                {
                    Some(environment) => Some(environment),
                    None => continue,
                }
            }
            _ => None,
        };
        if manages(environment.map(|e| e.id)) {
            let user = stores.users().get(grant.user).await?;
            views.push(AccessView::of(&grant, &user, environment));
        }
    }
    Ok(Json(views))
}

/// The environment named, if any, once `caller` is known to manage the
/// access there (or, with none, on the whole application).
async fn place_of(
    req: &Request,
    caller: &Caller,
    app: &hostrix_database::models::App,
    environment: Option<&str>,
) -> Result<Option<Environment>, ApiError> {
    match environment {
        Some(name) => Ok(Some(
            at_environment(req, caller, app, name, Permission::ManageAccess).await?,
        )),
        None => {
            caller
                .access
                .check(Permission::ManageAccess, &Place::app(app.id))?;
            Ok(None)
        }
    }
}

/// The user `:user` of the path: an id or an e-mail address.
pub(crate) async fn user_of(req: &Request) -> HostrixResult<User> {
    let key = req.param("user").unwrap_or_default();
    let users = state(req).stores.users();
    match key.parse::<UserId>() {
        Ok(id) => users.get(id).await,
        Err(_) => users.by_email(key).await.map_err(|e| match e.kind() {
            ErrorKind::InvalidInput => HostrixError::not_found("user", key),
            _ => e,
        }),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GiveBody {
    role: Role,
    #[serde(default)]
    environment: Option<String>,
}

async fn give(req: Request) -> Result<Json<AccessView>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageAccess).await?;
    let input: GiveBody = body(&req).await?;
    let environment = place_of(&req, &caller, &app, input.environment.as_deref()).await?;
    let place = match &environment {
        Some(environment) => Place::environment(app.id, environment.id),
        None => Place::app(app.id),
    };
    caller.access.check_give(input.role, &place)?;
    let user = user_of(&req).await?;
    let grant = state(&req)
        .stores
        .grants()
        .give(
            user.id,
            input.role,
            app.id,
            environment.as_ref().map(|e| e.id),
            Some(caller.who.user.id),
        )
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "access.give",
        &app,
        serde_json::json!({
            "user": user.email,
            "role": input.role,
            "environment": environment.as_ref().map(|e| &e.name),
        }),
    )
    .await;
    Ok(Json(AccessView::of(&grant, &user, environment.as_ref())))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TakeQuery {
    environment: Option<String>,
}

async fn take(req: Request) -> Result<Response, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageAccess).await?;
    let query: TakeQuery = req.query_as().map_err(|e| {
        ApiError(HostrixError::invalid(format!(
            "the query is not understood: {}",
            e.message()
        )))
    })?;
    let environment = place_of(&req, &caller, &app, query.environment.as_deref()).await?;
    let user = user_of(&req).await?;
    let taken = state(&req)
        .stores
        .grants()
        .take(user.id, app.id, environment.as_ref().map(|e| e.id))
        .await?
        .ok_or_else(|| HostrixError::not_found("role given there to", user.email.clone()))?;
    audit(
        &req,
        caller.who.user.id,
        "access.take",
        &app,
        serde_json::json!({
            "user": user.email,
            "role": taken.role,
            "environment": environment.as_ref().map(|e| &e.name),
        }),
    )
    .await;
    Ok(Response::new().status(204))
}

/// Adds the routes of the access.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/roles", roles)
        .doc(operation("GET", "/v1/roles"));
    app.get("/v1/apps/:id/access", list_access)
        .doc(operation("GET", "/v1/apps/:id/access"));
    app.put("/v1/apps/:id/access/:user", give)
        .doc(operation("PUT", "/v1/apps/:id/access/:user"));
    app.delete("/v1/apps/:id/access/:user", take)
        .doc(operation("DELETE", "/v1/apps/:id/access/:user"));
}
