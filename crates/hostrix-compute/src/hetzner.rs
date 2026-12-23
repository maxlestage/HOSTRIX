//! Machines that are servers of Hetzner Cloud, by its API: an adapter for a
//! provider of servers, beside the one of a hypervisor ([`crate::qemu`]).
//!
//! What is particular to a provider:
//!
//! - **Each server is paid for**, until it is removed, stopped or not: a
//!   machine goes there only when its owner names it
//!   ([`Hypervisor::paid`]), and all together they stay within what the
//!   installation allows.
//! - **None is made twice.** A server carries the identifier of its machine
//!   (a label), and its name, which the provider wants unique, ends with it.
//!   An answer that is lost costs nothing: the server is found again.
//! - **It has sizes of its own.** The cheapest that has what is asked is
//!   taken; what was asked is kept in the labels, for the machine to be
//!   compared with it.
//! - **Its images are its own**: those of the same distributions, under its
//!   names. The user, the keys and the script of the first start come by
//!   cloud-init, as everywhere.

use std::collections::BTreeMap;
use std::net::Ipv6Addr;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::cloud::{
    Capacity, Hypervisor, Image, MachinePlan, MachineState, MachineStatus,
};
use hostrix_contracts::prelude::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::seed;

/// Its API.
pub const API: &str = "https://api.hetzner.cloud/v1";
/// How long an answer takes at most.
const ANSWER: Duration = Duration::from_secs(30);
/// How long what is asked takes at most, once accepted.
const DONE: Duration = Duration::from_secs(600);

/// The label that says which machine a server is.
const MACHINE: &str = "hostrix-machine";
/// Those that say what was asked for it.
const CPU: &str = "hostrix-cpu-millis";
const MEMORY: &str = "hostrix-memory-mib";
const DISK: &str = "hostrix-disk-mib";
/// Whether HOSTRIX wants it on: off all the same, it was turned off from
/// inside.
const POWER: &str = "hostrix-power";

/// Our names of images, and those it has.
const IMAGES: &[(&str, &str)] = &[
    ("debian-13", "debian-13"),
    ("debian-12", "debian-12"),
    ("ubuntu-26.04", "ubuntu-26.04"),
    ("ubuntu-24.04", "ubuntu-24.04"),
    ("almalinux-10", "alma-10"),
    ("almalinux-9", "alma-9"),
    ("rocky-10", "rocky-10"),
];

/// Where the servers are made, and how many.
#[derive(Debug, Clone)]
pub struct HetznerSettings {
    /// The token of a project, that may write.
    pub token: Secret<String>,
    /// Where they are (`fsn1`, `nbg1`, `hel1`…).
    pub location: String,
    /// Their processor: `x86_64` or `aarch64`.
    pub arch: String,
    /// What they may take, all together.
    pub offers: Capacity,
}

/// The servers of a project of Hetzner Cloud.
#[derive(Debug)]
pub struct HetznerHost {
    settings: HetznerSettings,
    api: String,
    client: reqwest::Client,
    /// Between two looks at something being done.
    pace: Duration,
}

#[derive(Debug, Deserialize)]
struct Server {
    id: u64,
    status: String,
    public_net: Net,
    server_type: Size,
    primary_disk_size: u64,
    #[serde(default)]
    labels: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct Net {
    ipv4: Option<Address>,
    ipv6: Option<Address>,
}

#[derive(Debug, Deserialize)]
struct Address {
    ip: String,
}

/// A type of server.
#[derive(Debug, Clone, Deserialize)]
struct Size {
    id: u64,
    name: String,
    cores: f64,
    /// GB.
    memory: f64,
    /// GB.
    disk: f64,
    storage_type: String,
    architecture: String,
    prices: Vec<Price>,
    locations: Vec<Place>,
}

#[derive(Debug, Clone, Deserialize)]
struct Price {
    location: String,
    price_monthly: Amount,
}

#[derive(Debug, Clone, Deserialize)]
struct Amount {
    net: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Place {
    name: String,
    deprecation: Option<Value>,
    available: bool,
}

#[derive(Debug, Deserialize)]
struct Action {
    id: u64,
    status: String,
    error: Option<Refusal>,
}

#[derive(Debug, Deserialize)]
struct Doing {
    action: Option<Action>,
}

#[derive(Debug, Deserialize)]
struct Refused {
    error: Refusal,
}

#[derive(Debug, Deserialize)]
struct Refusal {
    code: String,
    message: String,
}

#[derive(Debug, Deserialize)]
struct Page {
    next_page: Option<u32>,
    total_entries: Option<usize>,
}

impl Size {
    fn price(&self, location: &str) -> Option<f64> {
        let price = self.prices.iter().find(|p| p.location == location)?;
        price.price_monthly.net.parse().ok()
    }

