//! # Hostrix hostrix-agent-protocol
//!
//! What the Control Plane and its nodes say to each other, and how it is
//! made safe to hear.
//!
//! - **Frames**: a length on four bytes (big-endian), then a JSON
//!   [`Envelope`]; never more than [`MAX_FRAME`] bytes ([`frame`]).
//! - **Authenticated**: each envelope carries the HMAC-SHA256 of its exact
//!   bytes (header and body) under the key the two sides share. The body is
//!   read only once the MAC is right ([`Receiver::open`]): nothing a
//!   stranger sends is even parsed.
//! - **Sequenced, never replayed**: each side numbers what it sends from 1,
//!   in a session of its own (random); the receiver takes each number once,
//!   within a window of [`WINDOW`] behind the highest, and refuses a
//!   message older or newer than [`MAX_SKEW`].
//! - **Versioned**: the envelope says the version of the protocol; a node
//!   says which ones it speaks ([`Message::Hello`]), the Control Plane
//!   answers the highest both speak ([`negotiate`]) or refuses, saying why.
//!   A message a side does not know reads as [`Message::Unknown`] and is
//!   answered as such: a newer peer never breaks an older one.

use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use hostrix_contracts::cloud::ResourceId;
use hostrix_contracts::edge::{EdgeReport, Purge};
use hostrix_contracts::model::InstanceSpec;
use hostrix_contracts::node::{HealthWatch, NodeInfo, NodeInstance};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub mod frame;
pub mod region;
pub mod tls;

/// The versions of the protocol this build speaks, the newest last.
///
/// - 1: the Data Plane;
/// - 2: the updates of the program of a node ([`Command::UpdateOffer`]);
/// - 3: the instances of the deployments: artifacts, tunnels and logs
///   ([`Command::Fetch`], [`Command::Open`], [`Command::Logs`]), what runs
///   said as it changes, and what it uses ([`Message::Usage`]);
/// - 4: the databases ([`Command::Database`], [`Command::OpenDatabase`]);
/// - 5: the edges ([`Command::EdgeReport`], [`Command::EdgeConfig`],
///   [`Command::EdgePurge`]);
/// - 6: their next certificate ([`Command::Identity`]).
pub const VERSIONS: &[u16] = &[1, 2, 3, 4, 5, 6];

/// The first version whose nodes take the instances of the deployments.
pub const TAKES_INSTANCES: u16 = 3;

/// The first version whose nodes may run databases.
pub const TAKES_DATABASES: u16 = 4;

/// The first version whose nodes may be edges.
pub const MAY_BE_AN_EDGE: u16 = 5;

/// The first version whose nodes take their next certificate.
pub const TAKES_IDENTITIES: u16 = 6;

/// In the paths and the `PATH` of an instance sent to a node: the folder of
/// the artifacts of that node (`{artifacts}/<app>/<build>`).
pub const ARTIFACTS: &str = "{artifacts}";

/// The same for the folder of its runtimes (`{runtimes}/node/22.1.0/bin`).
pub const RUNTIMES: &str = "{runtimes}";

/// The version the hello and its refusal are written in, whatever is spoken
/// after: a node updated before its Control Plane, or after, is understood.
pub const HELLO: u16 = 1;

/// The largest frame, in bytes.
pub const MAX_FRAME: usize = 1024 * 1024;

/// How far the clock of a message may be from that of its receiver.
pub const MAX_SKEW: Duration = Duration::from_secs(300);

/// How many numbers behind the highest seen are still taken (once).
pub const WINDOW: u64 = 128;

type HmacSha256 = Hmac<Sha256>;

/// Whether a number says nothing.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "what serde calls it with"
)]
pub(crate) fn is_zero(number: &u64) -> bool {
    *number == 0
}

