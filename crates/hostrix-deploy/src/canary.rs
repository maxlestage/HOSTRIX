//! Canary: the new release takes a share of the traffic of production
//! first, watched, then more, step by step, until all of it, or none.
//!
//! At each share, what the proxy saw of the new instances is judged as soon
//! as there are enough requests (`min_requests`): too many failures or too
//! slow, and the traffic goes back to the release before, which never
//! stopped. A share that gets fewer requests cannot be judged: it goes on
//! once its time is over, and the event says how many there were.
//!
//! A person may decide at any time: all of the traffic, or back.
//!
//! Only a new deployment of production is a canary. A rollback and a scale
//! must not wait, and the other environments have no traffic to judge by.

use std::time::{Duration, Instant};

use hostrix_contracts::events::EventKind;
use hostrix_contracts::model::{CanaryPolicy, Route, UpstreamStats};
use hostrix_contracts::ports::Proxy;
use hostrix_contracts::prelude::*;
use hostrix_release::ReleaseConfig;
use hostrix_release::canary::UnderWay;
use hostrix_runtime::is_alive;
use tokio::sync::watch;

use crate::Deployer;

/// How often a canary is looked at.
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// Why `seen` sends a canary back; `None` when it is fine, or when there is
/// too little to tell.
pub fn judge(policy: &CanaryPolicy, seen: &UpstreamStats) -> Option<String> {
    if seen.requests == 0 || seen.requests < policy.min_requests {
        return None;
    }
    let failed = seen.error_percent();
    if failed > f64::from(policy.max_error_percent) {
        return Some(format!(
            "{failed:.1}% of its {} requests failed (at most {}%)",
            seen.requests, policy.max_error_percent
        ));
    }
    match seen.p95_ms() {
        Some(p95) if p95 > u64::from(policy.max_p95_ms) => Some(format!(
            "one request in twenty takes more than {} ms (over {} requests)",
            policy.max_p95_ms, seen.requests
        )),
        _ => None,
    }
}

/// The weights of `old` then `new` instances, for `share` percent of the
/// traffic to the new ones, whatever their numbers.
fn weights(old: usize, new: usize, share: u32) -> Vec<u32> {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let each_old = (100 - share.min(100)).saturating_mul(count(new));
    let each_new = share.min(100).saturating_mul(count(old));
    let mut weights = vec![each_old; old];
    weights.extend(vec![each_new; new]);
    weights
}

/// What a canary is made of.
pub(crate) struct Canary<'a> {
    pub(crate) app: AppId,
    pub(crate) environment: EnvironmentId,
    pub(crate) version: i64,
    pub(crate) frozen: &'a ReleaseConfig,
    pub(crate) old: Vec<String>,
    pub(crate) new: Vec<(InstanceId, u16)>,
}

impl Canary<'_> {
    fn new_upstreams(&self) -> Vec<String> {
        self.new
            .iter()
            .map(|(_, port)| format!("127.0.0.1:{port}"))
            .collect()
    }
}

impl Deployer {
    /// The routes of `canary` at `share` percent, for the domains of now.
    async fn canary_routes(&self, canary: &Canary<'_>, share: u32) -> HostrixResult<Vec<Route>> {
        let (upstreams, weights) = if share == 0 {
            (canary.old.clone(), Vec::new())
        } else {
            let mut all = canary.old.clone();
            all.extend(canary.new_upstreams());
            (all, weights(canary.old.len(), canary.new.len(), share))
        };
        Ok(self
            .stores
            .domains()
            .of_app(canary.app)
            .await?
            .into_iter()
            .filter(|d| d.environment == canary.environment)
            .map(|d| Route {
                domain: d.hostname,
                app: canary.app,
                upstreams: upstreams.clone(),
                force_https: d.tls == hostrix_database::models::TlsStatus::Active,
                weights: weights.clone(),
                paths: Vec::new(),
                balance: canary.frozen.routing.balance,
                sticky: canary.frozen.routing.sticky,
            })
            .collect())
    }

    /// Takes `canary` through its shares, up to the last before 100%; an
    /// error when it goes back, the traffic then all on the old instances.
    pub(crate) async fn canary(&self, proxy: &dyn Proxy, canary: &Canary<'_>) -> HostrixResult<()> {
        let (under_way, mut decided) = self.canaries.start(canary.environment, canary.version);
        let outcome = self
            .canary_shares(proxy, canary, &under_way, &mut decided)
            .await;
        if outcome.is_err() {
            // Whatever the reason: the old ones serve alone again.
            let routes = self.canary_routes(canary, 0).await?;
            proxy.set_routes(routes).await?;
            tokio::time::sleep(self.drain).await;
        }
        outcome
    }

