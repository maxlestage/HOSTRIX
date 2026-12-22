//! What applications may reach of each other, written as nftables rules.
//!
//! On the server, every instance listens on a port of the loopback, and
//! every application exposed has a service port there too. Without rules,
//! any process may connect to any of them. [`Segments`] writes the table
//! `inet hostrix_apps`, which keeps those ports ([`Segments::guarded`]) for
//! who may use them:
//!
//! - **hostrixd** (its proxy, its forwarders, its health checks) and root
//!   reach all of them;
//! - **an application** reaches the ports of its own instances, and the
//!   service ports of the applications it was given ([`Segment::reach`]);
//!   it is known by the user its instances run as (each application has
//!   its own, `meta skuid`), kept in a set systemd fills as instances start
//!   and stop (`NFTSet=`), or the agent itself ([`Segment::users`]);
//! - **a container** is known by its address on the bridge, and reaches the
//!   service ports its application was given;
//! - anything else is refused, at once (a reset, not a silence).
//!
//! The script changes the table without ever removing it: the sets systemd
//! fills keep what they hold, and the whole change is one transaction. A
//! connection under way is never cut.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::net::Ipv4Addr;
use std::ops::RangeInclusive;

use crate::rules::valid_interface;

/// The nftables table of the rules between applications.
pub const APPS_TABLE: &str = "hostrix_apps";

/// One application in the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Segment {
    /// What names its sets (`u_<key>`, `own_<key>`, `reach_<key>`,
    /// `c_<key>`): lower-case letters and digits.
    pub key: String,
    /// The ports its own instances listen on.
    pub own: BTreeSet<u16>,
    /// The service ports of the applications it may reach.
    pub reach: BTreeSet<u16>,
    /// The users its instances run as, when systemd does not fill the set
    /// itself; `None` leaves the set as it is.
    pub users: Option<BTreeSet<u32>>,
    /// The addresses of its containers.
    pub addresses: BTreeSet<Ipv4Addr>,
}

/// Who may reach what, on the ports kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Segments {
    /// The ports kept from one application to the other: those of the
    /// instances, and the service ports.
    pub guarded: Vec<RangeInclusive<u16>>,
    /// The users that reach all of them: hostrixd. Root always does.
    pub trusted_users: BTreeSet<u32>,
    /// The interfaces containers come from (`docker0`, `br-*`).
    pub bridges: Vec<String>,
    /// The applications.
    pub apps: Vec<Segment>,
}

