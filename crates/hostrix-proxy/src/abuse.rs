//! Visitors who ask too much: how many requests an address makes of an
//! application, how many connections it holds.
//!
//! An address is one of IPv4, or a network of 64 bits of IPv6 (what one
//! subscriber is given). The requests are measured as a bucket that fills
//! at the speed allowed: nothing is kept of an address once it is full
//! again.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hostrix_contracts::edge::RateLimit;
use hostrix_core::id::AppId;
use tokio::time::Instant;

/// Past this many addresses, those with nothing to say are forgotten.
const MANY: usize = 50_000;

/// Past this many still, all are: a flood from everywhere never takes the
/// memory.
const TOO_MANY: usize = 500_000;

/// Who `ip` is, for the limits.
pub(crate) fn who(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => {
            let [a, b, c, d, ..] = v6.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
        }
    }
}

/// The requests of each address, by application: when its bucket is full
/// again.
#[derive(Debug, Clone, Default)]
pub(crate) struct Asking(Arc<Mutex<HashMap<(AppId, IpAddr), Instant>>>);

impl Asking {
    /// Whether `ip` may ask `app` once more; else how long it has to wait.
    pub(crate) fn allows(&self, app: AppId, ip: IpAddr, limit: RateLimit) -> Result<(), Duration> {
        let now = Instant::now();
        let each = Duration::from_secs(1) / limit.per_second.max(1);
        let burst = if limit.burst == 0 {
            limit.per_second
        } else {
            limit.burst
        };
        let room = each * burst.max(1);
        let mut asking = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if asking.len() >= MANY {
            asking.retain(|_, full| *full > now);
            if asking.len() >= TOO_MANY {
                asking.clear();
            }
        }
        let full = asking.entry((app, who(ip))).or_insert(now);
        let after = (*full).max(now) + each;
        let over = after.duration_since(now).saturating_sub(room);
        if over.is_zero() {
            *full = after;
            Ok(())
        } else {
            Err(over)
        }
    }
}

/// The connections of each address.
#[derive(Debug, Clone, Default)]
pub(crate) struct Holding(Arc<Mutex<HashMap<IpAddr, usize>>>);

/// A connection counted until this goes.
#[derive(Debug)]
pub(crate) struct Held(Holding, IpAddr);

impl Holding {
    /// One more for `ip`, unless it has `max` already (0: as many as it
    /// likes). This machine itself is not limited.
    pub(crate) fn one_more(&self, ip: IpAddr, max: u32) -> Option<Held> {
        let ip = who(ip);
        let mut holding = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = holding.entry(ip).or_default();
        if max != 0
            && *count >= usize::try_from(max).unwrap_or(usize::MAX)
            && !ip.is_loopback()
            && ip != who(IpAddr::V6(Ipv6Addr::LOCALHOST))
        {
            return None;
        }
        *count += 1;
        Some(Held(self.clone(), ip))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut holding = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = holding.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                holding.remove(&self.1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_gets_its_burst_then_its_speed() {
        let asking = Asking::default();
        let app = AppId::new();
        let limit = RateLimit {
            per_second: 2,
            burst: 4,
        };
        let allowed = |who: &str| asking.allows(app, ip(who), limit);
        for _ in 0..4 {
            allowed("203.0.113.7").unwrap();
        }
        let wait = allowed("203.0.113.7").unwrap_err();
        assert_eq!(wait, Duration::from_millis(500));
        // Refused, it does not wait longer for it. Others are not concerned.
        assert_eq!(allowed("203.0.113.7").unwrap_err(), wait);
        allowed("203.0.113.8").unwrap();
        asking
            .allows(AppId::new(), ip("203.0.113.7"), limit)
            .unwrap();
        tokio::time::advance(Duration::from_millis(500)).await;
        allowed("::ffff:203.0.113.7").unwrap();
        allowed("203.0.113.7").unwrap_err();
    }

    #[test]
    fn a_subscriber_of_ipv6_is_one_address() {
        assert_eq!(who(ip("2001:db8:1:2::1")), who(ip("2001:db8:1:2:ffff::9")));
        assert_ne!(who(ip("2001:db8:1:2::1")), who(ip("2001:db8:1:3::1")));
    }

    #[test]
    fn an_address_holds_so_many_connections() {
        let holding = Holding::default();
        let first = holding.one_more(ip("203.0.113.7"), 2).unwrap();
        let _second = holding.one_more(ip("203.0.113.7"), 2).unwrap();
        assert!(holding.one_more(ip("203.0.113.7"), 2).is_none());
        assert!(holding.one_more(ip("203.0.113.8"), 2).is_some());
        drop(first);
        assert!(holding.one_more(ip("203.0.113.7"), 2).is_some());
        let here: Vec<_> = (0..5)
            .map(|_| holding.one_more(ip("127.0.0.1"), 2).unwrap())
            .collect();
        assert_eq!(here.len(), 5);
    }
}