/// What the two sides say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    /// A node introduces itself: who it is, the versions it speaks.
    Hello {
        /// The node.
        node: NodeInfo,
        /// The versions of the protocol it speaks.
        versions: Vec<u16>,
        /// The version of its software.
        software: String,
        /// Its architecture, as `uname -m` names it; the first versions do
        /// not say it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arch: Option<String>,
        /// What it is made of; a node older than this does not say it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<Machine>,
    },
    /// The Control Plane takes it, in `version`.
    Welcome {
        /// The version both speak, the highest.
        version: u16,
        /// The number of the server that leads the Control Plane, greater than
        /// the one of every leader before; 0: it is on one server, or older
        /// than this.
        #[serde(default, skip_serializing_if = "is_zero")]
        fence: u64,
    },
    /// The Control Plane refuses it, saying why.
    Refused {
        /// Why.
        reason: String,
        /// The versions the Control Plane speaks.
        versions: Vec<u16>,
    },
    /// A node is alive, and says what it can take.
    Heartbeat {
        /// What it has free.
        capacity: Capacity,
        /// How many instances it runs.
        instances: u32,
    },
    /// The Control Plane asks something of a node.
    Command {
        /// Its number, answered in [`Message::Done`].
        id: u64,
        /// What.
        command: Command,
    },
    /// A node answers a command.
    Done {
        /// The command.
        id: u64,
        /// What it gives back, or why it failed.
        outcome: Outcome,
    },
    /// What a node runs now, sent at each connection, and each time it
    /// changes from version 3: the Control Plane resynchronizes from it.
    Inventory {
        /// Its instances.
        instances: Vec<NodeInstance>,
    },
    /// What the instances of a node use (version 3).
    Usage {
        /// Each instance measured.
        instances: Vec<InstanceUsage>,
    },
    /// Events a node queued (while alone too), sent again until they are
    /// acknowledged.
    Events {
        /// The events, numbered on the node.
        events: Vec<QueuedEvent>,
    },
    /// The Control Plane has the events of the node up to `upto`.
    Ack {
        /// The highest number received.
        upto: u64,
    },
    /// What a side received and does not know.
    Unsupported {
        /// The sequence of the message it did not know.
        seq: u64,
    },
    /// A message this build does not know (a newer peer's).
    #[serde(other)]
    Unknown,
}

/// An event a node queued, and its number on the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedEvent {
    /// Its number, from 1, never reused.
    pub seq: u64,
    /// What happened.
    pub event: hostrix_contracts::events::Event,
}

/// What an instance uses.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InstanceUsage {
    /// The instance.
    pub instance: InstanceId,
    /// CPU, in percent of one CPU.
    pub cpu_percent: f64,
    /// Memory, in bytes.
    pub memory_bytes: u64,
}

/// What a machine is made of, all of it: what is free is its [`Capacity`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Machine {
    /// Its processor, as it names itself.
    pub cpu: String,
    /// Its cores.
    pub cores: u32,
    /// Its memory, in MiB.
    pub memory_mib: u64,
    /// The disk of its data, in MiB.
    pub disk_mib: u64,
    /// Its system (`Debian GNU/Linux 13`).
    pub system: String,
    /// Its kernel.
    pub kernel: String,
}

impl Machine {
    /// The same, its texts cut to what is kept: a node writes them.
    pub fn tidy(mut self) -> Self {
        for text in [&mut self.cpu, &mut self.system, &mut self.kernel] {
            *text = text
                .chars()
                .filter(|c| !c.is_control())
                .take(100)
                .collect::<String>()
                .trim()
                .to_owned();
        }
        self
    }
}

/// What a node has free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Capacity {
    /// Thousandths of a CPU.
    pub cpu_millis: u64,
    /// Memory, in MiB.
    pub memory_mib: u64,
    /// Disk, in MiB.
    pub disk_mib: u64,
    /// Ports for new instances.
    pub ports: u32,
}

