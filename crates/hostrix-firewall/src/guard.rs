//! The protection of SSH: the journal of the SSH server read line by line
//! ([`failure`]), an address that fails too often in a while banned, for
//! longer each time ([`Guard`]).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::IpAddr;
use std::time::Duration;

use hostrix_core::clock::Timestamp;
use serde::{Deserialize, Serialize};

use crate::cidr::{Cidr, canonical};
use crate::rules::Ban;

/// When an address is banned, and for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardPolicy {
    /// The failures that ban an address…
    pub failures: u32,
    /// …within this while.
    pub window: Duration,
    /// How long a first ban lasts; each next one, twice the one before…
    pub ban: Duration,
    /// …up to this.
    pub max_ban: Duration,
}

impl Default for GuardPolicy {
    fn default() -> Self {
        GuardPolicy {
            failures: 5,
            window: Duration::from_secs(10 * 60),
            ban: Duration::from_secs(60 * 60),
            max_ban: Duration::from_secs(7 * 24 * 60 * 60),
        }
    }
}

/// What the SSH server writes when someone fails to come in (after
/// `error: ` sometimes).
const FAILURES: &[&str] = &[
    // A password, a key or a code refused.
    "Failed ",
    // A user that does not exist.
    "Invalid user ",
    // Gone before coming in: keys refused (each is not written).
    "Connection closed by authenticating user ",
    "Disconnected from authenticating user ",
    "maximum authentication attempts exceeded ",
    // Scanners.
    "banner exchange: ",
    "Unable to negotiate with ",
];

/// The address that failed to come in, if `line` (a message of the SSH
/// server) says so.
///
/// The address is the last one followed by `port`: what comes before it,
/// the user name, is written by whoever connects, who could put another
/// address there.
pub fn failure(line: &str) -> Option<IpAddr> {
    let message = line.trim();
    let message = message.strip_prefix("error: ").unwrap_or(message);
    if !FAILURES.iter().any(|start| message.starts_with(start)) {
        return None;
    }
    let words: Vec<&str> = message.split_whitespace().collect();
    words
        .windows(2)
        .rev()
        .find_map(|pair| match pair {
            [address, "port"] => address.parse::<IpAddr>().ok(),
            _ => None,
        })
        .map(canonical)
}

/// The bans and the offences of each address, kept between restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardState {
    /// The bans, over or not.
    pub bans: Vec<Ban>,
}

/// Counts the failures of each address and bans those that fail too often.
#[derive(Debug)]
pub struct Guard {
    policy: GuardPolicy,
    trusted: Vec<Cidr>,
    failures: HashMap<IpAddr, VecDeque<Timestamp>>,
    bans: BTreeMap<IpAddr, Ban>,
    seen: u64,
}

fn duration(d: Duration) -> chrono::Duration {
    chrono::Duration::from_std(d).unwrap_or(chrono::Duration::MAX)
}

impl Guard {
    /// A guard that never bans the `trusted` networks.
    pub fn new(policy: GuardPolicy, trusted: Vec<Cidr>) -> Self {
        Guard {
            policy,
            trusted,
            failures: HashMap::new(),
            bans: BTreeMap::new(),
            seen: 0,
        }
    }

    /// The guard with `state` (the bans of before).
    pub fn with_state(mut self, state: GuardState) -> Self {
        for ban in state.bans {
            self.bans.insert(ban.address, ban);
        }
        self
    }

    /// What to keep.
    pub fn state(&self) -> GuardState {
        GuardState {
            bans: self.bans.values().cloned().collect(),
        }
    }

    /// Whether `address` is never banned.
    pub fn is_trusted(&self, address: IpAddr) -> bool {
        address.is_loopback()
            || address.is_unspecified()
            || self.trusted.iter().any(|net| net.contains(address))
    }

