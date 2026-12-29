//! The nodes of the cluster (`hostrix-nodes`), for those who manage the
//! settings of the server.
//!
//! - `GET /v1/nodes`: each node, its state (`registered`, `online`, `lost`,
//!   `revoked`), what it has free, when it was last heard from;
//! - `POST /v1/nodes` `{name}`: registers one and answers, once, what it
//!   needs to join (its certificate, its key, its protocol key): the answer
//!   is the only copy;
//! - `POST /v1/nodes/invitations` `{name, databases?}`: the line that makes
//!   a machine this node, once, within an hour;
//! - `POST /v1/nodes/join` `{token, arch}`: what that line asks, from the
//!   machine: the node is registered then, and the answer is that of
//!   `POST /v1/nodes`;
//! - `DELETE /v1/nodes/:name`: revokes it, refused from its next
//!   connection;
//! - `POST /v1/nodes/:name/drain` and `…/reintegrate`: holds it out of
//!   placement, and takes it back (also after an incident: a node lost then
//!   heard from again is held until reintegrated);
//! - `PUT /v1/nodes/:name/labels` `{labels}`: what constraints match (its
//!   region and its zone stay when it does not say them);
//! - `POST /v1/apps/:id/placement` `{instances, memory_mib, cpu_millis,
//!   volumes?, constraints?, regions?, countries?, spread?, secrets?}`: where its instances would go, or
//!   every reason they could not (developers and above; nothing recorded).
//!
//! Without `[cluster]`, the server has no node: `503`. Audited,
//! never with the keys.

use chrono::{DateTime, Utc};
use hostrix_contracts::model::{Placement, Spread};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::NodeRecord;
use std::collections::BTreeMap;

use hostrix_nodes::placement::{Assignment, Request as PlacementRequest};
use hostrix_nodes::{Enrollment, Registry};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::{ApiError, record, state};

pub(crate) fn registry(req: &Request) -> Result<Registry, ApiError> {
    state(req).nodes.clone().ok_or_else(|| {
        HostrixError::Unavailable(
            "this server takes no node yet: turn it on in the page Nodes, or in [cluster]".into(),
        )
        .into()
    })
}

#[derive(Serialize)]
struct NodeView {
    name: String,
    state: String,
    capacity: serde_json::Value,
    instances: i64,
    software: Option<String>,
    protocol: Option<i64>,
    registered_at: DateTime<Utc>,
    last_seen_at: Option<DateTime<Utc>>,
    labels: BTreeMap<String, String>,
    /// Why it takes no new instance, when it does not.
    held: Option<String>,
}

async fn view(req: &Request, node: NodeRecord) -> HostrixResult<NodeView> {
    let settings = state(req).stores.nodes().settings(&node.name).await?;
    let mut view = NodeView::from(node);
    view.labels = serde_json::from_str(&settings.labels).unwrap_or_default();
    view.held = settings.held.then(|| settings.reason.unwrap_or_default());
    Ok(view)
}

impl From<NodeRecord> for NodeView {
    fn from(node: NodeRecord) -> Self {
        NodeView {
            labels: BTreeMap::new(),
            held: None,
            capacity: serde_json::from_str(&node.capacity).unwrap_or_default(),
            name: node.name,
            state: node.state,
            instances: node.instances,
            software: node.software,
            protocol: node.protocol,
            registered_at: node.registered_at,
            last_seen_at: node.last_seen_at,
        }
    }
}

async fn list_nodes(req: Request) -> Result<Json<Vec<NodeView>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let mut views = Vec::new();
    for node in registry(&req)?.nodes().await? {
        views.push(view(&req, node).await?);
    }
    Ok(Json(views))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNode {
    name: String,
}

async fn register_node(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: NewNode = body(&req).await?;
    let enrollment: Enrollment = registry(&req)?
        .register(&input.name, Some(who.user.id))
        .await?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "node.register").target(input.name.clone()),
    )
    .await;
    Ok((201, Json(enrollment)).into_response())
}

/// How long an invitation works.
const INVITED_MINUTES: i64 = 60;
/// The most that wait at once.
const INVITED: usize = 100;
/// What installs HOSTRIX, a node of it too.
const INSTALLER: &str =
    "https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh";

