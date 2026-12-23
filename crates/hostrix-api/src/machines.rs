//! The virtual machines (`hostrix_compute`): a system of one's own, opened
//! by SSH.
//!
//! - `GET /v1/machine-images`: what they are made from;
//! - `GET /v1/machine-hosts`: what runs them, what it gives and what is
//!   taken of it;
//! - `GET`, `POST /v1/organizations/:org/machines`: those of an
//!   organisation, and one more;
//! - `GET`, `PUT`, `DELETE /v1/organizations/:org/machines/:machine`: one,
//!   its size, its end (with its disk);
//! - `POST …/:machine/start`, `stop`, `restart`, `retry`.
//!
//! What is asked is written, answered, then done: `state`, `running` and
//! `note` say how far it is. A `POST` may carry `Idempotency-Key`. Without
//! `[compute] enabled`, `503`. Audited.

use hostrix_compute::{Applied, Ask, Compute, NewMachine};
use hostrix_contracts::cloud::{
    Capacity, Image, MachineSpec, Power, Resource, ResourceId, ResourceState,
};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::Organization;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body, caller, require};
use crate::openapi::operation;
use crate::organizations::on_org;
use crate::regions::key;
use crate::{ApiError, record, state};

fn compute(req: &Request) -> Result<Compute, ApiError> {
    let compute = state(req).compute.clone();
    Ok(compute.ok_or_else(|| {
        HostrixError::Unavailable("this server makes no machines: [compute] enabled is off".into())
    })?)
}

#[derive(Serialize)]
struct MachineView {
    id: ResourceId,
    name: String,
    image: String,
    /// The user its keys open; null once its image is out of the catalogue.
    user: Option<String>,
    state: ResourceState,
    version: u64,
    capacity: Capacity,
    /// Whether it is to run.
    power: Power,
    /// Whether it runs.
    running: bool,
    ssh: Option<String>,
    host: Option<String>,
    /// What it waits for, or why it is not as it should be.
    note: Option<String>,
    keys: Vec<String>,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// Where SSH answers, from outside: listening everywhere is not an address.
fn reached(ssh: String, public_url: Option<&str>) -> String {
    let port = ssh
        .strip_prefix("0.0.0.0:")
        .or_else(|| ssh.strip_prefix("[::]:"));
    let host = public_url.and_then(|url| {
        let rest = url.split_once("://")?.1;
        let host = rest.split(['/', '?']).next()?;
        // An address of IPv6 keeps its colons.
        Some(match host.rsplit_once(':') {
            Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => host,
        })
    });
    match (port, host) {
        (Some(port), Some(host)) if !host.is_empty() => format!("{host}:{port}"),
        _ => ssh,
    }
}

fn view(req: &Request, compute: &Compute, machine: Resource) -> HostrixResult<MachineView> {
    let spec: MachineSpec = machine.spec()?;
    let images = compute.images().into_iter();
    let mut image = images.filter(|i| i.name == spec.image).map(|i| &i.user);
    let public_url = state(req).public_url.as_deref();
    Ok(MachineView {
        id: machine.id,
        name: machine.name,
        user: image.next().cloned(),
        image: spec.image,
        state: machine.state,
        version: machine.version,
        capacity: machine.capacity,
        power: spec.power,
        running: spec.seen.running,
        ssh: spec.seen.ssh.map(|ssh| reached(ssh, public_url)),
        host: spec.seen.host.or(spec.host),
        note: spec.seen.note,
        keys: spec.keys,
        created_at: machine.audit.created_at,
    })
}

async fn list_images(req: Request) -> Result<Json<Vec<Image>>, ApiError> {
    caller(&req).await?;
    let compute = compute(&req)?;
    Ok(Json(compute.images().into_iter().cloned().collect()))
}

#[derive(Serialize)]
struct HostView {
    name: String,
    /// What it is.
    about: String,
    /// Whether its machines are paid for, to someone else.
    paid: bool,
    /// What it gives, all together; null when it does not say.
    offers: Option<Capacity>,
    /// Why it does not.
    trouble: Option<String>,
    /// What its machines take of it.
    used: Capacity,
    machines: u64,
}

async fn list_hosts(req: Request) -> Result<Json<Vec<HostView>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let compute = compute(&req)?;
    let machines = compute.list(None).await?;
    let mut hosts = Vec::new();
    for (name, about, offers) in compute.hosts().await {
        let mut used = Capacity::default();
        let mut count = 0;
        for machine in &machines {
            let spec: MachineSpec = machine.spec()?;
            if spec.seen.host.as_ref() == Some(&name) {
                used = used.plus(&machine.capacity).unwrap_or(used);
                count += 1;
            }
        }
        let (offers, trouble) = match offers {
            Ok(offers) => (Some(offers), None),
            Err(error) => (None, Some(error.to_string())),
        };
        hosts.push(HostView {
            paid: compute.is_paid(&name)?,
            name,
            about,
            offers,
            trouble,
            used,
            machines: count,
        });
    }
    Ok(Json(hosts))
}

