//! The resources of the cloud: the rules are those of
//! `hostrix_contracts::cloud::decide`; this reads what they need and writes
//! what they answer, in one transaction.

use async_trait::async_trait;
use chrono::Duration;
use hostrix_contracts::cloud::{
    Applied, Audit, Change, Done, Facts, Filter, Operation, Quota, Resource, ResourceId,
    ResourceKind, ResourceStore, Usage, Write, decide, local_place, usage_of,
};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;
use nuage::EmbeddedTransaction;

use super::Stores;
use crate::db_error;
use crate::models::{OperationRecord, ResourceRecord};

/// How long the key of an operation is remembered.
const KEYS_KEPT: Duration = Duration::days(7);

/// The regions, the zones, and everything made since in the same model.
#[derive(Debug, Clone)]
pub struct Resources(Stores);

impl Stores {
    /// The resources of the cloud.
    pub fn resources(&self) -> Resources {
        Resources(self.clone())
    }
}

/// What the rules said, or what the database did not let be read.
type Outcome<T> = memoire_orm::Result<HostrixResult<T>>;

fn json<T: serde::Serialize>(value: &T) -> HostrixResult<String> {
    serde_json::to_string(value).map_err(|e| HostrixError::other(format!("writing JSON: {e}")))
}

fn read<T: serde::de::DeserializeOwned>(what: &str, text: &str) -> HostrixResult<T> {
    serde_json::from_str(text)
        .map_err(|e| HostrixError::other(format!("reading {what} in the database: {e}")))
}

/// What is unique: once each in the same place.
fn place(
    kind: ResourceKind,
    organization: Option<OrganizationId>,
    parent: Option<ResourceId>,
    name: &str,
) -> String {
    let owner = organization.map(|o| o.to_string()).unwrap_or_default();
    let parent = parent.map(|p| p.to_string()).unwrap_or_default();
    format!("{kind}/{owner}/{parent}/{name}")
}

impl TryFrom<&Resource> for ResourceRecord {
    type Error = HostrixError;

    fn try_from(r: &Resource) -> HostrixResult<Self> {
        Ok(Self {
            id: r.id.to_string(),
            kind: r.kind().text().to_owned(),
            name: r.name.clone(),
            organization: r.organization,
            parent: r.parent.map(|p| p.to_string()),
            place: place(r.kind(), r.organization, r.parent, &r.name),
            state: r.state.text().to_owned(),
            version: i64::try_from(r.version)
                .map_err(|_| HostrixError::other("a version beyond what is stored"))?,
            capacity: json(&r.capacity)?,
            spec: json(&r.spec)?,
            created_at: r.audit.created_at,
            created_by: r.audit.created_by,
            updated_at: r.audit.updated_at,
            updated_by: r.audit.updated_by,
        })
    }
}

impl TryFrom<ResourceRecord> for Resource {
    type Error = HostrixError;

    fn try_from(r: ResourceRecord) -> HostrixResult<Self> {
        Ok(Self {
            id: r.id.parse()?,
            organization: r.organization,
            parent: r.parent.map(|p| p.parse()).transpose()?,
            state: r.state.parse()?,
            version: u64::try_from(r.version)
                .map_err(|_| HostrixError::other(format!("the version of {}", r.id)))?,
            capacity: read("a capacity", &r.capacity)?,
            spec: read("a resource", &r.spec)?,
            audit: Audit {
                created_at: r.created_at,
                created_by: r.created_by,
                updated_at: r.updated_at,
                updated_by: r.updated_by,
            },
            name: r.name,
        })
    }
}

fn all(records: Vec<ResourceRecord>) -> HostrixResult<Vec<Resource>> {
    records.into_iter().map(Resource::try_from).collect()
}

/// What an owner may have and has, among its resources.
fn quota_in(theirs: &[Resource]) -> HostrixResult<(Option<Quota>, Usage)> {
    let mut kept = theirs.iter();
    let quota = kept.find(|r| r.kind() == ResourceKind::ResourceQuota);
    Ok((quota.map(Resource::spec).transpose()?, usage_of(theirs)?))
}

/// One resource, in the transaction.
async fn one(tx: &EmbeddedTransaction, id: Option<ResourceId>) -> Outcome<Option<Resource>> {
    let Some(id) = id else {
        return Ok(Ok(None));
    };
    let found = ResourceRecord::find(tx, id.to_string()).await?;
    Ok(found.map(Resource::try_from).transpose())
}

macro_rules! or_refused {
    ($outcome:expr) => {
        match $outcome {
            Ok(value) => value,
            Err(refused) => return Ok(Err(refused)),
        }
    };
}

