//! Brute-force protection of the sign-in: failed attempts are counted per
//! account (even an unknown one, so nothing tells them apart) and per
//! address. Past the limit, the account or the address must wait, longer at
//! each new lock: 1 minute, then 2, 4… up to an hour.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};

/// The limits of the sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThrottleSettings {
    /// Failures of one account within the window that lock it.
    pub account_failures: u32,
    /// Failures from one address within the window that lock it.
    pub address_failures: u32,
    /// The window failures are counted in.
    pub window: Duration,
    /// The first lock; each new one is twice as long.
    pub first_lock: Duration,
    /// The longest lock.
    pub max_lock: Duration,
}

impl Default for ThrottleSettings {
    fn default() -> Self {
        Self {
            account_failures: 5,
            address_failures: 20,
            window: Duration::from_secs(15 * 60),
            first_lock: Duration::from_secs(60),
            max_lock: Duration::from_secs(3600),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Counter {
    failures: u32,
    since: Option<DateTime<Utc>>,
    locked_until: Option<DateTime<Utc>>,
    locks: u32,
    last_seen: Option<DateTime<Utc>>,
}

/// What locked a sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locked {
    /// The account, for this long.
    Account(Duration),
    /// The address, for this long.
    Address(Duration),
}

impl Locked {
    /// How long to wait.
    pub fn retry_after(self) -> Duration {
        match self {
            Locked::Account(d) | Locked::Address(d) => d,
        }
    }
}

/// The counters, shared by the clones of `Auth`.
#[derive(Debug, Clone, Default)]
pub struct Throttle {
    settings: ThrottleSettings,
    counters: Arc<Mutex<HashMap<String, Counter>>>,
}

fn to_std(d: chrono::Duration) -> Duration {
    d.to_std().unwrap_or_default()
}

fn to_chrono(d: Duration) -> chrono::Duration {
    chrono::Duration::from_std(d).unwrap_or(chrono::Duration::MAX)
}

impl Throttle {
    /// With these limits.
    pub fn new(settings: ThrottleSettings) -> Self {
        Self {
            settings,
            counters: Arc::default(),
        }
    }

    fn account_key(email: &str) -> String {
        format!("account:{}", email.trim().to_lowercase())
    }

    fn address_key(ip: &str) -> String {
        format!("address:{ip}")
    }

    /// Whether a sign-in of `email` from `ip` must wait, and how long.
    pub fn locked(&self, email: &str, ip: Option<&str>, now: DateTime<Utc>) -> Option<Locked> {
        let counters = self.counters.lock().unwrap_or_else(PoisonError::into_inner);
        let wait = |key: &str| {
            counters
                .get(key)
                .and_then(|c| c.locked_until)
                .filter(|until| *until > now)
                .map(|until| to_std(until - now).max(Duration::from_secs(1)))
        };
        if let Some(d) = wait(&Self::account_key(email)) {
            return Some(Locked::Account(d));
        }
        ip.and_then(|ip| wait(&Self::address_key(ip)))
            .map(Locked::Address)
    }

    /// Counts a failure; returns the lock it starts, if it starts one.
    pub fn failed(&self, email: &str, ip: Option<&str>, now: DateTime<Utc>) -> Option<Locked> {
        let mut counters = self.counters.lock().unwrap_or_else(PoisonError::into_inner);
        if counters.len() > 50_000 {
            let window = to_chrono(self.settings.window);
            counters.retain(|_, c| {
                c.locked_until.is_some_and(|u| u > now)
                    || c.last_seen.is_some_and(|s| now - s < window)
            });
        }
        let mut started = None;
        let mut count = |key: String, limit: u32, locked: fn(Duration) -> Locked| {
            let s = self.settings;
            let c = counters.entry(key).or_default();
            c.last_seen = Some(now);
            if c.since
                .is_none_or(|since| now - since > to_chrono(s.window))
            {
                c.failures = 0;
                c.since = Some(now);
            }
            c.failures += 1;
            if c.failures >= limit {
                let factor = 2u32.saturating_pow(c.locks.min(16));
                let lock = s.first_lock.saturating_mul(factor).min(s.max_lock);
                c.locked_until = Some(now + to_chrono(lock));
                c.locks += 1;
                c.failures = 0;
                c.since = None;
                started.get_or_insert(locked(lock));
            }
        };
        count(
            Self::account_key(email),
            self.settings.account_failures,
            Locked::Account,
        );
        if let Some(ip) = ip {
            count(
                Self::address_key(ip),
                self.settings.address_failures,
                Locked::Address,
            );
        }
        started
    }

    /// A sign-in succeeded: the failures of the account are forgotten (not
    /// those of the address, nor how many locks the account had).
    pub fn succeeded(&self, email: &str) {
        let mut counters = self.counters.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = counters.get_mut(&Self::account_key(email)) {
            c.failures = 0;
            c.since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }

    fn secs(n: i64) -> chrono::Duration {
        chrono::Duration::seconds(n)
    }

    #[test]
    fn an_account_is_locked_longer_each_time() {
        let t = Throttle::default();
        let now = t0();
        for _ in 0..4 {
            assert_eq!(t.failed("max@example.com", None, now), None);
        }
        assert_eq!(
            t.failed("MAX@example.com", None, now),
            Some(Locked::Account(Duration::from_secs(60)))
        );
        assert_eq!(
            t.locked("max@example.com", None, now + secs(30)),
            Some(Locked::Account(Duration::from_secs(30)))
        );
        assert_eq!(t.locked("max@example.com", None, now + secs(61)), None);
        assert_eq!(
            t.locked("ana@example.com", None, now),
            None,
            "other accounts are not touched"
        );

        let later = now + secs(61);
        for _ in 0..4 {
            t.failed("max@example.com", None, later);
        }
        assert_eq!(
            t.failed("max@example.com", None, later),
            Some(Locked::Account(Duration::from_secs(120)))
        );
    }

    #[test]
    fn failures_out_of_the_window_and_successes_reset_the_count() {
        let t = Throttle::default();
        let now = t0();
        for _ in 0..4 {
            t.failed("max@example.com", None, now);
        }
        assert_eq!(
            t.failed("max@example.com", None, now + secs(16 * 60)),
            None,
            "a new window"
        );
        for _ in 0..3 {
            t.failed("max@example.com", None, now + secs(16 * 60));
        }
        t.succeeded("max@example.com");
        assert_eq!(t.failed("max@example.com", None, now + secs(16 * 60)), None);
    }

    #[test]
    fn an_address_trying_many_accounts_is_locked() {
        let t = Throttle::default();
        let now = t0();
        for i in 0..19 {
            assert_eq!(
                t.failed(&format!("user{i}@example.com"), Some("203.0.113.9"), now),
                None
            );
        }
        assert_eq!(
            t.failed("user19@example.com", Some("203.0.113.9"), now),
            Some(Locked::Address(Duration::from_secs(60)))
        );
        assert!(matches!(
            t.locked("anyone@example.com", Some("203.0.113.9"), now),
            Some(Locked::Address(_))
        ));
        assert_eq!(
            t.locked("anyone@example.com", Some("198.51.100.1"), now),
            None
        );
    }

    #[test]
    fn locks_stop_growing_at_an_hour() {
        let t = Throttle::default();
        let mut now = t0();
        let mut last = Duration::ZERO;
        for _ in 0..12 {
            for _ in 0..5 {
                if let Some(lock) = t.failed("max@example.com", None, now) {
                    last = lock.retry_after();
                }
            }
            now += secs(3601);
        }
        assert_eq!(last, Duration::from_secs(3600));
    }
}