/// Who asks, their organisation, and the machine of the path.
async fn machine_of(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization, Compute, Resource), ApiError> {
    let (caller, organization) = on_org(req, permission).await?;
    let compute = compute(req)?;
    let wanted = req.param("machine").unwrap_or_default();
    let mut all = compute.list(Some(organization.id)).await?.into_iter();
    let machine = all
        .find(|m| m.name == wanted || m.id.to_string() == wanted)
        .ok_or_else(|| HostrixError::not_found("machine", wanted))?;
    Ok((caller, organization, compute, machine))
}

async fn note(
    req: &Request,
    by: UserId,
    action: &'static str,
    organization: &Organization,
    done: &Applied,
) {
    let machine = &done.resource;
    let mut details = serde_json::json!({ "capacity": machine.capacity });
    if done.again {
        details["again"] = true.into();
    }
    let entry = NewEntry::new(Actor::User(by), action)
        .target(format!("{}/{}", organization.name, machine.name))
        .details(details);
    record(req, entry).await;
}

async fn list_machines(req: Request) -> Result<Json<Vec<MachineView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    let compute = compute(&req)?;
    let mut views = Vec::new();
    for machine in compute.list(Some(organization.id)).await? {
        views.push(view(&req, &compute, machine)?);
    }
    Ok(Json(views))
}

async fn show_machine(req: Request) -> Result<Json<MachineView>, ApiError> {
    let (_, _, compute, machine) = machine_of(&req, Permission::ViewApps).await?;
    Ok(Json(view(&req, &compute, machine)?))
}

/// What a machine is given.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    cpus: u32,
    memory_mib: u64,
    disk_mib: u64,
}

