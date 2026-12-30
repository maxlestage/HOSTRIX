//! The resources of the cloud: one model for all of them, and one way to
//! change them.
//!
//! A [`Resource`] is anything HOSTRIX manages for someone: a region, a zone,
//! a node, a volume, a network… Whatever it is, it has an identifier (UUID
//! v7), an owner, a state, a version that grows at each change, and who made
//! and changed it. What is particular to its kind is its `spec`.
//!
//! It is changed by an [`Operation`]: the key makes it idempotent (sent
//! twice, it is done once and answered twice the same), and the version it
//! expects makes conflicts explicit ([`Conflict`]), never silent.
//!
//! [`decide`] is the whole of the rules, and touches nothing: a store reads
//! the [`Facts`] and writes what it answers, in one transaction. The database
//! and the simulator of the tests both do, so they cannot differ.
//!
//! ```
//! use hostrix_contracts::cloud::{Facts, NewResource, Operation, ResourceKind, decide};
//!
//! let region = NewResource::new(ResourceKind::Region, "paris");
//! let operation = Operation::create("first-region", region);
//! let made = decide(&operation, chrono::Utc::now(), &Facts::default()).unwrap();
//! let made = made.resource;
//! assert_eq!(made.version, 1);
//! assert!(made.id.to_string().starts_with("reg_"));
//! ```

mod capacity;
mod contract;
mod copies;
mod database;
mod machine;
mod network;
mod place;

use std::fmt;
use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::id::{
    AppId, DeploymentId, InstanceId, OrganizationId, ProjectId, SnapshotId, UserId,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

pub use capacity::{Capacity, Exceeded, Meter, Quota, Usage};
pub use contract::{Contract, ContractVersion, Envelope};
pub use copies::{COPY_DISK, CopyFile, CopySource};
pub use database::{
    DatabaseArrived, DatabaseBackups, DatabaseBase, DatabaseFollows, DatabaseHost,
    DatabaseImported, DatabasePlan, DatabaseRestored, DatabaseSeen, DatabaseSource, DatabaseSpan,
    DatabaseSpec, DatabaseStandby, DatabaseState, DatabaseStatus, DatabaseSwitched,
    DatabaseUpdated, DatabaseUse, Engine, MAX_STANDBYS, SERVER_NAME, password_in,
};
pub use machine::{
    Checksum, Hypervisor, Image, MAX_VOLUMES, MachinePlan, MachineSnapshot, MachineSpec,
    MachineState, MachineStatus, MachineUse, Plugged, Power, Seen, VolumeSeen, VolumeSpec,
    VolumeStatus,
};
pub use network::{
    Behind, DEFAULT_GROUP, Entrance, Ipv4Net, Link, MAX_MEMBERS, Member, Name, NetworkPlan,
    NetworkRoute, NetworkSpec, OUTSIDE, Opening, Peer, Ports, Protocol, SecurityGroup,
    SecurityRule, Subnet, VpnKey, Wire, With, peer_mac, private_mac,
};
pub use place::{LOCAL_REGION, LOCAL_ZONE, RegionSpec, ZoneSpec, local_place};

/// The six planes of HOSTRIX. On one server they run together; they never
/// need to: what serves the applications goes on without what decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plane {
    /// The organisations, their projects, the regions, the quotas: what is
    /// true everywhere.
    GlobalControl,
    /// What decides in one region: the deployments, the nodes, the repairs.
    /// It goes on when the global one is lost.
    RegionalControl,
    /// Who may do what, the secrets, the isolation.
    Security,
    /// What runs the applications.
    Compute,
    /// What keeps the data.
    Data,
    /// What brings the visitors to the applications.
    NetworkEdge,
}

impl Plane {
    /// The six.
    pub const ALL: [Plane; 6] = [
        Plane::GlobalControl,
        Plane::RegionalControl,
        Plane::Security,
        Plane::Compute,
        Plane::Data,
        Plane::NetworkEdge,
    ];

