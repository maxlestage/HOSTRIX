#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use hostrix_core::error::ErrorKind;

use super::*;

fn now() -> DateTime<Utc> {
    "2026-12-23T10:00:00Z".parse().unwrap()
}

fn made(new: NewResource, facts: &Facts) -> HostrixResult<Resource> {
    decide(&Operation::create("k", new), now(), facts).map(|d| d.resource)
}

fn active(kind: ResourceKind, name: &str) -> Resource {
    let mut new = NewResource::new(kind, name);
    let mut facts = Facts::default();
    if kind.needs_parent() {
        let inside = kind.inside()[0];
        let parent = active(inside, "in");
        new = new.inside(parent.id);
        facts.parent = Some(parent);
    }
    made(new, &facts).unwrap()
}

#[test]
fn every_kind_has_its_own_prefix_name_and_plane() {
    let prefixes: BTreeSet<&str> = ResourceKind::ALL.iter().map(|k| k.prefix()).collect();
    assert_eq!(prefixes.len(), ResourceKind::ALL.len());
    assert_eq!(ResourceKind::ALL.len(), 15);
    for &kind in ResourceKind::ALL {
        assert_eq!(kind.text().parse::<ResourceKind>().unwrap(), kind);
        assert_eq!(serde_json::to_value(kind).unwrap(), kind.text());
        let id = ResourceId::new(kind);
        assert_eq!(id.as_uuid().get_version_num(), 7);
        assert_eq!(id.to_string().parse::<ResourceId>().unwrap(), id);
    }
    for state in ResourceState::ALL {
        assert_eq!(state.text().parse::<ResourceState>().unwrap(), state);
        assert_eq!(serde_json::to_value(state).unwrap(), state.text());
    }
    for bad in ["", "reg", "xxx_0193", "reg_nothex"] {
        assert!(bad.parse::<ResourceId>().is_err(), "{bad}");
    }
}

#[test]
fn the_identifiers_there_were_are_those_of_resources() {
    let app = AppId::new();
    assert_eq!(ResourceId::from(app).to_string(), app.to_string());
    let organization = OrganizationId::new();
    let id = ResourceId::from(organization);
    assert_eq!(id.to_string(), organization.to_string());
    assert_eq!(id.kind(), ResourceKind::Organization);
    assert_eq!(
        SnapshotId::new()
            .to_string()
            .parse::<ResourceId>()
            .unwrap()
            .kind(),
        ResourceKind::Snapshot
    );
}

#[test]
fn nothing_that_serves_needs_what_decides() {
    for plane in Plane::ALL {
        assert!(plane.may_use(plane), "{plane:?}");
        assert_eq!(
            plane.may_use(Plane::GlobalControl),
            plane == Plane::GlobalControl
        );
    }
    for serving in [
        Plane::Compute,
        Plane::Data,
        Plane::NetworkEdge,
        Plane::Security,
    ] {
        assert!(!serving.may_use(Plane::RegionalControl), "{serving:?}");
    }
    assert!(Plane::GlobalControl.may_use(Plane::RegionalControl));
}

#[test]
fn a_change_grows_the_version_and_says_who() {
    let region = active(ResourceKind::Region, "paris");
    let by = UserId::new();
    let later = now() + chrono::Duration::hours(1);
    let update = Operation::new(
        "k2",
        Change::Update {
            id: region.id,
            expect: Some(1),
            spec: Some(serde_json::json!({ "title": "Paris", "country": "FR" })),
            capacity: None,
        },
    )
    .by(Some(by));
    let facts = Facts {
        current: Some(region.clone()),
        ..Facts::default()
    };
    let decision = decide(&update, later, &facts).unwrap();
    assert_eq!(decision.write, Write::Replace);
    let changed = decision.resource;
    assert_eq!((changed.version, changed.id), (2, region.id));
    assert_eq!(changed.audit.created_at, now());
    assert_eq!(changed.audit.created_by, None);
    assert_eq!(
        (changed.audit.updated_at, changed.audit.updated_by),
        (later, Some(by))
    );
    assert_eq!(changed.spec::<RegionSpec>().unwrap().title, "Paris");

    // Changed from what it no longer is: refused, saying both versions.
    let facts = Facts {
        current: Some(changed),
        ..Facts::default()
    };
    let refused = decide(&update, later, &facts).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    assert!(
        refused.to_string().contains("version 2, not 1"),
        "{refused}"
    );
    let gone = decide(&update, later, &Facts::default()).unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);
}

#[test]
fn a_life_only_goes_forward() {
    use ResourceState::*;
    for next in ResourceState::ALL {
        assert!(!Deleting.may_become(next), "{next}");
        assert!(!next.may_become(next), "{next}");
        assert_eq!(next.may_become(Pending), next == Failed, "{next}");
        assert_eq!(next.may_become(Deleting), next != Deleting, "{next}");
    }
    assert!(!Pending.may_become(Draining));
    assert!(Unreachable.may_become(Active));

    let mut volume = active(ResourceKind::Volume, "data");
    volume.state = Deleting;
    let id = volume.id;
    let facts = Facts {
        current: Some(volume),
        ..Facts::default()
    };
    for change in [
        Change::Move {
            id,
            expect: None,
            to: Active,
        },
        Change::Update {
            id,
            expect: None,
            spec: None,
            capacity: None,
        },
    ] {
        let refused = decide(&Operation::new("k", change), now(), &facts).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Conflict);
    }
}

