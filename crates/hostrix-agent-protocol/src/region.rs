//! What the global Control Plane and the Control Plane of a region (a
//! *cluster*: a server of HOSTRIX of its own, with its applications and its
//! nodes) say to each other.
//!
//! The same frames, MACs, sequences and channel as the nodes ([`crate`]),
//! with a vocabulary, a certificate and a key of their own: a cluster cannot
//! pass for a node, nor a node for a cluster.
//!
//! The cluster calls; nothing has to be opened in its region. It says what
//! it runs ([`Report`]) and what happened there, numbered, until it is
//! acknowledged. It is given [`Order`]s, each with an identifier and an end:
//! asked again after a cut, an order is done once, and past its end not at
//! all. Neither needs the other to go on.
//!
//! What leaves a region is names, states, commits, and why something failed:
//! never a variable, a secret, a log nor the data of an application. Its audit
//! log (who did what, from where) leaves it too when it chose so.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::id::AppId;
use serde::{Deserialize, Serialize};

use crate::{Capacity, Envelope, Receiver, Sender};

/// The versions spoken between regions, the newest last.
///
/// - 1: what runs, the orders, the events, the next certificate;
/// - 2: the next certificate given with the authorities to trust
///   ([`RegionMessage::Certificate`]), and answered
///   ([`RegionMessage::Kept`]);
/// - 3: the audit log of a region that chose it, entry by entry
///   ([`RegionMessage::Audit`]).
pub const VERSIONS: &[u16] = &[1, 2, 3];

/// The first version whose regions take the authorities to trust.
pub const TAKES_AUTHORITIES: u16 = 2;

/// The first version where a region may give its audit log.
pub const TAKES_AUDIT: u16 = 3;

/// The most applications of a report.
pub const MAX_APPS: usize = 2000;

/// The most bytes of events in one message.
pub const EVENTS_PART: usize = 256 * 1024;

/// An application of a region, in one of its environments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningApp {
    /// Its identifier there, as its events say it.
    pub id: AppId,
    /// Its name.
    pub name: String,
    /// The environment.
    pub environment: String,
    /// The commit that serves there; `None`: nothing was deployed.
    pub commit: Option<String>,
    /// The number of its release.
    pub version: Option<i64>,
}

/// A node of a region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionNode {
    /// Its name.
    pub name: String,
    /// `registered`, `online` or `lost`.
    pub state: String,
}

/// What a region runs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    /// Its applications, at most [`MAX_APPS`].
    pub apps: Vec<RunningApp>,
    /// How many it has in all.
    pub total: usize,
    /// Its nodes besides its own server.
    pub nodes: Vec<RegionNode>,
}

impl Report {
    /// The commit that serves `app` in `environment`.
    pub fn commit(&self, app: &str, environment: &str) -> Option<&str> {
        self.apps
            .iter()
            .find(|a| a.name == app && a.environment == environment)?
            .commit
            .as_deref()
    }
}

/// An entry of an audit log, by its number and its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditMark {
    /// Its number.
    pub seq: i64,
    /// Its hash, that holds all those before.
    pub hash: String,
}

/// An event of a region, numbered there. In JSON as it is: one of a kind
/// that this build does not know is kept and acknowledged too, and never
/// holds back those after it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegionEvent {
    /// Its number, never used twice.
    pub seq: u64,
    /// The event.
    pub event: serde_json::Value,
}

/// What the global Control Plane may ask of a region: what a person may ask
/// of an application already there, and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Work {
    /// Deploys an application again.
    Deploy {
        /// The application.
        app: String,
        /// Its environment.
        environment: String,
        /// The commit; `None`: the last of its branch.
        #[serde(default)]
        commit: Option<String>,
    },
    /// Starts its instances again.
    Restart {
        /// The application.
        app: String,
    },
    /// Changes how many instances it has.
    Scale {
        /// The application.
        app: String,
        /// Its environment.
        environment: String,
        /// How many.
        instances: u16,
    },
}

impl Work {
    /// The application it is about.
    pub fn app(&self) -> &str {
        match self {
            Work::Deploy { app, .. } | Work::Restart { app } | Work::Scale { app, .. } => app,
        }
    }
}

/// Something to do, once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    /// Its identifier: asked twice, it is done once.
    pub id: String,
    /// What to do.
    pub work: Work,
    /// The commit that served when it was decided: when another does now,
    /// the order is refused, someone decided otherwise there. `None`: not
    /// looked at.
    #[serde(default)]
    pub expect: Option<String>,
    /// Not done past this.
    pub until: DateTime<Utc>,
}

/// What became of an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    /// Done: what follows is said by the events of the region.
    Done,
    /// Refused: what it was decided on is no longer so.
    Conflict,
    /// Came past its end.
    Expired,
    /// Could not be done, or is not known to have been.
    Failed,
    /// A newer peer's.
    #[serde(other)]
    Unknown,
}

/// What a region answers to an order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// What became of it.
    pub ending: Ending,
    /// Why, or what was done, for people.
    pub said: String,
}