    /// Its name, for people.
    pub fn title(self) -> &'static str {
        match self {
            Plane::GlobalControl => "Global Control",
            Plane::RegionalControl => "Regional Control",
            Plane::Security => "Security",
            Plane::Compute => "Compute",
            Plane::Data => "Data",
            Plane::NetworkEdge => "Network & Edge",
        }
    }

    /// Whether what is in this plane may use what is in `other`. Nothing that
    /// serves needs what decides, and a region needs no global one: that is
    /// what lets an application live through the loss of either.
    pub fn may_use(self, other: Plane) -> bool {
        match other {
            Plane::GlobalControl => self == Plane::GlobalControl,
            Plane::RegionalControl => {
                matches!(self, Plane::GlobalControl | Plane::RegionalControl)
            }
            _ => true,
        }
    }
}

macro_rules! kinds {
    ($($(#[$doc:meta])* $name:ident, $prefix:literal, $text:literal, $plane:ident;)*) => {
        /// What a resource is.
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        #[serde(rename_all = "snake_case")]
        pub enum ResourceKind {
            $($(#[$doc])* $name,)*
        }

        impl ResourceKind {
            /// Every kind.
            pub const ALL: &'static [ResourceKind] = &[$(ResourceKind::$name,)*];

            /// The prefix of its identifiers.
            pub const fn prefix(self) -> &'static str {
                match self { $(ResourceKind::$name => $prefix,)* }
            }

            /// Its name, for people and for the database.
            pub const fn text(self) -> &'static str {
                match self { $(ResourceKind::$name => $text,)* }
            }

            /// The plane that keeps it.
            pub const fn plane(self) -> Plane {
                match self { $(ResourceKind::$name => Plane::$plane,)* }
            }
        }
    };
}

kinds! {
    /// People and their projects.
    Organization, "org", "organization", GlobalControl;
    /// Applications that go together.
    Project, "prj", "project", GlobalControl;
    /// A place on Earth, with its own control plane.
    Region, "reg", "region", GlobalControl;
    /// A part of a region that fails on its own.
    AvailabilityZone, "zon", "availability_zone", GlobalControl;
    /// Nodes that work together, in a region.
    Cluster, "clu", "cluster", RegionalControl;
    /// A machine.
    Node, "nod", "node", RegionalControl;
    /// A virtual machine, a container or a process that runs.
    Instance, "ins", "instance", Compute;
    /// An application.
    Application, "app", "application", RegionalControl;
    /// A disk.
    Volume, "vol", "volume", Data;
    /// Files kept by name, in any number.
    Bucket, "bkt", "bucket", Data;
    /// A managed database.
    Database, "dbs", "database", Data;
    /// A private network.
    Network, "net", "network", NetworkEdge;
    /// The state of something at one moment.
    Snapshot, "snp", "snapshot", Data;
    /// A version put online.
    Deployment, "dep", "deployment", RegionalControl;
    /// The most someone may have.
    ResourceQuota, "quo", "resource_quota", GlobalControl;
    /// What was used, for how long.
    UsageRecord, "usg", "usage_record", GlobalControl;
}

impl ResourceKind {
    /// What it is inside of, when that is said by the model. A cluster and
    /// what depends on a place are in a zone or a region, as they choose.
    fn inside(self) -> &'static [ResourceKind] {
        match self {
            ResourceKind::Project => &[ResourceKind::Organization],
            ResourceKind::AvailabilityZone | ResourceKind::Cluster => &[ResourceKind::Region],
            ResourceKind::Node => &[ResourceKind::AvailabilityZone, ResourceKind::Cluster],
            _ => &[],
        }
    }

    /// Whether it cannot be without what it is inside of.
    fn needs_parent(self) -> bool {
        !self.inside().is_empty()
    }

    /// Whether it belongs to the installation, never to an organisation.
    pub fn is_shared(self) -> bool {
        matches!(
            self,
            ResourceKind::Organization | ResourceKind::Region | ResourceKind::AvailabilityZone
        )
    }
}

impl fmt::Display for ResourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl FromStr for ResourceKind {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|k| k.text() == s)
            .ok_or_else(|| HostrixError::invalid(format!("`{s}` is not a kind of resource")))
    }
}

