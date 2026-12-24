//! The private networks of the virtual machines.
//!
//! Each machine has a second card, whose frames come here ([`Wire`]): no
//! bridge, no rule in the kernel, no privilege. A router for
//! each network gives the addresses, answers the names (`web.internal`),
//! applies the rules and carries the packets. Two networks never meet, that
//! they are of the same organisation or not: they may have the same
//! addresses.
//!
//! What a network is wanted to be is a resource like the others
//! ([`NetworkSpec`]); [`Networks::run`] brings the cards to it. Changed, it
//! takes effect at once, and no connection that is still allowed is cut; nor
//! when hostrixd starts again.

mod entrances;
mod gate;
mod router;
mod vpn;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use hostrix_contracts::cloud::{
    Applied, Change, DEFAULT_GROUP, Filter, Hypervisor, Ipv4Net, MachineSpec, Member, NetworkPlan,
    NetworkRoute, NetworkSpec, NewResource, Opening, Operation, Peer, Protocol, Resource,
    ResourceId, ResourceKind, ResourceState, ResourceStore, VpnKey, Wire, peer_mac, private_mac,
};
use hostrix_contracts::prelude::*;
use tokio::net::UdpSocket;
use tokio::sync::{Notify, Semaphore, watch};
use tokio::task::AbortHandle;

use entrances::Door;
use gate::Gate;
use router::{Did, FRAME, HEADER, Question, Router};
use vpn::Vpn;
pub use vpn::VpnSettings;

/// How often the cards are looked at.
const ROUND: Duration = Duration::from_secs(5);
/// How many names of the outside are asked for at once.
const QUESTIONS: usize = 256;
/// How long the answer to one is waited for.
const ANSWER: Duration = Duration::from_secs(4);

/// How a machine is to be in a network.
#[derive(Debug, Clone, Default)]
pub struct Join {
    /// The subnet its address is in; none: the first with one left.
    pub subnet: Option<String>,
    /// The address it wants; none: the one it has, or the first nobody has.
    pub address: Option<Ipv4Addr>,
    /// The groups it is in; none: those it has, or `default`.
    pub groups: Option<Vec<String>>,
}

/// What an entrance is: why it is not open, and its machines, each with
/// whether it answers (none: nobody knows, in UDP).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntranceState {
    /// Why it is not open; none: it is.
    pub trouble: Option<String>,
    /// Its machines.
    pub machines: Vec<(ResourceId, Option<bool>)>,
}

/// Who comes in a network by WireGuard.
#[derive(Debug, Clone, Default)]
pub struct NewPeer {
    /// Its name.
    pub name: String,
    /// What it is known by; none: a key is made for it, told once.
    pub key: Option<VpnKey>,
    /// Where it is, when it is another network.
    pub endpoint: Option<String>,
    /// The addresses beyond it: those of the other network.
    pub routes: Vec<Ipv4Net>,
    /// How it is in this one.
    pub how: Join,
}

/// How a network is reached by WireGuard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnState {
    /// What it is known by.
    pub key: VpnKey,
    /// Where this server is found.
    pub address: String,
    /// Why nobody comes in by there.
    pub trouble: Option<String>,
}

/// The private networks of this server. A clone is the same one.
#[derive(Clone)]
pub struct Networks(Arc<Inner>);

struct Inner {
    store: Arc<dyn ResourceStore>,
    hosts: BTreeMap<String, Arc<dyn Hypervisor>>,
    /// Who answers for the names of the outside.
    servers: Vec<SocketAddr>,
    /// Where the networks may have entrances.
    openings: Vec<Opening>,
    /// Where the devices come in; none: there are none.
    vpn: OnceLock<Arc<Vpn>>,
    questions: Arc<Semaphore>,
    asked: Notify,
    /// Joining is done one at a time: a machine is in one network.
    joining: tokio::sync::Mutex<()>,
    board: RwLock<Board>,
}

