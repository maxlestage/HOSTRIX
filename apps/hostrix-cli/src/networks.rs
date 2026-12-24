//! `hostrix networks`: the private networks of the machines.
//!
//! The API takes a network whole; here one thing is changed at a time: it is
//! read, changed, and written against the version it was read at.

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    Entrance, JoinNetwork, NetworkChange, NetworkName, NetworkRoute, PrivateNetwork, SecurityGroup,
    SecurityRule, Subnet,
};

use crate::machines::organization;
use crate::{Done, Failure, Out, or_dash, table};

/// The private networks of an organisation, and what is asked of them.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Networks {
    /// The organisation; not needed when you are in one only.
    #[arg(long, value_name = "ORGANISATION", global = true)]
    org: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Makes a network of these addresses: its machines talk to each other.
    Create {
        /// Its name.
        name: String,
        /// Its addresses (`10.1.0.0/16`).
        range: String,
    },
    /// What a network is: its subnets, its rules, its routes, its machines.
    Show {
        /// Its name.
        name: String,
    },
    /// Puts a machine in a network, running or not.
    Join {
        /// The network.
        name: String,
        /// The machine.
        machine: String,
        /// The subnet its address is in; the first with one left without it.
        #[arg(long, value_name = "SUBNET")]
        subnet: Option<String>,
        /// Its address; the first nobody has without it.
        #[arg(long, value_name = "ADDRESS")]
        address: Option<String>,
        /// A group it is in, as many times as needed; `default` without it.
        #[arg(long, value_name = "GROUP")]
        group: Vec<String>,
    },
    /// Takes a machine out of a network.
    Leave {
        /// The network.
        name: String,
        /// The machine.
        machine: String,
    },
    /// Adds a subnet, or takes it away.
    Subnet {
        /// The network.
        name: String,
        /// The subnet.
        subnet: String,
        /// Its addresses, in the network; without them, it goes away.
        range: Option<String>,
    },
    /// Adds a group, which receives nothing yet, or takes it away.
    Group {
        /// The network.
        name: String,
        /// The group.
        group: String,
        /// Takes it away.
        #[arg(long)]
        remove: bool,
    },
    /// Lets something through: `allow office web tcp:443`.
    Allow(Rule),
    /// No longer lets it through, as `allow` said it.
    Revoke(Rule),
    /// Leads to addresses out of the network through one of its machines.
    Route {
        /// The network.
        name: String,
        /// The addresses (`192.168.7.0/24`).
        to: String,
        /// The machine that passes them on; without it, the route goes away.
        via: Option<String>,
    },
    /// Opens an entrance from outside: `open office web 0.0.0.0:20080 80 --to group:web`.
    Open {
        /// The network.
        name: String,
        /// The name of the entrance.
        entrance: String,
        /// The address of the server and the port.
        listen: String,
        /// The port of the machines.
        port: u16,
        /// Who answers: a machine, or a group (`group:web`), each its turn.
        #[arg(long, value_name = "WHO")]
        to: String,
        /// In UDP.
        #[arg(long)]
        udp: bool,
        /// Who may come in, by address, as many times as needed; everyone
        /// without it.
        #[arg(long, value_name = "ADDRESSES")]
        from: Vec<String>,
    },
    /// Closes an entrance, and what came in by it.
    Close {
        /// The network.
        name: String,
        /// The name of the entrance.
        entrance: String,
    },
    /// Gives a name to a machine, a group or an address, or takes it away.
    Name {
        /// The network.
        name: String,
        /// `api`, for `api.internal`; or a whole one (`api.example.com`).
        called: String,
        /// Whose it is; without it, the name goes away.
        to: Option<String>,
    },
    /// Whether the rules let a machine reach another, and what refuses it.
    Check {
        /// The network.
        name: String,
        /// The machine that begins.
        from: String,
        /// The other one, or an address.
        to: String,
        /// What: `tcp:443`, `udp:53`, `icmp`.
        what: String,
    },
    /// Removes a network nobody is in.
    Remove {
        /// Its name.
        name: String,
        /// Its name again: nothing is removed without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
}