/// The identifier of a resource of any kind: a UUID v7 and the prefix that
/// says the kind (`reg_0193…`). It reads the typed ones of `hostrix_core::id`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    kind: ResourceKind,
    uuid: Uuid,
}

impl ResourceId {
    /// A new one, ordered after those made before.
    pub fn new(kind: ResourceKind) -> Self {
        Self {
            kind,
            uuid: Uuid::now_v7(),
        }
    }

    /// What it names.
    pub fn kind(&self) -> ResourceKind {
        self.kind
    }

    /// The UUID inside.
    pub fn as_uuid(&self) -> &Uuid {
        &self.uuid
    }
}

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}_{}", self.kind.prefix(), self.uuid.simple())
    }
}

impl fmt::Debug for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for ResourceId {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        let not = || HostrixError::invalid(format!("`{s}` is not the identifier of a resource"));
        let (prefix, uuid) = s.split_once('_').ok_or_else(not)?;
        let kind = ResourceKind::ALL.iter().find(|k| k.prefix() == prefix);
        Ok(Self {
            kind: *kind.ok_or_else(not)?,
            uuid: Uuid::parse_str(uuid).map_err(|_| not())?,
        })
    }
}

impl Serialize for ResourceId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ResourceId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// The identifiers there were before are those of resources.
macro_rules! from_ids {
    ($($id:ty => $kind:ident,)*) => {$(
        impl From<$id> for ResourceId {
            fn from(id: $id) -> Self {
                Self { kind: ResourceKind::$kind, uuid: *id.as_uuid() }
            }
        }
    )*};
}

from_ids! {
    OrganizationId => Organization,
    ProjectId => Project,
    AppId => Application,
    DeploymentId => Deployment,
    InstanceId => Instance,
    SnapshotId => Snapshot,
}

/// Where a resource is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceState {
    /// Asked, not there yet.
    Pending,
    /// There, and works.
    Active,
    /// There, and works less well than it should.
    Degraded,
    /// Not heard from: nobody knows.
    Unreachable,
    /// Works, takes nothing new.
    Draining,
    /// Could not be made, or is broken.
    Failed,
    /// Being taken away: nothing brings it back.
    Deleting,
}

impl ResourceState {
    /// Every state.
    pub const ALL: [ResourceState; 7] = [
        ResourceState::Pending,
        ResourceState::Active,
        ResourceState::Degraded,
        ResourceState::Unreachable,
        ResourceState::Draining,
        ResourceState::Failed,
        ResourceState::Deleting,
    ];

    /// Its name.
    pub const fn text(self) -> &'static str {
        match self {
            ResourceState::Pending => "pending",
            ResourceState::Active => "active",
            ResourceState::Degraded => "degraded",
            ResourceState::Unreachable => "unreachable",
            ResourceState::Draining => "draining",
            ResourceState::Failed => "failed",
            ResourceState::Deleting => "deleting",
        }
    }

    /// Whether it may become `next`. What is being taken away stays so, and
    /// nothing goes back to not being there yet, except to try again.
    pub fn may_become(self, next: ResourceState) -> bool {
        match (self, next) {
            (ResourceState::Deleting, _) => false,
            (_, ResourceState::Pending) => self == ResourceState::Failed,
            (ResourceState::Pending, _) => matches!(
                next,
                ResourceState::Active | ResourceState::Failed | ResourceState::Deleting
            ),
            _ => self != next,
        }
    }

    /// Whether something new may be put in it.
    pub fn takes_more(self) -> bool {
        matches!(self, ResourceState::Active | ResourceState::Degraded)
    }
}

impl fmt::Display for ResourceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl FromStr for ResourceState {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        Self::ALL
            .into_iter()
            .find(|k| k.text() == s)
            .ok_or_else(|| HostrixError::invalid(format!("`{s}` is not a state")))
    }
}

/// Who made a resource and who changed it last; nobody: HOSTRIX itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audit {
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
    /// When it was last changed.
    pub updated_at: DateTime<Utc>,
    /// By whom.
    pub updated_by: Option<UserId>,
}

