//! The private networks of the virtual machines
//! (`hostrix_network::private`): their subnets, their rules, their routes,
//! and who is in them.
//!
//! - `GET`, `POST /v1/organizations/:org/networks`: those of an
//!   organisation, and one more;
//! - `GET`, `PUT`, `DELETE …/networks/:network`: one, all that is wanted of
//!   it at once, its end;
//! - `PUT`, `DELETE …/:network/members/:machine`: who is in it;
//! - `GET …/:network/check?from=&to=&protocol=&port=`: whether the rules
//!   let one reach another, and which one does not.
//!
//! What is written takes effect at once; `plugged` says whether a machine
//! has it. Without `[compute] enabled`, `503`. Audited.

use std::net::Ipv4Addr;

use hostrix_contracts::cloud::{
    Applied, Behind, Entrance, Ipv4Net, Name, NetworkPlan, NetworkRoute, NetworkSpec, Protocol,
    Resource, ResourceId, ResourceState, SecurityGroup, Subnet,
};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::Organization;
use hostrix_network::private::{Join, Networks};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body};
use crate::machines::compute;
use crate::openapi::operation;
use crate::organizations::on_org;
use crate::regions::key;
use crate::{ApiError, record, state};

fn networks(req: &Request) -> Result<Networks, ApiError> {
    let networks = state(req).networks.clone();
    Ok(networks.ok_or_else(|| {
        HostrixError::Unavailable("this server makes no machines: [compute] enabled is off".into())
    })?)
}

#[derive(Serialize)]
struct SubnetView {
    name: String,
    range: Ipv4Net,
    /// The address of its router, which answers the names too.
    router: Ipv4Addr,
}

#[derive(Serialize)]
struct MemberView {
    machine: String,
    address: Ipv4Addr,
    subnet: Option<String>,
    groups: Vec<String>,
    /// Its name for the others.
    name: String,
    /// Whether its card is plugged.
    plugged: bool,
    note: Option<String>,
}

/// A route, its machine by its name.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteView {
    to: Ipv4Net,
    via: String,
}

/// An entrance, its machine by its name.
#[derive(Serialize)]
struct EntranceView {
    name: String,
    listen: std::net::SocketAddr,
    protocol: Protocol,
    to: String,
    port: u16,
    from: Vec<String>,
    /// Whether it is open.
    open: bool,
    note: Option<String>,
    machines: Vec<AnswerView>,
}

/// A machine behind an entrance.
#[derive(Serialize)]
struct AnswerView {
    machine: String,
    /// Whether it answers; none: nobody knows, in UDP.
    answers: Option<bool>,
}

/// A name, its machine by its name.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NameView {
    name: String,
    to: String,
}

#[derive(Serialize)]
struct NetworkView {
    id: ResourceId,
    name: String,
    state: ResourceState,
    version: u64,
    range: Ipv4Net,
    subnets: Vec<SubnetView>,
    groups: Vec<SecurityGroup>,
    routes: Vec<RouteView>,
    entrances: Vec<EntranceView>,
    names: Vec<NameView>,
    members: Vec<MemberView>,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// What is asked of the networks of an organisation.
struct Of {
    caller: Caller,
    organization: Organization,
    networks: Networks,
    machines: Vec<Resource>,
}

impl Of {
    async fn read(req: &Request, permission: Permission) -> Result<Self, ApiError> {
        let (caller, organization) = on_org(req, permission).await?;
        let networks = networks(req)?;
        let machines = compute(req)?.list(Some(organization.id)).await?;
        Ok(Self {
            caller,
            organization,
            networks,
            machines,
        })
    }

    /// The network of the path.
    async fn network(&self, req: &Request) -> HostrixResult<Resource> {
        let wanted = req.param("network").unwrap_or_default();
        let all = self.networks.list(Some(self.organization.id)).await?;
        named(&all, "network", wanted).cloned()
    }