/// What the frames go through.
#[derive(Default)]
struct Board {
    routers: HashMap<ResourceId, Mutex<Router>>,
    cards: HashMap<ResourceId, Card>,
    /// Why the card of a machine is not as it should be.
    troubles: HashMap<ResourceId, String>,
    /// What HOSTRIX itself is in a network.
    gates: HashMap<ResourceId, Gate>,
    /// The entrances of the networks, by their name; or why they are not
    /// open.
    doors: HashMap<(ResourceId, String), Result<Door, String>>,
}

/// The card of a machine that is in a network.
struct Card {
    network: ResourceId,
    wire: Arc<dyn Wire>,
    listening: AbortHandle,
}

impl Drop for Card {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

impl std::fmt::Debug for Networks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Networks").finish_non_exhaustive()
    }
}

/// The name servers of this server, or public ones (Quad9 and Cloudflare).
fn name_servers() -> Vec<SocketAddr> {
    let text = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let named = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("nameserver"));
    let mut servers: Vec<IpAddr> = named.filter_map(|a| a.trim().parse().ok()).collect();
    if servers.is_empty() {
        servers = vec![[9, 9, 9, 9].into(), [1, 1, 1, 1].into()];
    }
    servers.into_iter().map(|ip| (ip, 53).into()).collect()
}

fn own(change: Change) -> Operation {
    Operation::new(uuid::Uuid::now_v7().to_string(), change)
}

impl Networks {
    /// The networks kept in `store`, for the machines of `hosts`.
    pub fn new(
        store: Arc<dyn ResourceStore>,
        hosts: impl IntoIterator<Item = (String, Arc<dyn Hypervisor>)>,
    ) -> Self {
        Self::asking(store, hosts, name_servers(), Vec::new())
    }

    /// The same, which may have entrances there.
    pub fn open(
        store: Arc<dyn ResourceStore>,
        hosts: impl IntoIterator<Item = (String, Arc<dyn Hypervisor>)>,
        openings: Vec<Opening>,
    ) -> Self {
        Self::asking(store, hosts, name_servers(), openings)
    }

    /// The same, which asks `servers` for the names of the outside.
    pub fn asking(
        store: Arc<dyn ResourceStore>,
        hosts: impl IntoIterator<Item = (String, Arc<dyn Hypervisor>)>,
        servers: Vec<SocketAddr>,
        openings: Vec<Opening>,
    ) -> Self {
        Self(Arc::new(Inner {
            store,
            hosts: hosts.into_iter().collect(),
            servers,
            openings,
            vpn: OnceLock::new(),
            questions: Arc::new(Semaphore::new(QUESTIONS)),
            asked: Notify::new(),
            joining: tokio::sync::Mutex::default(),
            board: RwLock::default(),
        }))
    }

    /// The same, which phones, computers and other networks come in by
    /// WireGuard.
    #[must_use]
    pub fn with_vpn(self, settings: VpnSettings) -> Self {
        self.0.vpn.get_or_init(|| Vpn::new(settings));
        self
    }

    // ----- what is wanted -------------------------------------------------

    /// The networks of an organisation; all of them without one.
    pub async fn list(&self, of: Option<OrganizationId>) -> HostrixResult<Vec<Resource>> {
        let filter = Filter {
            organization: of,
            ..Filter::kind(ResourceKind::Network)
        };
        self.0.store.list(&filter).await
    }

    /// Makes a network of these addresses.
    pub async fn create(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        organization: Option<OrganizationId>,
        name: impl Into<String>,
        range: Ipv4Net,
    ) -> HostrixResult<Applied> {
        let spec = NetworkSpec::new(range)?;
        let mut new = NewResource::new(ResourceKind::Network, name).spec(&spec)?;
        new.organization = organization;
        self.apply(Operation::create(key, new).by(by)).await
    }

    async fn apply(&self, operation: Operation) -> HostrixResult<Applied> {
        let done = self.0.store.apply(&operation).await?;
        self.0.asked.notify_one();
        Ok(done)
    }

    async fn write(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        network: &Resource,
        expect: u64,
        spec: &NetworkSpec,
    ) -> HostrixResult<Applied> {
        spec.check()?;
        let spec = serde_json::to_value(spec).map_err(|e| HostrixError::other(e.to_string()))?;
        let change = Change::Update {
            id: network.id,
            expect: Some(expect),
            spec: Some(spec),
            capacity: None,
        };
        self.apply(Operation::new(key, change).by(by)).await
    }

