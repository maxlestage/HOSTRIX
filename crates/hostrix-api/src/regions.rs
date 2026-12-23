//! The regions, their availability zones, and what organisations may have in
//! them.
//!
//! - `GET /v1/regions`: each region, its zones, the machines in them, what
//!   these are made of and what they have free; one
//!   server alone is the region `local`, with the zone `local-a`;
//! - `POST /v1/regions` `{name, title?, country?}`, `PUT` `{title?,
//!   country?, version?}` and `DELETE /v1/regions/:region`;
//! - `POST /v1/regions/:region/drain` and `/reintegrate`: a region takes no
//!   new instance, for a maintenance, or takes them again;
//! - `POST /v1/regions/:region/zones` `{name, title?}` and
//!   `DELETE …/zones/:zone`: not while a node is in it;
//! - `PUT /v1/nodes/:name/zone` `{region, zone}`: where a node is, written in
//!   its labels `region` and `zone`, which placement matches;
//! - `GET` and `PUT /v1/organizations/:org/capacity`: what an organisation
//!   may have of the resources of the cloud, and what it has.
//!
//! With an `Idempotency-Key`, a request sent twice is done once. With
//! `version`, it is refused (409) when someone changed it in the meantime.

use std::collections::BTreeMap;

use hostrix_agent_protocol::{Capacity, Machine};
use hostrix_auth::Principal;
use hostrix_contracts::cloud::{
    Change, Filter, LOCAL_REGION, LOCAL_ZONE, NewResource, Operation, Quota, RegionSpec, Resource,
    ResourceId, ResourceKind, ResourceState, ResourceStore, Usage, ZoneSpec,
};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::stores::Resources;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::openapi::operation;
use crate::organizations::on_org;
use crate::{ApiError, record, state};

#[derive(Serialize)]
struct ZoneView {
    id: ResourceId,
    name: String,
    title: String,
    state: ResourceState,
    version: u64,
    /// Whether the server of the control plane is in it.
    server: bool,
    /// What is free on its nodes that take instances, all together.
    free: Capacity,
    /// The nodes in it.
    nodes: Vec<NodeHere>,
}

/// A machine, where it is.
#[derive(Clone, Serialize)]
struct NodeHere {
    name: String,
    state: String,
    /// Why it takes no new instance, when it does not.
    held: Option<String>,
    instances: i64,
    /// What it has free.
    capacity: Capacity,
    /// What it is made of, when it said it.
    machine: Option<Machine>,
}

/// What is free on those of `nodes` that take instances.
fn free<'a>(nodes: impl IntoIterator<Item = &'a NodeHere>) -> Capacity {
    let mut free = Capacity::default();
    for node in nodes {
        if node.state == "online" && node.held.is_none() {
            free.cpu_millis += node.capacity.cpu_millis;
            free.memory_mib += node.capacity.memory_mib;
            free.disk_mib += node.capacity.disk_mib;
            free.ports += node.capacity.ports;
        }
    }
    free
}

#[derive(Serialize)]
struct RegionView {
    id: ResourceId,
    name: String,
    title: String,
    country: Option<String>,
    state: ResourceState,
    version: u64,
    /// What is free on its nodes that take instances, all together.
    free: Capacity,
    zones: Vec<ZoneView>,
    /// The nodes in none of its zones.
    elsewhere: Vec<NodeHere>,
}

fn resources(req: &Request) -> Resources {
    state(req).stores.resources()
}

/// The key of the request, when it has one.
pub(crate) fn key_given(req: &Request) -> Result<Option<&str>, ApiError> {
    let Some(given) = req.header("idempotency-key") else {
        return Ok(None);
    };
    let fine = (1..=64).contains(&given.len()) && given.bytes().all(|b| b.is_ascii_graphic());
    if !fine {
        return Err(HostrixError::invalid(
            "Idempotency-Key: 1 to 64 characters, letters, digits and signs",
        )
        .into());
    }
    Ok(Some(given))
}

/// The key of the operation asked: that of the header, which is of this
/// person only; one never seen otherwise.
pub(crate) fn key(req: &Request, who: &Principal) -> Result<String, ApiError> {
    Ok(match key_given(req)? {
        Some(given) => format!("{}:{given}", who.user.id),
        None => format!("once:{}", TaskId::new()),
    })
}

/// A node, and its region and zone: its labels, or with the server when they
/// say nothing.
struct Home {
    region: String,
    zone: String,
    node: NodeHere,
}