/// Anything HOSTRIX manages for someone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Resource {
    /// Its identifier, which says its kind.
    pub id: ResourceId,
    /// Its name: lower case, digits and dashes, unique among those of its
    /// kind, its owner and what it is inside of.
    pub name: String,
    /// The organisation it belongs to; none: the installation.
    pub organization: Option<OrganizationId>,
    /// What it is inside of.
    pub parent: Option<ResourceId>,
    /// Where it is in its life.
    pub state: ResourceState,
    /// 1 when made, one more at each change.
    pub version: u64,
    /// What it takes of the quota of its owner.
    #[serde(default)]
    pub capacity: Capacity,
    /// What is particular to its kind.
    pub spec: serde_json::Value,
    /// Who and when.
    pub audit: Audit,
}

impl Resource {
    /// What it is.
    pub fn kind(&self) -> ResourceKind {
        self.id.kind()
    }

    /// Its `spec`, as the type of its kind.
    pub fn spec<T: serde::de::DeserializeOwned>(&self) -> HostrixResult<T> {
        serde_json::from_value(self.spec.clone()).map_err(|e| {
            HostrixError::other(format!("the {} `{}` is not one: {e}", self.kind(), self.id))
        })
    }
}

/// A resource to make.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewResource {
    /// What it is.
    pub kind: ResourceKind,
    /// Its name.
    pub name: String,
    /// The organisation it belongs to.
    pub organization: Option<OrganizationId>,
    /// What it is inside of.
    pub parent: Option<ResourceId>,
    /// `pending` when something has to be made first, else `active`.
    pub state: ResourceState,
    /// What it takes.
    #[serde(default)]
    pub capacity: Capacity,
    /// What is particular to its kind.
    pub spec: serde_json::Value,
}

impl NewResource {
    /// One of the installation, active, with nothing particular.
    pub fn new(kind: ResourceKind, name: impl Into<String>) -> Self {
        Self {
            kind,
            name: name.into(),
            organization: None,
            parent: None,
            state: ResourceState::Active,
            capacity: Capacity::default(),
            spec: serde_json::json!({}),
        }
    }

    /// Of an organisation.
    pub fn of(mut self, organization: OrganizationId) -> Self {
        self.organization = Some(organization);
        self
    }

    /// Inside another one.
    pub fn inside(mut self, parent: ResourceId) -> Self {
        self.parent = Some(parent);
        self
    }

    /// Not there yet.
    pub fn pending(mut self) -> Self {
        self.state = ResourceState::Pending;
        self
    }

    /// Taking this of the quota.
    pub fn taking(mut self, capacity: Capacity) -> Self {
        self.capacity = capacity;
        self
    }

    /// With what is particular to its kind.
    pub fn spec(mut self, spec: &impl Serialize) -> HostrixResult<Self> {
        self.spec = serde_json::to_value(spec)
            .map_err(|e| HostrixError::other(format!("writing a {}: {e}", self.kind)))?;
        Ok(self)
    }
}

/// What is done to a resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "do")]
pub enum Change {
    /// Makes it.
    Create(NewResource),
    /// Changes what it is; what is not said stays.
    Update {
        /// Which one.
        id: ResourceId,
        /// The version it is changed from; none: whatever it is.
        expect: Option<u64>,
        /// Its new `spec`.
        spec: Option<serde_json::Value>,
        /// What it takes now.
        capacity: Option<Capacity>,
    },
    /// Changes where it is in its life.
    Move {
        /// Which one.
        id: ResourceId,
        /// The version it is changed from.
        expect: Option<u64>,
        /// Where to.
        to: ResourceState,
    },
    /// Takes it away for good; nothing may be left inside.
    Remove {
        /// Which one.
        id: ResourceId,
        /// The version it is removed at.
        expect: Option<u64>,
    },
}

/// A change, the key that makes it done once, and who asks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Operation {
    /// Chosen by who asks: the same key is the same operation, sent again.
    pub key: String,
    /// Who asks; nobody: HOSTRIX itself.
    pub by: Option<UserId>,
    /// What is done.
    pub change: Change,
}