    /// Changes what a network is; `expect`: the version it was decided on.
    pub async fn change(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        network: &Resource,
        expect: Option<u64>,
        plan: NetworkPlan,
    ) -> HostrixResult<Applied> {
        // One at a time: two networks do not take the same port.
        let _one = self.0.joining.lock().await;
        for entrance in &plan.entrances {
            self.may_open(entrance.listen)
                .map_err(HostrixError::invalid)?;
        }
        for other in self.list(None).await? {
            if other.id == network.id || plan.entrances.is_empty() {
                continue;
            }
            let theirs = other.spec::<NetworkSpec>()?.plan.entrances;
            for entrance in &plan.entrances {
                if theirs.iter().any(|other| other.meets(entrance)) {
                    // Whose it is, is not said.
                    return Err(HostrixError::Conflict(format!(
                        "{} is taken by another network",
                        entrance.listen
                    )));
                }
            }
        }
        let mut spec: NetworkSpec = network.spec()?;
        spec.plan = plan;
        let expect = expect.unwrap_or(network.version);
        self.write(key, by, network, expect, &spec).await
    }

    /// Whether an entrance may be there, or why not.
    fn may_open(&self, listen: SocketAddr) -> Result<(), String> {
        let openings = &self.0.openings;
        if openings.iter().any(|opening| opening.has(listen)) {
            return Ok(());
        }
        let all: Vec<String> = openings.iter().map(ToString::to_string).collect();
        Err(match all.is_empty() {
            true => "this server lets no network have an entrance: [compute] entrances says where \
                     they may be"
                .into(),
            false => format!(
                "no entrance at {listen}: this server lets them be at {}",
                all.join(", ")
            ),
        })
    }

    /// Takes a network away; nobody may be left in it.
    pub async fn remove(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        network: &Resource,
    ) -> HostrixResult<Applied> {
        let spec: NetworkSpec = network.spec()?;
        if !spec.members.is_empty() {
            return Err(HostrixError::Conflict(format!(
                "{} machines are in `{}`: they leave first",
                spec.members.len(),
                network.name
            )));
        }
        let change = Change::Remove {
            id: network.id,
            expect: Some(network.version),
        };
        self.apply(Operation::new(key, change).by(by)).await
    }

    /// Puts a machine in a network, running or not; in it already, changes
    /// how it is there.
    pub async fn join(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        network: &Resource,
        machine: &Resource,
        how: Join,
    ) -> HostrixResult<Applied> {
        if machine.organization != network.organization {
            return Err(HostrixError::not_found("machine", &machine.name));
        }
        if machine.state == ResourceState::Deleting {
            return Err(HostrixError::Conflict(format!(
                "`{}` is being removed",
                machine.name
            )));
        }
        let about: MachineSpec = machine.spec()?;
        if let Some(host) = about.seen.host.or(about.host)
            && !self.0.hosts.get(&host).is_some_and(|host| host.wires())
        {
            return Err(HostrixError::NotImplemented(format!(
                "the machines of {host} have no private network"
            )));
        }
        let _one = self.0.joining.lock().await;
        for other in self.list(network.organization).await? {
            let spec: NetworkSpec = other.spec()?;
            if other.id != network.id && spec.members.iter().any(|m| m.id == machine.id) {
                return Err(HostrixError::Conflict(format!(
                    "`{}` is in the network `{}`: it leaves it first",
                    machine.name, other.name
                )));
            }
        }
        // As it is now: only joining writes the members.
        let network = self.0.store.get(network.id).await?;
        let mut spec: NetworkSpec = network.spec()?;
        let at = spec.members.iter().position(|m| m.id == machine.id);
        let before = at.map(|at| spec.members.remove(at));
        let kept = before.as_ref().map(|member| member.address);
        let kept = kept.filter(|address| {
            let there = spec.subnet_of(*address);
            how.subnet
                .as_ref()
                .is_none_or(|name| there.is_some_and(|s| s.name == *name))
        });
        let address = address(&spec, how.address.or(kept), how.subnet.as_deref())?;
        let had = before.as_ref().map(|member| member.groups.clone());
        let member = Member {
            id: machine.id,
            address,
            groups: groups(how.groups.or(had)),
        };
        if before.as_ref() == Some(&member) {
            return Ok(Applied {
                resource: network,
                again: true,
            });
        }
        spec.members.push(member);
        spec.members.sort_by_key(|member| member.address);
        self.write(key, by, &network, network.version, &spec).await
    }