/// The machines awaited, by the hash of what they will show. In memory: a
/// server that starts again forgets them, and others are made.
#[derive(Debug, Default)]
pub struct Invited(std::sync::Mutex<BTreeMap<String, Invitation>>);

/// A machine awaited.
#[derive(Debug, Clone)]
struct Invitation {
    node: String,
    by: UserId,
    until: DateTime<Utc>,
}

impl Invited {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Invitation>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Awaits `one`, and no longer another of the same name.
    fn add(&self, token: &str, one: Invitation, now: DateTime<Utc>) -> HostrixResult<()> {
        let mut all = self.lock();
        all.retain(|_, other| other.until > now && other.node != one.node);
        if all.len() >= INVITED {
            return Err(HostrixError::Conflict(
                "too many machines are awaited already".into(),
            ));
        }
        all.insert(hostrix_auth::token_hash(token), one);
        Ok(())
    }

    fn take(&self, token: &str, now: DateTime<Utc>) -> HostrixResult<Invitation> {
        let taken = self.lock().remove(&hostrix_auth::token_hash(token));
        taken.filter(|one| one.until > now).ok_or_else(|| {
            HostrixError::Unauthenticated(
                "this line no longer works: make another one in the page Nodes".into(),
            )
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewInvitation {
    name: String,
    /// Whether it may hold copies of the databases, in containers.
    #[serde(default)]
    databases: bool,
}

#[derive(Serialize)]
struct InvitationView {
    /// The line to run on the machine, as root.
    command: String,
    until: DateTime<Utc>,
}

async fn invite_node(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let registry = registry(&req)?;
    let input: NewInvitation = body(&req).await?;
    registry.free(&input.name).await?;
    let state = state(&req);
    let home = state.home.as_deref().ok_or_else(|| {
        HostrixError::Conflict(
            "a machine joins at the https:// address of HOSTRIX, that has none (api.public_url)"
                .into(),
        )
    })?;
    let token = hostrix_auth::new_token("hxn_")?;
    let now = state.stores.now();
    let until = now + chrono::Duration::minutes(INVITED_MINUTES);
    let one = Invitation {
        node: input.name.clone(),
        by: who.user.id,
        until,
    };
    state.invited.add(&token, one, now)?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "node.invite").target(input.name),
    )
    .await;
    let docker = if input.databases {
        "HOSTRIX_DOCKER=1 "
    } else {
        ""
    };
    let command = format!("curl -fsSL {INSTALLER} | {docker}HOSTRIX_JOIN={home}/{token} bash");
    Ok((201, Json(InvitationView { command, until })).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Joining {
    token: String,
    /// Its processor, as `uname -m` says it.
    arch: String,
}

async fn join_node(req: Request) -> Result<Response, ApiError> {
    let input: Joining = body(&req).await?;
    let registry = registry(&req)?;
    let state = state(&req);
    // Said before the invitation is used: it still works on another machine.
    let here = std::env::consts::ARCH;
    if input.arch != here {
        return Err(HostrixError::invalid(format!(
            "this machine is {}, and the server {here}: the nodes run what it builds, so they have its processor",
            input.arch
        ))
        .into());
    }
    let one = state.invited.take(&input.token, state.stores.now())?;
    let enrollment = registry.register(&one.node, Some(one.by)).await?;
    record(
        &req,
        NewEntry::new(Actor::User(one.by), "node.register")
            .target(one.node)
            .details(serde_json::json!({ "by": "invitation" })),
    )
    .await;
    Ok((201, Json(enrollment)).into_response())
}

async fn revoke_node(req: Request) -> Result<Json<NodeView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    let node = registry(&req)?.revoke(&name).await?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "node.revoke").target(name),
    )
    .await;
    Ok(Json(view(&req, node).await?))
}

async fn hold(req: Request, drain: bool) -> Result<Json<NodeView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    let registry = registry(&req)?;
    if drain {
        registry.drain(&name).await?;
    } else {
        registry.reintegrate(&name).await?;
    }
    record(
        &req,
        NewEntry::new(
            Actor::User(who.user.id),
            if drain {
                "node.drain"
            } else {
                "node.reintegrate"
            },
        )
        .target(name.clone()),
    )
    .await;
    let node = state(&req).stores.nodes().get(&name).await?;
    Ok(Json(view(&req, node).await?))
}

