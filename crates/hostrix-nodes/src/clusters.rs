//! The clusters of the regions, as the global Control Plane knows them.
//!
//! A cluster is a server of HOSTRIX of its own, with its database, its
//! applications and its nodes. Registered here, it connects by itself
//! ([`crate::uplink`]), says what it runs, and is given orders. This server
//! gone, it goes on; cut off, it queues what it has to say.
//!
//! - **Registered** in a region ([`Registry::register_cluster`]): a
//!   certificate and a key of its own, given once in a
//!   [`ClusterEnrollment`]; they are not those of a node.
//! - **Followed**: not heard from for the heartbeat timeout, it is lost, and
//!   its region with it when nothing else answers there.
//! - **Asked** ([`Registry::order`]): an order waits in the database until
//!   the region answered it, or until its end. Sent again after a cut, it is
//!   done there once.
//! - **Heard**: its events are kept here once each; its alerts are told here
//!   too.
//! - **Renewed**: its certificate is replaced over the connection before it
//!   ends.
//! - **Removed** ([`Registry::remove_cluster`]): cut at once, its
//!   certificates revoked. It goes on alone.

use std::collections::VecDeque;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_agent_protocol::region::{
    self, Answer, AuditMark, Ending, MAX_APPS, Order, RegionEvent, RegionMessage, Report, VERSIONS,
    Work,
};
use hostrix_agent_protocol::tls::Identity;
use hostrix_agent_protocol::{HELLO, Receiver, Sender, frame, negotiate, tls};
use hostrix_contracts::cloud::{
    Change, LOCAL_REGION, NewResource, Operation, ResourceId, ResourceKind, ResourceState,
    ResourceStore as _,
};
use hostrix_contracts::events::{Event, EventKind, Severity};
use hostrix_contracts::prelude::{ErrorKind, HostrixError, HostrixResult};
use hostrix_core::id::{EventId, TaskId, UserId};
use hostrix_database::models::{ClusterOrder, ClusterRecord};
use hostrix_database::stores::clusters::WAITING;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::{CONTROL, Registry, hex, key_from_hex, uplink};

/// How long an order may wait for its region.
pub const MAX_VALID: Duration = Duration::from_secs(7 * 24 * 3600);

/// How long it waits when nothing is said.
pub const VALID: Duration = Duration::from_secs(24 * 3600);

/// An order given and not answered for this long is given again.
const ASK_AGAIN: chrono::Duration = chrono::Duration::seconds(60);

/// A certificate is replaced when it ends within this.
pub(crate) const RENEW_BEFORE: chrono::Duration = chrono::Duration::days(30);

/// How many of the alerts told for the regions are remembered.
const TOLD_KEPT: usize = 1000;

/// What a cluster is given to join: the only copy.
#[derive(Clone, Serialize, Deserialize)]
pub struct ClusterEnrollment {
    /// Its name.
    pub cluster: String,
    /// Its region.
    pub region: String,
    /// The certificate of the authority of the global Control Plane.
    pub ca_pem: String,
    /// Its certificate.
    pub cert_pem: String,
    /// Its private key.
    pub key_pem: String,
    /// The key of its messages, in hexadecimal.
    pub protocol_key: String,
}

impl ClusterEnrollment {
    /// The key of its messages.
    pub fn protocol_key(&self) -> HostrixResult<[u8; 32]> {
        key_from_hex(&self.protocol_key)
    }

    /// Its certificate and key, for the channel.
    pub fn identity(&self) -> Identity {
        Identity {
            name: tls::cluster_name(&self.cluster),
            cert_pem: self.cert_pem.clone(),
            key_pem: self.key_pem.clone(),
            serial: 0,
        }
    }
}

impl std::fmt::Debug for ClusterEnrollment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterEnrollment")
            .field("cluster", &self.cluster)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// What the registry keeps of the clusters in memory.