    /// Lets a phone, a computer or another network in; and what it is to be
    /// given, when its key was made here: it is kept nowhere.
    pub async fn welcome(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        network: &Resource,
        new: NewPeer,
    ) -> HostrixResult<(Applied, Option<String>)> {
        let Some(vpn) = self.vpn(network.id) else {
            return Err(HostrixError::Unavailable(
                "nobody comes in by WireGuard: [compute] vpn says where this server is found"
                    .into(),
            ));
        };
        let (own, public) = match new.key {
            Some(public) => (None, public),
            None => {
                let (own, public) = vpn::pair()?;
                (Some(own), public)
            }
        };
        let _one = self.0.joining.lock().await;
        let network = self.0.store.get(network.id).await?;
        let mut spec: NetworkSpec = network.spec()?;
        let id = ResourceId::new(ResourceKind::Network);
        let member = Member {
            id,
            address: address(&spec, new.how.address, new.how.subnet.as_deref())?,
            groups: groups(new.how.groups),
        };
        let at = member.address;
        spec.members.push(member);
        spec.members.sort_by_key(|member| member.address);
        spec.peers.push(Peer {
            id,
            name: new.name,
            key: public,
            endpoint: new.endpoint,
        });
        for to in new.routes {
            spec.plan.routes.push(NetworkRoute { to, via: id });
        }
        let done = self
            .write(key, by, &network, network.version, &spec)
            .await?;
        // The same asked again: the key that was made is not that one.
        let now: NetworkSpec = done.resource.spec()?;
        let own = own.filter(|_| now.peers.iter().any(|peer| peer.key == public));
        Ok((done, own.map(|own| told(&now, own, at, &vpn))))
    }

    /// Lets a phone, a computer or another network out for good, and the
    /// routes beyond it.
    pub async fn dismiss(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        network: &Resource,
        name: &str,
    ) -> HostrixResult<Applied> {
        let _one = self.0.joining.lock().await;
        let network = self.0.store.get(network.id).await?;
        let mut spec: NetworkSpec = network.spec()?;
        let peer = spec.peers.iter().find(|peer| peer.name == name);
        let id = peer
            .ok_or_else(|| HostrixError::not_found("device", name))?
            .id;
        spec.members.retain(|member| member.id != id);
        spec.peers.retain(|peer| peer.id != id);
        spec.plan.routes.retain(|route| route.via != id);
        self.write(key, by, &network, network.version, &spec).await
    }

    /// How a network is reached by WireGuard; none: it is not.
    pub fn vpn(&self, network: ResourceId) -> Option<VpnState> {
        let vpn = self.0.vpn.get()?;
        Some(VpnState {
            key: vpn.public(network),
            address: vpn.address().to_owned(),
            trouble: vpn.trouble(),
        })
    }

    /// How long ago who has this key was heard in a network, and from where.
    pub fn heard(&self, network: ResourceId, key: &VpnKey) -> Option<(Duration, SocketAddr)> {
        self.0.vpn.get()?.seen(network, key)
    }

    /// Takes a machine out of its network.
    pub async fn leave(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        network: &Resource,
        machine: ResourceId,
    ) -> HostrixResult<Applied> {
        let _one = self.0.joining.lock().await;
        let network = self.0.store.get(network.id).await?;
        let mut spec: NetworkSpec = network.spec()?;
        let before = spec.members.len();
        spec.members.retain(|member| member.id != machine);
        if spec.members.len() == before {
            return Err(HostrixError::not_found("member", machine));
        }
        self.write(key, by, &network, network.version, &spec).await
    }

