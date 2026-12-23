//! The disks apart from the virtual machines (`hostrix_compute`): given to
//! one, taken back, given to another, with what they hold.
//!
//! - `GET`, `POST /v1/organizations/:org/disks`: those of an organisation,
//!   and one more, for a machine or on its own;
//! - `GET`, `PUT`, `DELETE /v1/organizations/:org/disks/:disk`: one, its
//!   size, its end;
//! - `POST …/:disk/attach`, `detach`, `retry`;
//! - `GET`, `POST …/:disk/snapshots`, `DELETE …/snapshots/:snapshot`,
//!   `POST …/snapshots/:snapshot/restore`: as it was.
//!
//! What is asked is written, answered, then done, as for the machines:
//! `attached` and `note` say how far it is. Without `[compute] enabled`,
//! `503`. Audited.

use hostrix_compute::{Applied, AskVolume, Compute, NewVolume};
use hostrix_contracts::cloud::{MachineSnapshot, Resource, ResourceId, ResourceState, VolumeSpec};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::Organization;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body};
use crate::machines::compute;
use crate::openapi::operation;
use crate::organizations::on_org;
use crate::regions::key;
use crate::{ApiError, record};

#[derive(Serialize)]
struct DiskView {
    id: ResourceId,
    name: String,
    state: ResourceState,
    version: u64,
    size_mib: u64,
    /// The machine that is to have it.
    machine: Option<String>,
    /// Whether it has it.
    attached: bool,
    /// Where that machine sees it.
    device: String,
    host: Option<String>,
    note: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
}

fn view(disk: Resource, machines: &[Resource]) -> HostrixResult<DiskView> {
    let spec: VolumeSpec = disk.spec()?;
    let machine = spec.machine.map(|wanted| {
        let found = machines.iter().find(|machine| machine.id == wanted);
        found.map_or_else(|| wanted.to_string(), |machine| machine.name.clone())
    });
    Ok(DiskView {
        id: disk.id,
        device: format!("/dev/disk/by-id/virtio-{}", disk.name),
        name: disk.name,
        state: disk.state,
        version: disk.version,
        size_mib: disk.capacity.disk_mib,
        attached: spec.machine.is_some() && spec.machine == spec.seen.machine,
        machine,
        host: spec.seen.host,
        note: spec.seen.note,
        created_at: disk.audit.created_at,
    })
}

fn named(all: Vec<Resource>, kind: &'static str, wanted: &str) -> HostrixResult<Resource> {
    let mut all = all.into_iter();
    all.find(|one| one.name == wanted || one.id.to_string() == wanted)
        .ok_or_else(|| HostrixError::not_found(kind, wanted))
}

/// Who asks, their organisation, and the disk of the path.
async fn disk_of(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization, Compute, Resource), ApiError> {
    let (caller, organization) = on_org(req, permission).await?;
    let compute = compute(req)?;
    let wanted = req.param("disk").unwrap_or_default();
    let disk = named(
        compute.volumes(Some(organization.id)).await?,
        "disk",
        wanted,
    )?;
    Ok((caller, organization, compute, disk))
}

async fn machine_named(
    compute: &Compute,
    organization: &Organization,
    name: &str,
) -> HostrixResult<Resource> {
    named(compute.list(Some(organization.id)).await?, "machine", name)
}

/// Audits what was done to a disk.
async fn note(
    req: &Request,
    caller: &Caller,
    action: &'static str,
    of: (&Organization, &Resource),
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(caller.who.user.id), action)
        .target(format!("{}/{}", of.0.name, of.1.name))
        .details(details);
    record(req, entry).await;
}

async fn list_disks(req: Request) -> Result<Json<Vec<DiskView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    let compute = compute(&req)?;
    let machines = compute.list(Some(organization.id)).await?;
    let disks = compute.volumes(Some(organization.id)).await?.into_iter();
    let views: HostrixResult<Vec<DiskView>> = disks.map(|disk| view(disk, &machines)).collect();
    Ok(Json(views?))
}

