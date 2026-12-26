//! What would happen if: a node lost, one more, an application added. The
//! same placement as the real one decides ([`crate::placement`]); nothing is
//! asked of any node, and nothing is kept.

use std::collections::{BTreeMap, BTreeSet};

use hostrix_agent_protocol::Capacity;
use serde::{Deserialize, Serialize};

use crate::placement::{Candidate, Request, place};

/// How many more instances are looked for, at most.
const MANY: u32 = 1000;

/// The instances of an application, where they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    /// What it is, for people (`shop, production`).
    pub name: String,
    /// What one of its instances needs, its volumes and where it may go.
    pub request: Request,
    /// How many are on each node.
    pub nodes: BTreeMap<String, u16>,
}

/// Nodes added to the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Added {
    /// How many alike.
    #[serde(default = "one")]
    pub count: u16,
    /// The memory of one, in MiB.
    pub memory_mib: u64,
    /// The CPU of one, in thousandths.
    pub cpu_millis: u64,
    /// Their labels (`region`, `zone`…).
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

fn one() -> u16 {
    1
}

/// What changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scenario {
    /// The nodes lost, by name, or a whole region (`region:eu`).
    pub lose: Vec<String>,
    /// Those added.
    pub add: Vec<Added>,
    /// What is to be placed besides what runs.
    pub place: Option<Request>,
}

/// What becomes of the instances of a node lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Moved {
    /// What it is.
    pub name: String,
    /// How many were on what is lost.
    pub instances: u16,
    /// How many go on running all the same, elsewhere.
    pub kept: u16,
    /// Where those lost would go.
    pub to: BTreeMap<String, u16>,
    /// Why they could go nowhere, when they could not.
    pub refused: Vec<String>,
}

/// Where what was asked would go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fits {
    /// Whether every instance has a place.
    pub fits: bool,
    /// Where they would go.
    pub nodes: BTreeMap<String, u16>,
    /// Why they could not, when they could not.
    pub refused: Vec<String>,
    /// How many more like these would go in after, a thousand at most.
    pub more: u32,
}

/// What is left on a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Left {
    /// Its name.
    pub name: String,
    /// Whether it takes anything.
    pub takes: bool,
    /// Its memory left, in MiB.
    pub memory_mib: u64,
    /// Its CPU left, in thousandths.
    pub cpu_millis: u64,
}

/// What a scenario gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Simulated {
    /// What ran on what is lost, the ones with no place first.
    pub moved: Vec<Moved>,
    /// What was asked besides.
    pub placed: Option<Fits>,
    /// What is left then, by node.
    pub left: Vec<Left>,
}

/// Takes `count` instances of `request` from what `name` has left.
fn take(nodes: &mut [Candidate], name: &str, request: &Request, count: u16) {
    let Some(node) = nodes.iter_mut().find(|node| node.name == name) else {
        return;
    };
    let count = u64::from(count);
    let Capacity {
        cpu_millis,
        memory_mib,
        ports,
        ..
    } = &mut node.capacity;
    *memory_mib = memory_mib.saturating_sub(request.memory_mib.saturating_mul(count));
    *cpu_millis = cpu_millis.saturating_sub(request.cpu_millis.saturating_mul(count));
    *ports = ports.saturating_sub(u32::try_from(count).unwrap_or(u32::MAX));
}

fn put(nodes: &mut [Candidate], request: &Request) -> Result<BTreeMap<String, u16>, Vec<String>> {
    let assigned = place(nodes, request).map_err(|refusal| refusal.reasons)?;
    for (name, count) in &assigned.nodes {
        take(nodes, name, request, *count);
    }
    Ok(assigned.nodes)
}