impl Answer {
    /// An answer.
    pub fn new(ending: Ending, said: impl Into<String>) -> Self {
        Answer {
            ending,
            said: said.into(),
        }
    }
}

/// A message between the global Control Plane and a region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RegionMessage {
    /// A region arrives: the first message of its connection.
    Hello {
        /// The versions it speaks.
        versions: Vec<u16>,
        /// The version of its software.
        software: String,
        /// Whether it takes orders.
        orders: bool,
    },
    /// It is welcomed.
    Welcome {
        /// The version both speak.
        version: u16,
        /// The highest number of its events already known.
        upto: u64,
        /// The number of the server that leads the Control Plane, greater than
        /// the one of every leader before; 0: it is on one server, or older
        /// than this.
        #[serde(default, skip_serializing_if = "crate::is_zero")]
        fence: u64,
        /// How far its audit log was collected (version 3); `None`: nothing
        /// was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audit: Option<AuditMark>,
    },
    /// It is refused.
    Refused {
        /// Why.
        reason: String,
    },
    /// A region is alive. Answered by an [`RegionMessage::Ack`]: each side
    /// knows that the other hears it.
    Heartbeat {
        /// What its server has free.
        capacity: Capacity,
    },
    /// What a region runs: after its hello, and each time it changes.
    Report {
        /// What it runs.
        report: Report,
    },
    /// What happened in a region, sent again until acknowledged.
    Events {
        /// The events, numbered there.
        events: Vec<RegionEvent>,
    },
    /// The events of the region are known up to `upto`.
    Ack {
        /// The highest number received.
        upto: u64,
    },
    /// Something to do.
    Order {
        /// What.
        order: Order,
    },
    /// What became of an order, sent again each time it is asked again.
    Answered {
        /// The order.
        id: String,
        /// What became of it.
        answer: Answer,
    },
    /// The next certificate of the region: its own ends soon.
    Certificate {
        /// The certificate.
        cert_pem: String,
        /// Its key.
        key_pem: String,
        /// The certificates of the authorities to trust from now on
        /// (version 2); `None`: the same as before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ca_pem: Option<String>,
    },
    /// The region keeps the certificate it was given (version 2).
    Kept,
    /// The next entries of the audit log of a region (version 3).
    Audit {
        /// The entries, in order, as its database keeps them.
        entries: Vec<serde_json::Value>,
        /// Whether they are the first ones: its log no longer goes on from
        /// what was collected.
        restarted: bool,
    },
    /// They are kept: how far its audit log is collected (version 3).
    AuditKept {
        /// How far.
        mark: AuditMark,
    },
    /// A message this build does not know (a newer peer's): not answered.
    #[serde(other)]
    Unknown,
}

/// `message`, sealed by `sender` at `at` (milliseconds since 1970).
pub fn seal(sender: &mut Sender, message: &RegionMessage, at: i64) -> HostrixResult<Envelope> {
    sender.seal_as(message, at)
}

/// The message of `envelope`, received at `now`, checked by `receiver`.
pub fn open(
    receiver: &mut Receiver,
    envelope: &Envelope,
    now: i64,
) -> HostrixResult<RegionMessage> {
    Ok(receiver
        .open_as(envelope, now, VERSIONS)?
        .unwrap_or(RegionMessage::Unknown))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_message_is_checked_read_once_and_a_newer_one_is_unknown() {
        let key = [7; 32];
        let mut sender = Sender::new(key, "paris", 1).unwrap();
        let mut receiver = Receiver::new(key, "paris");
        let order = RegionMessage::Order {
            order: Order {
                id: "1".into(),
                work: Work::Restart { app: "shop".into() },
                expect: None,
                until: DateTime::UNIX_EPOCH,
            },
        };
        let envelope = seal(&mut sender, &order, 0).unwrap();
        assert_eq!(open(&mut receiver, &envelope, 0).unwrap(), order);
        assert!(open(&mut receiver, &envelope, 0).is_err(), "a replay");
        let newer = sender.seal_body(r#"{"type":"teleport"}"#.into(), 0);
        let read = open(&mut receiver, &newer, 0).unwrap();
        assert_eq!(read, RegionMessage::Unknown);
        let mut changed = seal(&mut sender, &order, 0).unwrap();
        changed.body = changed.body.replace("shop", "bank");
        assert!(open(&mut receiver, &changed, 0).is_err(), "a change");
        let ending: Ending = serde_json::from_str(r#""postponed""#).unwrap();
        assert_eq!(ending, Ending::Unknown);
    }

    #[test]
    fn a_version_not_spoken_between_regions_is_refused() {
        let key = [7; 32];
        let mut sender = Sender::new(key, "paris", TAKES_AUDIT + 1).unwrap();
        let hello = RegionMessage::Heartbeat {
            capacity: Capacity::default(),
        };
        let envelope = seal(&mut sender, &hello, 0).unwrap();
        assert!(open(&mut Receiver::new(key, "paris"), &envelope, 0).is_err());
    }
}