    /// Whether the rules let the machine `from` reach `to`, a name or an
    /// address: what refuses it.
    pub async fn check(
        &self,
        network: &Resource,
        from: ResourceId,
        to: &str,
        protocol: Protocol,
        port: Option<u16>,
    ) -> HostrixResult<Result<(), String>> {
        let spec: NetworkSpec = network.spec()?;
        let machines = self.machines().await?;
        let router = Router::new(network.name.clone(), spec.clone(), about(&spec, &machines));
        let to = match to.parse().ok().or_else(|| router.address(to)) {
            Some(to) => to,
            None => return Err(HostrixError::not_found("member", to)),
        };
        Ok(router.may(from, to, protocol, port))
    }

    // ----- what is there --------------------------------------------------

    /// Whether the card of a machine is plugged, or why it is not.
    pub fn plugged(&self, machine: ResourceId) -> Result<(), Option<String>> {
        let board = self.0.board.read().unwrap_or_else(PoisonError::into_inner);
        match board.troubles.get(&machine) {
            Some(why) => Err(Some(why.clone())),
            None if board.cards.contains_key(&machine) => Ok(()),
            None => Err(None),
        }
    }

    /// How the entrance `name` of a network is.
    pub fn entrance(&self, network: ResourceId, name: &str) -> EntranceState {
        let board = self.0.board.read().unwrap_or_else(PoisonError::into_inner);
        match board.doors.get(&(network, name.to_owned())) {
            Some(Ok(door)) => {
                let (trouble, machines) = door.is();
                EntranceState { trouble, machines }
            }
            Some(Err(why)) => EntranceState {
                trouble: Some(why.clone()),
                machines: Vec::new(),
            },
            // Not looked at yet.
            None => EntranceState::default(),
        }
    }

    async fn machines(&self) -> HostrixResult<HashMap<ResourceId, Resource>> {
        let all = Filter::kind(ResourceKind::Instance);
        let all = self.0.store.list(&all).await?;
        Ok(all.into_iter().map(|m| (m.id, m)).collect())
    }

