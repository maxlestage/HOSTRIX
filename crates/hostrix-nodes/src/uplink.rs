//! The link of a region with the global Control Plane, on the side of the
//! region.
//!
//! This server connects by itself, with the [`ClusterEnrollment`] it was
//! given. Nothing it runs depends on that link:
//!
//! - **Alone**: cut off, the applications, their deployments and their
//!   repairs go on. What happens is queued on the disk ([`Journal`]), at
//!   most [`crate::journal::MAX_QUEUED`] events, across restarts too.
//! - **Resynchronized**: connected again, it says what it runs now, then what
//!   happened, until each event is acknowledged; it is given the orders that
//!   waited.
//! - **Orders**: done once each, never twice: an order is written on the
//!   disk before it is begun, and one interrupted by a stop is said to be so
//!   rather than begun again. One past its end is not done, nor a deployment
//!   decided when another commit served ([`Order::expect`]): the region keeps
//!   what was decided there meanwhile.
//! - **Refused by choice**: with `orders = false`, this server only says how
//!   it is.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_agent_protocol::region::{
    self, Answer, AuditMark, EVENTS_PART, Ending, MAX_APPS, Order, RegionEvent, RegionMessage,
    RegionNode, Report, RunningApp, TAKES_AUDIT, VERSIONS, Work,
};
use hostrix_agent_protocol::{Capacity, HELLO, Receiver, Sender, frame, tls};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::SharedClock;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{App, Environment, Release};
use hostrix_database::stores::Stores;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, mpsc};

use crate::CONTROL;
use crate::agent::{CapacityProbe, Ended};
use crate::clusters::ClusterEnrollment;
use crate::controls::Controls;
use crate::identity::Credentials;
use crate::journal::{self, Journal};

/// The events said to the global Control Plane: what becomes of the
/// applications and of the machines. Never the lines of a build or of an
/// application.
pub const SAID: &[&str] = &[
    "alert",
    "app_created",
    "app_deleted",
    "deployment_failed",
    "deployment_succeeded",
    "environment_deleted",
    "incident_changed",
    "node_changed",
    "region_changed",
    "repair_changed",
    "rollback_requested",
];

/// The largest event said, in bytes.
const MAX_EVENT: usize = 64 * 1024;

/// How long before another try, at most.
const RECONNECT_MAX: Duration = Duration::from_secs(30);

/// How long before another try, once refused.
const REFUSED_WAIT: Duration = Duration::from_secs(300);

/// How long a connection has to be made, and welcomed.
const CONNECT_WITHIN: Duration = Duration::from_secs(20);

/// What a region runs is said again after this many heartbeats, changed or
/// not.
const REPORT_EVERY: u32 = 6;

/// What a region says of itself, and how it does what it is asked.
#[async_trait]
pub trait RegionWork: Send + Sync {
    /// What it runs now.
    async fn report(&self) -> HostrixResult<Report>;

    /// What its server has free.
    fn capacity(&self) -> Capacity;

    /// Does what `order` asks, or says why not.
    async fn obey(&self, order: &Order) -> Answer;

    /// Its audit log after `mark`, a part of it, and whether it starts again;
    /// `None`: nothing to say, or it is not to be given.
    async fn audit(
        &self,
        _mark: Option<&AuditMark>,
    ) -> HostrixResult<Option<(Vec<serde_json::Value>, bool)>> {
        Ok(None)
    }
}

/// How the link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// Connected and welcomed.
    Connected,
    /// Cut off: this server goes on, and tries again.
    Alone,
    /// The global Control Plane does not want it.
    Refused,
}

/// The link, for people.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    /// The name of this server there.
    pub cluster: String,
    /// Its region.
    pub region: String,
    /// Where the global Control Plane is.
    pub control: String,
    /// How the link is.
    pub state: LinkState,
    /// Since when.
    pub since: DateTime<Utc>,
    /// Why it is not connected.
    pub why: Option<String>,
    /// How many events wait to be said.
    pub waiting: usize,
    /// Whether this server takes orders.
    pub orders: bool,
}

/// An order begun here.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Begun {
    /// What became of it; `None`: begun, its end not known.
    answer: Option<Answer>,
    /// Its end: forgotten a day later.
    until: DateTime<Utc>,
}