#[test]
fn a_resource_is_where_it_may_be() {
    let refused = |new: NewResource, facts: &Facts| made(new, facts).unwrap_err().to_string();
    let none = Facts::default();
    let zone = NewResource::new(ResourceKind::AvailabilityZone, "a");
    assert!(refused(zone.clone(), &none).contains("is inside a region"));
    let network = active(ResourceKind::Network, "net");
    assert!(refused(zone.clone().inside(network.id), &none).contains("is not inside a network"));

    let mut region = active(ResourceKind::Region, "paris");
    let zone = zone.inside(region.id);
    assert!(refused(zone.clone(), &none).contains("region not found"));
    let of = |region: &Resource| Facts {
        parent: Some(region.clone()),
        ..Facts::default()
    };
    assert_eq!(
        made(zone.clone(), &of(&region)).unwrap().parent,
        Some(region.id)
    );
    region.state = ResourceState::Draining;
    assert!(refused(zone, &of(&region)).contains("takes nothing new"));

    // Of the installation: never of an organisation.
    let theirs = NewResource::new(ResourceKind::Region, "x").of(OrganizationId::new());
    assert!(refused(theirs, &none).contains("belongs to the installation"));
    // What is someone's is not seen by another.
    let mut mine = active(ResourceKind::Network, "mine");
    mine.organization = Some(OrganizationId::new());
    let inside = NewResource::new(ResourceKind::Instance, "vm")
        .of(OrganizationId::new())
        .inside(mine.id);
    assert!(refused(inside, &of(&mine)).contains("network not found"));

    for name in ["", "Paris", "-a", "a-", "a_b", &"a".repeat(41)] {
        let bad = NewResource::new(ResourceKind::Region, name);
        assert!(
            refused(bad, &none).contains("not a valid region name"),
            "{name}"
        );
    }
    let mut odd = NewResource::new(ResourceKind::Region, "x");
    odd.spec = serde_json::json!({ "country": "france" });
    assert!(refused(odd, &none).contains("two capital letters"));
    let mut odd = NewResource::new(ResourceKind::Volume, "x");
    odd.spec = serde_json::json!(3);
    assert!(refused(odd, &none).contains("is an object"));
    let mut odd = NewResource::new(ResourceKind::Volume, "x");
    odd.state = ResourceState::Deleting;
    assert!(refused(odd, &none).contains("begins pending or active"));
}

#[test]
fn a_quota_says_everything_it_lacks_and_never_wraps() {
    let quota = Quota::default()
        .limit(Meter::MemoryMib, 1000)
        .limit(Meter::Volumes, 1);
    let mut used = Usage::default();
    used.add(Meter::MemoryMib, 900).unwrap();
    used.add(Meter::Volumes, 1).unwrap();
    let facts = Facts {
        quota: Some(quota.clone()),
        used: used.clone(),
        ..Facts::default()
    };
    let big = Capacity {
        memory_mib: 200,
        ..Capacity::default()
    };
    let volume = NewResource::new(ResourceKind::Volume, "v")
        .of(OrganizationId::new())
        .taking(big);
    let refused = made(volume, &facts).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::LimitExceeded);
    let said = refused.to_string();
    assert!(
        said.contains("memory_mib: 200 asked, 900 of 1000 used"),
        "{said}"
    );
    assert!(said.contains("volumes: 1 asked, 1 of 1 used"), "{said}");

    // As much as can be written: over the limit, not wrapped under it.
    let mut most = Usage::default();
    most.add(Meter::MemoryMib, u64::MAX).unwrap();
    assert_eq!(quota.exceeded(&used, &most).len(), 1);
    assert!(most.add(Meter::MemoryMib, 1).is_err());
    let all = Capacity {
        cpu_millis: u64::MAX,
        ..Capacity::default()
    };
    assert_eq!(all.plus(&all), None);
    assert_eq!(Capacity::default().less(&big), None);
    assert_eq!(big.less(&big), Some(Capacity::default()));

    // The limit lowered since: taking less is always possible.
    let mut disk = active(ResourceKind::Volume, "v");
    disk.capacity.memory_mib = 900;
    let id = disk.id;
    let lower = Facts {
        current: Some(disk),
        quota: Some(Quota::default().limit(Meter::MemoryMib, 10)),
        used,
        ..Facts::default()
    };
    let to = |memory_mib| {
        let capacity = Some(Capacity {
            memory_mib,
            ..Capacity::default()
        });
        let change = Change::Update {
            id,
            expect: None,
            spec: None,
            capacity,
        };
        decide(&Operation::new("k", change), now(), &lower)
    };
    assert!(to(800).is_ok());
    assert_eq!(to(901).unwrap_err().kind(), ErrorKind::LimitExceeded);
    let json = serde_json::to_value(&quota).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "memory_mib": 1000, "volumes": 1 })
    );
    assert_eq!(serde_json::from_value::<Quota>(json).unwrap(), quota);
}

#[test]
fn two_ages_of_a_contract_know_whether_they_understand_each_other() {
    let ours = Contract::RESOURCES;
    let operation = Operation::create("k", NewResource::new(ResourceKind::Region, "paris"));
    let sent = serde_json::to_value(ours.wrap(now(), &operation)).unwrap();
    assert_eq!(sent["contract"], "hostrix.resources");
    assert_eq!(sent["version"], "1.0");
    let read = |mut json: serde_json::Value, version: &str| {
        json["version"] = version.into();
        json["body"]["change"]["added_later"] = true.into();
        ours.open(serde_json::from_value::<Envelope<Operation>>(json).unwrap())
    };
    assert_eq!(read(sent.clone(), "1.0").unwrap(), operation);
    // Something was added since: ignored.
    assert_eq!(read(sent.clone(), "1.7").unwrap(), operation);
    let refused = read(sent.clone(), "2.0").unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    let mut other = sent;
    other["contract"] = "hostrix.nodes".into();
    assert!(read(other, "1.0").is_err());
    for bad in ["1", "1.x", "-1.0", ""] {
        assert!(bad.parse::<ContractVersion>().is_err(), "{bad}");
    }
}