    /// Brings the cards to what is wanted, until `stop`.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        loop {
            if let Err(error) = self.settle().await {
                tracing::warn!(%error, "the private networks are not looked at");
            }
            tokio::select! {
                () = self.0.asked.notified() => {}
                () = tokio::time::sleep(ROUND) => {}
                _ = stop.wait_for(|stop| *stop) => return,
            }
        }
    }

    /// One round.
    pub async fn settle(&self) -> HostrixResult<()> {
        let machines = self.machines().await?;
        let mut wanted: HashMap<ResourceId, (ResourceId, String)> = HashMap::new();
        let mut there = Vec::new();
        let mut devices = Vec::new();
        for network in self.list(None).await? {
            let mut spec: NetworkSpec = match network.spec() {
                Ok(spec) => spec,
                Err(error) => {
                    tracing::error!(id = %network.id, %error, "a network does not read");
                    continue;
                }
            };
            there.push(network.id);
            let peers = &spec.peers;
            let is = |id: ResourceId| {
                machines.contains_key(&id) || peers.iter().any(|peer| peer.id == id)
            };
            let gone = spec.members.iter().map(|m| m.id).filter(|id| !is(*id));
            let gone: Vec<ResourceId> = gone.collect();
            if !gone.is_empty() {
                self.let_go(&network, &machines).await;
                spec.members.retain(|m| !gone.contains(&m.id));
            }
            if !spec.peers.is_empty() {
                devices.push((network.id, spec.peers.clone()));
            }
            for member in &spec.members {
                let place = (network.id, format!("{} {}", network.id, member.address));
                wanted.entry(member.id).or_insert(place);
            }
            self.route(&network, spec, &machines);
        }
        {
            let mut board = self.0.board.write().unwrap_or_else(PoisonError::into_inner);
            board.routers.retain(|id, _| there.contains(id));
            board.gates.retain(|id, _| there.contains(id));
            board.doors.retain(|(id, _), _| there.contains(id));
            board.cards.retain(|id, card| {
                let place = wanted.get(id).map(|(network, _)| *network);
                place == Some(card.network)
            });
            board.troubles.retain(|id, _| machines.contains_key(id));
        }
        for machine in machines.values() {
            self.plug(machine, wanted.get(&machine.id)).await;
        }
        self.devices(&devices);
        Ok(())
    }

    /// The ends of the tunnels, each like the card of a machine.
    fn devices(&self, wanted: &[(ResourceId, Vec<Peer>)]) {
        let Some(vpn) = self.0.vpn.get() else { return };
        vpn.keep(|network, peer| {
            let mut wanted = wanted.iter();
            wanted.any(|(id, peers)| *id == network && peers.contains(peer))
        });
        for (network, peers) in wanted {
            for peer in peers {
                let device = vpn.device(*network, peer, peer_mac(peer.id));
                let same = {
                    let board = self.0.board.read().unwrap_or_else(PoisonError::into_inner);
                    let card = board.cards.get(&peer.id);
                    card.is_some_and(|card| {
                        std::ptr::addr_eq(Arc::as_ptr(&card.wire), Arc::as_ptr(&device))
                    })
                };
                if !same {
                    self.listen(peer.id, *network, device);
                }
            }
        }
    }

    /// The machines that are no more leave their address, and what went
    /// through them.
    async fn let_go(&self, network: &Resource, machines: &HashMap<ResourceId, Resource>) {
        let _one = self.0.joining.lock().await;
        let written = async {
            let network = self.0.store.get(network.id).await?;
            let mut spec: NetworkSpec = network.spec()?;
            let known: Vec<ResourceId> = spec.members.iter().map(|m| m.id).collect();
            for id in known {
                // One made since this round began is there.
                let peer = spec.peers.iter().any(|peer| peer.id == id);
                if !machines.contains_key(&id) && !peer && gone(&self.0.store.get(id).await) {
                    spec.forget(id);
                }
            }
            let spec = serde_json::to_value(&spec);
            let change = Change::Update {
                id: network.id,
                expect: Some(network.version),
                spec: Some(spec.map_err(|e| HostrixError::other(e.to_string()))?),
                capacity: None,
            };
            self.0.store.apply(&own(change)).await
        };
        if let Err(error) = written.await {
            tracing::warn!(network = %network.name, %error, "a machine removed is still in it");
        }
    }

    /// The router of a network, as it is wanted.
    fn route(
        &self,
        network: &Resource,
        spec: NetworkSpec,
        machines: &HashMap<ResourceId, Resource>,
    ) {
        let about = about(&spec, machines);
        let mut board = self.0.board.write().unwrap_or_else(PoisonError::into_inner);
        let before = board.routers.remove(&network.id);
        let before = before.map(|r| r.into_inner().unwrap_or_else(PoisonError::into_inner));
        let router = match before {
            Some(mut before) if before.is(&spec, &about) => {
                before.tidy(Instant::now());
                before
            }
            before => {
                let new = Router::new(network.name.clone(), spec, about);
                match before {
                    Some(before) => new.after(before),
                    None => new,
                }
            }
        };
        self.doors(&mut board, network.id, &router);
        board.routers.insert(network.id, Mutex::new(router));
    }

    /// The entrances of a network, as they are wanted.
    fn doors(&self, board: &mut Board, network: ResourceId, router: &Router) {
        let entrances = router.entrances();
        board.doors.retain(|(id, name), _| {
            *id != network || entrances.iter().any(|entrance| entrance.name == *name)
        });
        let Some(address) = router.own() else {
            board.gates.remove(&network);
            return;
        };
        let gate = match board.gates.get(&network) {
            Some(gate) if gate.address() == address => gate.clone(),
            _ => {
                let this = Arc::downgrade(&self.0);
                let gate = Gate::new(address, move |to, packet| {
                    let Some(this) = this.upgrade() else { return };
                    let board = this.board.read().unwrap_or_else(PoisonError::into_inner);
                    let Some(router) = board.routers.get(&network) else {
                        return;
                    };
                    let given = router.lock().unwrap_or_else(PoisonError::into_inner);
                    let given = given.give(to, packet);
                    if let Some((to, frame)) = given {
                        this.give(&board, to, network, &frame);
                    }
                });
                board.gates.insert(network, gate.clone());
                gate
            }
        };
        for entrance in entrances {
            let at = (network, entrance.name.clone());
            if let Err(why) = self.may_open(entrance.listen) {
                board.doors.insert(at, Err(why));
                continue;
            }
            let behind: Vec<(ResourceId, Ipv4Addr)> = router.behind(&entrance.to).collect();
            if let Some(Ok(door)) = board.doors.get(&at)
                && door.becomes(entrance, &gate, &behind)
            {
                continue;
            }
            // The one before is closed first.
            board.doors.remove(&at);
            let door = Door::open(entrance.clone(), gate.clone(), &behind);
            board.doors.insert(at, Ok(door));
        }
    }

    /// Plugs the card of a machine where it is wanted, or unplugs it.
    async fn plug(&self, machine: &Resource, wanted: Option<&(ResourceId, String)>) {
        let host = machine.spec::<MachineSpec>().ok().and_then(|s| s.seen.host);
        let host = host.and_then(|host| self.0.hosts.get(&host));
        let Some(host) = host.filter(|host| host.wires()) else {
            return;
        };
        let id = InstanceId::from_uuid(*machine.id.as_uuid());
        let done = async {
            if let Some((network, _)) = wanted
                && !self.has_card(machine.id)
            {
                self.listen(machine.id, *network, host.wire(id).await?);
            }
            host.connect(id, wanted.map(|(_, place)| place.as_str()))
                .await
        };
        let done = done.await;
        let mut board = self.0.board.write().unwrap_or_else(PoisonError::into_inner);
        match done {
            Ok(()) => {
                board.troubles.remove(&machine.id);
            }
            // It is not made yet.
            Err(HostrixError::NotFound { .. }) => {}
            Err(error) => {
                let why = error.to_string();
                if board.troubles.get(&machine.id) != Some(&why) {
                    tracing::warn!(machine = %machine.name, %error, "its private card");
                }
                board.troubles.insert(machine.id, why);
            }
        }
    }

    fn has_card(&self, machine: ResourceId) -> bool {
        let board = self.0.board.read().unwrap_or_else(PoisonError::into_inner);
        let card = board.cards.get(&machine);
        card.is_some_and(|card| card.wire.is_there())
    }

    /// Carries what a machine sends, from now on.
    fn listen(&self, machine: ResourceId, network: ResourceId, wire: Arc<dyn Wire>) {
        let (this, from) = (Arc::downgrade(&self.0), Arc::clone(&wire));
        let listening = tokio::spawn(async move {
            let mut frame = Vec::with_capacity(FRAME + 1);
            loop {
                if from.receive(&mut frame).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                let Some(this) = this.upgrade() else { return };
                this.pass(machine, network, &mut frame);
            }
        });
        let card = Card {
            network,
            wire,
            listening: listening.abort_handle(),
        };
        let mut board = self.0.board.write().unwrap_or_else(PoisonError::into_inner);
        board.cards.insert(machine, card);
    }
}