/// The link of this server with the global Control Plane.
pub struct Uplink {
    enrollment: ClusterEnrollment,
    key: [u8; 32],
    control: Controls,
    credentials: Credentials,
    dir: PathBuf,
    journal: Journal,
    orders: Option<Mutex<BTreeMap<String, Begun>>>,
    work: Arc<dyn RegionWork>,
    clock: SharedClock,
    heartbeat: Duration,
    software: String,
    changed: Notify,
    status: Mutex<(LinkState, DateTime<Utc>, Option<String>)>,
}

impl std::fmt::Debug for Uplink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Uplink")
            .field("cluster", &self.enrollment.cluster)
            .field("control", &self.control)
            .finish_non_exhaustive()
    }
}

/// What is chosen about a link.
#[derive(Debug, Clone)]
pub struct UplinkOptions {
    /// Where the global Control Plane is (`cloud.example.com:7443`); several,
    /// separated by commas, when it is on several servers.
    pub control: String,
    /// Whether this server takes orders.
    pub orders: bool,
    /// Between two heartbeats.
    pub heartbeat: Duration,
    /// The version of this server.
    pub software: String,
}

impl Uplink {
    /// The link of `enrollment`, what waits kept in `dir`.
    pub fn open(
        dir: &Path,
        enrollment: ClusterEnrollment,
        options: UplinkOptions,
        work: Arc<dyn RegionWork>,
        clock: SharedClock,
    ) -> HostrixResult<Self> {
        let journal = Journal::open(dir)?;
        let begun = journal::read(&dir.join("orders.json"))?;
        Ok(Uplink {
            key: enrollment.protocol_key()?,
            credentials: Credentials::open(dir, enrollment.identity(), &enrollment.ca_pem)?,
            enrollment,
            control: Controls::parse(&options.control)?,
            dir: dir.to_owned(),
            journal,
            orders: options.orders.then(|| Mutex::new(begun)),
            work,
            heartbeat: options.heartbeat,
            software: options.software,
            changed: Notify::new(),
            status: Mutex::new((LinkState::Alone, clock.now(), None)),
            clock,
        })
    }

    /// How the link is.
    pub fn status(&self) -> Status {
        let (state, since, why) = self
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Status {
            cluster: self.enrollment.cluster.clone(),
            region: self.enrollment.region.clone(),
            control: self.control.current().to_owned(),
            state,
            since,
            why,
            waiting: self.journal.waiting(),
            orders: self.orders.is_some(),
        }
    }

    fn is(&self, state: LinkState, why: Option<String>) {
        let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        if status.0 != state {
            status.0 = state;
            status.1 = self.clock.now();
        }
        status.2 = why;
    }

    /// Queues `event` for the global Control Plane, when it is one said to it
    /// ([`SAID`]).
    pub fn queue(&self, event: &Event) {
        if !SAID.contains(&event.kind.name()) {
            return;
        }
        let small = serde_json::to_vec(event).is_ok_and(|bytes| bytes.len() <= MAX_EVENT);
        if !small {
            tracing::warn!(kind = event.kind.name(), "an event too large is not said");
            return;
        }
        self.journal.publish(event.clone());
        self.changed.notify_one();
    }

