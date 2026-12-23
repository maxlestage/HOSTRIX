//! Where the instances of a release go, decided before anything is asked
//! of a node, and refused with every reason when they cannot go anywhere.
//!
//! - **Secrets**: every secret the release asks for must exist, or nothing
//!   is placed (an instance would not start).
//! - **Volumes**: a volume lives on one node; the instances of an
//!   application with volumes all go to that node, or, the first time, to
//!   one node that takes them all, which then keeps the volumes.
//! - **Constraints**: a node must carry every label asked (`region = eu`).
//! - **Regions and countries**: a node must be in one of the regions asked,
//!   and in a country the data may be in. The regions come in the order they
//!   are preferred in.
//! - **Apart**: the instances go to the regions, or the zones, that have the
//!   fewest of them.
//! - **Room**: memory, CPU and ports for each instance placed on it.
//! - **Held**: a node lost, revoked, drained or back after an incident takes
//!   nothing new.
//! - **Spread**: otherwise each instance goes to the node with the most
//!   memory left, so that losing a node loses as few as possible.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use hostrix_agent_protocol::Capacity;
use hostrix_contracts::cloud::{LOCAL_REGION, LOCAL_ZONE};
use hostrix_contracts::model::{Placement, Spread};
use serde::{Deserialize, Serialize};

/// A node, as placement sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// Its name.
    pub name: String,
    /// `online`, `registered`, `lost` or `revoked`.
    pub state: String,
    /// Why it takes nothing new, when it does not.
    pub held: Option<String>,
    /// Its labels; `region` and `zone` say where it is.
    pub labels: BTreeMap<String, String>,
    /// The country of its region, when it is said.
    #[serde(default)]
    pub country: Option<String>,
    /// What it said it has free.
    pub capacity: Capacity,
}

impl Candidate {
    /// Its region: that of this server when its labels say none.
    pub fn region(&self) -> &str {
        self.labels.get("region").map_or(LOCAL_REGION, |r| r)
    }

    /// Its zone, with its region: two regions may have a zone of one name.
    pub(crate) fn zone(&self) -> (&str, &str) {
        let zone = match (self.labels.get("region"), self.labels.get("zone")) {
            (_, Some(zone)) => zone,
            (None, None) => LOCAL_ZONE,
            (Some(_), None) => "",
        };
        (self.region(), zone)
    }
}

/// Where a node comes: how it is placed, then its memory left.
type Rank = ([usize; 3], Reverse<u64>);

/// How many instances of an application are in each place already.
#[derive(Debug, Default)]
pub(crate) struct Around<'a> {
    regions: BTreeMap<&'a str, usize>,
    zones: BTreeMap<(&'a str, &'a str), usize>,
}

impl<'a> Around<'a> {
    pub(crate) fn add(&mut self, node: &'a Candidate, instances: usize) {
        *self.regions.entry(node.region()).or_default() += instances;
        *self.zones.entry(node.zone()).or_default() += instances;
    }

    /// Where `node` comes, the smallest first, before what is said of the
    /// node itself: apart as asked, then in the region preferred.
    pub(crate) fn rank(&self, node: &Candidate, placement: &Placement) -> [usize; 3] {
        let region = self.regions.get(node.region()).copied().unwrap_or(0);
        let zone = self.zones.get(&node.zone()).copied().unwrap_or(0);
        let mut regions = placement.regions.iter();
        let preferred = regions.position(|r| r == node.region()).unwrap_or(0);
        match placement.spread {
            Spread::Node => [preferred, 0, 0],
            Spread::Zone => [preferred, zone, 0],
            Spread::Region => [region, preferred, zone],
        }
    }
}

/// What a release needs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// How many instances.
    pub instances: u16,
    /// The memory of one, in MiB.
    pub memory_mib: u64,
    /// The CPU of one, in thousandths.
    pub cpu_millis: u64,
    /// Its volumes.
    pub volumes: Vec<String>,
    /// Which node keeps each volume already.
    pub homes: BTreeMap<String, String>,
    /// The labels a node must carry.
    pub constraints: BTreeMap<String, String>,
    /// The regions, the countries and what the instances are kept apart by.
    #[serde(default)]
    pub placement: Placement,
    /// The secrets it asks for.
    pub secrets_needed: BTreeSet<String>,
    /// The secrets that exist.
    pub secrets_known: BTreeSet<String>,
}

/// Where the instances go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    /// Each node and how many instances it takes, by name.
    pub nodes: BTreeMap<String, u16>,
    /// Each volume and the node that keeps it (new ones included).
    pub volumes: BTreeMap<String, String>,
}

/// Why nothing could be placed: every reason, for people to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    /// The reasons.
    pub reasons: Vec<String>,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "nowhere to place it: {}", self.reasons.join("; "))
    }
}

