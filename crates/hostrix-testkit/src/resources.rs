//! The simulator of the store of the resources, and what every store has to
//! do: the database passes the same checks.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_contracts::cloud::{
    Applied, Capacity, Change, Done, Facts, Filter, Meter, NewResource, Operation, Quota, Resource,
    ResourceId, ResourceKind, ResourceState, ResourceStore, Usage, Write, decide, local_place,
    usage_of,
};
use hostrix_contracts::prelude::*;

#[derive(Default)]
struct Kept {
    resources: BTreeMap<ResourceId, Resource>,
    done: BTreeMap<String, Done>,
}

/// The resources in memory: the same rules as the database, nothing on disk.
pub struct MemoryResources {
    kept: Mutex<Kept>,
    clock: SharedClock,
}

impl MemoryResources {
    /// With nothing yet, at the time of `clock`.
    pub fn new(clock: SharedClock) -> Self {
        Self {
            kept: Mutex::default(),
            clock,
        }
    }

    fn read<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> T {
        f(&mut self.kept.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Kept {
    fn quota(&self, owner: OrganizationId) -> HostrixResult<(Option<Quota>, Usage)> {
        let theirs = || {
            let all = self.resources.values();
            all.filter(move |r| r.organization == Some(owner))
        };
        let quota = theirs().find(|r| r.kind() == ResourceKind::ResourceQuota);
        Ok((quota.map(Resource::spec).transpose()?, usage_of(theirs())?))
    }

    fn facts(&self, operation: &Operation) -> HostrixResult<Facts> {
        let mut facts = Facts {
            done: self.done.get(&operation.key).cloned(),
            current: operation
                .target()
                .and_then(|id| self.resources.get(&id).cloned()),
            ..Facts::default()
        };
        let mut owner = facts.current.as_ref().and_then(|r| r.organization);
        if let Change::Create(new) = &operation.change {
            facts.parent = new.parent.and_then(|id| self.resources.get(&id).cloned());
            facts.name_taken = self.resources.values().any(|r| {
                r.kind() == new.kind
                    && r.name == new.name
                    && r.organization == new.organization
                    && r.parent == new.parent
            });
            owner = new.organization;
        }
        if let Some(id) = operation.target() {
            let all = self.resources.values();
            facts.inside = all.filter(|r| r.parent == Some(id)).count() as u64;
        }
        if let Some(owner) = owner {
            (facts.quota, facts.used) = self.quota(owner)?;
        }
        Ok(facts)
    }
}

#[async_trait]
impl ResourceStore for MemoryResources {
    async fn apply(&self, operation: &Operation) -> HostrixResult<Applied> {
        let now = self.clock.now();
        self.read(|kept| {
            let facts = kept.facts(operation)?;
            let decision = decide(operation, now, &facts)?;
            let resource = decision.resource;
            match decision.write {
                Write::Nothing => {
                    return Ok(Applied {
                        resource,
                        again: true,
                    });
                }
                Write::Insert | Write::Replace => {
                    kept.resources.insert(resource.id, resource.clone());
                }
                Write::Delete => {
                    kept.resources.remove(&resource.id);
                }
            }
            let done = Done {
                fingerprint: operation.fingerprint(),
                resource: resource.clone(),
            };
            kept.done.insert(operation.key.clone(), done);
            Ok(Applied {
                resource,
                again: false,
            })
        })
    }

    async fn get(&self, id: ResourceId) -> HostrixResult<Resource> {
        self.read(|kept| kept.resources.get(&id).cloned())
            .ok_or_else(|| HostrixError::not_found(id.kind().text(), id))
    }

    async fn list(&self, filter: &Filter) -> HostrixResult<Vec<Resource>> {
        let mut found: Vec<Resource> = self.read(|kept| {
            let all = kept.resources.values();
            all.filter(|r| filter.keeps(r)).cloned().collect()
        });
        found.sort_by_key(|r| *r.id.as_uuid());
        Ok(found)
    }

    async fn quota(&self, organization: OrganizationId) -> HostrixResult<(Option<Quota>, Usage)> {
        self.read(|kept| kept.quota(organization))
    }
}

/// What every [`ResourceStore`] does, whatever it is made of. Given an empty
/// one; stops the test at the first thing done otherwise.
///
/// # Panics
///
/// When the store does not do as it should.
pub async fn check_resource_store(store: &dyn ResourceStore) {
    let kind_of =
        |refused: HostrixResult<Applied>| refused.map(|a| a.resource).map_err(|e| e.kind());

    // One server alone has its place, made once however often it starts.
    let (region, zone) = local_place();
    let local = done(store.apply(&region).await);
    assert!(!local.again);
    let zone = zone(local.resource.id);
    let made = done(store.apply(&zone).await);
    assert_eq!(made.resource.parent, Some(local.resource.id));
    for operation in [&region, &zone] {
        assert!(done(store.apply(operation).await).again);
    }
    assert_eq!(done(store.list(&Filter::default()).await).len(), 2);

    // The same key for something else, and a name twice: refused.
    let paris = NewResource::new(ResourceKind::Region, "paris");
    let reused = Operation::create("hostrix:local-region", paris.clone());
    assert_eq!(
        kind_of(store.apply(&reused).await),
        Err(ErrorKind::Conflict)
    );
    let first = done(store.apply(&Operation::create("a", paris.clone())).await).resource;
    let twice = store.apply(&Operation::create("b", paris)).await;
    assert_eq!(kind_of(twice), Err(ErrorKind::Conflict));
    // The same zone name, in two regions: each its own.
    let zone_in = |key: &str, region| {
        let new = NewResource::new(ResourceKind::AvailabilityZone, "local-a").inside(region);
        Operation::create(key, new)
    };
    let inner = done(store.apply(&zone_in("c", first.id)).await).resource;

    // Two change the same version: the second is told.
    let retitle = |key: &str, title: &str| {
        Operation::new(
            key,
            Change::Update {
                id: first.id,
                expect: Some(1),
                spec: Some(serde_json::json!({ "title": title })),
                capacity: None,
            },
        )
    };
    let one = retitle("d", "Paris");
    let changed = done(store.apply(&one).await).resource;
    assert_eq!(changed.version, 2);
    let late = store.apply(&retitle("e", "Paname")).await;
    assert_eq!(kind_of(late), Err(ErrorKind::Conflict));
    // Sent again once the version moved on: the same answer, not a conflict.
    let again = done(store.apply(&one).await);
    assert!(again.again);
    assert_eq!(again.resource, changed);
    assert_eq!(done(store.get(first.id).await), changed);

    // Not removed while something is inside; then gone, and its name free.
    let remove = |key: &str, id| Operation::new(key, Change::Remove { id, expect: None });
    let full = store.apply(&remove("f", first.id)).await;
    assert_eq!(kind_of(full), Err(ErrorKind::Conflict));
    done(store.apply(&remove("g", inner.id)).await);
    let gone = remove("h", first.id);
    done(store.apply(&gone).await);
    assert!(done(store.apply(&gone).await).again);
    assert!(store.get(first.id).await.is_err());
    let paris = NewResource::new(ResourceKind::Region, "paris");
    done(store.apply(&Operation::create("i", paris)).await);
    let missing = store.apply(&remove("j", first.id)).await;
    assert_eq!(kind_of(missing), Err(ErrorKind::NotFound));

    // A quota counts what its organisation has, and nobody else's.
    let (mine, theirs) = (OrganizationId::new(), OrganizationId::new());
    let mut quota = NewResource::new(ResourceKind::ResourceQuota, "quota").of(mine);
    quota.spec = serde_json::json!({ "volumes": 2, "disk_mib": 100 });
    done(store.apply(&Operation::create("q", quota)).await);
    let volume = |key: &str, owner, disk_mib| {
        let taking = Capacity {
            disk_mib,
            ..Capacity::default()
        };
        let new = NewResource::new(ResourceKind::Volume, key).of(owner);
        Operation::create(key, new.pending().taking(taking))
    };
    let kept = done(store.apply(&volume("v1", mine, 60)).await).resource;
    assert_eq!(kept.state, ResourceState::Pending);
    let over = store.apply(&volume("v2", mine, 41)).await;
    assert_eq!(kind_of(over), Err(ErrorKind::LimitExceeded));
    done(store.apply(&volume("v3", theirs, 5000)).await);
    // Refused, it left nothing: the same key may be used once it fits.
    done(store.apply(&volume("v2", mine, 40)).await);
    let (limits, used) = done(store.quota(mine).await);
    assert_eq!(limits.map(|q| q.0.len()), Some(2));
    assert_eq!(
        (used.get(Meter::DiskMib), used.get(Meter::Volumes)),
        (100, 2)
    );
    let moved = Operation::new(
        "m",
        Change::Move {
            id: kept.id,
            expect: Some(1),
            to: ResourceState::Active,
        },
    );
    assert_eq!(done(store.apply(&moved).await).resource.version, 2);
    let listed = done(
        store
            .list(&Filter::kind(ResourceKind::Volume).of(mine))
            .await,
    );
    let names: Vec<&str> = listed.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["v1", "v2"]);
}

#[track_caller]
#[allow(clippy::panic)]
fn done<T>(outcome: HostrixResult<T>) -> T {
    outcome.unwrap_or_else(|e| panic!("refused: {e}"))
}