    /// Whether it has what is asked.
    #[allow(clippy::cast_precision_loss)]
    fn has(&self, asked: &Capacity) -> bool {
        self.cores * 1000.0 >= asked.cpu_millis as f64
            && self.memory * 1024.0 >= asked.memory_mib as f64
            && self.disk * 1024.0 >= asked.disk_mib as f64
            && asked.gpus == 0
    }

    /// Whether one can be made at `location` now.
    fn sold(&self, location: &str) -> bool {
        self.locations
            .iter()
            .any(|l| l.name == location && l.deprecation.is_none() && l.available)
    }
}

impl Server {
    fn number(&self, label: &str) -> u64 {
        let label = self.labels.get(label);
        label.and_then(|n| n.parse().ok()).unwrap_or_default()
    }

    /// What was asked for it.
    fn capacity(&self) -> Capacity {
        Capacity {
            cpu_millis: self.number(CPU),
            memory_mib: self.number(MEMORY),
            disk_mib: self.number(DISK),
            gpus: 0,
        }
    }

    /// Whether something is being done to it: it is neither on nor off.
    fn is_changing(&self) -> bool {
        !matches!(self.status.as_str(), "running" | "off")
    }

    fn wanted_on(&self) -> bool {
        self.labels.get(POWER).is_some_and(|power| power == "on")
    }

    /// Where its SSH answers.
    fn ssh(&self) -> Option<String> {
        if let Some(address) = &self.public_net.ipv4 {
            return Some(format!("{}:22", address.ip));
        }
        // It is given a network, of which it takes the first address.
        let network = self.public_net.ipv6.as_ref()?.ip.split('/').next()?;
        let network: Ipv6Addr = network.parse().ok()?;
        let first = Ipv6Addr::from_bits(network.to_bits() | 1);
        Some(format!("[{first}]:22"))
    }

    fn status(&self) -> Option<MachineStatus> {
        Some(MachineStatus {
            id: self.labels.get(MACHINE)?.parse().ok()?,
            state: match self.status.as_str() {
                "running" | "starting" | "stopping" => MachineState::Running,
                "off" if self.wanted_on() => MachineState::TurnedOff,
                // It goes away: it is no longer one.
                "deleting" => return None,
                _ => MachineState::Stopped,
            },
            capacity: self.capacity(),
            ssh: self.ssh(),
        })
    }
}

/// What was asked, in labels.
fn labels(capacity: &Capacity) -> [(String, String); 3] {
    [
        (CPU.to_owned(), capacity.cpu_millis.to_string()),
        (MEMORY.to_owned(), capacity.memory_mib.to_string()),
        (DISK.to_owned(), capacity.disk_mib.to_string()),
    ]
}

/// The name of the server of a machine: two organisations may each have
/// their `web`. The end of the identifier is what is drawn at random.
fn server_name(plan: &MachinePlan) -> String {
    let id = plan.id.to_string();
    let end = id.get(id.len().saturating_sub(8)..).unwrap_or_default();
    // A name has 63 characters at most.
    let name: String = plan.name.chars().take(54).collect();
    format!("{}-{end}", name.trim_end_matches('-'))
}

fn refused(status: reqwest::StatusCode, why: &Refusal) -> HostrixError {
    let said = format!("Hetzner Cloud: {} ({})", why.message, why.code);
    match (status.as_u16(), why.code.as_str()) {
        // What was asked is wrong: it would be again.
        (400, _) | (422, "invalid_input" | "invalid_server_type") => HostrixError::invalid(said),
        (404, _) => HostrixError::not_found("server", said),
        // The token, the limits of the account, what is not to be had for
        // now: someone, or the time, changes it.
        _ => HostrixError::Unavailable(said),
    }
}

/// Not found, for what was there a moment ago: tried again, it is not a
/// machine that failed for good.
fn for_now(error: HostrixError) -> HostrixError {
    match error.kind() {
        ErrorKind::NotFound => HostrixError::Unavailable(error.to_string()),
        _ => error,
    }
}

impl HetznerHost {
    /// The servers of the project of the token.
    pub fn new(settings: HetznerSettings) -> HostrixResult<Self> {
        Self::at(settings, API, Duration::from_secs(2))
    }