/// What `scenario` gives to `nodes`, on which `running` runs. An error says
/// what does not make sense in it.
pub fn simulate(
    nodes: &[Candidate],
    running: &[Running],
    scenario: &Scenario,
) -> Result<Simulated, String> {
    let mut lost: BTreeSet<&str> = BTreeSet::new();
    for what in &scenario.lose {
        let region = what.strip_prefix("region:");
        let found: Vec<&str> = nodes
            .iter()
            .filter(|node| region.map_or(node.name == *what, |region| node.region() == region))
            .map(|node| node.name.as_str())
            .collect();
        if found.is_empty() {
            return Err(format!("{what} is not a node, nor `region:<a region>`"));
        }
        lost.extend(found);
    }
    let mut there: Vec<Candidate> = nodes
        .iter()
        .filter(|node| !lost.contains(node.name.as_str()))
        .cloned()
        .collect();
    let mut number = 0;
    for added in &scenario.add {
        for _ in 0..added.count {
            number += 1;
            there.push(Candidate {
                name: format!("new-{number}"),
                state: "online".into(),
                held: None,
                labels: added.labels.clone(),
                country: None,
                capacity: Capacity {
                    cpu_millis: added.cpu_millis,
                    memory_mib: added.memory_mib,
                    disk_mib: 0,
                    ports: 1000,
                },
            });
        }
    }

    // The largest first, as whoever moves them by hand would.
    let mut hit: Vec<(&Running, u16)> = running
        .iter()
        .map(|one| {
            let on_lost = one.nodes.iter().filter(|(n, _)| lost.contains(n.as_str()));
            (one, on_lost.map(|(_, count)| *count).sum())
        })
        .filter(|(_, count)| *count > 0)
        .collect();
    hit.sort_by(|(a, _), (b, _)| {
        (b.request.memory_mib, &a.name).cmp(&(a.request.memory_mib, &b.name))
    });
    let mut moved = Vec::new();
    for (one, count) in hit {
        let request = Request {
            instances: count,
            ..one.request.clone()
        };
        let all: u16 = one.nodes.values().sum();
        let (to, refused) = match put(&mut there, &request) {
            Ok(to) => (to, Vec::new()),
            Err(reasons) => (BTreeMap::new(), reasons),
        };
        moved.push(Moved {
            name: one.name.clone(),
            instances: count,
            kept: all - count,
            to,
            refused,
        });
    }
    moved.sort_by_key(|one| one.refused.is_empty());

    let placed = scenario.place.as_ref().map(|request| {
        let (nodes, refused) = match put(&mut there, request) {
            Ok(nodes) => (nodes, Vec::new()),
            Err(reasons) => (BTreeMap::new(), reasons),
        };
        let mut after = there.clone();
        let single = Request {
            instances: 1,
            ..request.clone()
        };
        let mut more = 0;
        // Nothing is asked of a thing that takes nothing.
        let counted = request.memory_mib > 0 || request.cpu_millis > 0;
        while refused.is_empty() && counted && more < MANY && put(&mut after, &single).is_ok() {
            more += 1;
        }
        Fits {
            fits: refused.is_empty(),
            nodes,
            refused,
            more,
        }
    });
    Ok(Simulated {
        moved,
        placed,
        left: there
            .into_iter()
            .map(|node| Left {
                takes: node.state == "online" && node.held.is_none(),
                memory_mib: node.capacity.memory_mib,
                cpu_millis: node.capacity.cpu_millis,
                name: node.name,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, region: &str, memory_mib: u64) -> Candidate {
        Candidate {
            name: name.into(),
            state: "online".into(),
            held: None,
            labels: BTreeMap::from([("region".to_owned(), region.to_owned())]),
            country: None,
            capacity: Capacity {
                cpu_millis: 4000,
                memory_mib,
                disk_mib: 0,
                ports: 10,
            },
        }
    }

    fn of(instances: u16, memory_mib: u64) -> Request {
        Request {
            instances,
            memory_mib,
            cpu_millis: 100,
            ..Request::default()
        }
    }

    fn running(name: &str, memory_mib: u64, nodes: &[(&str, u16)]) -> Running {
        Running {
            name: name.into(),
            request: of(1, memory_mib),
            nodes: nodes.iter().map(|(n, c)| ((*n).to_owned(), *c)).collect(),
        }
    }

    #[test]
    fn a_lost_node_shows_what_moves_and_what_cannot() {
        let nodes = [node("a", "eu", 100), node("b", "eu", 1000)];
        let mut data = running("data", 64, &[("a", 1)]);
        data.request.volumes = vec!["files".into()];
        data.request.homes = BTreeMap::from([("files".into(), "a".into())]);
        let runs = [
            running("shop", 400, &[("a", 1), ("b", 1)]),
            running("big", 700, &[("a", 1)]),
            data,
            running("quiet", 10, &[("b", 1)]),
        ];
        let lose = |what: &str| Scenario {
            lose: vec![what.into()],
            ..Scenario::default()
        };
        let seen = simulate(&nodes, &runs, &lose("a")).unwrap();
        // The largest first: it takes the room of the other.
        let by = |name: &str| seen.moved.iter().find(|m| m.name == name).unwrap();
        assert_eq!(by("big").to, BTreeMap::from([("b".into(), 1)]));
        assert_eq!((by("shop").kept, by("shop").refused.is_empty()), (1, false));
        assert!(by("data").refused[0].contains("a, which keeps its volumes"));
        assert_eq!(seen.moved.len(), 3, "the others stay where they are");
        assert_eq!(seen.moved.last().unwrap().name, "big", "the worst first");
        assert_eq!((seen.left.len(), seen.left[0].memory_mib), (1, 300));

        // One more node, and all but the data have a place.
        let more = Scenario {
            add: vec![Added {
                count: 1,
                memory_mib: 2000,
                cpu_millis: 1000,
                labels: BTreeMap::new(),
            }],
            ..lose("a")
        };
        let seen = simulate(&nodes, &runs, &more).unwrap();
        let nowhere = seen.moved.iter().filter(|m| !m.refused.is_empty());
        assert_eq!(nowhere.count(), 1);

        // A region is all its nodes.
        let all = simulate(&nodes, &runs, &lose("region:eu")).unwrap();
        assert!(all.moved.iter().all(|m| m.kept == 0) && all.left.is_empty());
        assert!(simulate(&nodes, &runs, &lose("c")).is_err());
        assert!(simulate(&nodes, &runs, &lose("region:us")).is_err());
    }

    #[test]
    fn what_is_added_says_how_much_is_left_for_more() {
        let nodes = [node("a", "eu", 1000), node("b", "eu", 1000)];
        let asked = |instances, memory| Scenario {
            place: Some(of(instances, memory)),
            ..Scenario::default()
        };
        let seen = simulate(&nodes, &[], &asked(2, 300)).unwrap();
        let placed = seen.placed.unwrap();
        assert_eq!(
            placed.nodes,
            BTreeMap::from([("a".into(), 1), ("b".into(), 1)])
        );
        assert_eq!((placed.fits, placed.more), (true, 4));
        assert_eq!(seen.left[0].memory_mib, 700);
        let seen = simulate(&nodes, &[], &asked(1, 3000)).unwrap();
        let placed = seen.placed.unwrap();
        assert_eq!((placed.fits, placed.more), (false, 0));
        assert_eq!(placed.refused.len(), 2, "every reason");
    }
}