impl Inner {
    /// Carries a frame that `from` sent.
    fn pass(self: &Arc<Self>, from: ResourceId, network: ResourceId, frame: &mut Vec<u8>) {
        let board = self.board.read().unwrap_or_else(PoisonError::into_inner);
        let Some(router) = board.routers.get(&network) else {
            return;
        };
        let did =
            router
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pass(from, frame, Instant::now());
        let to = match did {
            Did::Nothing => return,
            Did::Back => from,
            Did::To(to) => to,
            Did::Ask(question) => return self.ask(from, network, question),
            Did::Own => {
                if let (Some(gate), Some(packet)) = (board.gates.get(&network), frame.get(HEADER..))
                {
                    gate.receive(packet);
                }
                return;
            }
        };
        self.give(&board, to, network, frame);
    }

    fn give(&self, board: &Board, to: ResourceId, network: ResourceId, frame: &[u8]) {
        if let Some(card) = board.cards.get(&to).filter(|c| c.network == network) {
            card.wire.send(frame);
        }
    }

    /// Asks for a name of the outside, and gives the answer.
    fn ask(self: &Arc<Self>, from: ResourceId, network: ResourceId, question: Question) {
        // Too many at once: it asks again.
        let Ok(one) = Arc::clone(&self.questions).try_acquire_owned() else {
            return;
        };
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let _one = one;
            for server in &this.servers {
                let asked = resolve(*server, &question.asked);
                if let Ok(Ok(answer)) = tokio::time::timeout(ANSWER, asked).await {
                    let board = this.board.read().unwrap_or_else(PoisonError::into_inner);
                    this.give(&board, from, network, &question.answered(&answer));
                    return;
                }
            }
        });
    }
}

