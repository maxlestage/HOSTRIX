//! The private networks of the virtual machines
//! (`hostrix_network::private`): their subnets, their rules, their routes,
//! and who is in them.
//!
//! - `GET`, `POST /v1/organizations/:org/networks`: those of an
//!   organisation, and one more;
//! - `GET`, `PUT`, `DELETE …/networks/:network`: one, all that is wanted of
//!   it at once, its end;
//! - `PUT`, `DELETE …/:network/members/:machine`: who is in it;
//! - `POST …/:network/peers`, `DELETE …/peers/:peer`: the phones, the
//!   computers and the other networks that come in by WireGuard;
//! - `GET …/:network/check?from=&to=&protocol=&port=`: whether the rules
//!   let one reach another, and which one does not.
//!
//! What is written takes effect at once; `plugged` says whether a machine
//! has it. Without `[compute] enabled`, `503`. Audited.

use std::net::Ipv4Addr;

use hostrix_contracts::cloud::{
    Applied, Behind, Entrance, Ipv4Net, Link, Name, NetworkPlan, NetworkRoute, NetworkSpec, Peer,
    Protocol, Resource, ResourceId, ResourceState, SecurityGroup, Subnet, VpnKey,
};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::Organization;
use hostrix_network::private::{Join, Networks, NewPeer};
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

/// Who comes in by WireGuard: a device, or another network.
#[derive(Serialize)]
struct PeerView {
    name: String,
    address: Ipv4Addr,
    groups: Vec<String>,
    /// What it is known by.
    key: VpnKey,
    /// Where it is, when it is another network.
    endpoint: Option<String>,
    /// How many seconds ago it was heard; none: not since this server
    /// started.
    heard_secs: Option<u64>,
    /// From where.
    from: Option<std::net::SocketAddr>,
}

/// How the network is reached by WireGuard.
#[derive(Serialize)]
struct VpnView {
    /// What this network says of itself to another one, to be linked.
    link: String,
    open: bool,
    /// Why it is not.
    note: Option<String>,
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
    peers: Vec<PeerView>,
    /// None: `[compute] vpn` is not set.
    vpn: Option<VpnView>,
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

    fn called(&self, peers: &[Peer], id: ResourceId) -> String {
        let machine = self.machines.iter().find(|machine| machine.id == id);
        let peer = || peers.iter().find(|peer| peer.id == id);
        let name = machine
            .map(|machine| machine.name.clone())
            .or_else(|| peer().map(|peer| peer.name.clone()));
        name.unwrap_or_else(|| id.to_string())
    }

    /// A machine, or who comes in by WireGuard.
    fn member(&self, peers: &[Peer], wanted: &str) -> HostrixResult<ResourceId> {
        let peer = peers.iter().find(|peer| peer.name == wanted);
        named(&self.machines, "machine", wanted)
            .map(|machine| machine.id)
            .or_else(|none| peer.map(|peer| peer.id).ok_or(none))
    }

    /// Who is behind something, as it is written.
    fn behind(&self, peers: &[Peer], to: &Behind) -> String {
        match to {
            Behind::Machine(id) => self.called(peers, *id),
            to => to.to_string(),
        }
    }

    /// The other way: `group:web`, an address, or the name of a machine.
    fn read_behind(&self, peers: &[Peer], to: &str) -> HostrixResult<Behind> {
        match to.parse() {
            Ok(to @ (Behind::Group(_) | Behind::Address(_))) => Ok(to),
            _ => Ok(Behind::Machine(self.member(peers, to)?)),
        }
    }