    /// Stays connected until `stop`, whatever happens to the link.
    pub async fn follow(&self, mut stop: tokio::sync::watch::Receiver<bool>) {
        let going = async {
            let mut wait = Duration::from_secs(1);
            loop {
                let ended = self.connect().await;
                // Only one of the servers listens: the next one, at once.
                let was_there = self.status().state == LinkState::Connected;
                let every = self.control.advance();
                if !every && !was_there && ended.is_err() {
                    continue;
                }
                // It worked for a while: tried again soon.
                let was = self.status().state;
                if was == LinkState::Connected {
                    wait = Duration::from_secs(1);
                }
                match ended {
                    Ok(Ended::Refused(reason)) => {
                        tracing::error!(control = %self.control, %reason, "refused by the global Control Plane: this server goes on alone");
                        self.is(LinkState::Refused, Some(reason));
                        tokio::time::sleep(REFUSED_WAIT).await;
                        continue;
                    }
                    Ok(_) => {
                        tracing::warn!(control = %self.control, "cut off from the global Control Plane: this server goes on alone");
                        self.is(LinkState::Alone, None);
                    }
                    Err(error) => {
                        if was != LinkState::Alone || self.status().why.is_none() {
                            tracing::warn!(control = %self.control, %error, "no link with the global Control Plane: this server goes on alone");
                        }
                        self.is(LinkState::Alone, Some(error.to_string()));
                    }
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(RECONNECT_MAX);
            }
        };
        tokio::select! {
            () = going => {}
            _ = stop.wait_for(|s| *s) => {}
        }
    }

    /// Connects once, and talks until the connection ends.
    pub async fn connect(&self) -> HostrixResult<Ended> {
        let connector = tokio_rustls::TlsConnector::from(self.credentials.client()?);
        let connecting = async {
            let socket = tokio::net::TcpStream::connect(self.control.current()).await?;
            socket.set_nodelay(true)?;
            let stream = connector.connect(tls::control_server_name(), socket).await;
            stream.map_err(|e| HostrixError::Unavailable(format!("the handshake failed: {e}")))
        };
        let stream = tokio::time::timeout(CONNECT_WITHIN, connecting)
            .await
            .map_err(|_| HostrixError::Timeout(format!("{} does not answer", self.control)))??;
        match self.run(stream).await {
            // Removed, and not told when it was: it was speaking.
            Err(error) if tls::revoked(&error) => Ok(Ended::Refused(
                "the certificate of this server is revoked".into(),
            )),
            ended => ended,
        }
    }

    /// Talks with the global Control Plane on `stream`, until one of the two
    /// leaves.
    pub async fn run<S>(&self, stream: S) -> HostrixResult<Ended>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut reader, writer) = tokio::io::split(stream);
        let mut receiver = Receiver::new(self.key, CONTROL);
        let mut out = Out {
            uplink: self,
            sender: Sender::new(self.key, &self.enrollment.cluster, HELLO)?,
            writer,
            sent_upto: 0,
        };
        let hello = RegionMessage::Hello {
            versions: VERSIONS.to_vec(),
            software: self.software.clone(),
            orders: self.orders.is_some(),
        };
        if let Err(error) = out.say(&hello).await {
            // Why, when it was said before the connection was closed.
            return Err(match frame::read(&mut reader).await {
                Err(said) if tls::revoked(&said) => said,
                _ => error,
            });
        }
        let answer = tokio::time::timeout(CONNECT_WITHIN, frame::read(&mut reader));
        let answer = answer.await.map_err(|_| silent())??;
        let Some(answer) = answer else {
            return Ok(Ended::Closed);
        };
        let (mut mark, takes_audit);
        let upto = match region::open(&mut receiver, &answer, self.now_ms())? {
            RegionMessage::Welcome {
                version,
                upto,
                fence,
                audit,
            } => {
                self.journal.obey(fence)?;
                out.sender.speak(version);
                (mark, takes_audit) = (audit, version >= TAKES_AUDIT);
                upto
            }
            RegionMessage::Refused { reason } => return Ok(Ended::Refused(reason)),
            other => {
                return Err(HostrixError::Unauthenticated(format!(
                    "the global Control Plane answered the hello with {other:?}"
                )));
            }
        };
        tracing::info!(cluster = %self.enrollment.cluster, control = %self.control, "welcomed by the global Control Plane");
        self.is(LinkState::Connected, None);