#[derive(Debug, Args)]
struct Rule {
    /// The network.
    name: String,
    /// The group it is for.
    group: String,
    /// What: `tcp:443`, `udp:8000-8100`, `icmp`, `any`.
    what: String,
    /// Who with: `any`, addresses, or a group (`group:web`).
    #[arg(long, value_name = "WHO", default_value = "any")]
    with: String,
    /// What goes out, in place of what comes in.
    #[arg(long)]
    out: bool,
}

/// `tcp:443`: the protocol, then the ports.
fn read(what: &str) -> (String, Option<String>) {
    match what.split_once(':') {
        Some((protocol, ports)) => (protocol.to_owned(), Some(ports.to_owned())),
        None => (what.to_owned(), None),
    }
}

/// The same, the other way.
fn told(rule: &SecurityRule) -> String {
    let what = match &rule.ports {
        Some(ports) => format!("{}:{ports}", rule.protocol),
        None => rule.protocol.clone(),
    };
    match rule.with.as_str() {
        "any" => what,
        with => format!("{what} ({with})"),
    }
}

/// Adds a rule to a group, or takes it away.
fn ruled(network: &mut NetworkChange, rule: Rule, add: bool) -> Result<(), Failure> {
    let mut groups = network.groups.iter_mut();
    let group = groups.find(|group| group.name == rule.group);
    let group =
        group.ok_or_else(|| Failure::usage(format!("there is no group `{}`", rule.group)))?;
    let rules = match rule.out {
        true => &mut group.outbound,
        false => &mut group.inbound,
    };
    let (protocol, ports) = read(&rule.what);
    let wanted = SecurityRule {
        protocol,
        ports,
        with: rule.with,
    };
    let before = rules.len();
    rules.retain(|rule| *rule != wanted);
    if add {
        rules.push(wanted);
    } else if rules.len() == before {
        return Err(Failure::usage(format!(
            "`{}` has no rule `{}`: `hostrix networks show {}` says them",
            rule.group,
            told(&wanted),
            rule.name
        )));
    }
    Ok(())
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Networks) -> Done {
    let org = organization(hostrix, asked.org).await?;
    let change =
        async |name: &str, change: &mut dyn FnMut(&mut NetworkChange) -> Result<(), Failure>| {
            let mut wanted = NetworkChange::from(hostrix.network(&org, name).await?);
            change(&mut wanted)?;
            let now = hostrix.change_network(&org, name, &wanted).await?;
            out.show(&now, network)
        };
    let now = match asked.action {
        None => return out.show(&hostrix.networks(&org).await?, |all| networks(all)),
        Some(Action::Create { name, range }) => hostrix.create_network(&org, &name, &range).await?,
        Some(Action::Show { name }) => hostrix.network(&org, &name).await?,
        Some(Action::Join {
            name,
            machine,
            subnet,
            address,
            group,
        }) => {
            let how = JoinNetwork {
                subnet,
                address,
                groups: (!group.is_empty()).then_some(group),
            };
            hostrix.join_network(&org, &name, &machine, &how).await?
        }
        Some(Action::Leave { name, machine }) => {
            hostrix.leave_network(&org, &name, &machine).await?
        }
        Some(Action::Subnet {
            name,
            subnet,
            range,
        }) => {
            let mut edit = |wanted: &mut NetworkChange| {
                let before = wanted.subnets.len();
                wanted.subnets.retain(|other| other.name != subnet);
                match &range {
                    Some(range) => wanted.subnets.push(Subnet {
                        name: subnet.clone(),
                        range: range.clone(),
                        router: String::new(),
                    }),
                    None if wanted.subnets.len() == before => {
                        return Err(Failure::usage(format!("there is no subnet `{subnet}`")));
                    }
                    None => {}
                }
                Ok(())
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Group {
            name,
            group,
            remove,
        }) => {
            let mut edit = |wanted: &mut NetworkChange| {
                let there = wanted.groups.iter().any(|other| other.name == group);
                match (there, remove) {
                    (true, true) => wanted.groups.retain(|other| other.name != group),
                    (false, false) => wanted.groups.push(SecurityGroup {
                        name: group.clone(),
                        inbound: vec![],
                        outbound: vec![SecurityRule {
                            protocol: "any".into(),
                            ports: None,
                            with: "any".into(),
                        }],
                    }),
                    (true, false) => {
                        return Err(Failure::usage(format!(
                            "there is a group `{group}` already"
                        )));
                    }
                    (false, true) => {
                        return Err(Failure::usage(format!("there is no group `{group}`")));
                    }
                }
                Ok(())
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Allow(rule)) => {
            let name = rule.name.clone();
            let mut rule = Some(rule);
            let mut edit = |wanted: &mut NetworkChange| {
                rule.take().map_or(Ok(()), |rule| ruled(wanted, rule, true))
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Revoke(rule)) => {
            let name = rule.name.clone();
            let mut rule = Some(rule);
            let mut edit = |wanted: &mut NetworkChange| {
                rule.take()
                    .map_or(Ok(()), |rule| ruled(wanted, rule, false))
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Route { name, to, via }) => {
            let mut edit = |wanted: &mut NetworkChange| {
                let before = wanted.routes.len();
                wanted.routes.retain(|route| route.to != to);
                match &via {
                    Some(via) => wanted.routes.push(NetworkRoute {
                        to: to.clone(),
                        via: via.clone(),
                    }),
                    None if wanted.routes.len() == before => {
                        return Err(Failure::usage(format!("there is no route to {to}")));
                    }
                    None => {}
                }
                Ok(())
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Open {
            name,
            entrance,
            listen,
            port,
            to,
            udp,
            from,
        }) => {
            let protocol = if udp { "udp" } else { "tcp" };
            let wanted = Entrance {
                name: entrance,
                listen,
                protocol: protocol.into(),
                to,
                port,
                from,
                ..Entrance::default()
            };
            let mut edit = |change: &mut NetworkChange| {
                change.entrances.retain(|other| other.name != wanted.name);
                change.entrances.push(wanted.clone());
                Ok(())
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Close { name, entrance }) => {
            let mut edit = |wanted: &mut NetworkChange| {
                let before = wanted.entrances.len();
                wanted.entrances.retain(|other| other.name != entrance);
                match wanted.entrances.len() == before {
                    true => Err(Failure::usage(format!("there is no entrance `{entrance}`"))),
                    false => Ok(()),
                }
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Name { name, called, to }) => {
            let mut edit = |wanted: &mut NetworkChange| {
                let before = wanted.names.len();
                wanted.names.retain(|other| other.name != called);
                match &to {
                    Some(to) => wanted.names.push(NetworkName {
                        name: called.clone(),
                        to: to.clone(),
                    }),
                    None if wanted.names.len() == before => {
                        return Err(Failure::usage(format!("there is no name `{called}`")));
                    }
                    None => {}
                }
                Ok(())
            };
            return change(&name, &mut edit).await;
        }
        Some(Action::Check {
            name,
            from,
            to,
            what,
        }) => {
            let (protocol, port) = read(&what);
            let port = port.map(|port| {
                let read = port.parse();
                read.map_err(|_| Failure::usage(format!("`{port}` is not a port")))
            });
            let port = port.transpose()?;
            let said = hostrix
                .check_network(&org, &name, (&from, &to), &protocol, port)
                .await?;
            return out.show(&said, |said| match &said.why {
                None => format!("{from} reaches {to} by {what}.\n"),
                Some(why) => format!("{from} does not reach {to} by {what}: {why}.\n"),
            });
        }
        Some(Action::Remove { name, confirm }) => {
            if name != confirm {
                return Err(Failure::usage(format!(
                    "nothing is removed: say --confirm {name}"
                )));
            }
            let gone = hostrix.remove_network(&org, &name).await?;
            return out.show(&gone, |gone| format!("{} is removed.\n", gone.name));
        }
    };
    out.show(&now, network)
}

fn networks(all: &[PrivateNetwork]) -> String {
    if all.is_empty() {
        return "No private network: `hostrix networks create office 10.1.0.0/16` makes one.\n"
            .into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|network| {
            let machines = network.members.iter().map(|m| m.machine.as_str());
            let machines = machines.collect::<Vec<_>>().join(" ");
            let subnets = network.subnets.iter().map(|s| s.name.as_str());
            vec![
                network.name.clone(),
                network.range.clone(),
                subnets.collect::<Vec<_>>().join(" "),
                or_dash(Some(machines.as_str()).filter(|m| !m.is_empty())),
            ]
        })
        .collect();
    table(&["NAME", "ADDRESSES", "SUBNETS", "MACHINES"], &rows)
}

fn entrance(entrance: &Entrance) -> Vec<String> {
    let machine = |one: &hostrix_sdk::models::EntranceMachine| match one.answers {
        Some(false) => format!("{} (does not answer)", one.machine),
        _ => one.machine.clone(),
    };
    let machines: Vec<String> = entrance.machines.iter().map(machine).collect();
    let from = match entrance.from.is_empty() {
        true => "everyone".to_owned(),
        false => entrance.from.join(" "),
    };
    vec![
        entrance.name.clone(),
        format!("{} {}", entrance.listen, entrance.protocol),
        from,
        format!("{} :{}", entrance.to, entrance.port),
        match &entrance.note {
            Some(note) => format!("not open: {note}"),
            None => or_dash(Some(machines.join(", ").as_str()).filter(|m| !m.is_empty())),
        },
    ]
}

fn network(network: &PrivateNetwork) -> String {
    let mut text = format!("{} · {}\n\n", network.name, network.range);
    let rows: Vec<Vec<String>> = network
        .subnets
        .iter()
        .map(|s| vec![s.name.clone(), s.range.clone(), s.router.clone()])
        .collect();
    text += &table(&["SUBNET", "ADDRESSES", "ROUTER"], &rows);
    let rules = |rules: &[SecurityRule]| {
        let all: Vec<String> = rules.iter().map(told).collect();
        or_dash(Some(all.join(", ").as_str()).filter(|all| !all.is_empty()))
    };
    let rows: Vec<Vec<String>> = network
        .groups
        .iter()
        .map(|g| vec![g.name.clone(), rules(&g.inbound), rules(&g.outbound)])
        .collect();
    text.push('\n');
    text += &table(&["GROUP", "COMES IN", "GOES OUT"], &rows);
    if !network.routes.is_empty() {
        let rows = network.routes.iter();
        let rows: Vec<Vec<String>> = rows.map(|r| vec![r.to.clone(), r.via.clone()]).collect();
        text.push('\n');
        text += &table(&["ROUTE TO", "THROUGH"], &rows);
    }
    if !network.entrances.is_empty() {
        let rows = network.entrances.iter().map(entrance);
        text.push('\n');
        text += &table(
            &["ENTRANCE", "AT", "FOR", "TO", "MACHINES"],
            &rows.collect::<Vec<_>>(),
        );
    }
    if !network.names.is_empty() {
        let rows = network.names.iter();
        let rows: Vec<Vec<String>> = rows.map(|n| vec![n.name.clone(), n.to.clone()]).collect();
        text.push('\n');
        text += &table(&["NAME", "IS"], &rows);
    }
    text.push('\n');
    if network.members.is_empty() {
        let name = &network.name;
        return text + &format!("Nobody is in it: `hostrix networks join {name} MACHINE`.\n");
    }
    let rows: Vec<Vec<String>> = network
        .members
        .iter()
        .map(|m| {
            vec![
                m.machine.clone(),
                m.address.clone(),
                m.name.clone(),
                m.groups.join(" "),
                match m.plugged {
                    true => "plugged".into(),
                    false => m.note.clone().unwrap_or("on its way".into()),
                },
            ]
        })
        .collect();
    text + &table(&["MACHINE", "ADDRESS", "NAME", "GROUPS", "CARD"], &rows)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn office() -> PrivateNetwork {
        let json = serde_json::json!({
            "id": "net_1", "name": "office", "state": "active", "version": 3,
            "range": "10.1.0.0/16",
            "subnets": [{ "name": "main", "range": "10.1.0.0/24", "router": "10.1.0.1" }],
            "groups": [{ "name": "default",
                "inbound": [{ "protocol": "tcp", "ports": "443", "with": "any" }],
                "outbound": [{ "protocol": "any", "with": "any" }] }],
            "routes": [{ "to": "192.168.7.0/24", "via": "gate" }],
            "entrances": [
                { "name": "web", "listen": "0.0.0.0:20080", "protocol": "tcp", "to": "group:default",
                  "port": 80, "from": [], "open": true, "note": null,
                  "machines": [{ "machine": "gate", "answers": false }] },
                { "name": "dns", "listen": "0.0.0.0:53", "protocol": "udp", "to": "gate",
                  "port": 53, "from": ["192.0.2.0/24"], "open": false,
                  "note": "something else is there", "machines": [] },
            ],
            "names": [{ "name": "api.example.com", "to": "group:default" }],
            "members": [{ "machine": "gate", "address": "10.1.0.2", "subnet": "main",
                "groups": ["default"], "name": "gate.internal", "plugged": true, "note": null }],
        });
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_network_says_all_of_it() {
        let text = network(&office());
        for said in [
            "10.1.0.1",
            "tcp:443",
            "192.168.7.0/24",
            "gate.internal",
            "plugged",
            "0.0.0.0:20080 tcp",
            "gate (does not answer)",
            "not open: something else",
            "api.example.com",
        ] {
            assert!(text.contains(said), "{said}: {text}");
        }
        assert!(networks(&[office()]).contains("gate"));
        assert!(networks(&[]).contains("create"));
    }

    #[test]
    fn a_rule_is_added_once_and_taken_away_as_it_was_said() {
        let mut wanted = NetworkChange::from(office());
        assert_eq!(wanted.version, Some(3));
        let rule = |what: &str, with: &str| Rule {
            name: "office".into(),
            group: "default".into(),
            what: what.into(),
            with: with.into(),
            out: false,
        };
        for _ in 0..2 {
            ruled(&mut wanted, rule("udp:53", "group:default"), true).unwrap();
        }
        let inbound = |wanted: &NetworkChange| -> Vec<String> {
            wanted.groups[0].inbound.iter().map(told).collect()
        };
        assert_eq!(inbound(&wanted), ["tcp:443", "udp:53 (group:default)"]);
        assert!(ruled(&mut wanted, rule("udp:53", "any"), false).is_err());
        ruled(&mut wanted, rule("udp:53", "group:default"), false).unwrap();
        assert_eq!(inbound(&wanted), ["tcp:443"]);
        let mut nobody = rule("icmp", "any");
        nobody.group = "nobody".into();
        assert!(ruled(&mut wanted, nobody, true).is_err());
        // What the router is stays out of what is sent.
        let sent = serde_json::to_value(&wanted).unwrap();
        assert!(sent["subnets"][0].get("router").is_none());
        // Nor what an entrance is now.
        assert_eq!(sent["entrances"][0]["to"], "group:default");
        assert!(sent["entrances"][1].get("note").is_none());
    }
}