impl From<Size> for Capacity {
    fn from(size: Size) -> Self {
        Capacity {
            cpu_millis: u64::from(size.cpus) * 1000,
            memory_mib: size.memory_mib,
            disk_mib: size.disk_mib,
            gpus: 0,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    name: String,
    image: String,
    size: Size,
    #[serde(default)]
    keys: Vec<String>,
    #[serde(default)]
    setup: String,
    /// The host it is to be on; none: HOSTRIX chooses.
    #[serde(default)]
    host: Option<String>,
}

/// What costs money is decided by who runs the installation, not by each
/// organisation.
async fn may_pay(req: &Request, compute: &Compute, host: Option<&str>) -> Result<(), ApiError> {
    if host.is_some_and(|name| compute.is_paid(name).unwrap_or(false)) {
        require(req, Permission::ManageSettings).await?;
    }
    Ok(())
}

async fn create_machine(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let input: Wanted = body(&req).await?;
    let compute = compute(&req)?;
    if input.keys.is_empty() && input.setup.is_empty() {
        return Err(
            HostrixError::invalid("nobody could open this machine: give a public SSH key").into(),
        );
    }
    may_pay(&req, &compute, input.host.as_deref()).await?;
    let who = &caller.who;
    let new = NewMachine {
        organization: Some(organization.id),
        name: input.name,
        image: input.image,
        capacity: input.size.into(),
        keys: input.keys,
        setup: input.setup,
        host: input.host,
    };
    let made = compute
        .create(key(&req, who)?, Some(who.user.id), new)
        .await?;
    note(&req, who.user.id, "machine.create", &organization, &made).await;
    Ok((202, Json(view(&req, &compute, made.resource)?)).into_response())
}

/// Asks something of the machine of the path, and answers what it is now.
async fn asked(
    req: Request,
    permission: Permission,
    action: &'static str,
    expect: Option<u64>,
    ask: Ask,
) -> Result<Response, ApiError> {
    let (caller, organization, compute, machine) = machine_of(&req, permission).await?;
    let who = &caller.who;
    let done = compute
        .ask(key(&req, who)?, Some(who.user.id), &machine, expect, ask)
        .await?;
    note(&req, who.user.id, action, &organization, &done).await;
    Ok((202, Json(view(&req, &compute, done.resource)?)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resized {
    size: Size,
    version: Option<u64>,
}

async fn resize_machine(req: Request) -> Result<Response, ApiError> {
    // Refused before the request is read.
    let (_, _, compute, machine) = machine_of(&req, Permission::ManageApps).await?;
    let spec: MachineSpec = machine.spec()?;
    may_pay(&req, &compute, spec.seen.host.or(spec.host).as_deref()).await?;
    let input: Resized = body(&req).await?;
    let ask = Ask::Resize(input.size.into());
    asked(
        req,
        Permission::ManageApps,
        "machine.resize",
        input.version,
        ask,
    )
    .await
}

async fn delete_machine(req: Request) -> Result<Response, ApiError> {
    asked(
        req,
        Permission::DeleteApps,
        "machine.delete",
        None,
        Ask::Remove,
    )
    .await
}

async fn start_machine(req: Request) -> Result<Response, ApiError> {
    asked(
        req,
        Permission::ManageApps,
        "machine.start",
        None,
        Ask::Start,
    )
    .await
}

async fn stop_machine(req: Request) -> Result<Response, ApiError> {
    asked(req, Permission::ManageApps, "machine.stop", None, Ask::Stop).await
}

async fn restart_machine(req: Request) -> Result<Response, ApiError> {
    asked(
        req,
        Permission::ManageApps,
        "machine.restart",
        None,
        Ask::Restart,
    )
    .await
}

async fn retry_machine(req: Request) -> Result<Response, ApiError> {
    asked(
        req,
        Permission::ManageApps,
        "machine.retry",
        None,
        Ask::Retry,
    )
    .await
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.get("/v1/machine-images", list_images)
        .doc(operation("GET", "/v1/machine-images"));
    app.get("/v1/machine-hosts", list_hosts)
        .doc(operation("GET", "/v1/machine-hosts"));
    app.get("/v1/organizations/:org/machines", list_machines)
        .doc(operation("GET", "/v1/organizations/:org/machines"));
    app.post("/v1/organizations/:org/machines", create_machine)
        .doc(operation("POST", "/v1/organizations/:org/machines"));
    let one = "/v1/organizations/:org/machines/:machine";
    app.get(one, show_machine).doc(operation("GET", one));
    app.put(one, resize_machine).doc(operation("PUT", one));
    app.delete(one, delete_machine)
        .doc(operation("DELETE", one));
    let start = "/v1/organizations/:org/machines/:machine/start";
    app.post(start, start_machine).doc(operation("POST", start));
    let stop = "/v1/organizations/:org/machines/:machine/stop";
    app.post(stop, stop_machine).doc(operation("POST", stop));
    let restart = "/v1/organizations/:org/machines/:machine/restart";
    app.post(restart, restart_machine)
        .doc(operation("POST", restart));
    let retry = "/v1/organizations/:org/machines/:machine/retry";
    app.post(retry, retry_machine).doc(operation("POST", retry));
}

#[cfg(test)]
mod tests {
    use super::reached;

    #[test]
    fn an_address_that_is_everywhere_is_said_as_the_server_is_reached() {
        let all = "0.0.0.0:42000";
        for (ssh, url, seen) in [
            (
                all,
                Some("https://cloud.example.com/x"),
                "cloud.example.com:42000",
            ),
            (all, Some("http://203.0.113.4:8080"), "203.0.113.4:42000"),
            (
                "[::]:42000",
                Some("http://[2001:db8::1]"),
                "[2001:db8::1]:42000",
            ),
            (all, None, all),
            (
                "127.0.0.1:42000",
                Some("https://a.example"),
                "127.0.0.1:42000",
            ),
        ] {
            assert_eq!(reached(ssh.into(), url), seen);
        }
    }
}