/// The longest key.
const MAX_KEY: usize = 128;

impl Operation {
    /// Any change, by HOSTRIX itself.
    pub fn new(key: impl Into<String>, change: Change) -> Self {
        Self {
            key: key.into(),
            by: None,
            change,
        }
    }

    /// Makes `resource`.
    pub fn create(key: impl Into<String>, resource: NewResource) -> Self {
        Self::new(key, Change::Create(resource))
    }

    /// Asked by someone.
    pub fn by(mut self, user: Option<UserId>) -> Self {
        self.by = user;
        self
    }

    /// What is compared when a key comes again.
    pub fn fingerprint(&self) -> String {
        serde_json::to_string(&(&self.by, &self.change)).unwrap_or_default()
    }

    /// The resource changed; none when it is made.
    pub fn target(&self) -> Option<ResourceId> {
        match &self.change {
            Change::Create(_) => None,
            Change::Update { id, .. } | Change::Move { id, .. } | Change::Remove { id, .. } => {
                Some(*id)
            }
        }
    }
}

/// What a store answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    /// The resource after the operation; as it was last, when removed.
    pub resource: Resource,
    /// Whether it had been done before: nothing was done this time.
    pub again: bool,
}

/// Why an operation is refused, when it is not wrong in itself: what it asks
/// goes against what is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conflict {
    /// Someone changed it in the meantime.
    Stale {
        /// Which one.
        id: ResourceId,
        /// The version expected.
        expected: u64,
        /// The version it has.
        found: u64,
    },
    /// The name is taken.
    NameTaken {
        /// The kind.
        kind: ResourceKind,
        /// The name.
        name: String,
    },
    /// The key was that of another operation.
    KeyReused {
        /// The key.
        key: String,
    },
    /// It may not go from the state it is in to that one.
    State {
        /// Which one.
        id: ResourceId,
        /// Where it is.
        from: ResourceState,
        /// Where it was asked to go.
        to: ResourceState,
    },
    /// What it would be inside of takes nothing new.
    Closed {
        /// The parent.
        parent: ResourceId,
        /// Where it is in its life.
        state: ResourceState,
    },
    /// Something is still inside.
    NotEmpty {
        /// Which one.
        id: ResourceId,
        /// How many are inside.
        inside: u64,
    },
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Conflict::Stale {
                id,
                expected,
                found,
            } => write!(
                f,
                "{id} changed in the meantime: version {found}, not {expected}; read it again"
            ),
            Conflict::NameTaken { kind, name } => {
                write!(f, "there is already a {kind} named `{name}`")
            }
            Conflict::KeyReused { key } => {
                write!(f, "the key `{key}` was used for another operation")
            }
            Conflict::State { id, from, to } => {
                write!(f, "{id} is {from}: it cannot become {to}")
            }
            Conflict::Closed { parent, state } => {
                write!(f, "{parent} is {state}: it takes nothing new")
            }
            Conflict::NotEmpty { id, inside } => {
                write!(f, "{id} still holds {inside}: take them away first")
            }
        }
    }
}

impl From<Conflict> for HostrixError {
    fn from(conflict: Conflict) -> Self {
        HostrixError::Conflict(conflict.to_string())
    }
}

/// An operation done before.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    /// Its [`Operation::fingerprint`].
    pub fingerprint: String,
    /// What was answered.
    pub resource: Resource,
}

/// What [`decide`] has to know: what a store reads, in the transaction it
/// writes in.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// What was done with the key of the operation.
    pub done: Option<Done>,
    /// The resource changed.
    pub current: Option<Resource>,
    /// What the new one would be inside of.
    pub parent: Option<Resource>,
    /// Whether another has the name of the new one, in the same place.
    pub name_taken: bool,
    /// How many are inside the resource changed.
    pub inside: u64,
    /// The most the owner may have.
    pub quota: Option<Quota>,
    /// What the owner has.
    pub used: Usage,
}

