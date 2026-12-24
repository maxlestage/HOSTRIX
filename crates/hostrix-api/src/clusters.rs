//! The clusters of the regions (`hostrix_nodes::clusters`): servers of
//! HOSTRIX of their own that this one follows and gives orders to; and the
//! link of this server, when it is the one followed.
//!
//! - `GET /v1/clusters` and `GET /v1/clusters/:cluster`: each, how it is, and
//!   for one what it runs, what happened there and what was asked of it;
//! - `POST /v1/clusters` `{name, region}`: registers one and answers, once,
//!   what it needs to join;
//! - `DELETE /v1/clusters/:cluster`: cut and refused from now on; what it
//!   runs goes on;
//! - `POST /v1/clusters/:cluster/orders` `{do, app, environment?, commit?,
//!   instances?, expect?, valid_minutes?}`: deploys, starts again or scales
//!   an application there, now or when it comes back;
//! - `DELETE /v1/clusters/:cluster/orders/:order`: cancels one not given yet;
//! - `GET /v1/uplink`: how this server is joined to a global one.
//!
//! Without `[cluster] listen`, there is none: `503`. Audited, never with the
//! keys.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_agent_protocol::Capacity;
use hostrix_agent_protocol::region::{RegionNode, Report, RunningApp, Work};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{ClusterEvent, ClusterOrder, ClusterRecord};
use hostrix_nodes::clusters::{Asked, VALID};
use hostrix_nodes::uplink::Status;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::nodes::registry;
use crate::openapi::operation;
use crate::regions::key_given;
use crate::{ApiError, record, state};

/// How many events and orders are answered with a cluster.
const LAST: u64 = 100;

#[derive(Serialize)]
struct ClusterView {
    name: String,
    region: String,
    /// `registered`, `online` or `lost`.
    state: String,
    /// Whether it is connected at this moment.
    connected: bool,
    software: Option<String>,
    protocol: Option<i64>,
    /// Whether it takes orders.
    orders: bool,
    /// What its server has free.
    capacity: Capacity,
    /// How many applications it has, in all their environments.
    apps: usize,
    nodes: Vec<RegionNode>,
    registered_at: DateTime<Utc>,
    last_seen_at: Option<DateTime<Utc>>,
    /// When it last said what it runs.
    reported_at: Option<DateTime<Utc>>,
}

fn view(record: ClusterRecord, connected: bool) -> (ClusterView, Report) {
    let mut report: Report = serde_json::from_str(&record.report).unwrap_or_default();
    let view = ClusterView {
        connected,
        capacity: serde_json::from_str(&record.capacity).unwrap_or_default(),
        apps: report.total,
        nodes: std::mem::take(&mut report.nodes),
        name: record.name,
        region: record.region,
        state: record.state,
        software: record.software,
        protocol: record.protocol,
        orders: record.orders,
        registered_at: record.registered_at,
        last_seen_at: record.last_seen_at,
        reported_at: record.reported_at,
    };
    (view, report)
}

#[derive(Serialize)]
struct EventView {
    /// Its number there.
    seq: i64,
    at: DateTime<Utc>,
    /// What it is, like `deployment_failed`.
    kind: String,
    /// The application, when it is one the cluster still has.
    app: Option<String>,
    /// All of it.
    event: serde_json::Value,
}

fn event_view(event: ClusterEvent, apps: &[RunningApp]) -> EventView {
    let said: serde_json::Value = serde_json::from_str(&event.event).unwrap_or_default();
    let of = said.get("app").and_then(|app| app.as_str());
    let app = apps
        .iter()
        .find(|app| of.is_some_and(|of| app.id.to_string() == of));
    EventView {
        seq: event.seq,
        at: event.at,
        kind: event.kind,
        app: app.map(|app| app.name.clone()),
        event: said,
    }
}

#[derive(Serialize)]
struct OrderView {
    id: String,
    /// What was asked.
    work: serde_json::Value,
    /// `waiting`, `done`, `conflict`, `expired`, `failed` or `cancelled`.
    state: String,
    /// What the cluster said of it.
    said: Option<String>,
    /// The commit that had to serve there still.
    expect: Option<String>,
    asked_by: Option<UserId>,
    asked_at: DateTime<Utc>,
    until: DateTime<Utc>,
    sent_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
}

impl From<ClusterOrder> for OrderView {
    fn from(order: ClusterOrder) -> Self {
        OrderView {
            work: serde_json::from_str(&order.work).unwrap_or_default(),
            id: order.id,
            state: order.state,
            said: order.said,
            expect: order.expect,
            asked_by: order.asked_by,
            asked_at: order.asked_at,
            until: order.until,
            sent_at: order.sent_at,
            ended_at: order.ended_at,
        }
    }
}

#[derive(Serialize)]
struct ClusterDetail {
    cluster: ClusterView,
    /// What it runs, as it said it last.
    apps: Vec<RunningApp>,
    /// What happened there, the newest first.
    events: Vec<EventView>,
    /// What was asked of it, the newest first.
    orders: Vec<OrderView>,
}

pub(crate) fn param(req: &Request, name: &str) -> String {
    req.param(name).unwrap_or_default().to_string()
}

async fn note(req: &Request, who: UserId, action: &'static str, entry: serde_json::Value) {
    let new = NewEntry::new(Actor::User(who), action)
        .target(param(req, "cluster"))
        .details(entry);
    record(req, new).await;
}