/// Whether `key` can name the sets of an application.
pub fn valid_key(key: &str) -> bool {
    (1..=24).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn list<T: std::fmt::Display>(items: impl IntoIterator<Item = T>) -> String {
    items
        .into_iter()
        .map(|item| item.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The script that makes the set of the users of the application `key`
/// when it is missing, the table with it: what must be there before one
/// of its instances starts. `None` when `key` cannot name a set.
pub fn ensure_script(key: &str) -> Option<String> {
    valid_key(key).then(|| {
        format!(
            "table inet {APPS_TABLE}\nadd set inet {APPS_TABLE} u_{key} {{ typeof meta skuid; }}\n"
        )
    })
}

/// The script that adds `users` to those of the application `key` (its
/// set made when missing). `None` when there is nothing to add.
pub fn join_script(key: &str, users: &BTreeSet<u32>) -> Option<String> {
    let mut script = ensure_script(key)?;
    if users.is_empty() {
        return None;
    }
    let _ = writeln!(
        script,
        "add element inet {APPS_TABLE} u_{key} {{ {} }}",
        list(users)
    );
    Some(script)
}

impl Segments {
    /// What is wrong with them, in sentences.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.guarded.is_empty() {
            out.push("no port is kept: there is nothing to restrict".to_owned());
        }
        for range in &self.guarded {
            if *range.start() == 0 || range.start() > range.end() {
                out.push(format!(
                    "{}-{} is not a range of ports",
                    range.start(),
                    range.end()
                ));
            }
        }
        for name in &self.bridges {
            if !valid_interface(name) {
                out.push(format!("`{name}` is not an interface name"));
            }
        }
        let mut seen = BTreeSet::new();
        for app in &self.apps {
            if !valid_key(&app.key) {
                out.push(format!(
                    "`{}` cannot name the sets of an application",
                    app.key
                ));
            } else if !seen.insert(&app.key) {
                out.push(format!("two applications are named `{}`", app.key));
            }
            // Only the ports kept: an application is never given SSH.
            for port in app.own.iter().chain(&app.reach) {
                if !self.guarded.iter().any(|range| range.contains(port)) {
                    out.push(format!(
                        "port {port} of `{}` is not one of the ports kept",
                        app.key
                    ));
                }
            }
        }
        out
    }

    /// What the table read back must hold for hostrixd to still reach its
    /// instances, and for the rest to be refused.
    pub fn must_hold(&self) -> Vec<String> {
        vec![
            "ct state established,related accept".to_owned(),
            "th dport != @guarded return".to_owned(),
            format!("meta skuid {} accept", self.trusted()),
            "reject with tcp reset".to_owned(),
        ]
    }

    /// Root and the users of hostrixd, as the kernel lists them.
    fn trusted(&self) -> String {
        let mut users: BTreeSet<u32> = self.trusted_users.clone();
        users.insert(0);
        if users.len() == 1 {
            "0".to_owned()
        } else {
            format!("{{ {} }}", list(&users))
        }
    }

    /// The script that puts the table as these say, in one transaction and
    /// without removing it. `gone` names the applications that are no
    /// longer there: their sets are removed.
    pub fn script(&self, gone: &BTreeSet<String>) -> String {
        let t = format!("inet {APPS_TABLE}");
        let mut s = String::new();
        let _ = writeln!(
            s,
            "# What applications may reach of each other, changed in one transaction."
        );
        let _ = writeln!(s, "table {t}");
        let filled = |s: &mut String, name: &str, kind: &str, elements: String| {
            let _ = writeln!(s, "add set {t} {name} {{ {kind} }}");
            let _ = writeln!(s, "flush set {t} {name}");
            if !elements.is_empty() {
                let _ = writeln!(s, "add element {t} {name} {{ {elements} }}");
            }
        };
        let ranges = self.guarded.iter().map(|range| {
            if range.start() == range.end() {
                range.start().to_string()
            } else {
                format!("{}-{}", range.start(), range.end())
            }
        });
        filled(
            &mut s,
            "guarded",
            "type inet_service; flags interval;",
            list(ranges),
        );
        let apps: Vec<&Segment> = self.apps.iter().filter(|a| valid_key(&a.key)).collect();
        for app in &apps {
            let key = &app.key;
            match &app.users {
                // Kept by the agent: exactly these.
                Some(users) => filled(
                    &mut s,
                    &format!("u_{key}"),
                    "typeof meta skuid;",
                    list(users),
                ),
                // Filled by systemd as instances start: left as it is.
                None => {
                    let _ = writeln!(s, "add set {t} u_{key} {{ typeof meta skuid; }}");
                }
            }
            filled(
                &mut s,
                &format!("own_{key}"),
                "type inet_service;",
                list(&app.own),
            );
            filled(
                &mut s,
                &format!("reach_{key}"),
                "type inet_service;",
                list(&app.reach),
            );
            filled(
                &mut s,
                &format!("c_{key}"),
                "type ipv4_addr;",
                list(&app.addresses),
            );
        }

        for chain in ["out", "in"] {
            let hook = if chain == "out" { "output" } else { "input" };
            let _ = writeln!(
                s,
                "add chain {t} {chain} {{ type filter hook {hook} priority filter; policy accept; }}"
            );
        }
        let _ = writeln!(s, "add chain {t} containers");
        for chain in ["out", "in", "containers"] {
            let _ = writeln!(s, "flush chain {t} {chain}");
        }

        // What a process of the server sends to the loopback.
        let out = |s: &mut String, rule: &str| {
            let _ = writeln!(s, "add rule {t} out {rule}");
        };
        out(&mut s, "oifname != \"lo\" return");
        // A connection let in stays so: the answers pass, nothing is cut.
        out(&mut s, "ct state established,related accept");
        out(&mut s, "meta l4proto != { tcp, udp } return");
        out(&mut s, "th dport != @guarded return");
        out(&mut s, &format!("meta skuid {} accept", self.trusted()));
        for app in &apps {
            let key = &app.key;
            out(
                &mut s,
                &format!("meta skuid @u_{key} th dport @own_{key} accept"),
            );
            out(
                &mut s,
                &format!("meta skuid @u_{key} th dport @reach_{key} accept"),
            );
        }
        out(&mut s, "meta l4proto tcp reject with tcp reset");
        out(&mut s, "reject");

        // What a container sends to the server.
        for bridge in self.bridges.iter().filter(|name| valid_interface(name)) {
            let _ = writeln!(s, "add rule {t} in iifname \"{bridge}\" jump containers");
        }
        let containers = |s: &mut String, rule: &str| {
            let _ = writeln!(s, "add rule {t} containers {rule}");
        };
        containers(&mut s, "ct state established,related accept");
        containers(&mut s, "meta l4proto != { tcp, udp } return");
        containers(&mut s, "th dport != @guarded return");
        for app in &apps {
            let key = &app.key;
            containers(
                &mut s,
                &format!("ip saddr @c_{key} th dport @reach_{key} accept"),
            );
        }
        containers(&mut s, "meta l4proto tcp reject with tcp reset");
        containers(&mut s, "reject");

        // The sets of the applications gone, no rule naming them any more.
        for key in gone.iter().filter(|key| valid_key(key)) {
            if apps.iter().any(|app| &app.key == key) {
                continue;
            }
            for (stem, kind) in [
                ("u", "typeof meta skuid;"),
                ("own", "type inet_service;"),
                ("reach", "type inet_service;"),
                ("c", "type ipv4_addr;"),
            ] {
                // Declared first, so that removing it never fails.
                let _ = writeln!(s, "add set {t} {stem}_{key} {{ {kind} }}");
                let _ = writeln!(s, "delete set {t} {stem}_{key}");
            }
        }
        s
    }

    /// The script that removes the table (the rules are turned off).
    pub fn removal() -> String {
        format!("table inet {APPS_TABLE}\ndelete table inet {APPS_TABLE}\n")
    }
}