async fn drain_node(req: Request) -> Result<Json<NodeView>, ApiError> {
    hold(req, true).await
}

async fn reintegrate_node(req: Request) -> Result<Json<NodeView>, ApiError> {
    hold(req, false).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Labels {
    labels: BTreeMap<String, String>,
}

async fn label_node(req: Request) -> Result<Json<NodeView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    let mut input: Labels = body(&req).await?;
    let registry = registry(&req)?;
    // Where it is stays, unless these labels say otherwise.
    let kept = state(&req).stores.nodes().settings(&name).await?.labels;
    let mut kept: BTreeMap<String, String> = serde_json::from_str(&kept).unwrap_or_default();
    kept.retain(|label, _| matches!(label.as_str(), "region" | "zone"));
    if !input.labels.contains_key("region") && !input.labels.contains_key("zone") {
        input.labels.append(&mut kept);
    }
    registry.label(&name, &input.labels).await?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "node.label")
            .target(name.clone())
            .details(serde_json::json!({ "labels": input.labels })),
    )
    .await;
    let node = state(&req).stores.nodes().get(&name).await?;
    Ok(Json(view(&req, node).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    instances: u16,
    memory_mib: u64,
    #[serde(default)]
    cpu_millis: u64,
    #[serde(default)]
    volumes: Vec<String>,
    #[serde(default)]
    constraints: BTreeMap<String, String>,
    #[serde(default)]
    regions: Vec<String>,
    #[serde(default)]
    countries: Vec<String>,
    #[serde(default)]
    spread: Spread,
    #[serde(default)]
    secrets: Vec<String>,
}

async fn plan_placement(req: Request) -> Result<Json<Assignment>, ApiError> {
    let (_, app) = crate::apps::on_app(&req, Permission::Deploy).await?;
    let input: Wanted = body(&req).await?;
    let known = match &state(&req).secrets {
        // Those its instances are given: not the secrets of the builds
        // alone, nor a revoked one.
        Some(vault) => vault
            .names(app.id, "production", hostrix_secrets::Stage::Run)
            .await?
            .variables(),
        None => Default::default(),
    };
    let request = PlacementRequest {
        instances: input.instances,
        memory_mib: input.memory_mib,
        cpu_millis: input.cpu_millis,
        volumes: input.volumes,
        homes: BTreeMap::new(),
        constraints: input.constraints,
        placement: Placement {
            nodes: true,
            regions: input.regions,
            countries: input.countries,
            spread: input.spread,
            ..Placement::default()
        },
        secrets_needed: input.secrets.into_iter().collect(),
        secrets_known: known,
    };
    Ok(Json(registry(&req)?.plan(app.id, request).await?))
}

/// Adds the routes of the nodes.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/nodes", list_nodes)
        .doc(operation("GET", "/v1/nodes"));
    app.post("/v1/nodes", register_node)
        .doc(operation("POST", "/v1/nodes"));
    app.post("/v1/nodes/invitations", invite_node)
        .doc(operation("POST", "/v1/nodes/invitations"));
    app.post("/v1/nodes/join", join_node)
        .doc(operation("POST", "/v1/nodes/join"));
    app.delete("/v1/nodes/:name", revoke_node)
        .doc(operation("DELETE", "/v1/nodes/:name"));
    app.post("/v1/nodes/:name/drain", drain_node)
        .doc(operation("POST", "/v1/nodes/:name/drain"));
    app.post("/v1/nodes/:name/reintegrate", reintegrate_node)
        .doc(operation("POST", "/v1/nodes/:name/reintegrate"));
    app.put("/v1/nodes/:name/labels", label_node)
        .doc(operation("PUT", "/v1/nodes/:name/labels"));
    app.post("/v1/apps/:id/placement", plan_placement)
        .doc(operation("POST", "/v1/apps/:id/placement"));
}