    /// The same, at another address and another pace: for the tests.
    pub fn at(settings: HetznerSettings, api: &str, pace: Duration) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .timeout(ANSWER)
            // The token goes nowhere else.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HostrixError::other(format!("the client of Hetzner Cloud: {e}")))?;
        Ok(Self {
            settings,
            api: api.trim_end_matches('/').to_owned(),
            client,
            pace,
        })
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> HostrixResult<T> {
        let lost = |e: reqwest::Error| {
            HostrixError::Unavailable(format!(
                "Hetzner Cloud does not answer: {}",
                e.without_url()
            ))
        };
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.api))
            .bearer_auth(self.settings.token.expose());
        if let Some(body) = body {
            request = request.json(&body);
        }
        let answer = request.send().await.map_err(lost)?;
        let status = answer.status();
        let bytes = answer.bytes().await.map_err(lost)?;
        if status.is_success() {
            return serde_json::from_slice(&bytes).map_err(|e| {
                HostrixError::Unavailable(format!("Hetzner Cloud answers something else: {e}"))
            });
        }
        Err(match serde_json::from_slice::<Refused>(&bytes) {
            Ok(why) => refused(status, &why.error),
            Err(_) => HostrixError::Unavailable(format!("Hetzner Cloud answers {status}")),
        })
    }

    /// All the entries of a list, page after page.
    async fn all<T: DeserializeOwned>(&self, path: &str, name: &str) -> HostrixResult<Vec<T>> {
        let changed = || {
            HostrixError::Unavailable("the list of Hetzner Cloud changed while it was read".into())
        };
        let mut all = Vec::new();
        let mut page = Some(1);
        let mut total = None;
        while let Some(number) = page {
            let and = if path.contains('?') { '&' } else { '?' };
            let path = format!("{path}{and}page={number}&per_page=50");
            let mut answer: Value = self.call(reqwest::Method::GET, &path, None).await?;
            let read = |value: Value| {
                HostrixError::Unavailable(format!("Hetzner Cloud answers something else: {value}"))
            };
            let entries = answer[name].take();
            let entries: Vec<T> = serde_json::from_value(entries)
                .map_err(|e| read(Value::String(format!("{name}: {e}"))))?;
            all.extend(entries);
            let meta = answer["meta"]["pagination"].take();
            let meta: Page = serde_json::from_value(meta)
                .map_err(|e| read(Value::String(format!("its pages: {e}"))))?;
            // Something went away between two pages, and an entry was passed
            // over: a machine must not be thought lost for that.
            if number > 1 && total != meta.total_entries {
                return Err(changed());
            }
            total = meta.total_entries;
            page = meta.next_page.filter(|next| *next > number);
        }
        if total.is_some_and(|total| total != all.len()) {
            return Err(changed());
        }
        Ok(all)
    }

    async fn servers(&self) -> HostrixResult<Vec<Server>> {
        let path = format!("/servers?label_selector={MACHINE}&sort=id");
        self.all(&path, "servers").await
    }

    /// The server of a machine, when there is one.
    async fn found(&self, id: InstanceId) -> HostrixResult<Option<Server>> {
        let path = format!("/servers?label_selector={MACHINE}%3D{id}&sort=id");
        let servers: Vec<Server> = self.all(&path, "servers").await?;
        Ok(servers.into_iter().find(|s| s.status != "deleting"))
    }

    /// The server of a machine that must have one, once nothing is being
    /// done to it.
    async fn still(&self, id: InstanceId) -> HostrixResult<Server> {
        let end = Instant::now() + DONE;
        loop {
            let server = self.found(id).await?;
            let server = server
                .ok_or_else(|| HostrixError::Unavailable("its server is not there".into()))?;
            if !server.is_changing() {
                return Ok(server);
            }
            if Instant::now() > end {
                return Err(HostrixError::Timeout(format!(
                    "its server is still `{}`",
                    server.status
                )));
            }
            tokio::time::sleep(self.pace).await;
        }
    }

