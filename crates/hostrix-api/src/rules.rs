//! The routes of the rules of access.
//!
//! - `GET /v1/access-rules`: every one.
//! - `PUT /v1/access-rules/:name`: writes one, in place of the one of this
//!   name. It says whom it is about (`roles`, `users`, `kinds`), what
//!   (`permissions`, `on`), and what is asked (`networks`, `hours`,
//!   `two_factor`, `session_minutes`), or that it is refused (`never`).
//! - `DELETE /v1/access-rules/:name`.
//!
//! One that would refuse whoever writes it to change it back is not taken.

use hostrix_auth::rules::{AccessRule, Context, Hours, Kind, MAX_RULES, On};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{AccessRuleRecord, Role};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require, require_role};
use crate::identities::Thing;
use crate::{ApiError, ApiState, state};

fn yes() -> bool {
    true
}

/// A rule, with the names of what it is about.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleBody {
    #[serde(default)]
    description: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    roles: Vec<Role>,
    /// Their e-mail addresses.
    #[serde(default)]
    users: Vec<String>,
    #[serde(default)]
    kinds: Vec<Kind>,
    #[serde(default)]
    permissions: Vec<Permission>,
    #[serde(default)]
    on: Option<Thing>,
    #[serde(default)]
    never: bool,
    #[serde(default)]
    networks: Vec<String>,
    #[serde(default)]
    hours: Option<Hours>,
    #[serde(default)]
    two_factor: bool,
    #[serde(default)]
    session_minutes: Option<u32>,
}

#[derive(Debug, Serialize)]
struct RuleView {
    name: String,
    #[serde(flatten)]
    rule: RuleBody,
    created_at: Timestamp,
    created_by: Option<UserId>,
    updated_at: Timestamp,
}

impl RuleBody {
    /// The rule it says, by the identifiers.
    async fn read(self, state: &ApiState, name: &str) -> HostrixResult<AccessRule> {
        let mut users = Vec::new();
        for email in &self.users {
            users.push(state.stores.users().by_email(email).await?.id);
        }
        let on = match &self.on {
            Some(thing) => Some(On::of(thing.scope(state).await?)),
            None => None,
        };
        let networks = self
            .networks
            .iter()
            .map(|text| crate::networks::range(text));
        Ok(AccessRule {
            name: name.to_owned(),
            description: self.description.trim().to_owned(),
            enabled: self.enabled,
            roles: self.roles,
            users,
            kinds: self.kinds,
            permissions: self.permissions,
            on,
            never: self.never,
            networks: networks.collect::<HostrixResult<_>>()?,
            hours: self.hours,
            two_factor: self.two_factor,
            session_minutes: self.session_minutes,
        })
    }

    async fn of(state: &ApiState, rule: AccessRule) -> HostrixResult<RuleBody> {
        let mut users = Vec::new();
        for id in &rule.users {
            match state.stores.users().get(*id).await {
                Ok(user) => users.push(user.email),
                // Gone: it still is nobody else.
                Err(e) if e.kind() == ErrorKind::NotFound => users.push(id.to_string()),
                Err(e) => return Err(e),
            }
        }
        let on = match &rule.on {
            Some(on) => Some(Thing::of(state, on.scope()).await?),
            None => None,
        };
        Ok(RuleBody {
            description: rule.description,
            enabled: rule.enabled,
            roles: rule.roles,
            users,
            kinds: rule.kinds,
            permissions: rule.permissions,
            on,
            never: rule.never,
            networks: rule.networks.iter().map(ToString::to_string).collect(),
            hours: rule.hours,
            two_factor: rule.two_factor,
            session_minutes: rule.session_minutes,
        })
    }
}

async fn view(state: &ApiState, record: AccessRuleRecord) -> HostrixResult<RuleView> {
    let rule = AccessRule::read(&record)?;
    Ok(RuleView {
        name: record.name,
        rule: RuleBody::of(state, rule).await?,
        created_at: record.created_at,
        created_by: record.created_by,
        updated_at: record.updated_at,
    })
}