#[derive(Debug, Default)]
pub(crate) struct Clusters {
    /// The connection of each: a word on it, and the orders that wait are
    /// given; dropped, it is cut.
    links: std::sync::Mutex<std::collections::HashMap<String, mpsc::Sender<()>>>,
    /// The alerts told here for a region.
    told: std::sync::Mutex<VecDeque<EventId>>,
    /// Those whose audit log is not taken, told already.
    broken_audits: std::sync::Mutex<std::collections::BTreeSet<String>>,
}

/// `text` without its control characters, at most `most` characters: a
/// region writes it, people read it.
fn tidy(text: &str, most: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(most)
        .collect()
}

fn tidy_report(mut report: Report) -> Report {
    report.apps.truncate(MAX_APPS);
    for app in &mut report.apps {
        app.name = tidy(&app.name, 64);
        app.environment = tidy(&app.environment, 64);
        app.commit = app.commit.as_deref().map(|c| tidy(c, 64));
    }
    report.nodes.truncate(MAX_APPS);
    for node in &mut report.nodes {
        node.name = tidy(&node.name, 64);
        node.state = tidy(&node.state, 20);
    }
    report
}

/// The state kept of an order that ended so.
fn state_of(ending: Ending) -> &'static str {
    match ending {
        Ending::Done => "done",
        Ending::Conflict => "conflict",
        Ending::Expired => "expired",
        Ending::Failed | Ending::Unknown => "failed",
    }
}

/// What a person asks of a cluster.
#[derive(Debug, Clone)]
pub struct Asked {
    /// What to do.
    pub work: Work,
    /// The commit that has to serve there still. `None`: the one it said
    /// last, for a deployment.
    pub expect: Option<String>,
    /// How long the order may wait.
    pub valid: Duration,
    /// Asked twice with the same key, it is one order.
    pub key: Option<String>,
    /// Who asks.
    pub by: Option<UserId>,
}

impl Registry {
    fn cluster_key(&self, name: &str) -> [u8; 32] {
        self.derived(b"hostrix region protocol key\n", name)
    }