/// What `server` answers.
async fn resolve(server: SocketAddr, asked: &[u8]) -> std::io::Result<Vec<u8>> {
    let any: SocketAddr = match server {
        SocketAddr::V4(_) => ([0, 0, 0, 0], 0).into(),
        SocketAddr::V6(_) => ([0u16; 8], 0).into(),
    };
    let socket = UdpSocket::bind(any).await?;
    socket.connect(server).await?;
    socket.send(asked).await?;
    let mut answer = vec![0; 4096];
    loop {
        let length = socket.recv(&mut answer).await?;
        // The answer to this one.
        if length >= 12 && answer[..2] == asked[..2] {
            answer.truncate(length);
            return Ok(answer);
        }
    }
}

/// The groups asked for; `default` without any.
fn groups(asked: Option<Vec<String>>) -> Vec<String> {
    let mut groups = asked.unwrap_or_default();
    groups.sort();
    groups.dedup();
    if groups.is_empty() {
        groups.push(DEFAULT_GROUP.to_owned());
    }
    groups
}

/// The address asked for, or the first nobody has.
fn address(
    spec: &NetworkSpec,
    asked: Option<Ipv4Addr>,
    subnet: Option<&str>,
) -> HostrixResult<Ipv4Addr> {
    let Some(address) = asked else {
        return spec.free(subnet);
    };
    let there = spec.subnet_of(address);
    let there = there
        .ok_or_else(|| HostrixError::invalid(format!("{address} is not an address of a subnet")))?;
    if subnet.is_some_and(|name| there.name != name) {
        return Err(HostrixError::invalid(format!(
            "{address} is in the subnet `{}`",
            there.name
        )));
    }
    Ok(address)
}

/// What a phone or a computer is given: the file of WireGuard.
fn told(spec: &NetworkSpec, own: VpnKey, address: Ipv4Addr, vpn: &VpnState) -> String {
    let routes = spec.plan.routes.iter().map(|route| route.to);
    let ways: Vec<String> = std::iter::once(spec.range)
        .chain(routes)
        .map(|range| range.to_string())
        .collect();
    let router = spec.subnet_of(address).map(|subnet| subnet.router());
    let names = router.map_or(String::new(), |router| {
        format!("DNS = {router}, {}\n", router::INTERNAL)
    });
    format!(
        "[Interface]\nPrivateKey = {own}\nAddress = {address}/32\n{names}MTU = {}\n\n\
         [Peer]\nPublicKey = {}\nEndpoint = {}\nAllowedIPs = {}\nPersistentKeepalive = 25\n",
        vpn::NARROW,
        vpn.key,
        vpn.address,
        ways.join(", ")
    )
}

/// The name and the card of the members of a network.
fn about(
    spec: &NetworkSpec,
    machines: &HashMap<ResourceId, Resource>,
) -> HashMap<ResourceId, (String, [u8; 6])> {
    let members = spec.members.iter().filter_map(|m| machines.get(&m.id));
    members
        .map(|machine| {
            let mac = private_mac(InstanceId::from_uuid(*machine.id.as_uuid()));
            (machine.id, (machine.name.clone(), mac))
        })
        .chain(
            spec.peers
                .iter()
                .map(|peer| (peer.id, (peer.name.clone(), peer_mac(peer.id)))),
        )
        .collect()
}

/// Whether it was looked for, and is not there.
fn gone(found: &HostrixResult<Resource>) -> bool {
    matches!(found, Err(HostrixError::NotFound { .. }))
}