    /// Reads one line of the SSH server: the ban it calls for, if any.
    pub fn observe(&mut self, line: &str, now: Timestamp) -> Option<Ban> {
        self.seen += 1;
        if self.seen.is_multiple_of(256) {
            self.forget(now);
        }
        let address = failure(line)?;
        if self.is_trusted(address) {
            return None;
        }
        if self.bans.get(&address).is_some_and(|ban| ban.until > now) {
            // Already out: what an open connection still writes.
            return None;
        }
        let since = now - duration(self.policy.window);
        let failures = self.failures.entry(address).or_default();
        failures.push_back(now);
        while failures.front().is_some_and(|at| *at <= since) {
            failures.pop_front();
        }
        if failures.len() < self.policy.failures as usize {
            return None;
        }
        self.failures.remove(&address);
        let offence = self.bans.get(&address).map_or(1, |ban| ban.offence + 1);
        let doubled = 2u32
            .checked_pow(offence - 1)
            .and_then(|factor| self.policy.ban.checked_mul(factor))
            .unwrap_or(self.policy.max_ban);
        let length = doubled.min(self.policy.max_ban);
        let ban = Ban {
            address,
            until: now + duration(length),
            offence,
        };
        self.bans.insert(address, ban.clone());
        Some(ban)
    }

    /// Lifts the ban of `address` (its offences forgotten): whether it had one.
    pub fn unban(&mut self, address: IpAddr) -> bool {
        let address = canonical(address);
        self.failures.remove(&address);
        self.bans.remove(&address).is_some()
    }

    /// The bans under way at `now`.
    pub fn bans(&self, now: Timestamp) -> Vec<Ban> {
        self.bans
            .values()
            .filter(|ban| ban.until > now)
            .cloned()
            .collect()
    }