impl std::error::Error for Refusal {}

/// Why `node` cannot take one more instance of `request`, if it cannot.
pub(crate) fn unfit(node: &Candidate, left: &Capacity, request: &Request) -> Option<String> {
    if node.state != "online" {
        return Some(format!("{}: {}", node.name, node.state));
    }
    if let Some(why) = &node.held {
        return Some(format!("{}: held out ({why})", node.name));
    }
    for (label, value) in &request.constraints {
        if node.labels.get(label) != Some(value) {
            return Some(format!("{}: lacks {label}={value}", node.name));
        }
    }
    let country = node.country.as_deref();
    if let Some(why) = request.placement.refuses(node.region(), country) {
        return Some(format!("{}: {why}", node.name));
    }
    if left.memory_mib < request.memory_mib {
        return Some(format!(
            "{}: {} MiB of memory left, {} needed",
            node.name, left.memory_mib, request.memory_mib
        ));
    }
    if left.cpu_millis < request.cpu_millis {
        return Some(format!(
            "{}: {} thousandths of CPU left, {} needed",
            node.name, left.cpu_millis, request.cpu_millis
        ));
    }
    if left.ports == 0 {
        return Some(format!("{}: no port left", node.name));
    }
    None
}

fn take(left: &mut Capacity, request: &Request) {
    left.memory_mib -= request.memory_mib;
    left.cpu_millis -= request.cpu_millis;
    left.ports -= 1;
}