async fn show_disk(req: Request) -> Result<Json<DiskView>, ApiError> {
    let (_, organization, compute, disk) = disk_of(&req, Permission::ViewApps).await?;
    let machines = compute.list(Some(organization.id)).await?;
    Ok(Json(view(disk, &machines)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    name: String,
    size_mib: u64,
    /// The machine it is for; none: it is on its own.
    #[serde(default)]
    machine: Option<String>,
}

/// Audits what was asked, and answers what the disk is now.
async fn answer(
    req: &Request,
    asked: (&Caller, &Organization, &Compute),
    action: &'static str,
    done: Applied,
) -> Result<Response, ApiError> {
    let (caller, organization, compute) = asked;
    let machines = compute.list(Some(organization.id)).await?;
    let disk = done.resource;
    let of = disk.clone();
    let seen = view(disk, &machines)?;
    let mut details = serde_json::json!({ "size_mib": seen.size_mib, "machine": seen.machine });
    if done.again {
        details["again"] = true.into();
    }
    note(req, caller, action, (organization, &of), details).await;
    Ok((202, Json(seen)).into_response())
}

async fn create_disk(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let input: Wanted = body(&req).await?;
    let compute = compute(&req)?;
    let machine = match &input.machine {
        Some(name) => Some(machine_named(&compute, &organization, name).await?),
        None => None,
    };
    let new = NewVolume {
        organization: Some(organization.id),
        name: input.name,
        size_mib: input.size_mib,
    };
    let who = &caller.who;
    let made = compute
        .create_volume(key(&req, who)?, Some(who.user.id), new, machine.as_ref())
        .await?;
    let asked = (&caller, &organization, &compute);
    answer(&req, asked, "disk.create", made).await
}

/// Asks something of the disk of the path, and answers what it is now.
async fn asked(
    req: Request,
    permission: Permission,
    action: &'static str,
    expect: Option<u64>,
    ask: AskVolume<'_>,
) -> Result<Response, ApiError> {
    let (caller, organization, compute, disk) = disk_of(&req, permission).await?;
    let who = &caller.who;
    let done = compute
        .ask_volume(key(&req, who)?, Some(who.user.id), &disk, expect, ask)
        .await?;
    answer(&req, (&caller, &organization, &compute), action, done).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grown {
    size_mib: u64,
    version: Option<u64>,
}

async fn grow_disk(req: Request) -> Result<Response, ApiError> {
    let manage = Permission::ManageApps;
    // Refused before the request is read.
    on_org(&req, manage).await?;
    let input: Grown = body(&req).await?;
    let ask = AskVolume::Grow(input.size_mib);
    asked(req, manage, "disk.grow", input.version, ask).await
}

async fn delete_disk(req: Request) -> Result<Response, ApiError> {
    let ask = AskVolume::Remove;
    asked(req, Permission::DeleteApps, "disk.delete", None, ask).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attached {
    machine: String,
}

async fn attach_disk(req: Request) -> Result<Response, ApiError> {
    let manage = Permission::ManageApps;
    let (_, organization) = on_org(&req, manage).await?;
    let input: Attached = body(&req).await?;
    let machine = machine_named(&compute(&req)?, &organization, &input.machine).await?;
    let ask = AskVolume::Attach(&machine);
    asked(req, manage, "disk.attach", None, ask).await
}

async fn detach_disk(req: Request) -> Result<Response, ApiError> {
    let ask = AskVolume::Detach;
    asked(req, Permission::ManageApps, "disk.detach", None, ask).await
}

async fn retry_disk(req: Request) -> Result<Response, ApiError> {
    let ask = AskVolume::Retry;
    asked(req, Permission::ManageApps, "disk.retry", None, ask).await
}

async fn list_snapshots(req: Request) -> Result<Json<Vec<MachineSnapshot>>, ApiError> {
    let (_, _, compute, disk) = disk_of(&req, Permission::ViewApps).await?;
    Ok(Json(compute.snapshots(&disk).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewSnapshot {
    name: String,
}

async fn take_snapshot(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, compute, disk) = disk_of(&req, Permission::ManageApps).await?;
    let new: NewSnapshot = body(&req).await?;
    compute.snapshot(&disk, &new.name).await?;
    let details = serde_json::json!({ "snapshot": new.name });
    let of = (&organization, &disk);
    note(&req, &caller, "disk.snapshot", of, details).await;
    Ok((201, Json(compute.snapshots(&disk).await?)).into_response())
}

async fn restore_snapshot(req: Request) -> Result<Response, ApiError> {
    // What it holds since is lost, as when it is removed.
    let (caller, organization, compute, disk) = disk_of(&req, Permission::DeleteApps).await?;
    let name = req.param("snapshot").unwrap_or_default().to_owned();
    compute.restore(&disk, &name).await?;
    let details = serde_json::json!({ "snapshot": name });
    let of = (&organization, &disk);
    note(&req, &caller, "disk.restore", of, details).await;
    Ok(Response::new().status(204))
}

async fn forget_snapshot(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, compute, disk) = disk_of(&req, Permission::DeleteApps).await?;
    let name = req.param("snapshot").unwrap_or_default().to_owned();
    compute.forget_snapshot(&disk, &name).await?;
    let details = serde_json::json!({ "snapshot": name });
    let of = (&organization, &disk);
    note(&req, &caller, "disk.snapshot_delete", of, details).await;
    Ok(Response::new().status(204))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    let all = "/v1/organizations/:org/disks";
    app.get(all, list_disks).doc(operation("GET", all));
    app.post(all, create_disk).doc(operation("POST", all));
    let one = "/v1/organizations/:org/disks/:disk";
    app.get(one, show_disk).doc(operation("GET", one));
    app.put(one, grow_disk).doc(operation("PUT", one));
    app.delete(one, delete_disk).doc(operation("DELETE", one));
    let attach = "/v1/organizations/:org/disks/:disk/attach";
    app.post(attach, attach_disk).doc(operation("POST", attach));
    let detach = "/v1/organizations/:org/disks/:disk/detach";
    app.post(detach, detach_disk).doc(operation("POST", detach));
    let retry = "/v1/organizations/:org/disks/:disk/retry";
    app.post(retry, retry_disk).doc(operation("POST", retry));
    let snapshots = "/v1/organizations/:org/disks/:disk/snapshots";
    app.get(snapshots, list_snapshots)
        .doc(operation("GET", snapshots));
    app.post(snapshots, take_snapshot)
        .doc(operation("POST", snapshots));
    let snapshot = "/v1/organizations/:org/disks/:disk/snapshots/:snapshot";
    app.delete(snapshot, forget_snapshot)
        .doc(operation("DELETE", snapshot));
    let restore = "/v1/organizations/:org/disks/:disk/snapshots/:snapshot/restore";
    app.post(restore, restore_snapshot)
        .doc(operation("POST", restore));
}