/// What the Control Plane asks a node: the operations of its Data Plane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    /// Reserves a port for an instance.
    Reserve {
        /// Its application.
        app: AppId,
        /// The instance.
        instance: InstanceId,
    },
    /// Starts an instance.
    Start {
        /// What to start.
        spec: Box<InstanceSpec>,
    },
    /// Waits until an instance answers.
    WaitHealthy {
        /// The instance.
        instance: InstanceId,
        /// Its port.
        port: u16,
        /// How its health is checked.
        watch: HealthWatch,
    },
    /// Watches an instance from now on, and restarts it when it crashes.
    Keep {
        /// What runs.
        spec: Box<InstanceSpec>,
        /// How its health is checked.
        watch: HealthWatch,
        /// Whether the node restarts it by itself when it crashes; else the
        /// Control Plane does, here or on another node (version 3).
        #[serde(default = "by_itself")]
        restart: bool,
    },
    /// Stops an instance on purpose.
    Retire {
        /// The instance.
        instance: InstanceId,
        /// How long it has to stop by itself.
        grace: Duration,
    },
    /// Forgets an instance: its port and its supervision.
    Forget {
        /// The instance.
        instance: InstanceId,
    },
    /// The instances of an application.
    Instances {
        /// The application.
        app: AppId,
    },
    /// Offers a node the program of another release of HOSTRIX (version 2
    /// of the protocol): it checks the signature before it takes a byte.
    UpdateOffer {
        /// The text of the `RELEASE` of the release.
        manifest: String,
        /// Its signature, in hexadecimal.
        signature: String,
    },
    /// A part of the program offered, in order.
    UpdateChunk {
        /// Where it goes.
        offset: u64,
        /// Its bytes, in base64.
        data: String,
    },
    /// All of it was sent: the node checks it, then restarts on it.
    UpdateSwitch,
    /// Takes its next certificate, and the authorities to trust from now on
    /// (version 6): kept on its disk before it answers.
    Identity {
        /// The certificates of the authorities to trust.
        ca_pem: String,
        /// Its certificate.
        cert_pem: String,
        /// Its key.
        key_pem: String,
    },
    /// Makes an artifact ready on the node (version 3): done at once when it
    /// has it; else it opens a stream with `ticket`, reads the bundle there
    /// and checks it. Without a ticket, it only says whether it has it.
    Fetch {
        /// The record of the artifact, as its store writes it.
        record: serde_json::Value,
        /// What the stream starts with.
        ticket: Option<String>,
    },
    /// Opens a stream to an instance (version 3): the node connects to it,
    /// then to the Control Plane with `ticket`, and joins the two.
    Open {
        /// The instance.
        instance: InstanceId,
        /// What the stream starts with.
        ticket: String,
    },
    /// What an instance wrote (version 3), at most [`LOGS_PART`] bytes.
    Logs {
        /// The instance.
        instance: InstanceId,
        /// Where to read from.
        offset: u64,
        /// Whether it is over: the node removes the file once read to its
        /// end.
        last: bool,
    },
    /// Asks something of the databases of the node (version 4).
    Database {
        /// What, as `hostrix-databases` writes it.
        call: serde_json::Value,
    },
    /// Opens a stream to a database of the node (version 4), as
    /// [`Command::Open`] does to an instance.
    OpenDatabase {
        /// The database.
        id: ResourceId,
        /// What the stream starts with.
        ticket: String,
    },
    /// What the node does as an edge (version 5); one that is not an edge
    /// fails.
    EdgeReport,
    /// Gives an edge all it answers for (version 5): it opens a stream with
    /// `ticket`, reads there an [`EdgeConfig`] in JSON and applies it.
    ///
    /// [`EdgeConfig`]: hostrix_contracts::edge::EdgeConfig
    EdgeConfig {
        /// The SHA-256 of what is read, in hexadecimal.
        digest: String,
        /// What the stream starts with.
        ticket: String,
    },
    /// An edge no longer gives these from its cache (version 5).
    EdgePurge {
        /// All it holds, whatever the application.
        all: bool,
        /// What of each application.
        purges: Vec<(AppId, Purge)>,
    },
}

/// The most bytes of logs in one answer.
pub const LOGS_PART: u64 = 256 * 1024;

const fn by_itself() -> bool {
    true
}

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    /// Done, nothing to give back.
    Ok,
    /// A port reserved.
    Port {
        /// The port.
        port: u16,
    },
    /// Instances.
    Instances {
        /// What runs.
        instances: Vec<NodeInstance>,
    },
    /// A part of the logs of an instance.
    Logs {
        /// Its bytes, in base64.
        data: String,
        /// Where the next part starts.
        next: u64,
    },
    /// What was asked of the databases.
    Database {
        /// As `hostrix-databases` writes it.
        answer: serde_json::Value,
    },
    /// What an edge does.
    Edge {
        /// As it says it.
        report: Box<EdgeReport>,
    },
    /// Failed.
    Failed {
        /// Why.
        error: String,
    },
}

