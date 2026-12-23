//! The contracts between the domains, and their versions: two parts of
//! HOSTRIX of different ages know whether they understand each other before
//! they act on anything.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use hostrix_core::error::{HostrixError, HostrixResult};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The version of a contract: `1.4`. The first number grows when what was
/// understood no longer is, the second when something is added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContractVersion {
    /// Grows when older ones no longer understand.
    pub major: u16,
    /// Grows when something is added.
    pub minor: u16,
}

impl fmt::Display for ContractVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl FromStr for ContractVersion {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        let read = || {
            let (major, minor) = s.split_once('.')?;
            Some(Self {
                major: major.parse().ok()?,
                minor: minor.parse().ok()?,
            })
        };
        read()
            .ok_or_else(|| HostrixError::invalid(format!("`{s}` is not the version of a contract")))
    }
}

impl Serialize for ContractVersion {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ContractVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// What two domains agree on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contract {
    /// Its name (`hostrix.resources`).
    pub name: &'static str,
    /// The version spoken here.
    pub version: ContractVersion,
}

impl Contract {
    /// The resources and the operations on them.
    pub const RESOURCES: Contract = Contract {
        name: "hostrix.resources",
        version: ContractVersion { major: 1, minor: 0 },
    };

    /// Puts `body` in an envelope of this contract.
    pub fn wrap<T>(&self, sent_at: DateTime<Utc>, body: T) -> Envelope<T> {
        Envelope {
            contract: self.name.to_owned(),
            version: self.version,
            sent_at,
            body,
        }
    }

    /// Takes the body out, if this side understands it: the same contract
    /// and the same first number. A newer second number is fine, what was
    /// added is ignored.
    pub fn open<T>(&self, envelope: Envelope<T>) -> HostrixResult<T> {
        if envelope.contract != self.name {
            return Err(HostrixError::invalid(format!(
                "`{}` was expected, not `{}`",
                self.name, envelope.contract
            )));
        }
        if envelope.version.major != self.version.major {
            return Err(HostrixError::Conflict(format!(
                "{} {} is not understood here, where {} is spoken: bring the older side up to date",
                self.name, envelope.version, self.version
            )));
        }
        Ok(envelope.body)
    }
}

/// What goes from one domain to another.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope<T> {
    /// The name of the contract.
    pub contract: String,
    /// The version it was written with.
    pub version: ContractVersion,
    /// When it was sent.
    pub sent_at: DateTime<Utc>,
    /// What is said.
    pub body: T,
}