async fn list_clusters(req: Request) -> Result<Json<Vec<ClusterView>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let registry = registry(&req)?;
    let clusters = state(&req).stores.clusters().list().await?;
    let views = clusters.into_iter().map(|cluster| {
        let connected = registry.cluster_connected(&cluster.name);
        view(cluster, connected).0
    });
    Ok(Json(views.collect()))
}

async fn show_cluster(req: Request) -> Result<Json<ClusterDetail>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let registry = registry(&req)?;
    let name = param(&req, "cluster");
    let clusters = state(&req).stores.clusters();
    let cluster = clusters.get(&name).await?;
    let (cluster, report) = view(cluster, registry.cluster_connected(&name));
    let events = clusters.events(&name, LAST).await?.into_iter();
    let orders = clusters.orders(&name, LAST).await?.into_iter();
    Ok(Json(ClusterDetail {
        cluster,
        events: events.map(|e| event_view(e, &report.apps)).collect(),
        orders: orders.map(OrderView::from).collect(),
        apps: report.apps,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCluster {
    name: String,
    region: String,
}

async fn register_cluster(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: NewCluster = body(&req).await?;
    let given = registry(&req)?
        .register_cluster(&input.name, &input.region, Some(who.user.id))
        .await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "cluster.register")
        .target(input.name)
        .details(serde_json::json!({ "region": input.region }));
    record(&req, entry).await;
    Ok((201, Json(given)).into_response())
}

async fn remove_cluster(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = param(&req, "cluster");
    registry(&req)?
        .remove_cluster(&name, Some(who.user.id))
        .await?;
    note(&req, who.user.id, "cluster.remove", serde_json::Value::Null).await;
    Ok(Response::new().status(204))
}

/// What may be asked.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Do {
    Deploy,
    Restart,
    Scale,
}

fn production() -> String {
    "production".to_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewOrder {
    #[serde(rename = "do")]
    what: Do,
    app: String,
    #[serde(default = "production")]
    environment: String,
    commit: Option<String>,
    instances: Option<u16>,
    expect: Option<String>,
    valid_minutes: Option<u32>,
}

impl NewOrder {
    /// The work asked; what goes with another is refused, not ignored.
    fn work(self) -> HostrixResult<Work> {
        let extra = match self.what {
            Do::Deploy => self.instances.is_some().then_some("instances"),
            Do::Restart if self.environment != "production" => Some("environment"),
            Do::Restart if self.instances.is_some() => Some("instances"),
            Do::Restart | Do::Scale => self.commit.is_some().then_some("commit"),
        };
        if let Some(extra) = extra {
            return Err(HostrixError::invalid(format!(
                "`{extra}` does not go with this order"
            )));
        }
        let (app, environment) = (self.app, self.environment);
        Ok(match self.what {
            Do::Deploy => Work::Deploy {
                app,
                environment,
                commit: self.commit,
            },
            Do::Restart => Work::Restart { app },
            Do::Scale => Work::Scale {
                app,
                environment,
                instances: self
                    .instances
                    .ok_or_else(|| HostrixError::invalid("say how many `instances`"))?,
            },
        })
    }
}

async fn ask_cluster(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: NewOrder = body(&req).await?;
    let asked = Asked {
        key: key_given(&req)?.map(|key| format!("{}:{key}", who.user.id)),
        expect: input.expect.clone(),
        valid: input
            .valid_minutes
            .map_or(VALID, |m| Duration::from_secs(u64::from(m) * 60)),
        by: Some(who.user.id),
        work: input.work()?,
    };
    let name = param(&req, "cluster");
    let (order, again) = registry(&req)?.order(&name, asked).await?;
    let order = OrderView::from(order);
    let details = serde_json::json!({ "order": order.id, "work": order.work, "again": again });
    note(&req, who.user.id, "cluster.order", details).await;
    Ok((202, Json(order)).into_response())
}

async fn cancel_order(req: Request) -> Result<Json<OrderView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let (name, id) = (param(&req, "cluster"), param(&req, "order"));
    let order = registry(&req)?.cancel_order(&name, &id).await?;
    let details = serde_json::json!({ "order": id });
    note(&req, who.user.id, "cluster.cancel", details).await;
    Ok(Json(order.into()))
}

#[derive(Serialize)]
struct UplinkView {
    /// The link; null: this server is not in a region of another.
    link: Option<Status>,
}

async fn show_uplink(req: Request) -> Result<Json<UplinkView>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let link = state(&req).uplink.as_ref().map(|uplink| uplink.status());
    Ok(Json(UplinkView { link }))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.get("/v1/clusters", list_clusters)
        .doc(operation("GET", "/v1/clusters"));
    app.post("/v1/clusters", register_cluster)
        .doc(operation("POST", "/v1/clusters"));
    app.get("/v1/clusters/:cluster", show_cluster)
        .doc(operation("GET", "/v1/clusters/:cluster"));
    app.delete("/v1/clusters/:cluster", remove_cluster)
        .doc(operation("DELETE", "/v1/clusters/:cluster"));
    app.post("/v1/clusters/:cluster/orders", ask_cluster)
        .doc(operation("POST", "/v1/clusters/:cluster/orders"));
    app.delete("/v1/clusters/:cluster/orders/:order", cancel_order)
        .doc(operation("DELETE", "/v1/clusters/:cluster/orders/:order"));
    app.get("/v1/uplink", show_uplink)
        .doc(operation("GET", "/v1/uplink"));
}