    fn called(&self, id: ResourceId) -> String {
        let machine = self.machines.iter().find(|machine| machine.id == id);
        machine.map_or_else(|| id.to_string(), |machine| machine.name.clone())
    }

    /// Who is behind something, as it is written.
    fn behind(&self, to: &Behind) -> String {
        match to {
            Behind::Machine(id) => self.called(*id),
            to => to.to_string(),
        }
    }

    /// The other way: `group:web`, an address, or the name of a machine.
    fn read_behind(&self, to: &str) -> HostrixResult<Behind> {
        match to.parse() {
            Ok(to @ (Behind::Group(_) | Behind::Address(_))) => Ok(to),
            _ => Ok(Behind::Machine(named(&self.machines, "machine", to)?.id)),
        }
    }

    fn entrance(&self, network: ResourceId, entrance: Entrance) -> EntranceView {
        let state = self.networks.entrance(network, &entrance.name);
        let machines = state.machines.into_iter().map(|(id, answers)| AnswerView {
            machine: self.called(id),
            answers,
        });
        EntranceView {
            to: self.behind(&entrance.to),
            open: state.trouble.is_none(),
            note: state.trouble,
            machines: machines.collect(),
            name: entrance.name,
            listen: entrance.listen,
            protocol: entrance.protocol,
            port: entrance.port,
            from: entrance.from.iter().map(ToString::to_string).collect(),
        }
    }

    fn view(&self, network: Resource) -> HostrixResult<NetworkView> {
        let spec: NetworkSpec = network.spec()?;
        let member = |member: &hostrix_contracts::cloud::Member| {
            let machine = self.called(member.id);
            let plugged = self.networks.plugged(member.id);
            MemberView {
                name: format!("{machine}.internal"),
                machine,
                address: member.address,
                subnet: spec.subnet_of(member.address).map(|s| s.name.clone()),
                groups: member.groups.clone(),
                plugged: plugged.is_ok(),
                note: plugged.err().flatten(),
            }
        };
        let members = spec.members.iter().map(member).collect();
        let plan = spec.plan;
        Ok(NetworkView {
            id: network.id,
            name: network.name,
            state: network.state,
            version: network.version,
            range: spec.range,
            subnets: plan
                .subnets
                .into_iter()
                .map(|subnet| SubnetView {
                    router: subnet.router(),
                    name: subnet.name,
                    range: subnet.range,
                })
                .collect(),
            groups: plan.groups,
            routes: plan
                .routes
                .into_iter()
                .map(|route| RouteView {
                    to: route.to,
                    via: self.called(route.via),
                })
                .collect(),
            entrances: plan
                .entrances
                .into_iter()
                .map(|entrance| self.entrance(network.id, entrance))
                .collect(),
            names: plan
                .names
                .into_iter()
                .map(|name| NameView {
                    to: self.behind(&name.to),
                    name: name.name,
                })
                .collect(),
            members,
            created_at: network.audit.created_at,
        })
    }

