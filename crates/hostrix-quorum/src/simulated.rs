//! A network between members, in memory: delays, losses, cuts and servers
//! that stop, all drawn from a seed. It carries the same words as the real
//! one ([`Channel`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::*;

use crate::channel::{Channel, Reply, Request};
use crate::kinds::Peer;
use crate::member::Member;

/// Numbers that look like chance, the same for the same seed (SplitMix64).
#[derive(Debug, Clone)]
pub struct Chance(u64);

impl Chance {
    /// From `seed`.
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next number.
    pub fn draw(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The next number under `end` (at least 1).
    pub fn under(&mut self, end: u64) -> u64 {
        self.draw() % end.max(1)
    }
}

#[derive(Debug)]
struct State {
    members: BTreeMap<u64, Member>,
    /// The ways nothing goes through: from, to.
    cut: BTreeSet<(u64, u64)>,
    /// Lost messages, in a thousand.
    lost: u64,
    /// The longest a message takes, in milliseconds.
    delay: u64,
    chance: Chance,
}

/// The network. A clone is the same one.
#[derive(Debug, Clone)]
pub struct Network(Arc<Mutex<State>>);

impl Network {
    /// One where every message arrives within 5 ms.
    pub fn new(seed: u64) -> Self {
        Self(Arc::new(Mutex::new(State {
            members: BTreeMap::new(),
            cut: BTreeSet::new(),
            lost: 0,
            delay: 5,
            chance: Chance::new(seed),
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the member `from` speaks through.
    pub fn channel(&self, from: u64) -> Arc<dyn Channel> {
        Arc::new(From {
            network: self.clone(),
            from,
        })
    }

    /// The server of `member` answers.
    pub fn plug(&self, member: &Member) {
        self.state().members.insert(member.id(), member.clone());
    }

    /// The server `id` does not answer any more.
    pub fn unplug(&self, id: u64) -> Option<Member> {
        self.state().members.remove(&id)
    }

    /// Loses `lost` messages in a thousand, and takes up to `delay`.
    pub fn weather(&self, lost: u64, delay: Duration) {
        let mut state = self.state();
        state.lost = lost;
        state.delay = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
    }

    /// Nothing goes from `from` to `to`, that way only.
    pub fn cut(&self, from: u64, to: u64) {
        self.state().cut.insert((from, to));
    }

    /// Those of `side` and the others do not reach each other.
    pub fn split(&self, side: &[u64], others: &[u64]) {
        let mut state = self.state();
        for a in side {
            for b in others {
                state.cut.insert((*a, *b));
                state.cut.insert((*b, *a));
            }
        }
    }

    /// Everything goes through again.
    pub fn mend(&self) {
        let mut state = self.state();
        state.cut.clear();
        state.lost = 0;
        state.delay = 5;
    }

    /// One way: how long it takes, or `None` when the message is lost.
    fn way(&self, from: u64, to: u64) -> Option<Duration> {
        let mut state = self.state();
        let delay = state.delay + 1;
        let delay = Duration::from_millis(state.chance.under(delay));
        let lost = state.chance.under(1000) < state.lost;
        (!lost && !state.cut.contains(&(from, to))).then_some(delay)
    }
}

struct From {
    network: Network,
    from: u64,
}

#[async_trait]
impl Channel for From {
    async fn ask(&self, to: u64, peer: &Peer, request: Request) -> HostrixResult<Reply> {
        let Some(delay) = self.network.way(self.from, to) else {
            // Lost: nobody says so.
            return std::future::pending().await;
        };
        tokio::time::sleep(delay).await;
        let member = self.network.state().members.get(&to).cloned();
        let Some(member) = member else {
            return Err(HostrixError::Unavailable(format!(
                "{} does not answer",
                peer.name
            )));
        };
        let reply = member.answer(self.from, request).await;
        match self.network.way(to, self.from) {
            Some(delay) => tokio::time::sleep(delay).await,
            None => std::future::pending().await,
        }
        Ok(reply)
    }
}