    fn cluster_links(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, mpsc::Sender<()>>> {
        self.clusters
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the cluster `name` is connected now.
    pub fn cluster_connected(&self, name: &str) -> bool {
        self.cluster_links()
            .get(name)
            .is_some_and(|link| !link.is_closed())
    }

    /// Whether the event `id` was told here for a region: a server that has
    /// regions and is one never says back what it heard.
    pub fn told_for_a_region(&self, id: EventId) -> bool {
        self.clusters
            .told
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&id)
    }

    /// Registers the cluster `name` in `region`: what it needs to join,
    /// given once.
    pub async fn register_cluster(
        &self,
        name: &str,
        region: &str,
        by: Option<UserId>,
    ) -> HostrixResult<ClusterEnrollment> {
        if region == LOCAL_REGION {
            return Err(HostrixError::invalid(format!(
                "`{LOCAL_REGION}` is the region of this server: a cluster is in another"
            )));
        }
        let regions = self.regions().await?;
        let parent = regions
            .iter()
            .find(|r| r.name == region)
            .ok_or_else(|| HostrixError::not_found("region", region))?;
        if self.stores.clusters().get(name).await.is_ok() {
            return Err(HostrixError::Conflict(format!(
                "the cluster {name} is already registered: remove it first"
            )));
        }
        let identity = self.ca.issue_cluster(name)?;
        let new = NewResource {
            state: ResourceState::Pending,
            ..NewResource::new(ResourceKind::Cluster, name).inside(parent.id)
        };
        let resources = self.stores.resources();
        let made = Operation::create(format!("once:{}", TaskId::new()), new).by(by);
        let id = resources.apply(&made).await?.resource.id;
        let clusters = self.stores.clusters();
        if let Err(error) = clusters.register(name, region, id.to_string(), by).await {
            self.forget_resource(id, by).await?;
            return Err(error);
        }
        tracing::info!(cluster = %name, region, serial = identity.serial, "cluster registered");
        Ok(ClusterEnrollment {
            cluster: name.to_owned(),
            region: region.to_owned(),
            ca_pem: self.ca.cert_pem(),
            cert_pem: identity.cert_pem,
            key_pem: identity.key_pem,
            protocol_key: hex(&self.cluster_key(name)),
        })
    }

    async fn forget_resource(&self, id: ResourceId, by: Option<UserId>) -> HostrixResult<()> {
        let remove = Change::Remove { id, expect: None };
        let operation = Operation::new(format!("once:{}", TaskId::new()), remove).by(by);
        match self.stores.resources().apply(&operation).await {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Removes the cluster `name`: cut now, refused from now on. What it
    /// runs goes on, and is no longer seen here.
    pub async fn remove_cluster(&self, name: &str, by: Option<UserId>) -> HostrixResult<()> {
        let cluster = self.stores.clusters().get(name).await?;
        self.ca.revoke_cluster(name)?;
        self.stores.clusters().delete(name).await?;
        self.cluster_links().remove(name);
        if let Ok(id) = cluster.resource.parse() {
            self.forget_resource(id, by).await?;
        }
        tracing::info!(cluster = %name, "cluster removed");
        self.follow_regions().await
    }

    /// Asks something of the cluster `name`: given now when it is connected,
    /// when it comes back otherwise. The order, and whether it had been asked
    /// already.
    pub async fn order(&self, name: &str, asked: Asked) -> HostrixResult<(ClusterOrder, bool)> {
        if asked.valid < Duration::from_secs(60) || asked.valid > MAX_VALID {
            return Err(HostrixError::invalid(
                "an order waits from 1 minute to 7 days",
            ));
        }
        uplink::check(&asked.work)?;
        let cluster = self.stores.clusters().get(name).await?;
        if cluster.reported_at.is_some() && !cluster.orders {
            return Err(HostrixError::Conflict(format!(
                "{name} takes no orders: its administrators decided so"
            )));
        }
        let report: Report = serde_json::from_str(&cluster.report).unwrap_or_default();
        let app = asked.work.app();
        let whole = cluster.reported_at.is_some() && report.total == report.apps.len();
        if whole && !report.apps.iter().any(|a| a.name == app) {
            return Err(HostrixError::not_found("application", app));
        }
        let expect = match &asked.work {
            Work::Deploy {
                app, environment, ..
            } => asked
                .expect
                .or_else(|| report.commit(app, environment).map(str::to_owned)),
            _ => asked.expect,
        };
        let id = TaskId::new().to_string();
        let now = self.clock.now();
        let order = ClusterOrder {
            cluster: name.to_owned(),
            key: format!("{name}/{}", asked.key.as_deref().unwrap_or(&id)),
            work: serde_json::to_string(&asked.work)
                .map_err(|e| HostrixError::other(e.to_string()))?,
            expect,
            state: WAITING.to_owned(),
            said: None,
            asked_by: asked.by,
            asked_at: now,
            until: now + chrono::Duration::from_std(asked.valid).unwrap_or(ASK_AGAIN),
            sent_at: None,
            ended_at: None,
            id,
        };
        let kept = self.stores.clusters().ask(order).await?;
        if let Some(link) = self.cluster_links().get(name) {
            // Full: it was told already.
            let _ = link.try_send(());
        }
        Ok(kept)
    }

    /// Cancels an order not given to its cluster yet.
    pub async fn cancel_order(&self, name: &str, id: &str) -> HostrixResult<ClusterOrder> {
        let now = self.clock.now();
        let cancel = move |order: &mut ClusterOrder| {
            let free = order.state == WAITING && order.sent_at.is_none();
            if free {
                order.state = "cancelled".to_owned();
                order.ended_at = Some(now);
            }
            free
        };
        match self
            .stores
            .clusters()
            .change_order(name, id, cancel)
            .await?
        {
            (order, true) => Ok(order),
            (order, false) if order.state == WAITING => Err(HostrixError::Conflict(format!(
                "{name} has this order already"
            ))),
            (order, false) => Err(HostrixError::Conflict(format!(
                "this order ended: {}",
                order.state
            ))),
        }
    }

    /// Moves the resource of `cluster` with what becomes of it; a change made
    /// by a person just now wins.
    async fn cluster_is(&self, cluster: &ClusterRecord, state: ResourceState) {
        let resources = self.stores.resources();
        let moved = async {
            let id: ResourceId = cluster.resource.parse()?;
            let found = resources.get(id).await?;
            if found.state == state || !found.state.may_become(state) {
                return Ok(());
            }
            let change = Change::Move {
                id,
                expect: Some(found.version),
                to: state,
            };
            let key = format!("health:{}", TaskId::new());
            resources.apply(&Operation::new(key, change)).await?;
            Ok::<(), HostrixError>(())
        };
        if let Err(error) = moved.await {
            tracing::warn!(cluster = %cluster.name, %error, "the state of the cluster is not kept");
        }
    }

    /// Marks lost the clusters not heard from since `limit`, and ends the
    /// orders that waited too long.
    pub(crate) async fn sweep_clusters(&self, limit: DateTime<Utc>) -> HostrixResult<()> {
        let clusters = self.stores.clusters();
        for cluster in clusters.list().await? {
            let heard = cluster
                .last_seen_at
                .map_or(self.opened.0, |at| at.max(self.opened.0));
            if cluster.state != "online" || heard >= limit {
                continue;
            }
            // Heard from while this was decided: it is not lost.
            let read = cluster.last_seen_at;
            let lost = clusters
                .change(&cluster.name, move |c| {
                    if c.last_seen_at == read {
                        c.state = "lost".to_owned();
                    }
                })
                .await?;
            if lost.state == "lost" {
                tracing::warn!(cluster = %lost.name, region = %lost.region, "cluster lost");
                self.cluster_is(&lost, ResourceState::Unreachable).await;
            }
        }
        clusters.expire(self.clock.now()).await?;
        Ok(())
    }

    /// Talks with the cluster `name` (proved by its channel) on `stream`,
    /// until one of the two leaves.
    pub async fn serve_cluster<S>(&self, name: &str, stream: S) -> HostrixResult<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut reader, writer) = tokio::io::split(stream);
        let key = self.cluster_key(name);
        let mut receiver = Receiver::new(key, name);
        let mut out = Out {
            registry: self,
            sender: Sender::new(key, CONTROL, HELLO)?,
            writer,
        };
        let first = tokio::time::timeout(self.timeout, frame::read(&mut reader));
        let first = first.await.map_err(|_| silent(name))??;
        let Some(first) = first else { return Ok(()) };
        tls::bound(&first, name)?;
        let hello = region::open(&mut receiver, &first, self.now_ms())?;
        let RegionMessage::Hello {
            versions,
            software,
            orders,
        } = hello
        else {
            return Err(HostrixError::Unauthenticated(format!(
                "{name} spoke before its hello"
            )));
        };
        let Some(version) = negotiate(VERSIONS, &versions) else {
            let reason = format!(
                "no version of the protocol between regions in common: {versions:?} there, {VERSIONS:?} here"
            );
            return out.say(&RegionMessage::Refused { reason }).await;
        };
        // Removed since its certificate was accepted.
        let Ok(known) = self.stores.clusters().get(name).await else {
            let reason = format!("{name} is not registered");
            return out.say(&RegionMessage::Refused { reason }).await;
        };
        let now = self.clock.now();
        let cluster = self
            .stores
            .clusters()
            .change(name, move |c| {
                c.state = "online".to_owned();
                c.software = Some(tidy(&software, 40));
                c.protocol = Some(i64::from(version));
                c.orders = orders;
                c.last_seen_at = Some(now);
            })
            .await?;
        if known.state != "online" {
            tracing::info!(cluster = %name, region = %cluster.region, was = %known.state, "cluster connected");
        }
        self.cluster_is(&cluster, ResourceState::Active).await;
        out.sender.speak(version);
        let collected = self.stores.collected().of(name).await?;
        let welcome = RegionMessage::Welcome {
            version,
            upto: u64::try_from(cluster.events_upto).unwrap_or(0),
            fence: self.fence,
            audit: collected.map(|known| AuditMark {
                seq: known.seq,
                hash: known.hash,
            }),
        };
        out.say(&welcome).await?;
        let proved = tls::cluster_name(name);
        let takes = version >= region::TAKES_AUTHORITIES;
        // One too old for the authorities is given its certificate alone.
        let ends = || {
            self.ca
                .ends_within(&proved, self.renew_before.num_seconds())
        };
        if !takes && ends() {
            let next = self.ca.renew(&proved, true)?;
            tracing::info!(cluster = %name, serial = next.serial, "certificate renewed");
            let certificate = RegionMessage::Certificate {
                cert_pem: next.cert_pem,
                key_pem: next.key_pem,
                ca_pem: None,
            };
            out.say(&certificate).await?;
        }
        let mut given = None;
        let mut turned = self.turned.subscribe();
        let mut care = tokio::time::interval(crate::authority::CARE_EVERY);

        let (link, mut told) = mpsc::channel(1);
        // The one it had before ends: its sender goes.
        self.cluster_links().insert(name.to_owned(), link.clone());
        let mine = link.downgrade();
        drop(link);
        let (heard_tx, mut heard) = mpsc::channel(64);
        let _reading = crate::agent::AbortOnDrop(tokio::spawn(async move {
            loop {
                let next = frame::read(&mut reader).await;
                let stop = !matches!(next, Ok(Some(_)));
                if heard_tx.send(next).await.is_err() || stop {
                    break;
                }
            }
        }));
        let ended = async {
            // Those given on a connection since cut are given again.
            out.orders(name, orders, true).await?;
            let mut alive = tokio::time::Instant::now() + self.timeout;
            loop {
                let envelope = tokio::select! {
                    word = told.recv() => match word {
                        Some(()) => {
                            out.orders(name, orders, false).await?;
                            continue;
                        }
                        None => {
                            let reason = "another connection took the place of this one, or this cluster was removed".to_owned();
                            return out.say(&RegionMessage::Refused { reason }).await;
                        }
                    },
                    next = heard.recv() => match next {
                        Some(Ok(Some(envelope))) => envelope,
                        Some(Err(error)) => return Err(error),
                        Some(Ok(None)) | None => return Ok(()),
                    },
                    () = crate::authority::due(&mut care, &mut turned), if takes => {
                        if let Some(next) = self.next_identity(&proved)? {
                            given = Some(next.serial);
                            let certificate = RegionMessage::Certificate {
                                cert_pem: next.cert_pem,
                                key_pem: next.key_pem,
                                ca_pem: Some(self.ca.cert_pem()),
                            };
                            out.say(&certificate).await?;
                        }
                        continue;
                    }
                    () = tokio::time::sleep_until(alive) => return Err(silent(name)),
                };
                alive = tokio::time::Instant::now() + self.timeout;
                tls::bound(&envelope, name)?;
                match region::open(&mut receiver, &envelope, self.now_ms())? {
                    RegionMessage::Heartbeat { capacity } => {
                        let now = self.clock.now();
                        let capacity = serde_json::to_string(&capacity)
                            .map_err(|e| HostrixError::other(e.to_string()))?;
                        let clusters = self.stores.clusters();
                        let cluster = clusters.change(name, move |c| {
                            c.state = "online".to_owned();
                            c.capacity.clone_from(&capacity);
                            c.last_seen_at = Some(now);
                        });
                        let cluster = cluster.await?;
                        // Lost while its messages waited here.
                        self.cluster_is(&cluster, ResourceState::Active).await;
                        let upto = u64::try_from(cluster.events_upto).unwrap_or(0);
                        out.say(&RegionMessage::Ack { upto }).await?;
                        out.orders(name, orders, false).await?;
                    }
                    RegionMessage::Report { report } => {
                        let now = self.clock.now();
                        let report = serde_json::to_string(&tidy_report(report))
                            .map_err(|e| HostrixError::other(e.to_string()))?;
                        let clusters = self.stores.clusters();
                        let said = clusters.change(name, move |c| {
                            c.report.clone_from(&report);
                            c.reported_at = Some(now);
                        });
                        said.await?;
                    }
                    RegionMessage::Events { events } => {
                        let upto = self.heard_from(name, events).await?;
                        out.say(&RegionMessage::Ack { upto }).await?;
                    }
                    RegionMessage::Answered { id, answer } => {
                        self.answered(name, &id, answer).await?;
                    }
                    RegionMessage::Audit { entries, restarted } => {
                        if let Some(mark) = self.collect(name, entries, restarted).await? {
                            out.say(&RegionMessage::AuditKept { mark }).await?;
                        }
                    }
                    RegionMessage::Kept => {
                        if let Some(serial) = given.take() {
                            self.took(&proved, serial).await?;
                        }
                    }
                    _ => {}
                }
            }
        }
        .await;
        // The link of this connection goes with it; not that of a newer one.
        let mut links = self.cluster_links();
        if let (Some(mine), Some(link)) = (mine.upgrade(), links.get(name))
            && link.same_channel(&mine)
        {
            links.remove(name);
        }
        ended
    }

    /// Keeps the events of a region, and tells its alerts here.
    async fn heard_from(&self, name: &str, events: Vec<RegionEvent>) -> HostrixResult<u64> {
        let events: Vec<(u64, serde_json::Value)> =
            events.into_iter().map(|e| (e.seq, e.event)).collect();
        let (new, upto) = self.stores.clusters().take_events(name, &events).await?;
        for event in new {
            let Ok(event) = serde_json::from_value::<Event>(event) else {
                continue;
            };
            let EventKind::Alert { severity, message } = event.kind else {
                continue;
            };
            let late = self.clock.now() - event.at > chrono::Duration::minutes(5);
            let when = if late {
                format!(" ({})", event.at.format("%Y-%m-%d %H:%M UTC"))
            } else {
                String::new()
            };
            self.tell(severity, format!("{name}: {}{when}", tidy(&message, 1000)));
        }
        Ok(upto)
    }

    /// Keeps what a region gives of its audit log: how far it is now. `None`
    /// when it is not one: it is told, once until it is again, and the region
    /// gives nothing more on this connection.
    async fn collect(
        &self,
        name: &str,
        entries: Vec<serde_json::Value>,
        restarted: bool,
    ) -> HostrixResult<Option<AuditMark>> {
        let store = self.stores.collected();
        let read: Result<Vec<_>, _> = entries.into_iter().map(serde_json::from_value).collect();
        let taken = match read {
            Ok(entries) => {
                let before = store.of(name).await?;
                let taken = store.take(name, entries, restarted).await;
                if let (true, Ok(_), Some(before)) = (restarted, &taken, before) {
                    let why = format!(
                        "{name}: its audit log no longer goes on from entry {} collected on {}: a \
                         backup was restored there, or its log was replaced. What was collected \
                         stays, its new log is collected apart",
                        before.seq,
                        before.at.format("%Y-%m-%d %H:%M UTC")
                    );
                    self.tell(Severity::Critical, why);
                }
                taken
            }
            Err(error) => Err(HostrixError::Conflict(format!(
                "an entry of the audit log of {name} cannot be read: {error}"
            ))),
        };
        let broken = self.clusters.broken_audits.lock();
        let mut broken = broken.unwrap_or_else(std::sync::PoisonError::into_inner);
        match taken {
            Ok(head) => {
                broken.remove(name);
                let (seq, hash) = (head.seq, head.hash);
                Ok(Some(AuditMark { seq, hash }))
            }
            Err(HostrixError::Conflict(why)) => {
                if broken.insert(name.to_owned()) {
                    self.tell(Severity::Critical, why);
                }
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Tells an alert about a region.
    fn tell(&self, severity: Severity, message: String) {
        let alert = Event::new(
            self.clock.as_ref(),
            None,
            EventKind::Alert { severity, message },
        );
        {
            let told = self.clusters.told.lock();
            let mut told = told.unwrap_or_else(std::sync::PoisonError::into_inner);
            told.push_back(alert.id);
            if told.len() > TOLD_KEPT {
                told.pop_front();
            }
        }
        self.events.publish(alert);
    }

    /// The cluster `name` answered the order `id`.
    async fn answered(&self, name: &str, id: &str, answer: Answer) -> HostrixResult<()> {
        let now = self.clock.now();
        let state = state_of(answer.ending);
        let said = tidy(&answer.said, 500);
        let why = said.clone();
        let end = move |order: &mut ClusterOrder| {
            // Done there before its end, said after it.
            let open = order.state == WAITING || (order.state == "expired" && order.said.is_none());
            if open {
                order.state = state.to_owned();
                order.said = Some(said.clone());
                order.ended_at = Some(now);
            }
            open
        };
        let (order, ended) = match self.stores.clusters().change_order(name, id, end).await {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        if ended && answer.ending != Ending::Done {
            tracing::warn!(cluster = %name, order = %order.id, state, said = %why, "order not done");
            self.tell(
                Severity::Warning,
                format!("{name}: an order was not done ({state}): {why}"),
            );
        }
        Ok(())
    }
}

fn silent(name: &str) -> HostrixError {
    HostrixError::Timeout(format!("{name} says nothing any more"))
}

/// What is said to a cluster.
struct Out<'a, W> {
    registry: &'a Registry,
    sender: Sender,
    writer: W,
}

impl<W: AsyncWrite + Unpin> Out<'_, W> {
    async fn say(&mut self, message: &RegionMessage) -> HostrixResult<()> {
        let envelope = region::seal(&mut self.sender, message, self.registry.now_ms())?;
        let write = frame::write(&mut self.writer, &envelope);
        tokio::time::timeout(self.registry.timeout, write)
            .await
            .map_err(|_| HostrixError::Timeout("a cluster takes nothing any more".into()))?
    }

    /// Gives the cluster `name` the orders that wait for it: those never
    /// given, and those it did not answer for a while, or all of them when
    /// it just came back.
    async fn orders(&mut self, name: &str, takes: bool, back: bool) -> HostrixResult<()> {
        if !takes {
            return Ok(());
        }
        let clusters = self.registry.stores.clusters();
        let now = self.registry.clock.now();
        for order in clusters.waiting(name).await? {
            let due = back || order.sent_at.is_none_or(|at| now - at >= ASK_AGAIN);
            if !due || order.until < now {
                continue;
            }
            let work: Work = serde_json::from_str(&order.work)
                .map_err(|e| HostrixError::other(format!("reading an order: {e}")))?;
            // Said to be given first: cancelled in between, it is not.
            let give = move |order: &mut ClusterOrder| {
                let waits = order.state == WAITING;
                if waits {
                    order.sent_at = Some(now);
                }
                waits
            };
            if !clusters.change_order(name, &order.id, give).await?.1 {
                continue;
            }
            let order = Order {
                id: order.id,
                work,
                expect: order.expect,
                until: order.until,
            };
            self.say(&RegionMessage::Order { order }).await?;
        }
        Ok(())
    }
}
