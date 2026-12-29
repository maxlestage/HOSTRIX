//! # Hostrix hostrix-nodes
//!
//! The nodes of the cluster, as the Control Plane knows them.
//!
//! - **Registered** ([`Registry::register`]): a node gets a name, its
//!   certificate from the authority of the cluster and a protocol key of its
//!   own, in one [`Enrollment`] given once.
//! - **Authenticated**: a node connects with mutual TLS
//!   ([`Registry::accept`]); who it is comes from its certificate, and each
//!   of its messages must say the same and carry its MAC.
//! - **Introduced** ([`Message::Hello`]): a registered node, not revoked,
//!   speaking a version both sides speak, is welcomed and online; any
//!   other is refused, saying why.
//! - **Followed** ([`Message::Heartbeat`]): what it has free and how many
//!   instances it runs.
//! - **Lost** ([`Registry::sweep`]): a node not heard from for the
//!   heartbeat timeout is lost (a `node_changed` event says so); heard from
//!   again, it is online but held out of placement until reintegrated
//!   ([`Registry::reintegrate`]).
//! - **Drained** ([`Registry::drain`]): it takes no new instance.
//! - **Placed** ([`Registry::place`], [`placement`]): secrets, volumes,
//!   labels and room checked before a node is asked anything.
//! - **Commanded** ([`Registry::command`]): through the connection the node
//!   opened, the operations of its Data Plane, each answered or timed out.
//! - **Resynchronized**: connected again, a node says what it runs
//!   (`Inventory`) and sends the events it queued while alone, each
//!   published once and acknowledged (`Ack`).
//! - **Given the instances of the deployments** ([`cluster`]): those of the
//!   applications that ask for the nodes, their artifacts and their traffic
//!   carried by streams ([`streams`]) the nodes open.
//! - **Updated** ([`rollout`]): given the program of a new release, one
//!   after the other, before the Control Plane itself.
//! - **Edges** ([`edges`]): those that answer the visitors near them are
//!   given the domains, the certificates and the purges they need, and say
//!   what they answered.
//! - **In regions** ([`clusters`], [`uplink`]): a region may be a server of
//!   HOSTRIX of its own; it connects to this one, says what it runs, is given
//!   orders, and needs none of it to go on.
//! - **Revoked** ([`Registry::revoke`]): its certificates go in the
//!   revocation list; it is refused at its next connection.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use hostrix_agent_protocol::tls::{self, ClusterCa, Identity};
use hostrix_agent_protocol::{
    HELLO, Machine, Message, Outcome, Receiver, Sender, VERSIONS, frame, negotiate,
};
use hostrix_contracts::cloud::{RegionSpec, ResourceState};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::SharedClock;
use hostrix_core::id::{AppId, InstanceId, UserId};
use hostrix_database::models::NodeRecord;
use hostrix_database::stores::Stores;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncWrite};

/// The name the Control Plane signs its messages with.
pub const CONTROL: &str = "control";

/// What a node needs to join the cluster, given once at its registration.
#[derive(Clone, Serialize, Deserialize)]
pub struct Enrollment {
    /// Its name.
    pub node: String,
    /// The certificate of the authority of the cluster.
    pub ca_pem: String,
    /// Its certificate.
    pub cert_pem: String,
    /// Its private key.
    pub key_pem: String,
    /// The key of its messages, in hexadecimal.
    pub protocol_key: String,
    /// The name of the Control Plane in its certificate.
    pub control_name: String,
    /// The public keys the releases of HOSTRIX are signed with: the node
    /// takes an update signed by one of them, and no other.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_keys: Vec<String>,
}

impl Enrollment {
    /// The key of its messages.
    pub fn protocol_key(&self) -> HostrixResult<[u8; 32]> {
        key_from_hex(&self.protocol_key)
    }

    /// What it proves itself with, never kept.
    pub fn credentials(&self) -> Arc<identity::Credentials> {
        Arc::new(identity::Credentials::fixed(self.identity(), &self.ca_pem))
    }

    /// Its certificate and key, for the channel.
    pub fn identity(&self) -> Identity {
        Identity {
            name: tls::node_name(&self.node),
            cert_pem: self.cert_pem.clone(),
            key_pem: self.key_pem.clone(),
            serial: 0,
        }
    }
}

impl std::fmt::Debug for Enrollment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Enrollment")
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}

/// Who proved who it is.
type Proved = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;