    /// Audits what was done, and answers what the network is now.
    async fn answer(
        self,
        req: &Request,
        action: &'static str,
        done: Applied,
        mut details: serde_json::Value,
    ) -> Result<Response, ApiError> {
        if done.again {
            details["again"] = true.into();
        }
        let target = format!("{}/{}", self.organization.name, done.resource.name);
        let entry = NewEntry::new(Actor::User(self.caller.who.user.id), action)
            .target(target)
            .details(details);
        record(req, entry).await;
        Ok(Json(self.view(done.resource)?).into_response())
    }
}

fn named<'a>(all: &'a [Resource], kind: &'static str, wanted: &str) -> HostrixResult<&'a Resource> {
    let mut all = all.iter();
    all.find(|one| one.name == wanted || one.id.to_string() == wanted)
        .ok_or_else(|| HostrixError::not_found(kind, wanted))
}

async fn list_networks(req: Request) -> Result<Json<Vec<NetworkView>>, ApiError> {
    let of = Of::read(&req, Permission::ViewApps).await?;
    let all = of.networks.list(Some(of.organization.id)).await?;
    let views: HostrixResult<Vec<NetworkView>> = all.into_iter().map(|n| of.view(n)).collect();
    Ok(Json(views?))
}

async fn show_network(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let of = Of::read(&req, Permission::ViewApps).await?;
    let network = of.network(&req).await?;
    Ok(Json(of.view(network)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNetwork {
    name: String,
    range: Ipv4Net,
}

async fn create_network(req: Request) -> Result<Response, ApiError> {
    let of = Of::read(&req, Permission::ManageApps).await?;
    let new: NewNetwork = body(&req).await?;
    let who = &of.caller.who;
    let made = of.networks.create(
        key(&req, who)?,
        Some(who.user.id),
        Some(of.organization.id),
        new.name,
        new.range,
    );
    let made = made.await?;
    let details = serde_json::json!({ "range": new.range });
    Ok(of
        .answer(&req, "network.create", made, details)
        .await?
        .status(201))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WantedEntrance {
    name: String,
    listen: std::net::SocketAddr,
    #[serde(default)]
    protocol: Option<Protocol>,
    to: String,
    port: u16,
    #[serde(default)]
    from: Vec<String>,
}

/// An address, or several (`203.0.113.0/24`).
fn range(text: &str) -> HostrixResult<ipnet::IpNet> {
    let alone = text.parse::<std::net::IpAddr>().map(ipnet::IpNet::from);
    let range = text.parse::<ipnet::IpNet>().ok().or(alone.ok());
    range.ok_or_else(|| HostrixError::invalid(format!("`{text}` is not addresses")))
}

/// All that is wanted of a network; what is not said is not there any more.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    subnets: Vec<Subnet>,
    groups: Vec<SecurityGroup>,
    #[serde(default)]
    routes: Vec<RouteView>,
    #[serde(default)]
    entrances: Vec<WantedEntrance>,
    #[serde(default)]
    names: Vec<NameView>,
    #[serde(default)]
    version: Option<u64>,
}

async fn change_network(req: Request) -> Result<Response, ApiError> {
    let of = Of::read(&req, Permission::ManageApps).await?;
    let network = of.network(&req).await?;
    let wanted: Wanted = body(&req).await?;
    let routes = wanted.routes.into_iter().map(|route| {
        Ok(NetworkRoute {
            to: route.to,
            via: named(&of.machines, "machine", &route.via)?.id,
        })
    });
    let entrances = wanted.entrances.into_iter().map(|entrance| {
        let from = entrance.from.iter().map(|from| range(from));
        Ok(Entrance {
            to: of.read_behind(&entrance.to)?,
            from: from.collect::<HostrixResult<_>>()?,
            name: entrance.name,
            listen: entrance.listen,
            protocol: entrance.protocol.unwrap_or(Protocol::Tcp),
            port: entrance.port,
        })
    });
    let names = wanted.names.into_iter().map(|name| {
        Ok(Name {
            to: of.read_behind(&name.to)?,
            name: name.name,
        })
    });
    let plan = NetworkPlan {
        routes: routes.collect::<HostrixResult<_>>()?,
        entrances: entrances.collect::<HostrixResult<_>>()?,
        names: names.collect::<HostrixResult<_>>()?,
        subnets: wanted.subnets,
        groups: wanted.groups,
    };
    let details = serde_json::json!({
        "subnets": plan.subnets.len(), "groups": plan.groups, "routes": plan.routes.len(),
        "entrances": plan.entrances, "names": plan.names.len(),
    });
    let who = &of.caller.who;
    let (key, by) = (key(&req, who)?, Some(who.user.id));
    let done = of
        .networks
        .change(key, by, &network, wanted.version, plan)
        .await?;
    of.answer(&req, "network.change", done, details).await
}

async fn delete_network(req: Request) -> Result<Response, ApiError> {
    let of = Of::read(&req, Permission::DeleteApps).await?;
    let network = of.network(&req).await?;
    let who = &of.caller.who;
    let (key, by) = (key(&req, who)?, Some(who.user.id));
    let done = of.networks.remove(key, by, &network).await?;
    let nothing = serde_json::json!({});
    of.answer(&req, "network.delete", done, nothing).await
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Joining {
    subnet: Option<String>,
    address: Option<Ipv4Addr>,
    groups: Option<Vec<String>>,
}

async fn join_network(req: Request) -> Result<Response, ApiError> {
    let of = Of::read(&req, Permission::ManageApps).await?;
    let network = of.network(&req).await?;
    let how: Joining = match req.bytes().await.is_ok_and(|b| b.is_empty()) {
        true => Joining::default(),
        false => body(&req).await?,
    };
    let machine = named(
        &of.machines,
        "machine",
        req.param("machine").unwrap_or_default(),
    )?;
    let how = Join {
        subnet: how.subnet,
        address: how.address,
        groups: how.groups,
    };
    let who = &of.caller.who;
    let (key, by) = (key(&req, who)?, Some(who.user.id));
    let done = of.networks.join(key, by, &network, machine, how).await?;
    let details = serde_json::json!({ "machine": machine.name });
    of.answer(&req, "network.join", done, details).await
}

async fn leave_network(req: Request) -> Result<Response, ApiError> {
    let of = Of::read(&req, Permission::ManageApps).await?;
    let network = of.network(&req).await?;
    let machine = named(
        &of.machines,
        "machine",
        req.param("machine").unwrap_or_default(),
    )?;
    let who = &of.caller.who;
    let (key, by) = (key(&req, who)?, Some(who.user.id));
    let done = of.networks.leave(key, by, &network, machine.id).await?;
    let details = serde_json::json!({ "machine": machine.name });
    of.answer(&req, "network.leave", done, details).await
}

#[derive(Serialize)]
struct Checked {
    allowed: bool,
    /// What refuses it.
    why: Option<String>,
}

async fn check_network(req: Request) -> Result<Json<Checked>, ApiError> {
    let of = Of::read(&req, Permission::ViewApps).await?;
    let network = of.network(&req).await?;
    let said = |name: &str| req.query(name).map(|v| v.into_owned());
    let needed =
        |name: &str| said(name).ok_or_else(|| HostrixError::invalid(format!("`{name}` is needed")));
    let from = named(&of.machines, "machine", &needed("from")?)?;
    let to = needed("to")?;
    let protocol: Protocol = said("protocol").unwrap_or("tcp".into()).parse()?;
    let port = said("port").map(|port| {
        let read = port.parse::<u16>();
        read.map_err(|_| HostrixError::invalid(format!("`{port}` is not a port")))
    });
    let port = port.transpose()?;
    if matches!(protocol, Protocol::Tcp | Protocol::Udp) && port.is_none() {
        return Err(HostrixError::invalid("`port` is needed for tcp and udp").into());
    }
    let checked = of
        .networks
        .check(&network, from.id, &to, protocol, port)
        .await?;
    Ok(Json(Checked {
        allowed: checked.is_ok(),
        why: checked.err(),
    }))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    let all = "/v1/organizations/:org/networks";
    app.get(all, list_networks).doc(operation("GET", all));
    app.post(all, create_network).doc(operation("POST", all));
    let one = "/v1/organizations/:org/networks/:network";
    app.get(one, show_network).doc(operation("GET", one));
    app.put(one, change_network).doc(operation("PUT", one));
    app.delete(one, delete_network)
        .doc(operation("DELETE", one));
    let check = "/v1/organizations/:org/networks/:network/check";
    app.get(check, check_network).doc(operation("GET", check));
    let member = "/v1/organizations/:org/networks/:network/members/:machine";
    app.put(member, join_network).doc(operation("PUT", member));
    app.delete(member, leave_network)
        .doc(operation("DELETE", member));
}