        // Resynchronized: what runs here, then what happened while alone.
        self.journal.resume_after(upto)?;
        let lost = self.journal.take_lost()?;
        if lost > 0 {
            let alert = EventKind::Alert {
                severity: Severity::Warning,
                message: format!(
                    "{lost} events were lost while this region was alone (queue full)"
                ),
            };
            self.journal
                .push(Event::new(self.clock.as_ref(), None, alert))?;
        }
        let mut said = self.work.report().await?;
        out.report(&said).await?;
        out.flush().await?;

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
        let quiet = (self.heartbeat * 4).max(Duration::from_secs(20));
        let mut alive = tokio::time::Instant::now() + quiet;
        let mut tick = tokio::time::interval(self.heartbeat);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut beats = 0u32;
        // A part of the audit log at a time: the next once it is kept there.
        let mut awaiting = false;
        loop {
            if takes_audit && !awaiting {
                let part = self.work.audit(mark.as_ref()).await?;
                if let Some((entries, restarted)) = part {
                    let audit = RegionMessage::Audit { entries, restarted };
                    out.say(&audit).await?;
                    awaiting = true;
                }
            }
            let look = tokio::select! {
                _ = tick.tick() => {
                    let capacity = self.work.capacity();
                    out.say(&RegionMessage::Heartbeat { capacity }).await?;
                    beats = beats.wrapping_add(1);
                    beats.is_multiple_of(REPORT_EVERY)
                }
                () = self.changed.notified() => true,
                next = heard.recv() => {
                    let envelope = match next {
                        Some(Ok(Some(envelope))) => envelope,
                        Some(Err(error)) => return Err(error),
                        Some(Ok(None)) | None => return Ok(Ended::Closed),
                    };
                    alive = tokio::time::Instant::now() + quiet;
                    match region::open(&mut receiver, &envelope, self.now_ms())? {
                        RegionMessage::Ack { upto } => self.journal.ack(upto)?,
                        RegionMessage::Order { order } => {
                            let answer = self.take(&order).await?;
                            let id = order.id;
                            out.say(&RegionMessage::Answered { id, answer }).await?;
                        }
                        RegionMessage::Certificate { cert_pem, key_pem, ca_pem } => {
                            let answered = ca_pem.is_some();
                            match self.credentials.take(ca_pem, cert_pem, key_pem) {
                                Ok(()) if answered => out.say(&RegionMessage::Kept).await?,
                                Ok(()) => {}
                                Err(error) => {
                                    tracing::error!(%error, "the next certificate of this server is not kept");
                                }
                            }
                        }
                        RegionMessage::AuditKept { mark: kept } => {
                            (mark, awaiting) = (Some(kept), false);
                        }
                        RegionMessage::Refused { reason } => return Ok(Ended::Refused(reason)),
                        _ => {}
                    }
                    false
                }
                () = tokio::time::sleep_until(alive) => return Err(silent()),
            };
            if look {
                let now = self.work.report().await?;
                if now != said {
                    out.report(&now).await?;
                    said = now;
                }
                out.flush().await?;
            }
        }
    }

    fn now_ms(&self) -> i64 {
        self.clock.now().timestamp_millis()
    }

    /// Does an order, once: what became of it.
    async fn take(&self, order: &Order) -> HostrixResult<Answer> {
        let Some(orders) = &self.orders else {
            return Ok(Answer::new(
                Ending::Failed,
                "this server takes no orders (`[region] orders`)",
            ));
        };
        let now = self.clock.now();
        let file = self.dir.join("orders.json");
        {
            let mut begun = orders.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(known) = begun.get(&order.id) {
                return Ok(known.answer.clone().unwrap_or_else(|| {
                    Answer::new(
                        Ending::Failed,
                        "this server stopped while it began this order: look there whether it was done, then ask again",
                    )
                }));
            }
            if now > order.until {
                return Ok(Answer::new(
                    Ending::Expired,
                    format!("it came after its end ({})", order.until),
                ));
            }
            begun.retain(|_, b| now - b.until < chrono::Duration::days(1));
            let taken = Begun {
                answer: None,
                until: order.until,
            };
            begun.insert(order.id.clone(), taken);
            // On the disk before it is begun: never twice.
            journal::write(&file, &*begun)?;
        }
        let answer = self.work.obey(order).await;
        tracing::info!(order = %order.id, work = ?order.work, ending = ?answer.ending, said = %answer.said, "order of the global Control Plane");
        let mut begun = orders.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(taken) = begun.get_mut(&order.id) {
            taken.answer = Some(answer.clone());
        }
        journal::write(&file, &*begun)?;
        Ok(answer)
    }
}

fn silent() -> HostrixError {
    HostrixError::Timeout("the global Control Plane says nothing any more".into())
}

