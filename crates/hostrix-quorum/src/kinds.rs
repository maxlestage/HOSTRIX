//! What the members agree on, and the words they use.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The largest part of an object in one entry of the log.
pub const PART: usize = 256 * 1024;

/// Bytes, in base64 where they are written as JSON.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        STANDARD
            .decode(text)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

/// A change of the objects the members keep, in the order of the log.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    // The `term` of each is the one its leader was elected for: what a former
    // leader asked is refused, even when it leads again since.
    /// A part of an object, given in order. The object takes the place of the
    /// one of its name with its last part, at once: never half of it.
    Put {
        /// The term of the leader that asks.
        term: u64,
        /// Its name.
        name: String,
        /// The upload the part belongs to.
        upload: String,
        /// The number of the part, from 0.
        part: u32,
        /// Whether it is the last one.
        last: bool,
        /// The bytes.
        data: Bytes,
    },
    /// Removes an object; nothing when there is none.
    Delete {
        /// The term of the leader that asks.
        term: u64,
        /// Its name.
        name: String,
    },
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::Put {
                name, part, data, ..
            } => write!(f, "put {name} (part {part}, {} bytes)", data.0.len()),
            Command::Delete { name, .. } => write!(f, "delete {name}"),
        }
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// What became of a [`Command`], the same on every member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// It is done.
    Done,
    /// The part does not follow the one before, or the leader that asked is
    /// not the one of the entry any more.
    Refused,
}

/// A server of the quorum, as the others know it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Peer {
    /// Its name.
    pub name: String,
    /// Where it listens (`cloud-2.example.com:7444`).
    pub address: String,
}

openraft::declare_raft_types!(
    /// The types of the log.
    pub Kinds:
        D = Command,
        R = Outcome,
        NodeId = u64,
        Node = Peer,
        // One leader at most is elected for a term: its number is enough to
        // tell its orders from those of any other.
        LeaderId = openraft::impls::leader_id_std::LeaderId<Self::Term, Self::NodeId>,
);

/// The log.
pub type LogId = openraft::type_config::alias::LogIdOf<Kinds>;
/// A vote.
pub type Vote = openraft::type_config::alias::VoteOf<Kinds>;
/// An entry of the log.
pub type Entry = openraft::type_config::alias::EntryOf<Kinds>;
/// Who the members are, and since which entry.
pub type Membership = openraft::type_config::alias::StoredMembershipOf<Kinds>;
/// What a copy of the objects holds.
pub type ImageMeta = openraft::type_config::alias::SnapshotMetaOf<Kinds>;

/// An object, or the unfinished upload of one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Object {
    /// Its name.
    pub name: String,
    /// The upload it came with.
    pub upload: String,
    /// Whether every part is there.
    pub whole: bool,
    /// Its parts.
    pub parts: Vec<Bytes>,
}

/// Every object at a point of the log: what a member too far behind gets.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Image(pub Vec<Object>);