/// A message on the wire: who sends it, in which session, its number,
/// when, the body as sent, and the MAC of all of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    /// The version of the protocol.
    pub v: u16,
    /// Who sends it (`control`, or the id of a node).
    pub from: String,
    /// The session of the sender: 32 hexadecimal digits.
    pub session: String,
    /// Its number in the session, from 1.
    pub seq: u64,
    /// When it was sent, in milliseconds since 1970.
    pub at: i64,
    /// The message, as JSON text: read only once the MAC is right.
    pub body: String,
    /// The HMAC-SHA256 of all the above, in hexadecimal.
    pub mac: String,
}

/// The highest version both `ours` and `theirs` speak.
pub fn negotiate(ours: &[u16], theirs: &[u16]) -> Option<u16> {
    ours.iter().copied().filter(|v| theirs.contains(v)).max()
}

/// Whether `name` may say who sends a message: lower-case letters, digits
/// and dashes, at most 64.
fn valid_sender(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_session(session: &str) -> bool {
    session.len() == 32 && session.bytes().all(|b| b.is_ascii_hexdigit())
}

fn mac_of(key: &[u8; 32], envelope: &Envelope) -> HmacSha256 {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(key).unwrap_or_else(|_| unreachable!());
    // Each field ends with a byte none of them may hold, the body last.
    for part in [
        envelope.v.to_string(),
        envelope.from.clone(),
        envelope.session.clone(),
        envelope.seq.to_string(),
        envelope.at.to_string(),
    ] {
        mac.update(part.as_bytes());
        mac.update(b"\n");
    }
    mac.update(envelope.body.as_bytes());
    mac
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

fn refused(why: impl Into<String>) -> HostrixError {
    HostrixError::Unauthenticated(format!("message refused: {}", why.into()))
}

/// What one side sends: its name, its session, the next number.
#[derive(Debug)]
pub struct Sender {
    key: [u8; 32],
    from: String,
    session: String,
    version: u16,
    next: u64,
}

impl Sender {
    /// A sender named `from`, in a new session, speaking `version`.
    pub fn new(key: [u8; 32], from: &str, version: u16) -> HostrixResult<Self> {
        if !valid_sender(from) {
            return Err(HostrixError::invalid(format!(
                "{from:?} cannot name a sender (lower-case letters, digits, dashes)"
            )));
        }
        let mut session = [0u8; 16];
        getrandom::fill(&mut session)
            .map_err(|e| HostrixError::other(format!("no randomness for a session: {e}")))?;
        Ok(Sender {
            key,
            from: from.to_owned(),
            session: hex(&session),
            version,
            next: 1,
        })
    }

    /// Its session.
    pub fn session(&self) -> &str {
        &self.session
    }

    /// Speaks `version` from now on (once it is agreed).
    pub fn speak(&mut self, version: u16) {
        self.version = version;
    }

    /// `message`, numbered, dated `at` (milliseconds since 1970) and
    /// authenticated.
    pub fn seal(&mut self, message: &Message, at: i64) -> HostrixResult<Envelope> {
        self.seal_as(message, at)
    }

    /// The same for any vocabulary.
    pub(crate) fn seal_as<M: Serialize>(
        &mut self,
        message: &M,
        at: i64,
    ) -> HostrixResult<Envelope> {
        let body = serde_json::to_string(message)
            .map_err(|e| HostrixError::other(format!("the message does not write: {e}")))?;
        Ok(self.seal_body(body, at))
    }

    /// A body already written (a message of another version of the
    /// protocol, say), numbered, dated `at` and authenticated.
    pub fn seal_body(&mut self, body: String, at: i64) -> Envelope {
        let mut envelope = Envelope {
            v: self.version,
            from: self.from.clone(),
            session: self.session.clone(),
            seq: self.next,
            at,
            body,
            mac: String::new(),
        };
        envelope.mac = hex(&mac_of(&self.key, &envelope).finalize().into_bytes());
        self.next += 1;
        envelope
    }
}

/// What one side receives from the other: who it expects, its session
/// once known, and the numbers already taken.
#[derive(Debug)]
pub struct Receiver {
    key: [u8; 32],
    peer: String,
    session: Option<String>,
    highest: u64,
    /// Bit `n`: `highest - n` was taken.
    seen: u128,
    /// The sessions it had before, never taken again.
    retired: Vec<String>,
}

/// How many former sessions a receiver remembers.
const RETIRED_KEPT: usize = 64;

impl Receiver {
    /// A receiver of what `peer` sends, under `key`.
    pub fn new(key: [u8; 32], peer: &str) -> Self {
        Receiver {
            key,
            peer: peer.to_owned(),
            session: None,
            highest: 0,
            seen: 0,
            retired: Vec::new(),
        }
    }

    /// Checks `envelope`, received at `now` (milliseconds since 1970), and
    /// reads its message: refused unless it comes from the peer, in its
    /// session, with the right MAC, on time, and never seen.
    pub fn open(&mut self, envelope: &Envelope, now: i64) -> HostrixResult<Message> {
        Ok(self
            .open_as(envelope, now, VERSIONS)?
            .unwrap_or(Message::Unknown))
    }

    /// The same for any vocabulary, spoken in `versions`; `None`: a message
    /// that this build does not know.
    pub(crate) fn open_as<M: serde::de::DeserializeOwned>(
        &mut self,
        envelope: &Envelope,
        now: i64,
        versions: &[u16],
    ) -> HostrixResult<Option<M>> {
        if envelope.v != HELLO && !versions.contains(&envelope.v) {
            return Err(refused(format!(
                "version {} of the protocol is not spoken here ({versions:?})",
                envelope.v
            )));
        }
        if envelope.from != self.peer {
            return Err(refused(format!(
                "it comes from {:?}, not {:?}",
                envelope.from, self.peer
            )));
        }
        if !valid_session(&envelope.session) || envelope.seq == 0 {
            return Err(refused("its session or its number is malformed"));
        }
        let Some(mac) = unhex(&envelope.mac) else {
            return Err(refused("its MAC is not hexadecimal"));
        };
        // In constant time; the body is not read before.
        mac_of(&self.key, envelope)
            .verify_slice(&mac)
            .map_err(|_| refused("its MAC is wrong"))?;
        let skew = envelope.at.abs_diff(now);
        if u128::from(skew) > MAX_SKEW.as_millis() {
            return Err(refused(format!(
                "it was sent {skew} ms away from now: check the clocks"
            )));
        }
        match &self.session {
            Some(session) if *session != envelope.session => {
                // A new session starts from 1, and a former one never
                // comes back (its messages would be replayed).
                if envelope.seq != 1 || self.retired.contains(&envelope.session) {
                    return Err(refused("another session, not from its start"));
                }
                self.retired.push(session.clone());
                if self.retired.len() > RETIRED_KEPT {
                    self.retired.remove(0);
                }
                self.session = Some(envelope.session.clone());
                self.highest = 0;
                self.seen = 0;
            }
            Some(_) => {}
            None => self.session = Some(envelope.session.clone()),
        }
        self.take(envelope.seq)?;
        Ok(serde_json::from_str(&envelope.body).ok())
    }

    /// Takes the number `seq`, once.
    fn take(&mut self, seq: u64) -> HostrixResult<()> {
        if seq > self.highest {
            let shift = seq - self.highest;
            self.seen = if shift >= WINDOW {
                0
            } else {
                self.seen << shift
            };
            self.seen |= 1;
            self.highest = seq;
            return Ok(());
        }
        let behind = self.highest - seq;
        if behind >= WINDOW {
            return Err(refused(format!(
                "number {seq} is too old (the highest is {})",
                self.highest
            )));
        }
        let bit = 1u128 << behind;
        if self.seen & bit != 0 {
            return Err(refused(format!("number {seq} was already received")));
        }
        self.seen |= bit;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