    fn entrance(&self, network: ResourceId, peers: &[Peer], entrance: Entrance) -> EntranceView {
        let state = self.networks.entrance(network, &entrance.name);
        let machines = state.machines.into_iter().map(|(id, answers)| AnswerView {
            machine: self.called(peers, id),
            answers,
        });
        EntranceView {
            to: self.behind(peers, &entrance.to),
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
        let peers = &spec.peers;
        let is_peer = |id: ResourceId| peers.iter().any(|peer| peer.id == id);
        let member = |member: &hostrix_contracts::cloud::Member| {
            let machine = self.called(peers, member.id);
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
        let machines = spec.members.iter().filter(|member| !is_peer(member.id));
        let members = machines.map(member).collect();
        let views = spec.members.iter().filter_map(|member| {
            let peer = peers.iter().find(|peer| peer.id == member.id)?;
            let heard = self.networks.heard(network.id, &peer.key);
            Some(PeerView {
                name: peer.name.clone(),
                address: member.address,
                groups: member.groups.clone(),
                key: peer.key,
                endpoint: peer.endpoint.clone(),
                heard_secs: heard.map(|(ago, _)| ago.as_secs()),
                from: heard.map(|(_, from)| from),
            })
        });
        let views = views.collect();
        let vpn = self.networks.vpn(network.id).map(|vpn| VpnView {
            link: Link {
                key: vpn.key,
                endpoint: vpn.address,
                range: spec.range,
            }
            .to_string(),
            open: vpn.trouble.is_none(),
            note: vpn.trouble,
        });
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
                    via: self.called(peers, route.via),
                })
                .collect(),
            entrances: plan
                .entrances
                .into_iter()
                .map(|entrance| self.entrance(network.id, peers, entrance))
                .collect(),
            names: plan
                .names
                .into_iter()
                .map(|name| NameView {
                    to: self.behind(peers, &name.to),
                    name: name.name,
                })
                .collect(),
            members,
            peers: views,
            vpn,
            created_at: network.audit.created_at,
        })
    }

    /// Audits what was done, and answers what the network is now.
    async fn answer(
        &self,
        req: &Request,
        action: &'static str,
        done: Applied,
        mut details: serde_json::Value,
    ) -> Result<NetworkView, ApiError> {
        if done.again {
            details["again"] = true.into();
        }
        let target = format!("{}/{}", self.organization.name, done.resource.name);
        let entry = NewEntry::new(Actor::User(self.caller.who.user.id), action)
            .target(target)
            .details(details);
        record(req, entry).await;
        Ok(self.view(done.resource)?)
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
    let view = of.answer(&req, "network.create", made, details).await?;
    Ok(Json(view).into_response().status(201))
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
pub(crate) fn range(text: &str) -> HostrixResult<ipnet::IpNet> {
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

async fn change_network(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let of = Of::read(&req, Permission::ManageApps).await?;
    let network = of.network(&req).await?;
    let wanted: Wanted = body(&req).await?;
    let peers = &network.spec::<NetworkSpec>()?.peers;
    let routes = wanted.routes.into_iter().map(|route| {
        Ok(NetworkRoute {
            to: route.to,
            via: of.member(peers, &route.via)?,
        })
    });
    let entrances = wanted.entrances.into_iter().map(|entrance| {
        let from = entrance.from.iter().map(|from| range(from));
        Ok(Entrance {
            to: of.read_behind(peers, &entrance.to)?,
            from: from.collect::<HostrixResult<_>>()?,
            name: entrance.name,
            listen: entrance.listen,
            protocol: entrance.protocol.unwrap_or(Protocol::Tcp),
            port: entrance.port,
        })
    });
    let names = wanted.names.into_iter().map(|name| {
        Ok(Name {
            to: of.read_behind(peers, &name.to)?,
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
    let view = of.answer(&req, "network.change", done, details).await?;
    Ok(Json(view))
}

async fn delete_network(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let of = Of::read(&req, Permission::DeleteApps).await?;
    let network = of.network(&req).await?;
    let who = &of.caller.who;
    let (key, by) = (key(&req, who)?, Some(who.user.id));
    let done = of.networks.remove(key, by, &network).await?;
    let nothing = serde_json::json!({});
    let view = of.answer(&req, "network.delete", done, nothing).await?;
    Ok(Json(view))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Joining {
    subnet: Option<String>,
    address: Option<Ipv4Addr>,
    groups: Option<Vec<String>>,
}

async fn join_network(req: Request) -> Result<Json<NetworkView>, ApiError> {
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
    let view = of.answer(&req, "network.join", done, details).await?;
    Ok(Json(view))
}

async fn leave_network(req: Request) -> Result<Json<NetworkView>, ApiError> {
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
    let view = of.answer(&req, "network.leave", done, details).await?;
    Ok(Json(view))
}

/// Who is to come in by WireGuard.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WantedPeer {
    name: String,
    /// The key it has already, that anyone may know; none: one is made.
    #[serde(default)]
    key: Option<VpnKey>,
    /// What another network says of itself: the two are linked.
    #[serde(default)]
    link: Option<Link>,
    #[serde(default)]
    routes: Vec<Ipv4Net>,
    #[serde(default)]
    subnet: Option<String>,
    #[serde(default)]
    address: Option<Ipv4Addr>,
    #[serde(default)]
    groups: Option<Vec<String>>,
}

#[derive(Serialize)]
struct Welcomed {
    network: NetworkView,
    /// What to give WireGuard on the device, with its key: told this once.
    file: Option<String>,
}

async fn add_peer(req: Request) -> Result<Response, ApiError> {
    let of = Of::read(&req, Permission::ManageApps).await?;
    let network = of.network(&req).await?;
    let wanted: WantedPeer = body(&req).await?;
    let named = |machine: &&Resource| machine.name == wanted.name;
    let spec: NetworkSpec = network.spec()?;
    if let Some(machine) = of.machines.iter().find(named)
        && spec.members.iter().any(|member| member.id == machine.id)
    {
        let taken = format!("a machine of the network has the name `{}`", wanted.name);
        return Err(HostrixError::Conflict(taken).into());
    }
    let mut new = NewPeer {
        name: wanted.name,
        key: wanted.key,
        endpoint: None,
        routes: wanted.routes,
        how: Join {
            subnet: wanted.subnet,
            address: wanted.address,
            groups: wanted.groups,
        },
    };
    if let Some(link) = wanted.link {
        if new.key.is_some() {
            return Err(HostrixError::invalid("`link` says the key already").into());
        }
        new.key = Some(link.key);
        new.endpoint = Some(link.endpoint);
        new.routes.push(link.range);
    }
    let details = serde_json::json!({
        "peer": new.name, "endpoint": new.endpoint, "routes": new.routes,
    });
    let who = &of.caller.who;
    let (key, by) = (key(&req, who)?, Some(who.user.id));
    let (done, file) = of.networks.welcome(key, by, &network, new).await?;
    let network = of.answer(&req, "network.peer.add", done, details).await?;
    Ok(Json(Welcomed { network, file }).into_response().status(201))
}

async fn remove_peer(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let of = Of::read(&req, Permission::ManageApps).await?;
    let network = of.network(&req).await?;
    let peer = req.param("peer").unwrap_or_default();
    let who = &of.caller.who;
    let (key, by) = (key(&req, who)?, Some(who.user.id));
    let done = of.networks.dismiss(key, by, &network, peer).await?;
    let details = serde_json::json!({ "peer": peer });
    let view = of.answer(&req, "network.peer.remove", done, details).await;
    Ok(Json(view?))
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
    let peers = &network.spec::<NetworkSpec>()?.peers;
    let from = of.member(peers, &needed("from")?)?;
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
        .check(&network, from, &to, protocol, port)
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
    let peers = "/v1/organizations/:org/networks/:network/peers";
    app.post(peers, add_peer).doc(operation("POST", peers));
    let peer = "/v1/organizations/:org/networks/:network/peers/:peer";
    app.delete(peer, remove_peer).doc(operation("DELETE", peer));
}