async fn homes(req: &Request) -> HostrixResult<Vec<Home>> {
    let nodes = state(req).stores.nodes();
    let mut machines: BTreeMap<String, Machine> = BTreeMap::new();
    for said in nodes.machines().await? {
        if let Ok(machine) = serde_json::from_str(&said.machine) {
            machines.insert(said.node, machine);
        }
    }
    let mut homes = Vec::new();
    for node in nodes.list().await? {
        if node.state == "revoked" {
            continue;
        }
        let settings = nodes.settings(&node.name).await?;
        let mut labels: BTreeMap<String, String> =
            serde_json::from_str(&settings.labels).unwrap_or_default();
        let (region, zone) = match (labels.remove("region"), labels.remove("zone")) {
            (None, None) => (LOCAL_REGION.to_owned(), LOCAL_ZONE.to_owned()),
            (region, zone) => (
                region.unwrap_or_else(|| LOCAL_REGION.to_owned()),
                zone.unwrap_or_default(),
            ),
        };
        homes.push(Home {
            region,
            zone,
            node: NodeHere {
                machine: machines.remove(&node.name),
                name: node.name,
                state: node.state,
                held: settings.held.then(|| settings.reason.unwrap_or_default()),
                instances: node.instances,
                capacity: serde_json::from_str(&node.capacity).unwrap_or_default(),
            },
        });
    }
    Ok(homes)
}

async fn views(req: &Request, regions: Vec<Resource>) -> HostrixResult<Vec<RegionView>> {
    let zones = Filter::kind(ResourceKind::AvailabilityZone);
    let zones = resources(req).list(&zones).await?;
    let mut homes = homes(req).await?;
    let mut views = Vec::new();
    for region in regions {
        let spec: RegionSpec = region.spec()?;
        let (mut here, others): (Vec<Home>, Vec<Home>) = homes
            .into_iter()
            .partition(|home| home.region == region.name);
        homes = others;
        let all = free(here.iter().map(|home| &home.node));
        let mut inside = Vec::new();
        for zone in zones.iter().filter(|z| z.parent == Some(region.id)) {
            let (mine, rest): (Vec<Home>, Vec<Home>) =
                here.into_iter().partition(|home| home.zone == zone.name);
            here = rest;
            let nodes: Vec<NodeHere> = mine.into_iter().map(|home| home.node).collect();
            inside.push(ZoneView {
                id: zone.id,
                title: zone.spec::<ZoneSpec>()?.title,
                state: zone.state,
                version: zone.version,
                server: region.name == LOCAL_REGION && zone.name == LOCAL_ZONE,
                free: free(&nodes),
                nodes,
                name: zone.name.clone(),
            });
        }
        views.push(RegionView {
            id: region.id,
            title: spec.title,
            country: spec.country,
            state: region.state,
            version: region.version,
            free: all,
            zones: inside,
            elsewhere: here.into_iter().map(|home| home.node).collect(),
            name: region.name,
        });
    }
    Ok(views)
}

async fn view(req: &Request, region: Resource) -> Result<RegionView, ApiError> {
    let mut views = views(req, vec![region]).await?;
    views
        .pop()
        .ok_or_else(|| HostrixError::other("a region without its view").into())
}

/// The resource of a kind that has this name, inside `parent`.
async fn named(
    store: &Resources,
    kind: ResourceKind,
    parent: Option<ResourceId>,
    name: &str,
) -> HostrixResult<Resource> {
    let filter = Filter {
        kind: Some(kind),
        parent,
        organization: None,
    };
    let mut all = store.list(&filter).await?.into_iter();
    all.find(|r| r.name == name || r.id.to_string() == name)
        .ok_or_else(|| HostrixError::not_found(kind.text(), name))
}

async fn region_of(req: &Request) -> HostrixResult<Resource> {
    let name = req.param("region").unwrap_or_default().to_string();
    named(&resources(req), ResourceKind::Region, None, &name).await
}

async fn note(req: &Request, who: &Principal, action: &'static str, target: impl Into<String>) {
    let entry = NewEntry::new(Actor::User(who.user.id), action).target(target.into());
    record(req, entry).await;
}

/// The same for an operation, saying when it had been done before.
async fn note_done(
    req: &Request,
    who: &Principal,
    action: &'static str,
    target: impl Into<String>,
    again: bool,
) {
    let mut entry = NewEntry::new(Actor::User(who.user.id), action).target(target.into());
    if again {
        entry = entry.details(serde_json::json!({ "again": true }));
    }
    record(req, entry).await;
}