    async fn canary_shares(
        &self,
        proxy: &dyn Proxy,
        canary: &Canary<'_>,
        under_way: &UnderWay,
        decided: &mut watch::Receiver<Option<bool>>,
    ) -> HostrixResult<()> {
        let policy = &canary.frozen.canary;
        let upstreams = canary.new_upstreams();
        let observe = Duration::from_secs(u64::from(policy.observe_secs));
        let seen = async || -> HostrixResult<UpstreamStats> {
            let stats = proxy.upstream_stats(&upstreams).await?.ok_or_else(|| {
                HostrixError::Unavailable(
                    "this proxy does not count the requests: a canary cannot be judged".into(),
                )
            })?;
            Ok(stats
                .iter()
                .fold(UpstreamStats::default(), |all, one| all.plus(one)))
        };
        for share in policy.shares().into_iter().filter(|s| *s < 100) {
            let before = seen().await?;
            proxy
                .set_routes(self.canary_routes(canary, share).await?)
                .await?;
            under_way.at(share, &UpstreamStats::default());
            let started = Instant::now();
            let say = |now: &UpstreamStats, outcome: &str| {
                self.publish(
                    canary.app,
                    EventKind::CanaryStep {
                        environment: canary.environment,
                        version: canary.version,
                        percent: share,
                        requests: now.requests,
                        errors: now.errors,
                        p95_ms: now.p95_ms(),
                        outcome: outcome.to_owned(),
                    },
                );
            };
            loop {
                let left = observe.saturating_sub(started.elapsed());
                tokio::select! {
                    () = tokio::time::sleep(left.min(LOOK_EVERY)) => {}
                    _ = decided.changed() => {}
                }
                let now = seen().await?.since(&before);
                under_way.at(share, &now);
                let decision = *decided.borrow();
                let why = match decision {
                    Some(true) => {
                        say(&now, "promoted");
                        return Ok(());
                    }
                    Some(false) => Some("a person sent it back".to_owned()),
                    None if canary.new.iter().any(|(id, _)| {
                        !self
                            .node
                            .instance(*id)
                            .is_ok_and(|i| is_alive(i.status.state))
                    }) =>
                    {
                        Some("one of its instances stopped".to_owned())
                    }
                    None => judge(policy, &now),
                };
                if let Some(why) = why {
                    say(&now, "back");
                    return Err(HostrixError::Conflict(format!(
                        "the canary v{} went back at {share}%: {why}",
                        canary.version
                    )));
                }
                if started.elapsed() >= observe {
                    say(&now, "next");
                    break;
                }
                // A domain added, a certificate obtained: the routes follow.
                let wanted = self.canary_routes(canary, share).await?;
                let actual = proxy.routes().await?;
                if wanted.iter().any(|route| !actual.contains(route)) {
                    proxy.set_routes(wanted).await?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use hostrix_contracts::model::LATENCY_BUCKETS_MS;

    use super::*;

    /// `fast` requests under 5 ms, `slow` past every bound, `errors` of them
    /// failed.
    fn stats(fast: u64, slow: u64, errors: u64) -> UpstreamStats {
        let mut buckets = vec![0; LATENCY_BUCKETS_MS.len() + 1];
        buckets[0] = fast;
        *buckets.last_mut().unwrap() = slow;
        UpstreamStats {
            requests: fast + slow,
            errors,
            buckets,
        }
    }

    #[test]
    fn errors_and_latency_send_it_back_once_there_is_enough_to_tell() {
        let policy = CanaryPolicy::default();
        assert_eq!(judge(&policy, &stats(0, 0, 0)), None);
        assert_eq!(judge(&policy, &stats(49, 0, 49)), None, "too few to tell");
        assert_eq!(judge(&policy, &stats(100, 0, 2)), None, "2% is allowed");
        let why = judge(&policy, &stats(100, 0, 3)).unwrap();
        assert!(why.contains("3.0% of its 100 requests failed"), "{why}");
        assert_eq!(judge(&policy, &stats(95, 5, 0)), None, "5% may be slow");
        let why = judge(&policy, &stats(94, 6, 0)).unwrap();
        assert!(why.contains("more than 2000 ms"), "{why}");
    }

    #[test]
    fn the_share_holds_whatever_the_number_of_instances() {
        for (old, new, share) in [(1, 1, 10), (3, 1, 25), (2, 5, 50), (4, 3, 1)] {
            let weights = weights(old, new, share);
            assert_eq!(weights.len(), old + new);
            let total: u32 = weights.iter().sum();
            let to_new: u32 = weights[old..].iter().sum();
            assert_eq!(to_new * 100, share * total, "{old} old, {new} new");
        }
    }
}