/// What a store has to write.
#[derive(Debug, Clone, PartialEq)]
pub enum Write {
    /// Nothing.
    Nothing,
    /// The new resource.
    Insert,
    /// The resource, over the one that is there.
    Replace,
    /// The resource goes away.
    Delete,
}

/// What [`decide`] answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    /// What to answer.
    pub resource: Resource,
    /// What to write.
    pub write: Write,
}

/// The rules of every change, touching nothing.
pub fn decide(operation: &Operation, now: DateTime<Utc>, facts: &Facts) -> HostrixResult<Decision> {
    if operation.key.is_empty() || operation.key.len() > MAX_KEY {
        return Err(HostrixError::invalid(format!(
            "the key of an operation has 1 to {MAX_KEY} characters"
        )));
    }
    if let Some(done) = &facts.done {
        if done.fingerprint != operation.fingerprint() {
            return Err(Conflict::KeyReused {
                key: operation.key.clone(),
            }
            .into());
        }
        return Ok(Decision {
            resource: done.resource.clone(),
            write: Write::Nothing,
        });
    }
    let (id, expect) = match &operation.change {
        Change::Create(new) => return create(operation, new, now, facts),
        Change::Update { id, expect, .. }
        | Change::Move { id, expect, .. }
        | Change::Remove { id, expect } => (*id, *expect),
    };
    let Some(mut resource) = facts.current.clone() else {
        return Err(HostrixError::not_found(id.kind().text(), id));
    };
    if let Some(expected) = expect
        && expected != resource.version
    {
        return Err(Conflict::Stale {
            id,
            expected,
            found: resource.version,
        }
        .into());
    }
    let mut write = Write::Replace;
    match &operation.change {
        Change::Create(_) => {}
        Change::Update { spec, capacity, .. } => {
            if resource.state == ResourceState::Deleting {
                return Err(Conflict::State {
                    id,
                    from: resource.state,
                    to: ResourceState::Active,
                }
                .into());
            }
            if let Some(capacity) = capacity {
                admit(facts, &resource.capacity, capacity, None)?;
                resource.capacity = *capacity;
            }
            if let Some(spec) = spec {
                place::check_spec(resource.kind(), spec)?;
                resource.spec = spec.clone();
            }
        }
        Change::Move { to, .. } => {
            if !resource.state.may_become(*to) {
                return Err(Conflict::State {
                    id,
                    from: resource.state,
                    to: *to,
                }
                .into());
            }
            resource.state = *to;
        }
        Change::Remove { .. } => {
            if facts.inside > 0 {
                return Err(Conflict::NotEmpty {
                    id,
                    inside: facts.inside,
                }
                .into());
            }
            write = Write::Delete;
        }
    }
    resource.version += 1;
    resource.audit.updated_at = now;
    resource.audit.updated_by = operation.by;
    Ok(Decision { resource, write })
}

