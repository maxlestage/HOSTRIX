//! The nodes of the cluster (`hostrix-nodes`), for those who manage the
//! settings of the server.
//!
//! - `GET /v1/nodes`: each node, its state (`registered`, `online`, `lost`,
//!   `revoked`), what it has free, when it was last heard from;
//! - `POST /v1/nodes` `{name}`: registers one and answers, once, what it
//!   needs to join (its certificate, its key, its protocol key): the answer
//!   is the only copy;
//! - `DELETE /v1/nodes/:name`: revokes it, refused from its next
//!   connection.
//!
//! Without `[cluster] listen`, the server has no node: `503`. Audited,
//! never with the keys.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::NodeRecord;
use hostrix_nodes::{Enrollment, Registry};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::{ApiError, record, state};

fn registry(req: &Request) -> Result<Registry, ApiError> {
    state(req).nodes.clone().ok_or_else(|| {
        HostrixError::Unavailable("this server has no cluster ([cluster] listen)".into()).into()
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
}

impl From<NodeRecord> for NodeView {
    fn from(node: NodeRecord) -> Self {
        NodeView {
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
    let nodes = registry(&req)?.nodes().await?;
    Ok(Json(nodes.into_iter().map(NodeView::from).collect()))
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

async fn revoke_node(req: Request) -> Result<Json<NodeView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    let node = registry(&req)?.revoke(&name).await?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "node.revoke").target(name),
    )
    .await;
    Ok(Json(node.into()))
}

/// Adds the routes of the nodes.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/nodes", list_nodes)
        .doc(operation("GET", "/v1/nodes"));
    app.post("/v1/nodes", register_node)
        .doc(operation("POST", "/v1/nodes"));
    app.delete("/v1/nodes/:name", revoke_node)
        .doc(operation("DELETE", "/v1/nodes/:name"));
}