async fn list_regions(req: Request) -> Result<Json<Vec<RegionView>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let all = Filter::kind(ResourceKind::Region);
    let all = resources(&req).list(&all).await?;
    Ok(Json(views(&req, all).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRegion {
    name: String,
    #[serde(default)]
    title: String,
    country: Option<String>,
}

async fn create_region(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: NewRegion = body(&req).await?;
    let spec = RegionSpec {
        title: input.title,
        country: input.country,
    };
    let new = NewResource::new(ResourceKind::Region, input.name).spec(&spec)?;
    let operation = Operation::create(key(&req, &who)?, new).by(Some(who.user.id));
    let made = resources(&req).apply(&operation).await?;
    let name = made.resource.name.clone();
    note_done(&req, &who, "region.create", name, made.again).await;
    Ok((201, Json(view(&req, made.resource).await?)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionChange {
    #[serde(default)]
    title: String,
    country: Option<String>,
    version: Option<u64>,
}

async fn update_region(req: Request) -> Result<Json<RegionView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let region = region_of(&req).await?;
    let input: RegionChange = body(&req).await?;
    let spec = RegionSpec {
        title: input.title,
        country: input.country,
    };
    let change = Change::Update {
        id: region.id,
        expect: input.version,
        spec: Some(serde_json::to_value(spec).map_err(|e| HostrixError::other(e.to_string()))?),
        capacity: None,
    };
    let operation = Operation::new(key(&req, &who)?, change).by(Some(who.user.id));
    let changed = resources(&req).apply(&operation).await?;
    note_done(&req, &who, "region.update", region.name, changed.again).await;
    Ok(Json(view(&req, changed.resource).await?))
}

/// The place of this server is not taken away.
fn not_local(name: &str, local: &str) -> HostrixResult<()> {
    if name == local {
        return Err(HostrixError::Conflict(format!(
            "`{local}` is where this server is: it stays"
        )));
    }
    Ok(())
}

async fn remove(req: &Request, who: &Principal, id: ResourceId) -> HostrixResult<()> {
    let change = Change::Remove { id, expect: None };
    let operation = Operation::new(format!("once:{}", TaskId::new()), change);
    let operation = operation.by(Some(who.user.id));
    resources(req).apply(&operation).await.map(|_| ())
}

async fn delete_region(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let region = region_of(&req).await?;
    not_local(&region.name, LOCAL_REGION)?;
    remove(&req, &who, region.id).await?;
    note(&req, &who, "region.delete", region.name).await;
    Ok(Response::new().status(204))
}

/// Takes a region out of placement, or back in it: what runs there goes on.
async fn turn(req: Request, drain: bool) -> Result<Json<RegionView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let region = region_of(&req).await?;
    not_local(&region.name, LOCAL_REGION)?;
    let (to, action) = if drain {
        (ResourceState::Draining, "region.drain")
    } else {
        (ResourceState::Active, "region.reintegrate")
    };
    let change = Change::Move {
        id: region.id,
        expect: None,
        to,
    };
    let operation = Operation::new(key(&req, &who)?, change).by(Some(who.user.id));
    let moved = resources(&req).apply(&operation).await?;
    note_done(&req, &who, action, region.name, moved.again).await;
    Ok(Json(view(&req, moved.resource).await?))
}

async fn drain_region(req: Request) -> Result<Json<RegionView>, ApiError> {
    turn(req, true).await
}

async fn reintegrate_region(req: Request) -> Result<Json<RegionView>, ApiError> {
    turn(req, false).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewZone {
    name: String,
    #[serde(default)]
    title: String,
}

async fn create_zone(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let region = region_of(&req).await?;
    let input: NewZone = body(&req).await?;
    let new = NewResource::new(ResourceKind::AvailabilityZone, input.name)
        .inside(region.id)
        .spec(&ZoneSpec { title: input.title })?;
    let operation = Operation::create(key(&req, &who)?, new).by(Some(who.user.id));
    let made = resources(&req).apply(&operation).await?;
    let target = format!("{}/{}", region.name, made.resource.name);
    note_done(&req, &who, "zone.create", target, made.again).await;
    Ok((201, Json(view(&req, region).await?)).into_response())
}

async fn delete_zone(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let region = region_of(&req).await?;
    let name = req.param("zone").unwrap_or_default().to_string();
    let store = resources(&req);
    let zone = named(
        &store,
        ResourceKind::AvailabilityZone,
        Some(region.id),
        &name,
    )
    .await?;
    if region.name == LOCAL_REGION {
        not_local(&zone.name, LOCAL_ZONE)?;
    }
    let nodes = homes(&req).await?.into_iter();
    let nodes = nodes.filter(|h| h.region == region.name && h.zone == zone.name);
    let nodes: Vec<String> = nodes.map(|home| home.node.name).collect();
    if !nodes.is_empty() {
        return Err(HostrixError::Conflict(format!(
            "still in this zone: {}; say where they are now first",
            nodes.join(", ")
        ))
        .into());
    }
    remove(&req, &who, zone.id).await?;
    note(
        &req,
        &who,
        "zone.delete",
        format!("{}/{}", region.name, zone.name),
    )
    .await;
    Ok(Response::new().status(204))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeHome {
    region: String,
    zone: String,
}

async fn place_node(req: Request) -> Result<Json<RegionView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let node = req.param("name").unwrap_or_default().to_string();
    let input: NodeHome = body(&req).await?;
    let store = resources(&req);
    let region = named(&store, ResourceKind::Region, None, &input.region).await?;
    let zones = ResourceKind::AvailabilityZone;
    let zone = named(&store, zones, Some(region.id), &input.zone).await?;
    let nodes = state(&req).stores.nodes();
    nodes.get(&node).await?;
    let mut settings = nodes.settings(&node).await?;
    let mut labels: BTreeMap<String, String> =
        serde_json::from_str(&settings.labels).unwrap_or_default();
    labels.insert("region".into(), region.name.clone());
    labels.insert("zone".into(), zone.name.clone());
    settings.labels =
        serde_json::to_string(&labels).map_err(|e| HostrixError::other(e.to_string()))?;
    nodes.set_settings(settings).await?;
    note(&req, &who, "node.place", node).await;
    Ok(Json(view(&req, region).await?))
}

#[derive(Serialize)]
struct CapacityView {
    /// The most of each; what is not there has no limit.
    limits: Quota,
    /// How much there is of each.
    used: Usage,
    /// The version of the limits, 0 when none was ever set.
    version: u64,
}

async fn capacity_of(store: &Resources, owner: OrganizationId) -> HostrixResult<CapacityView> {
    let (limits, used) = store.quota(owner).await?;
    let quota = quota_of(store, owner).await?;
    Ok(CapacityView {
        limits: limits.unwrap_or_default(),
        used,
        version: quota.map_or(0, |q| q.version),
    })
}

async fn quota_of(store: &Resources, owner: OrganizationId) -> HostrixResult<Option<Resource>> {
    let filter = Filter::kind(ResourceKind::ResourceQuota).of(owner);
    Ok(store.list(&filter).await?.into_iter().next())
}

async fn read_capacity(req: Request) -> Result<Json<CapacityView>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    Ok(Json(capacity_of(&resources(&req), organization.id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    limits: Quota,
    version: Option<u64>,
}

async fn set_capacity(req: Request) -> Result<Json<CapacityView>, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let name = req.param("org").unwrap_or_default().to_string();
    let organization = state(&req).stores.organizations().find(&name).await?;
    let input: Limits = body(&req).await?;
    let store = resources(&req);
    let change = match quota_of(&store, organization.id).await? {
        Some(quota) => Change::Update {
            id: quota.id,
            expect: input.version,
            spec: Some(
                serde_json::to_value(&input.limits)
                    .map_err(|e| HostrixError::other(e.to_string()))?,
            ),
            capacity: None,
        },
        None => Change::Create(
            NewResource::new(ResourceKind::ResourceQuota, "quota")
                .of(organization.id)
                .spec(&input.limits)?,
        ),
    };
    let operation = Operation::new(key(&req, &who)?, change).by(Some(who.user.id));
    let again = store.apply(&operation).await?.again;
    note_done(
        &req,
        &who,
        "organization.capacity",
        organization.name,
        again,
    )
    .await;
    Ok(Json(capacity_of(&store, organization.id).await?))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.get("/v1/regions", list_regions)
        .doc(operation("GET", "/v1/regions"));
    app.post("/v1/regions", create_region)
        .doc(operation("POST", "/v1/regions"));
    app.put("/v1/regions/:region", update_region)
        .doc(operation("PUT", "/v1/regions/:region"));
    app.delete("/v1/regions/:region", delete_region)
        .doc(operation("DELETE", "/v1/regions/:region"));
    app.post("/v1/regions/:region/drain", drain_region)
        .doc(operation("POST", "/v1/regions/:region/drain"));
    app.post("/v1/regions/:region/reintegrate", reintegrate_region)
        .doc(operation("POST", "/v1/regions/:region/reintegrate"));
    app.post("/v1/regions/:region/zones", create_zone)
        .doc(operation("POST", "/v1/regions/:region/zones"));
    app.delete("/v1/regions/:region/zones/:zone", delete_zone)
        .doc(operation("DELETE", "/v1/regions/:region/zones/:zone"));
    app.put("/v1/nodes/:name/zone", place_node)
        .doc(operation("PUT", "/v1/nodes/:name/zone"));
    app.get("/v1/organizations/:org/capacity", read_capacity)
        .doc(operation("GET", "/v1/organizations/:org/capacity"));
    app.put("/v1/organizations/:org/capacity", set_capacity)
        .doc(operation("PUT", "/v1/organizations/:org/capacity"));
}