/// What is said to the global Control Plane.
struct Out<'a, W> {
    uplink: &'a Uplink,
    sender: Sender,
    writer: W,
    sent_upto: u64,
}

impl<W: AsyncWrite + Unpin> Out<'_, W> {
    async fn say(&mut self, message: &RegionMessage) -> HostrixResult<()> {
        let envelope = region::seal(&mut self.sender, message, self.uplink.now_ms())?;
        let write = frame::write(&mut self.writer, &envelope);
        tokio::time::timeout(CONNECT_WITHIN, write)
            .await
            .map_err(|_| silent())?
    }

    async fn report(&mut self, report: &Report) -> HostrixResult<()> {
        let report = report.clone();
        self.say(&RegionMessage::Report { report }).await
    }

    /// Says the events not said on this connection yet.
    async fn flush(&mut self) -> HostrixResult<()> {
        loop {
            let mut events = Vec::new();
            let mut size = 0;
            for queued in self.uplink.journal.pending(self.sent_upto, 500) {
                let event = serde_json::to_value(&queued.event)
                    .map_err(|e| HostrixError::other(e.to_string()))?;
                size += event.to_string().len();
                if size > EVENTS_PART && !events.is_empty() {
                    break;
                }
                let seq = queued.seq;
                events.push(RegionEvent { seq, event });
            }
            let Some(last) = events.last() else {
                return Ok(());
            };
            self.sent_upto = last.seq;
            self.say(&RegionMessage::Events { events }).await?;
        }
    }
}

/// Checks that `work` can be asked at all.
pub fn check(work: &Work) -> HostrixResult<()> {
    match work {
        Work::Deploy {
            commit: Some(commit),
            ..
        } if !(commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit())) => {
            Err(HostrixError::invalid(format!(
                "{commit:?} is not a commit hash (40 hexadecimal digits)"
            )))
        }
        Work::Scale { instances: 0, .. } => Err(HostrixError::invalid("at least one instance")),
        _ => Ok(()),
    }
}

/// This server, as a region: what its database says, and what is asked of
/// its deployer through its events, as a person asks it.
pub struct ThisRegion {
    /// Its database.
    pub stores: Stores,
    /// Where what is asked goes.
    pub events: Arc<dyn EventSink>,
    /// What its server has free.
    pub capacity: Arc<dyn CapacityProbe>,
    /// Whether its audit log is given to the global Control Plane.
    pub audit: bool,
}

/// The most entries of the audit log looked at for one message, and the most
/// bytes of it.
const AUDIT_PART: (u64, usize) = (500, 256 * 1024);

impl std::fmt::Debug for ThisRegion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThisRegion").finish_non_exhaustive()
    }
}

impl ThisRegion {
    /// The release that serves in `environment`, and its commit.
    async fn serving(&self, environment: &Environment) -> HostrixResult<Option<(Release, String)>> {
        let Some(release) = environment.current_release else {
            return Ok(None);
        };
        let release = self.stores.releases().get(release).await?;
        let commit = self.stores.releases().commit(&release).await?;
        Ok(Some((release, commit)))
    }