/// The nodes of the cluster, and the authority that vouches for them.
#[derive(Clone)]
pub struct Registry {
    stores: Stores,
    ca: Arc<ClusterCa>,
    /// What the Control Plane proves itself with.
    control: Arc<std::sync::Mutex<Arc<Identity>>>,
    secret: [u8; 32],
    clock: SharedClock,
    events: Arc<dyn EventSink>,
    timeout: Duration,
    /// The highest event number taken from each node: an event sent again
    /// (its acknowledgement lost) is not published twice.
    seen_events: Arc<std::sync::Mutex<std::collections::HashMap<String, u64>>>,
    /// The keys of the releases, given to each node at its registration.
    release_keys: hostrix_update::Keys,
    /// What each node said last.
    seen: Arc<std::sync::Mutex<std::collections::HashMap<String, Seen>>>,
    /// When this registry was opened: nothing was heard before.
    opened: (hostrix_core::clock::Timestamp, tokio::time::Instant),
    /// The streams asked for.
    awaited: Arc<streams::Awaited>,
    /// The streams the nodes open as often as they like.
    standing: Arc<streams::Standing>,
    /// What answers the edges.
    origin: Arc<streams::Origin>,
    /// The connections of the nodes, to send them commands.
    links: Arc<
        std::sync::Mutex<std::collections::HashMap<String, tokio::sync::mpsc::Sender<Outgoing>>>,
    >,
    /// The clusters of the regions.
    clusters: Arc<clusters::Clusters>,
    /// The certificate of a cluster is replaced when it ends within this.
    renew_before: chrono::Duration,
    /// Counts the changes of the authorities trusted.
    turned: Arc<tokio::sync::watch::Sender<u64>>,
    /// The nodes that no longer answer, long before they are said lost.
    silent: Arc<tokio::sync::watch::Sender<std::collections::HashSet<String>>>,
    silent_after: Duration,
    /// Those that did not prove who they are yet.
    proving: Proving,
    /// The nodes revoked while this server runs: what they have open ends.
    dismissed: Arc<tokio::sync::watch::Sender<std::collections::HashSet<String>>>,
    /// Which node an instance was given to, and its application.
    placed: Arc<std::sync::OnceLock<Placed>>,
    /// The number this Control Plane gives to those it welcomes.
    fence: u64,
}

/// Which node runs an instance, and of which application it is.
type Placed = Box<dyn Fn(InstanceId) -> Option<(String, AppId)> + Send + Sync>;

/// How long a machine has to prove who it is.
const HANDSHAKE: Duration = Duration::from_secs(10);

/// How many may be proving it at once: in all, from one address, and from one
/// whose machine proved it before (each visitor sent to an instance of a node
/// takes one more connection of that node).
const PROVING: (usize, usize, usize) = (1024, 64, 768);

/// The machines that have not proved who they are yet, by address.
#[derive(Debug, Clone, Default)]
struct Proving(Arc<std::sync::Mutex<ByAddress>>);

/// How many of each address, and the addresses of those that did.
#[derive(Debug, Default)]
struct ByAddress {
    now: std::collections::HashMap<std::net::IpAddr, usize>,
    known: std::collections::HashSet<std::net::IpAddr>,
}

/// One of them, until it did.
struct OneMore(Proving, std::net::IpAddr);