    /// Forgets the failures out of the window, and the offences of the
    /// addresses quiet for a whole longest ban since theirs ended.
    pub fn forget(&mut self, now: Timestamp) {
        let since = now - duration(self.policy.window);
        self.failures
            .retain(|_, failures| failures.back().is_some_and(|at| *at > since));
        let memory = duration(self.policy.max_ban);
        self.bans.retain(|_, ban| ban.until + memory > now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn start() -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn the_failures_of_the_ssh_server_are_read() {
        let lines = [
            (
                "Failed password for root from 203.0.113.5 port 52144 ssh2",
                Some("203.0.113.5"),
            ),
            (
                "Failed password for invalid user admin from 203.0.113.5 port 52144 ssh2",
                Some("203.0.113.5"),
            ),
            (
                "Failed publickey for max from 2001:db8::5 port 40022 ssh2: ED25519 SHA256:abc",
                Some("2001:db8::5"),
            ),
            (
                "Invalid user oracle from ::ffff:198.51.100.7 port 41000",
                Some("198.51.100.7"),
            ),
            (
                "Connection closed by authenticating user root 203.0.113.9 port 60000 [preauth]",
                Some("203.0.113.9"),
            ),
            (
                "Disconnected from authenticating user root 203.0.113.9 port 60000 [preauth]",
                Some("203.0.113.9"),
            ),
            (
                "error: maximum authentication attempts exceeded for root from 203.0.113.8 port 1 ssh2 [preauth]",
                Some("203.0.113.8"),
            ),
            (
                "banner exchange: Connection from 203.0.113.4 port 33000: invalid format",
                Some("203.0.113.4"),
            ),
            (
                "Unable to negotiate with 203.0.113.3 port 2222: no matching key exchange method found.",
                Some("203.0.113.3"),
            ),
            // A user name made to look like another address: the last one counts.
            (
                "Invalid user 198.51.100.1 port 22 from 203.0.113.2 port 50000",
                Some("203.0.113.2"),
            ),
            (
                "Failed password for x from 198.51.100.1 port 22 y from 203.0.113.2 port 3 ssh2",
                Some("203.0.113.2"),
            ),
            // Not failures.
            (
                "Accepted publickey for max from 203.0.113.5 port 52144 ssh2: ED25519",
                None,
            ),
            ("Connection closed by 203.0.113.5 port 52144", None),
            ("Server listening on 0.0.0.0 port 22.", None),
            (
                "pam_unix(sshd:session): session opened for user max(uid=1000)",
                None,
            ),
            ("Failed password for root from nowhere port 1", None),
            ("", None),
        ];
        for (line, expected) in lines {
            assert_eq!(failure(line), expected.map(ip), "{line}");
        }
    }

    #[test]
    fn too_many_failures_ban_for_longer_each_time() {
        let mut guard = Guard::new(GuardPolicy::default(), Vec::new());
        let line = "Failed password for root from 203.0.113.5 port 52144 ssh2";
        let mut now = start();
        for _ in 0..4 {
            assert_eq!(guard.observe(line, now), None);
            now += chrono::Duration::seconds(30);
        }
        let first = guard.observe(line, now).unwrap();
        assert_eq!(first.address, ip("203.0.113.5"));
        assert_eq!(first.offence, 1);
        assert_eq!(first.until, now + chrono::Duration::hours(1));
        assert_eq!(guard.bans(now), std::slice::from_ref(&first));

        // While banned, what the open connection writes counts for nothing.
        for _ in 0..10 {
            assert_eq!(guard.observe(line, now), None);
        }

        // Back after the ban, banned again: twice as long.
        now = first.until + chrono::Duration::seconds(1);
        assert!(guard.bans(now).is_empty());
        let second = (0..5).find_map(|_| guard.observe(line, now)).unwrap();
        assert_eq!(second.offence, 2);
        assert_eq!(second.until, now + chrono::Duration::hours(2));

        // Never past a week.
        let mut last = second;
        for _ in 0..10 {
            now = last.until + chrono::Duration::seconds(1);
            last = (0..5).find_map(|_| guard.observe(line, now)).unwrap();
        }
        assert_eq!(last.until, now + chrono::Duration::days(7));
    }

    #[test]
    fn failures_far_apart_ban_nobody() {
        let mut guard = Guard::new(GuardPolicy::default(), Vec::new());
        let line = "Invalid user test from 203.0.113.5 port 52144";
        let mut now = start();
        for _ in 0..50 {
            assert_eq!(guard.observe(line, now), None);
            now += chrono::Duration::minutes(3);
        }
    }

    #[test]
    fn trusted_networks_and_the_server_itself_are_never_banned() {
        let trusted = vec!["198.51.100.0/24".parse().unwrap()];
        let mut guard = Guard::new(GuardPolicy::default(), trusted);
        for line in [
            "Failed password for root from 198.51.100.20 port 1 ssh2",
            "Failed password for root from 127.0.0.1 port 1 ssh2",
            "Failed password for root from ::1 port 1 ssh2",
        ] {
            for _ in 0..20 {
                assert_eq!(guard.observe(line, start()), None, "{line}");
            }
        }
    }

    #[test]
    fn bans_are_kept_lifted_and_forgotten() {
        let mut guard = Guard::new(GuardPolicy::default(), Vec::new());
        let now = start();
        let ban = (0..5)
            .find_map(|_| guard.observe("Invalid user a from 203.0.113.5 port 1", now))
            .unwrap();
        let state = guard.state();
        assert_eq!(state.bans, std::slice::from_ref(&ban));

        let mut again = Guard::new(GuardPolicy::default(), Vec::new()).with_state(state);
        assert_eq!(again.bans(now), std::slice::from_ref(&ban));
        // Its offence is remembered: the next ban lasts two hours.
        let later = ban.until + chrono::Duration::minutes(1);
        let next = (0..5)
            .find_map(|_| again.observe("Invalid user a from 203.0.113.5 port 1", later))
            .unwrap();
        assert_eq!(next.offence, 2);

        assert!(again.unban(ip("203.0.113.5")));
        assert!(again.bans(later).is_empty());
        assert!(!again.unban(ip("203.0.113.5")));

        // A week after the end of a ban, the offence is forgotten.
        let mut guard = Guard::new(GuardPolicy::default(), Vec::new()).with_state(GuardState {
            bans: vec![ban.clone()],
        });
        guard.forget(ban.until + chrono::Duration::days(7) + chrono::Duration::seconds(1));
        assert!(guard.state().bans.is_empty());
    }
}