    /// Asks what `order` says: what was asked, or why not.
    async fn ask(&self, order: &Order) -> HostrixResult<String> {
        check(&order.work)?;
        let app: App = self.stores.apps().by_name(order.work.app()).await?;
        let name = match &order.work {
            Work::Restart { .. } => "production",
            Work::Deploy { environment, .. } | Work::Scale { environment, .. } => environment,
        };
        let environment = self.stores.environments().named(app.id, name).await?;
        let serving = self.serving(&environment).await?;
        let commit = serving.as_ref().map(|(_, commit)| commit.as_str());
        if let Some(expected) = &order.expect
            && commit != Some(expected.as_str())
        {
            return Err(HostrixError::Conflict(format!(
                "{} runs {} in {name}, and no longer {expected}: this was decided before",
                app.name,
                commit.unwrap_or("nothing")
            )));
        }
        let (kind, said) = match &order.work {
            Work::Deploy { commit, .. } => {
                self.stores.installations().deployable(&app).await?;
                (
                    EventKind::DeployRequested {
                        environment: name.to_owned(),
                        commit: commit.clone(),
                        rebuild: false,
                        hook: false,
                    },
                    format!("the deployment of {} to {name} was asked", app.name),
                )
            }
            Work::Restart { .. } => {
                if serving.is_none() {
                    return Err(HostrixError::invalid(format!(
                        "{} was never deployed: nothing to start again",
                        app.name
                    )));
                }
                (
                    EventKind::RestartRequested {
                        environment: "production".into(),
                    },
                    format!("the restart of {} was asked", app.name),
                )
            }
            Work::Scale { instances, .. } => {
                let bounds = self.stores.environments().bounds(environment.id).await?;
                let within = bounds.min_instances..=bounds.max_instances;
                if !within.contains(&i64::from(*instances)) {
                    return Err(HostrixError::invalid(format!(
                        "{instances} instances: {name} keeps from {} to {}",
                        bounds.min_instances, bounds.max_instances
                    )));
                }
                (
                    EventKind::ScaleRequested {
                        environment: name.to_owned(),
                        instances: Some(*instances),
                        memory_mib: None,
                        cpu_millis: None,
                    },
                    format!("{instances} instances of {} in {name} were asked", app.name),
                )
            }
        };
        // Written here first: who asked is in the log of this server too.
        let details = serde_json::json!({ "order": order.id, "work": order.work });
        let entry = NewEntry::new(Actor::System("global".into()), "region.order")
            .target(app.name.clone())
            .app(app.id)
            .details(details);
        self.stores.audit().record(entry).await?;
        let clock = self.stores.clock();
        self.events
            .publish(Event::new(clock.as_ref(), Some(app.id), kind));
        Ok(said)
    }
}

#[async_trait]
impl RegionWork for ThisRegion {
    async fn report(&self) -> HostrixResult<Report> {
        let mut report = Report::default();
        for app in self.stores.apps().list().await? {
            for environment in self.stores.environments().of_app(app.id).await? {
                report.total += 1;
                if report.apps.len() == MAX_APPS {
                    continue;
                }
                let serving = self.serving(&environment).await?;
                report.apps.push(RunningApp {
                    id: app.id,
                    name: app.name.clone(),
                    environment: environment.name,
                    version: serving.as_ref().map(|(release, _)| release.version),
                    commit: serving.map(|(_, commit)| commit),
                });
            }
        }
        for node in self.stores.nodes().list().await? {
            if node.state != "revoked" {
                report.nodes.push(RegionNode {
                    name: node.name,
                    state: node.state,
                });
            }
        }
        Ok(report)
    }

    fn capacity(&self) -> Capacity {
        self.capacity.capacity()
    }

    async fn audit(
        &self,
        mark: Option<&AuditMark>,
    ) -> HostrixResult<Option<(Vec<serde_json::Value>, bool)>> {
        if !self.audit {
            return Ok(None);
        }
        let log = self.stores.audit();
        let mut from = mark.map_or(0, |mark| mark.seq);
        let mut restarted = false;
        if let Some(mark) = mark {
            let kept = hostrix_database::audit::AuditHead {
                seq: mark.seq,
                hash: mark.hash.clone(),
            };
            match log.continues(&kept).await {
                Ok(()) => {}
                Err(HostrixError::Conflict(_)) => (from, restarted) = (0, true),
                Err(error) => return Err(error),
            }
        }
        let mut entries = Vec::new();
        let mut size = 0;
        for entry in log.after(from, AUDIT_PART.0).await? {
            let entry =
                serde_json::to_value(&entry).map_err(|e| HostrixError::other(e.to_string()))?;
            size += entry.to_string().len();
            if size > AUDIT_PART.1 && !entries.is_empty() {
                break;
            }
            entries.push(entry);
        }
        Ok((!entries.is_empty()).then_some((entries, restarted)))
    }

    async fn obey(&self, order: &Order) -> Answer {
        match self.ask(order).await {
            Ok(said) => Answer::new(Ending::Done, said),
            Err(HostrixError::Conflict(why)) => Answer::new(Ending::Conflict, why),
            Err(error) => Answer::new(Ending::Failed, error.to_string()),
        }
    }
}