async fn list(req: Request) -> Result<Json<Vec<RuleView>>, ApiError> {
    require(&req, Permission::ViewUsers).await?;
    let state = state(&req);
    let mut views = Vec::new();
    for record in state.stores.rules().list().await? {
        views.push(view(state, record).await?);
    }
    Ok(Json(views))
}

async fn note(req: &Request, by: UserId, action: &str, name: &str, details: serde_json::Value) {
    let entry = NewEntry::new(Actor::User(by), action)
        .target(name)
        .details(details);
    crate::record(req, entry).await;
}

async fn put(req: Request) -> Result<Json<RuleView>, ApiError> {
    let caller = require_role(&req, Permission::ManageUsers).await?;
    let who = &caller.who;
    let name = req.param("name").unwrap_or_default().to_owned();
    let state = state(&req);
    let input: RuleBody = body(&req).await?;
    let rule = input.read(state, &name).await?;
    rule.check()?;
    // Whoever is not an owner does not say what an owner may do.
    if rule.roles.is_empty() || rule.roles.contains(&Role::Owner) {
        let rights = caller
            .access
            .check(Permission::ManageOwners, &Place::INSTALLATION);
        rights.map_err(|_| {
            HostrixError::Permission(
                "a rule about the owners (one that names no role is) is written by an owner".into(),
            )
        })?;
    }
    let rules = state.stores.rules();
    if rules.get(&name).await?.is_none() && rules.list().await?.len() >= MAX_RULES {
        return Err(HostrixError::LimitExceeded(format!(
            "an installation has at most {MAX_RULES} rules of access"
        ))
        .into());
    }
    let context = Context {
        user: &who.user,
        kind: Kind::of(who.via, who.service),
        since: who.since,
        from: crate::client_address(&req),
        now: state.stores.now(),
    };
    if let Some(barrier) = rule.barrier(&context) {
        let why = barrier.why.clone();
        let left = caller.access.clone().less(vec![barrier]);
        if !left.allows(Permission::ManageUsers, &Place::INSTALLATION) {
            return Err(HostrixError::invalid(format!(
                "this rule would refuse you to change it back: {why}"
            ))
            .into());
        }
    }
    let content = serde_json::to_string(&rule).map_err(|e| HostrixError::other(e.to_string()))?;
    let record = rules
        .set(&name, rule.enabled, content, Some(who.user.id))
        .await?;
    let view = view(state, record).await?;
    let said = serde_json::to_value(&view.rule).unwrap_or_default();
    note(&req, who.user.id, "access_rule.set", &name, said).await;
    Ok(Json(view))
}

async fn delete(req: Request) -> Result<Response, ApiError> {
    let caller = require_role(&req, Permission::ManageUsers).await?;
    let name = req.param("name").unwrap_or_default().to_owned();
    let rules = state(&req).stores.rules();
    let Some(record) = rules.get(&name).await? else {
        return Err(HostrixError::not_found("access rule", name).into());
    };
    // One not understood is taken away by whoever may write any.
    let about_owners = AccessRule::read(&record)
        .is_ok_and(|rule| rule.roles.is_empty() || rule.roles.contains(&Role::Owner));
    if about_owners {
        caller
            .access
            .check(Permission::ManageOwners, &Place::INSTALLATION)?;
    }
    rules.remove(&name).await?;
    let by = caller.who.user.id;
    note(&req, by, "access_rule.delete", &name, serde_json::json!({})).await;
    Ok(Response::new().status(204))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    const ONE: &str = "/v1/access-rules/:name";
    app.get("/v1/access-rules", list)
        .doc(operation("GET", "/v1/access-rules"));
    app.put(ONE, put).doc(operation("PUT", ONE));
    app.delete(ONE, delete).doc(operation("DELETE", ONE));
}