/// Places `request` on `nodes`.
pub fn place(nodes: &[Candidate], request: &Request) -> Result<Assignment, Refusal> {
    let refuse = |reasons: Vec<String>| Err(Refusal { reasons });
    if request.instances == 0 {
        return refuse(vec!["no instance to place".into()]);
    }
    let missing: Vec<&String> = request
        .secrets_needed
        .difference(&request.secrets_known)
        .collect();
    if !missing.is_empty() {
        let names: Vec<&str> = missing.iter().map(|s| s.as_str()).collect();
        return refuse(vec![format!(
            "the secrets {} are not set",
            names.join(", ")
        )]);
    }
    let homes: BTreeSet<&String> = request
        .volumes
        .iter()
        .filter_map(|v| request.homes.get(v))
        .collect();
    if homes.len() > 1 {
        let kept: Vec<String> = request
            .volumes
            .iter()
            .filter_map(|v| request.homes.get(v).map(|n| format!("{v} on {n}")))
            .collect();
        return refuse(vec![format!(
            "its volumes are on several nodes ({}): they must be on one",
            kept.join(", ")
        )]);
    }
    let mut left: BTreeMap<&str, Capacity> = nodes
        .iter()
        .map(|n| (n.name.as_str(), n.capacity))
        .collect();
    let mut placed: BTreeMap<String, u16> = BTreeMap::new();

    // With volumes, one node takes every instance.
    if !request.volumes.is_empty() {
        let pinned = homes.into_iter().next();
        let mut reasons = Vec::new();
        let mut chosen: Option<(&Candidate, Rank)> = None;
        let nowhere = Around::default();
        for node in nodes {
            if pinned.is_some_and(|p| *p != node.name) {
                continue;
            }
            let mut room = node.capacity;
            let mut fits = true;
            for _ in 0..request.instances {
                if let Some(why) = unfit(node, &room, request) {
                    reasons.push(why);
                    fits = false;
                    break;
                }
                take(&mut room, request);
            }
            let rank = (
                nowhere.rank(node, &request.placement),
                Reverse(room.memory_mib),
            );
            if fits && chosen.is_none_or(|(_, best)| rank < best) {
                chosen = Some((node, rank));
            }
        }
        let Some((node, _)) = chosen else {
            if let Some(home) = pinned
                && !nodes.iter().any(|n| n.name == **home)
            {
                reasons.push(format!("{home}, which keeps its volumes, is not a node"));
            }
            return refuse(reasons);
        };
        placed.insert(node.name.clone(), request.instances);
        let volumes = request
            .volumes
            .iter()
            .map(|v| (v.clone(), node.name.clone()))
            .collect();
        return Ok(Assignment {
            nodes: placed,
            volumes,
        });
    }

    // Spread: each instance where it is apart from the others and preferred,
    // to the node with the most memory left.
    let mut around = Around::default();
    for _ in 0..request.instances {
        let mut reasons = Vec::new();
        let best = nodes
            .iter()
            .filter(
                |node| match unfit(node, &left[node.name.as_str()], request) {
                    Some(why) => {
                        reasons.push(why);
                        false
                    }
                    None => true,
                },
            )
            .min_by_key(|node| {
                (
                    around.rank(node, &request.placement),
                    Reverse(left[node.name.as_str()].memory_mib),
                    node.name.as_str(),
                )
            });
        let Some(node) = best else {
            if nodes.is_empty() {
                reasons.push("the cluster has no node".into());
            }
            let done: u16 = placed.values().sum();
            if done > 0 {
                reasons.insert(
                    0,
                    format!("{done} of {} instances placed, then", request.instances),
                );
            }
            return refuse(reasons);
        };
        if let Some(room) = left.get_mut(node.name.as_str()) {
            take(room, request);
        }
        around.add(node, 1);
        *placed.entry(node.name.clone()).or_default() += 1;
    }
    Ok(Assignment {
        nodes: placed,
        volumes: BTreeMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, memory_mib: u64) -> Candidate {
        Candidate {
            name: name.into(),
            state: "online".into(),
            held: None,
            labels: BTreeMap::new(),
            country: None,
            capacity: Capacity {
                cpu_millis: 4000,
                memory_mib,
                disk_mib: 50_000,
                ports: 100,
            },
        }
    }

    fn request(instances: u16, memory_mib: u64) -> Request {
        Request {
            instances,
            memory_mib,
            cpu_millis: 250,
            ..Request::default()
        }
    }

    fn reasons(result: Result<Assignment, Refusal>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn instances_spread_over_the_nodes_with_the_most_room() {
        let nodes = [node("a", 1024), node("b", 2048), node("c", 512)];
        // b (2048), b (1536), then a and b tie at 1024: a by name; then b.
        let placed = place(&nodes, &request(4, 512)).unwrap();
        assert_eq!(
            placed.nodes,
            [("a".to_owned(), 1), ("b".to_owned(), 3)].into()
        );
        // More than the roomiest can take: the others get theirs.
        let placed = place(&nodes, &request(7, 512)).unwrap();
        assert_eq!(
            placed.nodes,
            [
                ("a".to_owned(), 2),
                ("b".to_owned(), 4),
                ("c".to_owned(), 1)
            ]
            .into()
        );
        assert!(placed.volumes.is_empty());
    }

    #[test]
    fn what_cannot_be_placed_says_why_for_every_node() {
        let mut lost = node("lost-1", 8192);
        lost.state = "lost".into();
        let mut drained = node("drained-1", 8192);
        drained.held = Some("drained".into());
        let mut elsewhere = node("us-1", 8192);
        elsewhere.labels.insert("region".into(), "us".into());
        let mut small = node("small-1", 128);
        small.labels.insert("region".into(), "eu".into());
        let mut wanted = request(1, 256);
        wanted.constraints.insert("region".into(), "eu".into());
        let text = reasons(place(&[lost, drained, elsewhere, small], &wanted));
        for part in [
            "lost-1: lost",
            "drained-1: held out (drained)",
            "us-1: lacks region=eu",
            "small-1: 128 MiB of memory left, 256 needed",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(reasons(place(&[], &request(1, 1))).contains("the cluster has no node"));
        assert!(reasons(place(&[node("a", 1)], &request(0, 1))).contains("no instance"));

        // Partly placed: said, and nothing taken.
        let text = reasons(place(&[node("a", 1000)], &request(3, 400)));
        assert!(text.contains("2 of 3 instances placed, then"), "{text}");

        // Ports and CPU count too.
        let mut no_ports = node("p", 8192);
        no_ports.capacity.ports = 0;
        assert!(reasons(place(&[no_ports], &request(1, 1))).contains("no port left"));
        let mut busy = node("q", 8192);
        busy.capacity.cpu_millis = 100;
        assert!(reasons(place(&[busy], &request(1, 1))).contains("thousandths of CPU left"));
    }

    #[test]
    fn secrets_must_exist_first() {
        let mut wanted = request(1, 1);
        wanted.secrets_needed = ["API_KEY".into(), "DB_URL".into()].into();
        wanted.secrets_known = ["DB_URL".into()].into();
        assert_eq!(
            reasons(place(&[node("a", 1024)], &wanted)),
            "nowhere to place it: the secrets API_KEY are not set"
        );
        wanted.secrets_known.insert("API_KEY".into());
        assert!(place(&[node("a", 1024)], &wanted).is_ok());
    }

    #[test]
    fn volumes_keep_their_instances_on_one_node() {
        let nodes = [node("a", 1024), node("b", 4096)];
        let mut wanted = request(2, 512);
        wanted.volumes = vec!["data".into()];

        // The first time: one node that takes them all, the roomiest.
        let placed = place(&nodes, &wanted).unwrap();
        assert_eq!(placed.nodes, [("b".to_owned(), 2)].into());
        assert_eq!(placed.volumes, [("data".to_owned(), "b".to_owned())].into());

        // Then: where the volume is, even when another node has more room.
        wanted.homes.insert("data".into(), "a".into());
        let placed = place(&nodes, &wanted).unwrap();
        assert_eq!(placed.nodes, [("a".to_owned(), 2)].into());

        // That node full, lost or gone: refused, not moved.
        wanted.instances = 3;
        assert!(reasons(place(&nodes, &wanted)).contains("a: 0 MiB of memory left"));
        wanted.instances = 1;
        wanted.homes.insert("data".into(), "gone".into());
        assert!(reasons(place(&nodes, &wanted)).contains("gone, which keeps its volumes"));

        // Volumes on two nodes: refused.
        wanted.volumes.push("uploads".into());
        wanted.homes.insert("data".into(), "a".into());
        wanted.homes.insert("uploads".into(), "b".into());
        assert!(reasons(place(&nodes, &wanted)).contains("on several nodes"));
    }

    /// A node of `zone`, in `region`, in `country`.
    fn there(name: &str, region: &str, zone: &str, country: Option<&str>) -> Candidate {
        let mut found = node(name, 4000);
        found.labels = [
            ("region".to_owned(), region.to_owned()),
            ("zone".to_owned(), zone.to_owned()),
        ]
        .into();
        found.country = country.map(str::to_owned);
        found
    }

    fn placed(nodes: &[Candidate], instances: u16, placement: Placement) -> Vec<(String, u16)> {
        let mut request = request(instances, 100);
        request.placement = placement;
        let assignment = place(nodes, &request).unwrap();
        assignment.nodes.into_iter().collect()
    }

    fn all(names: &[(&str, u16)]) -> Vec<(String, u16)> {
        names
            .iter()
            .map(|(n, count)| ((*n).to_owned(), *count))
            .collect()
    }

    #[test]
    fn instances_go_to_the_regions_asked_the_preferred_first() {
        let nodes = [
            there("fra-1", "frankfurt", "a", Some("DE")),
            there("par-1", "paris", "a", Some("FR")),
            there("nyc-1", "new-york", "a", Some("US")),
            there("oslo-1", "oslo", "a", None),
        ];
        let regions = |names: &[&str]| Placement {
            regions: names.iter().map(|n| (*n).to_owned()).collect(),
            ..Placement::default()
        };
        assert_eq!(
            placed(&nodes, 2, regions(&["paris", "frankfurt"])),
            all(&[("par-1", 2)])
        );
        // The preferred one is lost: the next one takes them.
        let mut without = nodes.clone();
        without[1].state = "lost".into();
        assert_eq!(
            placed(&without, 2, regions(&["paris", "frankfurt"])),
            all(&[("fra-1", 2)])
        );
        // The countries are never left, whatever the reason; one not said is
        // not one of them.
        let mut request = request(1, 100);
        request.placement.countries = vec!["FR".into()];
        let refused = place(&without, &request).unwrap_err().to_string();
        for why in [
            "is in DE",
            "is in US",
            "the country of the region oslo is not said",
        ] {
            assert!(refused.contains(why), "{refused}");
        }
        // With a volume too.
        request.volumes = vec!["data".into()];
        assert_eq!(place(&nodes, &request).unwrap().volumes["data"], "par-1");
    }

    #[test]
    fn instances_are_kept_apart_by_zone_or_region() {
        let mut nodes = [
            there("par-a1", "paris", "a", None),
            there("par-a2", "paris", "a", None),
            there("par-b1", "paris", "b", None),
            there("lyon-a1", "lyon", "a", None),
        ];
        // Where there is most room: all together, without a word.
        nodes[0].capacity.memory_mib = 40_000;
        let spread = |spread, regions: &[&str]| Placement {
            spread,
            regions: regions.iter().map(|n| (*n).to_owned()).collect(),
            ..Placement::default()
        };
        assert_eq!(
            placed(&nodes, 4, spread(Spread::Node, &[])),
            all(&[("par-a1", 4)])
        );
        assert_eq!(
            placed(&nodes, 3, spread(Spread::Zone, &["paris"])),
            all(&[("par-a1", 2), ("par-b1", 1)])
        );
        // Zones of one name in two regions are two zones.
        assert_eq!(
            placed(&nodes, 3, spread(Spread::Zone, &[])),
            all(&[("lyon-a1", 1), ("par-a1", 1), ("par-b1", 1)])
        );
        // Regions first, then the zones inside, whichever is preferred.
        assert_eq!(
            placed(&nodes, 4, spread(Spread::Region, &["paris", "lyon"])),
            all(&[("lyon-a1", 2), ("par-a1", 1), ("par-b1", 1)])
        );
    }
}