impl Proving {
    /// One more from `address`, when there are not too many.
    fn one_more(&self, address: std::net::IpAddr) -> Option<OneMore> {
        let mut by = self.lock();
        let all: usize = by.now.values().sum();
        let of_it = by.now.get(&address).copied().unwrap_or_default();
        let most = match by.known.contains(&address) {
            true => PROVING.2,
            false => PROVING.1,
        };
        if all >= PROVING.0 || of_it >= most {
            return None;
        }
        by.now.insert(address, of_it + 1);
        Some(OneMore(self.clone(), address))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ByAddress> {
        let locked = self.0.lock();
        locked.unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl OneMore {
    /// It did: it is a machine of this cluster.
    fn proved(self) {
        self.0.lock().known.insert(self.1);
    }
}

impl Drop for OneMore {
    fn drop(&mut self) {
        let mut by = self.0.lock();
        if let Some(of_it) = by.now.get_mut(&self.1) {
            *of_it -= 1;
            if *of_it == 0 {
                by.now.remove(&self.1);
            }
        }
    }
}

/// A node that answers nothing for this long has its visitors sent to the
/// other instances: well before it is said lost, and started elsewhere.
const SILENT: Duration = Duration::from_secs(5);

/// What a node said last, on any of its connections.
#[derive(Debug, Clone)]
struct Seen {
    /// The version of the protocol it speaks.
    version: u16,
    /// When it was last heard.
    heard: tokio::time::Instant,
    /// When it last said anything at all, an answer to a command included.
    spoke: tokio::time::Instant,
    /// It is updated, and expected back by then.
    expected: Option<tokio::time::Instant>,
    /// What it runs, and when it said it.
    inventory: Vec<hostrix_contracts::node::NodeInstance>,
    inventory_at: tokio::time::Instant,
    /// What its instances use.
    usage: std::collections::HashMap<hostrix_core::id::InstanceId, (f64, u64)>,
}

/// A command on its way to a node, and where its outcome goes.
struct Outgoing {
    command: hostrix_agent_protocol::Command,
    reply: tokio::sync::oneshot::Sender<Outcome>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// The key an enrollment says.
fn key_from_hex(text: &str) -> HostrixResult<[u8; 32]> {
    let bad = || {
        HostrixError::Config(
            "the protocol key of the enrollment is not 64 hexadecimal digits".into(),
        )
    };
    if text.len() != 64 {
        return Err(bad());
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = text
            .get(i * 2..i * 2 + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .ok_or_else(bad)?;
    }
    Ok(key)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The SHA-256 of `bytes`, in hexadecimal.
pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex(&Sha256::digest(bytes))
}

/// Reads or makes the secret the protocol keys derive from.
fn secret(dir: &Path) -> HostrixResult<[u8; 32]> {
    let file = dir.join("protocol.key");
    match std::fs::read(&file) {
        Ok(bytes) => bytes
            .try_into()
            .map_err(|_| HostrixError::Config(format!("{} is damaged", file.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut key = [0u8; 32];
            getrandom::fill(&mut key)
                .map_err(|e| HostrixError::other(format!("no randomness for a key: {e}")))?;
            #[cfg(unix)]
            {
                use std::io::Write as _;
                use std::os::unix::fs::OpenOptionsExt as _;
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&file)?;
                out.write_all(&key)?;
                out.sync_all()?;
            }
            #[cfg(not(unix))]
            std::fs::write(&file, key)?;
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

impl Registry {
    /// The registry of the cluster whose authority is kept in `dir`;
    /// a node not heard from for `timeout` is lost.
    pub fn open(
        dir: &Path,
        stores: Stores,
        clock: SharedClock,
        events: Arc<dyn EventSink>,
        timeout: Duration,
    ) -> HostrixResult<Self> {
        let ca = ClusterCa::open(dir)?;
        let control = ca.control_identity()?;
        Ok(Registry {
            seen: Arc::default(),
            opened: (clock.now(), tokio::time::Instant::now()),
            awaited: Arc::default(),
            standing: Arc::default(),
            origin: Arc::default(),
            stores,
            control: Arc::new(std::sync::Mutex::new(Arc::new(control))),
            ca: Arc::new(ca),
            secret: secret(dir)?,
            clock,
            events,
            timeout,
            seen_events: Arc::default(),
            release_keys: hostrix_update::Keys::default(),
            links: Arc::default(),
            clusters: Arc::default(),
            renew_before: clusters::RENEW_BEFORE,
            turned: Arc::default(),
            silent: Arc::default(),
            silent_after: SILENT,
            dismissed: Arc::default(),
            placed: Arc::default(),
            proving: Proving::default(),
            fence: 0,
        })
    }

    /// The keys the releases of HOSTRIX are signed with, given to the nodes
    /// registered from now on.
    #[must_use]
    pub fn with_release_keys(mut self, keys: hostrix_update::Keys) -> Self {
        self.release_keys = keys;
        self
    }

    /// The number of this server among those of its quorum: the nodes and the
    /// regions that knew a greater one do not obey it.
    #[must_use]
    pub fn with_fence(mut self, fence: u64) -> Self {
        self.fence = fence;
        self
    }

    /// The protocol key of the node `name` (and of the Control Plane
    /// towards it).
    pub fn key_of(&self, name: &str) -> [u8; 32] {
        self.derived(b"hostrix node protocol key\n", name)
    }

    fn derived(&self, label: &[u8], name: &str) -> [u8; 32] {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.secret)
            .unwrap_or_else(|_| unreachable!());
        mac.update(label);
        mac.update(name.as_bytes());
        mac.finalize().into_bytes().into()
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Seen>> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Changes what is known of `node`, heard now.
    fn heard(&self, node: &str, change: impl FnOnce(&mut Seen)) {
        if let Some(seen) = self.seen().get_mut(node) {
            seen.heard = tokio::time::Instant::now();
            change(seen);
        }
    }

    /// `node` just said something: it is there.
    fn spoke(&self, node: &str) {
        if let Some(seen) = self.seen().get_mut(node) {
            seen.spoke = tokio::time::Instant::now();
        }
        self.silent.send_if_modified(|silent| silent.remove(node));
    }

    /// Waits for what `node` was asked and answers at once: when it says
    /// nothing at all for a while, it is silent, and the visitors are not
    /// sent there until it speaks again.
    pub(crate) async fn expecting<T>(&self, node: &str, asked: impl Future<Output = T>) -> T {
        let mut since = tokio::time::Instant::now();
        let mut asked = std::pin::pin!(asked);
        loop {
            let until = since + self.silent_after;
            if let Ok(said) = tokio::time::timeout_at(until, &mut asked).await {
                return said;
            }
            // A last word may have come after the question.
            match self.seen().get(node).map(|s| s.spoke) {
                Some(spoke) if spoke > since => since = spoke,
                _ => break,
            }
        }
        self.silenced(node);
        asked.await
    }

    fn silenced(&self, node: &str) {
        let new = self
            .silent
            .send_if_modified(|silent| silent.insert(node.to_owned()));
        if new {
            tracing::warn!(node, "a node no longer answers: its visitors go elsewhere");
        }
    }

    /// The nodes that no longer answer, as it changes.
    pub(crate) fn silent(&self) -> tokio::sync::watch::Receiver<std::collections::HashSet<String>> {
        self.silent.subscribe()
    }

    /// Whether `node` is connected and takes the instances of the
    /// deployments (a node of an older version does not).
    pub fn takes_instances(&self, node: &str) -> bool {
        self.connected(node)
            && self
                .seen()
                .get(node)
                .is_some_and(|s| s.version >= hostrix_agent_protocol::TAKES_INSTANCES)
    }

    /// The nodes connected now that may run databases.
    pub fn with_databases(&self) -> Vec<String> {
        let speaks = |node: &String| {
            let seen = self.seen();
            let version = seen.get(node).map(|s| s.version);
            version.is_some_and(|v| v >= hostrix_agent_protocol::TAKES_DATABASES)
        };
        self.connected_nodes().into_iter().filter(speaks).collect()
    }

    /// The nodes connected now that may be edges.
    pub(crate) fn may_be_edges(&self) -> Vec<String> {
        let speaks = |node: &String| {
            let seen = self.seen();
            let version = seen.get(node).map(|s| s.version);
            version.is_some_and(|v| v >= hostrix_agent_protocol::MAY_BE_AN_EDGE)
        };
        self.connected_nodes().into_iter().filter(speaks).collect()
    }

    /// Whether what runs on `node` is to run elsewhere: revoked, or not
    /// heard from for the timeout, unless it is being updated.
    pub fn gone(&self, node: &str) -> bool {
        let now = tokio::time::Instant::now();
        match self.seen().get(node) {
            Some(seen) => {
                now.duration_since(seen.heard) >= self.timeout
                    && seen.expected.is_none_or(|by| now >= by)
            }
            None => now.duration_since(self.opened.1) >= self.timeout,
        }
    }

    /// `node` starts again on another program: not gone before `within`.
    pub(crate) fn expect_back(&self, node: &str, within: Duration) {
        if let Some(seen) = self.seen().get_mut(node) {
            seen.expected = Some(tokio::time::Instant::now() + within);
        }
    }

    /// What `node` said it runs, and when.
    pub(crate) fn inventory_of(
        &self,
        node: &str,
    ) -> Option<(
        Vec<hostrix_contracts::node::NodeInstance>,
        tokio::time::Instant,
    )> {
        self.seen()
            .get(node)
            .map(|s| (s.inventory.clone(), s.inventory_at))
    }

    /// What `instance`, on `node`, uses: its CPU in percent of one, its
    /// memory in bytes.
    pub(crate) fn usage_of(
        &self,
        node: &str,
        instance: hostrix_core::id::InstanceId,
    ) -> Option<(f64, u64)> {
        self.seen().get(node)?.usage.get(&instance).copied()
    }

    fn now_ms(&self) -> i64 {
        self.clock.now().timestamp_millis()
    }

    fn publish(&self, node: &str, state: &str) {
        self.events.publish(Event::new(
            self.clock.as_ref(),
            None,
            EventKind::NodeChanged {
                node: node.to_owned(),
                state: state.to_owned(),
            },
        ));
    }

    /// Whether a machine can be registered as `name`: a name, that no node
    /// has any longer.
    pub async fn free(&self, name: &str) -> HostrixResult<()> {
        if !tls::valid_node_id(name) {
            return Err(HostrixError::invalid(format!(
                "{name:?} cannot name a node (lower-case letters, digits and dashes)"
            )));
        }
        self.stores.nodes().free(name).await.map(drop)
    }

    /// Registers the node `name`: its certificate, its key, given once.
    pub async fn register(&self, name: &str, by: Option<UserId>) -> HostrixResult<Enrollment> {
        self.free(name).await?;
        let identity = self.ca.issue(name)?;
        self.stores.nodes().register(name, by).await?;
        // Nothing of a node revoked, that had this name, is its own.
        self.seen().remove(name);
        self.seen_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
        self.dismissed.send_if_modified(|gone| gone.remove(name));
        tracing::info!(node = %name, serial = identity.serial, "node registered");
        Ok(Enrollment {
            node: name.to_owned(),
            ca_pem: self.ca.cert_pem(),
            cert_pem: identity.cert_pem,
            key_pem: identity.key_pem,
            protocol_key: hex(&self.key_of(name)),
            control_name: tls::CONTROL_NAME.to_owned(),
            release_keys: self.release_keys.texts(),
        })
    }

    /// Revokes the node `name`: cut now, refused from now on.
    pub async fn revoke(&self, name: &str) -> HostrixResult<NodeRecord> {
        let mut node = self.stores.nodes().get(name).await?;
        self.ca.revoke(name)?;
        node.state = "revoked".to_owned();
        self.stores.nodes().save(&node).await?;
        self.dismissed
            .send_if_modified(|gone| gone.insert(name.to_owned()));
        // What it ran is to run elsewhere.
        if let Some(seen) = self.seen().get_mut(name) {
            seen.heard = self.opened.1;
            seen.expected = None;
        }
        self.publish(name, "revoked");
        Ok(node)
    }

    /// Drains the node `name`: it takes no new instance (those it runs
    /// are moved by the next deployments).
    pub async fn drain(&self, name: &str) -> HostrixResult<()> {
        let mut settings = self.stores.nodes().settings(name).await?;
        settings.held = true;
        settings.reason = Some("drained".to_owned());
        self.stores.nodes().set_settings(settings).await?;
        self.publish(name, "drained");
        Ok(())
    }

    /// Takes the node `name` back into placement, after a drain or an
    /// incident.
    pub async fn reintegrate(&self, name: &str) -> HostrixResult<()> {
        let record = self.stores.nodes().get(name).await?;
        if record.state == "revoked" {
            return Err(HostrixError::Conflict(format!(
                "{name} is revoked: register it again"
            )));
        }
        let mut settings = self.stores.nodes().settings(name).await?;
        settings.held = false;
        settings.reason = None;
        self.stores.nodes().set_settings(settings).await?;
        self.publish(name, "reintegrated");
        Ok(())
    }

    /// Sets the labels of the node `name`.
    pub async fn label(
        &self,
        name: &str,
        labels: &std::collections::BTreeMap<String, String>,
    ) -> HostrixResult<()> {
        let mut settings = self.stores.nodes().settings(name).await?;
        settings.labels =
            serde_json::to_string(labels).map_err(|e| HostrixError::other(e.to_string()))?;
        self.stores.nodes().set_settings(settings).await?;
        Ok(())
    }

    /// Every node, as placement sees it.
    pub async fn candidates(&self) -> HostrixResult<Vec<placement::Candidate>> {
        let regions = self.regions().await?;
        let mut found = Vec::new();
        for node in self.stores.nodes().list().await? {
            let settings = self.stores.nodes().settings(&node.name).await?;
            let mut candidate = placement::Candidate {
                held: settings
                    .held
                    .then(|| settings.reason.clone().unwrap_or_default()),
                labels: serde_json::from_str(&settings.labels).unwrap_or_default(),
                country: None,
                capacity: serde_json::from_str(&node.capacity).unwrap_or_default(),
                state: node.state,
                name: node.name,
            };
            if let Some(region) = regions.iter().find(|r| r.name == candidate.region()) {
                candidate.country = region.spec::<RegionSpec>()?.country;
                if region.state == ResourceState::Draining {
                    let why = || format!("its region {} is drained", region.name);
                    candidate.held.get_or_insert_with(why);
                }
            }
            found.push(candidate);
        }
        Ok(found)
    }

    /// Places `request` (the instances of `app`) on the nodes, the homes of
    /// its volumes read and, once placed, recorded.
    pub async fn place(
        &self,
        app: hostrix_core::id::AppId,
        request: placement::Request,
    ) -> HostrixResult<placement::Assignment> {
        let assignment = self.plan(app, request).await?;
        for (volume, node) in &assignment.volumes {
            self.stores.nodes().bind_volume(app, volume, node).await?;
        }
        Ok(assignment)
    }

    /// Where `request` (the instances of `app`) would go, nothing recorded.
    pub async fn plan(
        &self,
        app: hostrix_core::id::AppId,
        mut request: placement::Request,
    ) -> HostrixResult<placement::Assignment> {
        for home in self.stores.nodes().volume_homes(app).await? {
            request.homes.insert(home.volume, home.node);
        }
        placement::place(&self.candidates().await?, &request)
            .map_err(|refusal| HostrixError::Conflict(refusal.to_string()))
    }

    /// Every node.
    pub async fn nodes(&self) -> HostrixResult<Vec<NodeRecord>> {
        self.stores.nodes().list().await
    }

    /// What the Control Plane serves to the nodes, with the revocations of
    /// now.
    pub fn server_config(&self) -> HostrixResult<Arc<tokio_rustls::rustls::ServerConfig>> {
        let control = self.control_identity()?;
        tls::server_config(&self.ca.cert_pem(), &control, self.ca.crls()?)
    }

    /// Marks lost the nodes online but not heard from for the timeout;
    /// their names.
    pub async fn sweep(&self) -> HostrixResult<Vec<String>> {
        let limit = self.clock.now()
            - chrono::Duration::from_std(self.timeout).unwrap_or(chrono::Duration::MAX);
        let mut lost = Vec::new();
        for mut node in self.stores.nodes().list().await? {
            // While hostrixd was stopped, no node could be heard.
            let heard = node
                .last_seen_at
                .map_or(self.opened.0, |at| at.max(self.opened.0));
            if node.state == "online" && heard < limit {
                node.state = "lost".to_owned();
                self.stores.nodes().save(&node).await?;
                tracing::warn!(node = %node.name, "node lost");
                self.publish(&node.name, "lost");
                lost.push(node.name);
            }
        }
        if let Err(error) = self.follow_authority().await {
            tracing::warn!(%error, "the authority of the nodes is not followed this time");
        }
        if let Err(error) = self.sweep_clusters(limit).await {
            tracing::warn!(%error, "the clusters of the regions are not followed this time");
        }
        // The nodes lost are said whatever becomes of the regions: what they
        // ran starts elsewhere.
        if let Err(error) = self.follow_regions().await {
            tracing::warn!(%error, "the regions are not followed this time");
        }
        Ok(lost)
    }

    /// Ends when the node `name` is revoked.
    pub(crate) async fn dismissed(&self, name: &str) {
        let mut gone = self.dismissed.subscribe();
        if gone.wait_for(|gone| gone.contains(name)).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Which node each instance is given to, as `placed` says: a node speaks
    /// of its own only.
    pub(crate) fn places(&self, placed: Placed) {
        let _ = self.placed.set(placed);
    }

    /// Accepts the nodes, and the clusters of the regions, that connect to
    /// `listener`, each in its own task, for as long as it is asked.
    pub async fn accept(&self, listener: tokio::net::TcpListener) {
        loop {
            let (socket, address) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(error) => {
                    // Out of files for a moment, most often.
                    tracing::warn!(%error, "the connection of a node was not accepted");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let _ = socket.set_nodelay(true);
            self.welcome(address, move |config| {
                tokio_rustls::TlsAcceptor::from(config).accept(socket)
            });
        }
    }

    /// Takes one that began to talk with somebody else, who answers on the
    /// same port, and asked for the Control Plane.
    pub fn take(
        &self,
        hello: tokio_rustls::StartHandshake<tokio::net::TcpStream>,
        address: std::net::SocketAddr,
    ) {
        self.welcome(address, move |config| hello.into_stream(config));
    }

    /// Has the one at `address` prove who it is, in its own task, then goes
    /// on with it.
    fn welcome<H>(
        &self,
        address: std::net::SocketAddr,
        handshake: impl FnOnce(Arc<tokio_rustls::rustls::ServerConfig>) -> H + Send + 'static,
    ) where
        H: Future<Output = std::io::Result<Proved>> + Send,
    {
        let Some(one) = self.proving.one_more(address.ip()) else {
            tracing::debug!(%address, "too many that do not say who they are");
            return;
        };
        let registry = self.clone();
        tokio::spawn(async move {
            let outcome = async {
                let handshake = handshake(registry.server_config()?);
                let proved = tokio::time::timeout(HANDSHAKE, handshake);
                let stream = proved
                    .await
                    .map_err(|_| HostrixError::Unauthenticated("no proof in time".into()))?
                    .map_err(|e| {
                        HostrixError::Unauthenticated(format!("the handshake failed: {e}"))
                    })?;
                let (peer, session) = {
                    let (_, connection) = stream.get_ref();
                    (
                        tls::peer(connection.peer_certificates().unwrap_or_default())?,
                        connection.alpn_protocol() != Some(tls::STREAM),
                    )
                };
                let node = match peer {
                    tls::Peer::Node(node, serial) => {
                        registry.ca.holds(&tls::node_name(&node), serial)?;
                        one.proved();
                        node
                    }
                    tls::Peer::Cluster(cluster, serial) => {
                        registry.ca.holds(&tls::cluster_name(&cluster), serial)?;
                        one.proved();
                        return registry.serve_cluster(&cluster, stream).await;
                    }
                    tls::Peer::Member(id) => {
                        return Err(HostrixError::Unauthenticated(format!(
                            "{id} is a member of a quorum, not a node"
                        )));
                    }
                };
                if !session {
                    return registry.arrived(&node, stream).await;
                }
                registry.serve(&node, stream).await
            }
            .await;
            if let Err(error) = outcome {
                tracing::warn!(%address, %error, "the connection of a node or of a region ended");
            }
        });
    }

    /// Talks with the node `node` (proved by its channel) on `stream`,
    /// until it closes it; once it is welcomed, [`Registry::command`]
    /// reaches it through this connection.
    pub async fn serve<S>(&self, node: &str, stream: S) -> HostrixResult<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let key = self.key_of(node);
        let mut receiver = Receiver::new(key, node);
        let mut sender = Sender::new(key, CONTROL, HELLO)?;
        let mut welcomed = false;
        // Its next certificate: the command it was given with, its number.
        let mut given: Option<(u64, u64)> = None;
        let mut spoken = 0u16;
        let mut turned = self.turned.subscribe();
        let mut care = tokio::time::interval(authority::CARE_EVERY);
        let (incoming_tx, mut incoming) = tokio::sync::mpsc::channel(64);
        let _reading = agent::AbortOnDrop(tokio::spawn(async move {
            loop {
                let next = frame::read(&mut reader).await;
                let stop = !matches!(next, Ok(Some(_)));
                if incoming_tx.send(next).await.is_err() || stop {
                    break;
                }
            }
        }));
        let (link_tx, mut outgoing) = tokio::sync::mpsc::channel::<Outgoing>(64);
        let mut pending: std::collections::HashMap<u64, tokio::sync::oneshot::Sender<Outcome>> =
            std::collections::HashMap::new();
        let mut next_id = 1u64;
        let mut dismissed = std::pin::pin!(self.dismissed(node));
        let ended = loop {
            let takes = spoken >= hostrix_agent_protocol::TAKES_IDENTITIES;
            let answer = tokio::select! {
                // Before that, it is refused, and told why.
                () = &mut dismissed, if welcomed => {
                    break Err(HostrixError::Unauthenticated(format!("{node} was revoked")));
                }
                Some(out) = outgoing.recv() => {
                    let id = next_id;
                    next_id += 1;
                    pending.insert(id, out.reply);
                    Some(Message::Command { id, command: out.command })
                }
                () = authority::due(&mut care, &mut turned), if takes => {
                    match self.next_identity(&tls::node_name(node)) {
                        Ok(Some(next)) => {
                            let id = next_id;
                            next_id += 1;
                            given = Some((id, next.serial));
                            let command = hostrix_agent_protocol::Command::Identity {
                                ca_pem: self.ca.cert_pem(),
                                cert_pem: next.cert_pem,
                                key_pem: next.key_pem,
                            };
                            Some(Message::Command { id, command })
                        }
                        Ok(None) => None,
                        Err(error) => {
                            tracing::error!(node, %error, "no next certificate for a node");
                            None
                        }
                    }
                }
                next = incoming.recv() => {
                    let envelope = match next {
                        Some(Ok(Some(envelope))) => envelope,
                        Some(Err(error)) => break Err(error),
                        Some(Ok(None)) | None => break Ok(()),
                    };
                    tls::bound(&envelope, node)?;
                    let message = receiver.open(&envelope, self.now_ms())?;
                    if welcomed {
                        self.spoke(node);
                    }
                    match message {
                        Message::Hello {
                            versions,
                            software,
                            arch,
                            machine,
                            ..
                        } => match self.hello(node, &versions, &software, arch.as_deref()).await {
                            Ok(version) => {
                                if let Some(machine) = machine
                                    && let Err(error) = self.made_of(node, machine).await
                                {
                                    tracing::warn!(node, %error, "its inventory is not kept");
                                }
                                welcomed = true;
                                spoken = version;
                                sender.speak(version);
                                self.welcomed(node, version);
                                self.links
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .insert(node.to_owned(), link_tx.clone());
                                Some(Message::Welcome { version, fence: self.fence })
                            }
                            Err(reason) => {
                                let refused = Message::Refused {
                                    reason,
                                    versions: VERSIONS.to_vec(),
                                };
                                let envelope = sender.seal(&refused, self.now_ms())?;
                                frame::write(&mut writer, &envelope).await?;
                                break Ok(());
                            }
                        },
                        Message::Heartbeat {
                            capacity,
                            instances,
                        } if welcomed => {
                            self.heartbeat(node, &capacity, instances).await?;
                            None
                        }
                        Message::Inventory { instances } if welcomed => {
                            self.inventory(node, &instances).await?;
                            None
                        }
                        Message::Usage { instances } if welcomed => {
                            self.heard(node, |seen| {
                                seen.usage = instances
                                    .iter()
                                    .map(|u| (u.instance, (u.cpu_percent, u.memory_bytes)))
                                    .collect();
                            });
                            None
                        }
                        Message::Events { events } if welcomed => Some(Message::Ack {
                            upto: self.republish(node, events),
                        }),
                        Message::Done { id, outcome }
                            if given.is_some_and(|(asked, _)| asked == id) =>
                        {
                            let serial = given.take().map_or(0, |(_, serial)| serial);
                            match outcome {
                                Outcome::Ok => {
                                    self.took(&tls::node_name(node), serial).await?;
                                }
                                other => {
                                    tracing::warn!(node, ?other, "a node did not keep its next certificate");
                                }
                            }
                            None
                        }
                        Message::Done { id, outcome } if welcomed => {
                            if let Some(reply) = pending.remove(&id) {
                                let _ = reply.send(outcome);
                            }
                            None
                        }
                        Message::Heartbeat { .. }
                        | Message::Inventory { .. }
                        | Message::Usage { .. }
                        | Message::Events { .. }
                        | Message::Done { .. } => {
                            break Err(HostrixError::Unauthenticated(format!(
                                "{node} spoke before its hello"
                            )));
                        }
                        Message::Unknown => Some(Message::Unsupported { seq: envelope.seq }),
                        _ => None,
                    }
                }
            };
            if let Some(answer) = answer {
                let envelope = sender.seal(&answer, self.now_ms())?;
                frame::write(&mut writer, &envelope).await?;
            }
        };
        // This connection no longer reaches the node (a newer one may).
        let mut links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if links.get(node).is_some_and(|l| l.same_channel(&link_tx)) {
            links.remove(node);
        }
        ended
    }

    /// `node` is welcomed, speaking `version`: what it runs comes next.
    fn welcomed(&self, node: &str, version: u16) {
        let now = tokio::time::Instant::now();
        let mut seen = self.seen();
        let known = seen.entry(node.to_owned()).or_insert_with(|| Seen {
            version,
            heard: now,
            spoke: now,
            expected: None,
            inventory: Vec::new(),
            inventory_at: self.opened.1,
            usage: Default::default(),
        });
        known.version = version;
        known.heard = now;
        known.expected = None;
        drop(seen);
        self.spoke(node);
    }

    /// Whether the node `name` is connected now.
    pub fn connected(&self, name: &str) -> bool {
        self.links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .is_some_and(|l| !l.is_closed())
    }

    /// The nodes connected now.
    pub(crate) fn connected_nodes(&self) -> Vec<String> {
        self.links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, link)| !link.is_closed())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Asks `command` of the node `name` and waits for its outcome, at most
    /// `within`.
    pub async fn command(
        &self,
        name: &str,
        command: hostrix_agent_protocol::Command,
        within: Duration,
    ) -> HostrixResult<Outcome> {
        let link = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
            .ok_or_else(|| HostrixError::Unavailable(format!("{name} is not connected")))?;
        let (reply, answer) = tokio::sync::oneshot::channel();
        link.send(Outgoing { command, reply })
            .await
            .map_err(|_| HostrixError::Unavailable(format!("{name} is not connected")))?;
        match tokio::time::timeout(within, answer).await {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(_)) => Err(HostrixError::Unavailable(format!(
                "{name} went before answering"
            ))),
            Err(_) => Err(HostrixError::Timeout(format!(
                "{name} did not answer within {within:?}"
            ))),
        }
    }

    /// The hello of `node`: the version agreed, or why it is refused.
    async fn hello(
        &self,
        node: &str,
        versions: &[u16],
        software: &str,
        arch: Option<&str>,
    ) -> Result<u16, String> {
        let mut record = self
            .stores
            .nodes()
            .get(node)
            .await
            .map_err(|_| format!("{node} is not registered"))?;
        if record.state == "revoked" {
            return Err(format!("{node} is revoked"));
        }
        // What is built on this server is what runs there.
        if let Some(arch) = arch.filter(|arch| *arch != hostrix_update::ARCH) {
            let arch: String = arch.chars().take(32).collect();
            return Err(format!(
                "{node} is a machine of another architecture ({arch:?} there, {} here): \
                 a cluster has only one",
                hostrix_update::ARCH
            ));
        }
        let version = negotiate(VERSIONS, versions).ok_or_else(|| {
            format!("no version in common: {versions:?} there, {VERSIONS:?} here")
        })?;
        let was = record.state.clone();
        record.state = "online".to_owned();
        record.software = Some(software.chars().take(64).collect());
        record.protocol = Some(i64::from(version));
        record.last_seen_at = Some(self.clock.now());
        self.stores
            .nodes()
            .save(&record)
            .await
            .map_err(|e| e.to_string())?;
        if was == "lost" {
            self.back_after_incident(node)
                .await
                .map_err(|e| e.to_string())?;
        } else if was != "online" {
            tracing::info!(node, version, "node online");
            self.publish(node, "online");
        }
        Ok(version)
    }

    /// Keeps what `node` is made of.
    async fn made_of(&self, node: &str, machine: Machine) -> HostrixResult<()> {
        let machine = serde_json::to_string(&machine.tidy())
            .map_err(|e| HostrixError::other(e.to_string()))?;
        self.stores.nodes().set_machine(node, machine).await
    }

    /// What `node` runs, said at its connection: the Control Plane takes
    /// it as the truth of the node.
    async fn inventory(
        &self,
        node: &str,
        instances: &[hostrix_contracts::node::NodeInstance],
    ) -> HostrixResult<()> {
        let mut record = self.stores.nodes().get(node).await?;
        let alive = instances
            .iter()
            .filter(|i| i.status.state.is_alive())
            .count();
        record.instances = i64::try_from(alive).unwrap_or(i64::MAX);
        self.stores.nodes().save(&record).await?;
        self.heard(node, |seen| {
            seen.inventory = instances.to_vec();
            seen.inventory_at = seen.heard;
        });
        tracing::debug!(
            node,
            instances = instances.len(),
            alive,
            "node resynchronized"
        );
        Ok(())
    }

    /// What `node` says happened, as it may be told here: what its own
    /// instances did, and its alerts. Nothing else is taken from it: another
    /// event would make this server act (an application deleted takes its data
    /// away).
    fn own_event(&self, node: &str, event: Event) -> Option<Event> {
        match &event.kind {
            EventKind::InstanceChanged { instance, .. }
            | EventKind::InstanceRestarting { instance, .. }
            | EventKind::CrashLoop { instance, .. } => {
                let (on, app) = self.placed.get()?(*instance)?;
                (on == node && event.app == Some(app)).then_some(event)
            }
            EventKind::Alert { .. } => Some(Event { app: None, ..event }),
            _ => None,
        }
    }

    /// Publishes the events `node` queued, each once, when it may say them;
    /// the highest number taken, to acknowledge.
    fn republish(&self, node: &str, events: Vec<hostrix_agent_protocol::QueuedEvent>) -> u64 {
        let mut seen = self
            .seen_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let highest = seen.entry(node.to_owned()).or_default();
        for queued in events {
            if queued.seq > *highest {
                *highest = queued.seq;
                let kind = queued.event.kind.name();
                match self.own_event(node, queued.event) {
                    Some(event) => self.events.publish(event),
                    None => tracing::warn!(node, kind, "an event that is not its own is not taken"),
                }
            }
        }
        *highest
    }

    /// A node lost and heard from again: nothing new until reintegrated.
    async fn back_after_incident(&self, node: &str) -> HostrixResult<()> {
        let mut settings = self.stores.nodes().settings(node).await?;
        settings.held = true;
        settings.reason = Some("back after an incident".to_owned());
        self.stores.nodes().set_settings(settings).await?;
        tracing::warn!(
            node,
            "node back after an incident: held out until reintegrated"
        );
        self.publish(node, "online");
        Ok(())
    }

    async fn heartbeat(
        &self,
        node: &str,
        capacity: &hostrix_agent_protocol::Capacity,
        instances: u32,
    ) -> HostrixResult<()> {
        let mut record = self.stores.nodes().get(node).await?;
        if record.state == "revoked" {
            return Err(HostrixError::Unauthenticated(format!("{node} is revoked")));
        }
        let back = record.state == "lost";
        record.state = "online".to_owned();
        record.capacity =
            serde_json::to_string(capacity).map_err(|e| HostrixError::other(e.to_string()))?;
        record.instances = i64::from(instances);
        record.last_seen_at = Some(self.clock.now());
        self.stores.nodes().save(&record).await?;
        self.heard(node, |_| {});
        if back {
            self.back_after_incident(node).await?;
        }
        Ok(())
    }
}

pub mod agent;
mod authority;
pub mod cluster;
pub mod clusters;
pub mod controls;
pub mod edges;
pub mod identity;
pub mod journal;
pub mod outpost;
pub mod placement;
mod regions;
pub mod rollout;
pub mod simulate;
pub mod software;
pub mod streams;
pub mod uplink;

#[cfg(test)]
mod tests;