async fn facts(tx: &EmbeddedTransaction, operation: &Operation) -> Outcome<Facts> {
    let mut facts = Facts::default();
    if let Some(done) = OperationRecord::find(tx, operation.key.clone()).await? {
        facts.done = Some(Done {
            resource: or_refused!(read("an operation", &done.answer)),
            fingerprint: done.fingerprint,
        });
        return Ok(Ok(facts));
    }
    facts.current = or_refused!(one(tx, operation.target()).await?);
    let owner = if let Change::Create(new) = &operation.change {
        facts.parent = or_refused!(one(tx, new.parent).await?);
        let place = place(new.kind, new.organization, new.parent, &new.name);
        facts.name_taken = ResourceRecord::query()
            .filter(ResourceRecord::PLACE.eq(place))
            .first(tx)
            .await?
            .is_some();
        new.organization
    } else {
        facts.current.as_ref().and_then(|r| r.organization)
    };
    if let Some(id) = operation.target() {
        let inside = ResourceRecord::query()
            .filter(ResourceRecord::PARENT.eq(id.to_string()))
            .all(tx)
            .await?;
        facts.inside = inside.len() as u64;
    }
    if let Some(owner) = owner {
        let theirs = ResourceRecord::query()
            .filter(ResourceRecord::ORGANIZATION.eq(owner))
            .all(tx)
            .await?;
        (facts.quota, facts.used) = or_refused!(all(theirs).and_then(|r| quota_in(&r)));
    }
    Ok(Ok(facts))
}

async fn apply_in(
    tx: &EmbeddedTransaction,
    operation: &Operation,
    now: chrono::DateTime<chrono::Utc>,
) -> Outcome<Applied> {
    let facts = or_refused!(facts(tx, operation).await?);
    let decision = or_refused!(decide(operation, now, &facts));
    let resource = decision.resource;
    let mut record = or_refused!(ResourceRecord::try_from(&resource));
    match decision.write {
        Write::Nothing => {
            return Ok(Ok(Applied {
                resource,
                again: true,
            }));
        }
        Write::Insert => {
            record.insert(tx).await?;
        }
        Write::Replace => {
            record.update(tx).await?;
        }
        Write::Delete => {
            ResourceRecord::delete_by_key(tx, record.id).await?;
        }
    }
    let mut done = OperationRecord {
        key: operation.key.clone(),
        fingerprint: operation.fingerprint(),
        answer: or_refused!(json(&resource)),
        at: now,
    };
    done.insert(tx).await?;
    Ok(Ok(Applied {
        resource,
        again: false,
    }))
}

impl Resources {
    /// The region and the zone of this server, made at its first start; the
    /// region.
    pub async fn ensure_local(&self) -> HostrixResult<Resource> {
        let kept = self.list(&Filter::kind(ResourceKind::Region)).await?;
        let there = |r: &Resource| r.name == hostrix_contracts::cloud::LOCAL_REGION;
        let (region, zone) = local_place();
        let region = match kept.into_iter().find(there) {
            Some(region) => region,
            None => self.apply(&region).await?.resource,
        };
        let zones = Filter::kind(ResourceKind::AvailabilityZone).inside(region.id);
        if self.list(&zones).await?.is_empty() {
            self.apply(&zone(region.id)).await?;
        }
        Ok(region)
    }

    /// Forgets the keys of the operations of long ago. Answers how many.
    pub async fn forget_operations(&self) -> HostrixResult<u64> {
        OperationRecord::delete_many()
            .filter(OperationRecord::AT.lt(self.0.now() - KEYS_KEPT))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }
}

#[async_trait]
impl ResourceStore for Resources {
    async fn apply(&self, operation: &Operation) -> HostrixResult<Applied> {
        let now = self.0.now();
        self.0
            .database()
            .transaction(|tx| {
                let operation = operation.clone();
                Box::pin(async move { apply_in(tx, &operation, now).await })
            })
            .await
            .map_err(db_error)?
    }

    async fn get(&self, id: ResourceId) -> HostrixResult<Resource> {
        ResourceRecord::find(self.0.db(), id.to_string())
            .await
            .map_err(db_error)?
            .ok_or_else(|| HostrixError::not_found(id.kind().text(), id))?
            .try_into()
    }

    async fn list(&self, filter: &Filter) -> HostrixResult<Vec<Resource>> {
        let mut query = ResourceRecord::query();
        if let Some(kind) = filter.kind {
            query = query.filter(ResourceRecord::KIND.eq(kind.text().to_owned()));
        }
        if let Some(organization) = filter.organization {
            query = query.filter(ResourceRecord::ORGANIZATION.eq(organization));
        }
        if let Some(parent) = filter.parent {
            query = query.filter(ResourceRecord::PARENT.eq(parent.to_string()));
        }
        let mut found = all(query.all(self.0.db()).await.map_err(db_error)?)?;
        found.sort_by_key(|r| *r.id.as_uuid());
        Ok(found)
    }

    async fn quota(&self, organization: OrganizationId) -> HostrixResult<(Option<Quota>, Usage)> {
        let theirs = Filter {
            organization: Some(organization),
            ..Filter::default()
        };
        quota_in(&self.list(&theirs).await?)
    }
}