    /// Waits until what was asked is done.
    async fn done(&self, action: Option<Action>) -> HostrixResult<()> {
        let end = Instant::now() + DONE;
        let Some(mut action) = action else {
            return Ok(());
        };
        loop {
            match action.status.as_str() {
                "success" => return Ok(()),
                "error" => {
                    let why = action.error.map_or_else(String::new, |e| e.message);
                    return Err(HostrixError::Unavailable(format!("Hetzner Cloud: {why}")));
                }
                _ if Instant::now() > end => {
                    return Err(HostrixError::Timeout("Hetzner Cloud is still at it".into()));
                }
                _ => {}
            }
            tokio::time::sleep(self.pace).await;
            let path = format!("/actions/{}", action.id);
            let now: Doing = self.call(reqwest::Method::GET, &path, None).await?;
            match now.action {
                Some(now) => action = now,
                None => return Ok(()),
            }
        }
    }

    /// Asks a server to do something, and waits until it is done.
    async fn act(&self, server: &Server, what: &str, body: Option<Value>) -> HostrixResult<()> {
        let path = format!("/servers/{}/actions/{what}", server.id);
        let doing: Doing = self
            .call(reqwest::Method::POST, &path, body)
            .await
            .map_err(for_now)?;
        self.done(doing.action).await
    }

    /// Writes labels of a server; the others stay.
    async fn label(
        &self,
        server: &Server,
        change: impl IntoIterator<Item = (String, String)>,
    ) -> HostrixResult<()> {
        let mut labels = server.labels.clone();
        labels.extend(change);
        if labels == server.labels {
            return Ok(());
        }
        let path = format!("/servers/{}", server.id);
        let body = json!({ "labels": labels });
        let _: Value = self
            .call(reqwest::Method::PUT, &path, Some(body))
            .await
            .map_err(for_now)?;
        Ok(())
    }

    async fn wanted(&self, server: &Server, on: bool) -> HostrixResult<()> {
        let power = if on { "on" } else { "off" };
        self.label(server, [(POWER.to_owned(), power.to_owned())])
            .await
    }

    /// The cheapest type of server that has `asked`, among those it `may`
    /// become; the one it is already (`now`) is always to be had.
    async fn cheapest(
        &self,
        asked: &Capacity,
        now: Option<&Size>,
        may: impl Fn(&Size) -> bool,
    ) -> HostrixResult<Size> {
        let location = &self.settings.location;
        let theirs = match self.settings.arch.as_str() {
            "aarch64" => "arm",
            _ => "x86",
        };
        let mut sizes: Vec<Size> = self.all("/server_types", "server_types").await?;
        if !sizes
            .iter()
            .any(|s| s.locations.iter().any(|l| l.name == *location))
        {
            return Err(HostrixError::Unavailable(format!(
                "Hetzner Cloud has no location `{location}`"
            )));
        }
        sizes.retain(|s| s.architecture == theirs && s.has(asked) && may(s));
        if sizes.is_empty() {
            return Err(HostrixError::invalid(format!(
                "Hetzner Cloud has no server with {} processor(s), {} MiB of memory and {} MiB of disk",
                asked.cpu_millis.div_ceil(1000),
                asked.memory_mib,
                asked.disk_mib
            )));
        }
        let sold = sizes
            .into_iter()
            .filter(|s| s.sold(location) || now.is_some_and(|now| now.id == s.id));
        let priced = sold.filter_map(|s| Some((s.price(location)?, s)));
        let cheapest = priced.min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id.cmp(&b.1.id)));
        // Those that fit are sold out here, for now.
        cheapest.map(|(_, size)| size).ok_or_else(|| {
            HostrixError::Unavailable(format!(
                "Hetzner Cloud has no such server left at {location} for now"
            ))
        })
    }
}

#[async_trait]
impl Hypervisor for HetznerHost {
    fn about(&self) -> String {
        format!("Hetzner Cloud, {}", self.settings.location)
    }

    fn arch(&self) -> String {
        self.settings.arch.clone()
    }

    fn makes(&self, image: &Image) -> bool {
        // One of ours that the installation replaced by its own is not theirs.
        image.arch == self.settings.arch
            && IMAGES.iter().any(|(ours, _)| *ours == image.name)
            && matches!(
                image.checksum,
                hostrix_contracts::cloud::Checksum::Listed(_)
            )
    }

    fn paid(&self) -> bool {
        true
    }