/// Checks a name: lower case, digits and dashes.
fn check_name(kind: ResourceKind, name: &str) -> HostrixResult<()> {
    let fine = (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if fine {
        return Ok(());
    }
    Err(HostrixError::invalid(format!(
        "`{name}` is not a valid {kind} name: 1 to 40 lower-case letters, digits and dashes, not starting or ending with a dash"
    )))
}

fn create(
    operation: &Operation,
    new: &NewResource,
    now: DateTime<Utc>,
    facts: &Facts,
) -> HostrixResult<Decision> {
    let kind = new.kind;
    check_name(kind, &new.name)?;
    if kind.is_shared() && new.organization.is_some() {
        return Err(HostrixError::invalid(format!(
            "a {kind} belongs to the installation, not to an organisation"
        )));
    }
    if !matches!(new.state, ResourceState::Pending | ResourceState::Active) {
        return Err(HostrixError::invalid(format!(
            "a {kind} begins pending or active, not {}",
            new.state
        )));
    }
    place::check_spec(kind, &new.spec)?;
    match new.parent {
        Some(parent) => {
            let inside = kind.inside();
            if !inside.is_empty() && !inside.contains(&parent.kind()) {
                return Err(HostrixError::invalid(format!(
                    "a {kind} is not inside a {}",
                    parent.kind()
                )));
            }
            let Some(found) = &facts.parent else {
                return Err(HostrixError::not_found(parent.kind().text(), parent));
            };
            if !found.state.takes_more() {
                return Err(Conflict::Closed {
                    parent,
                    state: found.state,
                }
                .into());
            }
            // What belongs to someone holds nothing of someone else.
            if found.organization.is_some() && found.organization != new.organization {
                return Err(HostrixError::not_found(parent.kind().text(), parent));
            }
        }
        None if kind.needs_parent() => {
            return Err(HostrixError::invalid(format!(
                "a {kind} is inside a {}: say which",
                kind.inside()[0]
            )));
        }
        None => {}
    }
    if facts.name_taken {
        return Err(Conflict::NameTaken {
            kind,
            name: new.name.clone(),
        }
        .into());
    }
    admit(facts, &Capacity::default(), &new.capacity, Some(kind))?;
    Ok(Decision {
        resource: Resource {
            id: ResourceId::new(kind),
            name: new.name.clone(),
            organization: new.organization,
            parent: new.parent,
            state: new.state,
            version: 1,
            capacity: new.capacity,
            spec: new.spec.clone(),
            audit: Audit {
                created_at: now,
                created_by: operation.by,
                updated_at: now,
                updated_by: operation.by,
            },
        },
        write: Write::Insert,
    })
}

/// Whether the owner may go from `before` to `after`, with one more `kind`.
fn admit(
    facts: &Facts,
    before: &Capacity,
    after: &Capacity,
    kind: Option<ResourceKind>,
) -> HostrixResult<()> {
    let Some(quota) = &facts.quota else {
        return Ok(());
    };
    let mut asked = Usage::default();
    asked.add_capacity(&after.beyond(before))?;
    if let Some(meter) = kind.and_then(Meter::of) {
        asked.add(meter, 1)?;
    }
    quota.admit(&facts.used, &asked)
}

/// Which resources to list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    /// Of this kind only.
    pub kind: Option<ResourceKind>,
    /// Of this owner only.
    pub organization: Option<OrganizationId>,
    /// Inside this one only.
    pub parent: Option<ResourceId>,
}

impl Filter {
    /// Those of a kind.
    pub fn kind(kind: ResourceKind) -> Self {
        Self {
            kind: Some(kind),
            ..Self::default()
        }
    }

    /// Of an organisation.
    pub fn of(mut self, organization: OrganizationId) -> Self {
        self.organization = Some(organization);
        self
    }

    /// Inside another one.
    pub fn inside(mut self, parent: ResourceId) -> Self {
        self.parent = Some(parent);
        self
    }

    /// Whether `resource` is one of them.
    pub fn keeps(&self, resource: &Resource) -> bool {
        self.kind.is_none_or(|k| k == resource.kind())
            && self
                .organization
                .is_none_or(|o| Some(o) == resource.organization)
            && self.parent.is_none_or(|p| Some(p) == resource.parent)
    }
}

/// Where the resources are kept: the database of a control plane, or the
/// simulator of the tests.
#[async_trait]
pub trait ResourceStore: Send + Sync {
    /// Does an operation, once, in one transaction.
    async fn apply(&self, operation: &Operation) -> HostrixResult<Applied>;

    /// One resource.
    async fn get(&self, id: ResourceId) -> HostrixResult<Resource>;

    /// Those of a filter, the oldest first.
    async fn list(&self, filter: &Filter) -> HostrixResult<Vec<Resource>>;

    /// What an organisation may have, and what it has.
    async fn quota(&self, organization: OrganizationId) -> HostrixResult<(Option<Quota>, Usage)>;
}

/// What `resources` take together.
pub fn usage_of<'a>(resources: impl IntoIterator<Item = &'a Resource>) -> HostrixResult<Usage> {
    let mut used = Usage::default();
    for resource in resources {
        used.add_capacity(&resource.capacity)?;
        if let Some(meter) = Meter::of(resource.kind()) {
            used.add(meter, 1)?;
        }
    }
    Ok(used)
}

#[cfg(test)]
mod tests;