    fn allows(&self, capacity: &Capacity) -> HostrixResult<()> {
        if capacity.gpus > 0 {
            return Err(HostrixError::invalid(
                "a server of Hetzner Cloud has no graphics processor",
            ));
        }
        Ok(())
    }

    async fn offers(&self) -> HostrixResult<Capacity> {
        Ok(self.settings.offers)
    }

    async fn machines(&self) -> HostrixResult<Vec<MachineStatus>> {
        let servers = self.servers().await?;
        Ok(servers.iter().filter_map(Server::status).collect())
    }

    async fn prepare(&self, plan: &MachinePlan) -> HostrixResult<()> {
        if self.found(plan.id).await?.is_some() {
            return Ok(());
        }
        let mut images = IMAGES.iter();
        let image = images.find(|(ours, _)| *ours == plan.image.name);
        let (_, image) = image.ok_or_else(|| HostrixError::not_found("image", &plan.image.name))?;
        let size = self.cheapest(&plan.capacity, None, |_| true).await?;
        let mut labels = BTreeMap::from(labels(&plan.capacity));
        labels.insert(MACHINE.to_owned(), plan.id.to_string());
        labels.insert(POWER.to_owned(), "off".to_owned());
        let body = json!({
            "name": server_name(plan),
            "server_type": size.name,
            "location": self.settings.location,
            "image": image,
            "labels": labels,
            "user_data": seed::user_data(plan),
            "start_after_create": false,
        });
        tracing::info!(
            machine = %plan.name, size = %size.name, location = %self.settings.location,
            monthly = size.price(&self.settings.location), "a server of Hetzner Cloud is made"
        );
        let doing: Doing = self
            .call(reqwest::Method::POST, "/servers", Some(body))
            .await?;
        self.done(doing.action).await
    }

    async fn start(&self, id: InstanceId) -> HostrixResult<()> {
        let server = self.still(id).await?;
        if server.status != "running" {
            self.act(&server, "poweron", None).await?;
        }
        // Written after: stopped in between, it is not thought to have been
        // turned off from inside.
        self.wanted(&server, true).await
    }

    async fn stop(&self, id: InstanceId, grace_secs: u64) -> HostrixResult<()> {
        let server = self.still(id).await?;
        self.wanted(&server, false).await?;
        if server.status == "off" {
            return Ok(());
        }
        self.act(&server, "shutdown", None).await?;
        let end = Instant::now() + Duration::from_secs(grace_secs);
        while Instant::now() < end {
            if self.found(id).await?.is_none_or(|s| s.status == "off") {
                return Ok(());
            }
            tokio::time::sleep(self.pace).await;
        }
        let server = self.still(id).await?;
        if server.status == "off" {
            return Ok(());
        }
        self.act(&server, "poweroff", None).await
    }

    async fn resize(&self, id: InstanceId, capacity: &Capacity) -> HostrixResult<()> {
        let server = self.still(id).await?;
        if capacity.disk_mib < server.capacity().disk_mib {
            return Err(HostrixError::invalid("a disk only grows"));
        }
        let now = &server.server_type;
        let has = server.primary_disk_size;
        // The disk it has goes to the other server: that one must not have a
        // smaller one, nor of another kind.
        #[allow(clippy::cast_precision_loss)]
        let may = |s: &Size| s.storage_type == now.storage_type && s.disk >= has as f64;
        let size = self.cheapest(capacity, Some(now), may).await?;
        if size.id != now.id {
            if server.status != "off" {
                return Err(HostrixError::Conflict("it runs: stop it first".into()));
            }
            // A disk that grew never goes back to a smaller server: only
            // when it is asked for.
            let grows = capacity.disk_mib > has * 1024;
            let body = json!({ "server_type": size.name, "upgrade_disk": grows });
            self.act(&server, "change_type", Some(body)).await?;
            // It is started again with it; one that is to be off is stopped
            // by the next round.
        }
        self.label(&server, labels(capacity)).await
    }

    async fn remove(&self, id: InstanceId) -> HostrixResult<()> {
        let Some(server) = self.found(id).await? else {
            return Ok(());
        };
        let path = format!("/servers/{}", server.id);
        match self
            .call::<Doing>(reqwest::Method::DELETE, &path, None)
            .await
        {
            Ok(doing) => self.done(doing.action).await,
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}
