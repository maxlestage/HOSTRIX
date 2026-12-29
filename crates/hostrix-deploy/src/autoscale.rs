//! Automatic scaling: one instance more when the instances of an
//! environment stay busy, one less when they stay idle, within its bounds
//! and the limits of the server.
//!
//! On one server, more instances share its CPU and memory: it helps an
//! application that cannot use several cores by itself, it never makes it
//! highly available (the server stays one machine that can fail).
//!
//! - **thresholds**: the CPU of each instance, in percent of what it may
//!   use (its `cpu_millis`, else one core);
//! - **stabilization**: above for `out_after_secs` (every sample of that
//!   time), below for `in_after_secs`; nothing for `cooldown_secs` after a
//!   change;
//! - **limits**: the bounds of the environment; for the whole server, the
//!   most instances together and the free memory kept.
//!
//! [`decide`] only reads; the [`Autoscaler`] measures through a
//! [`LoadSource`] (the metrics of the server, simulated in tests) and
//! scales through the deployer, as a person would.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::events::{Event, EventKind, Severity};
use hostrix_contracts::prelude::*;
use hostrix_database::models::AutoscalePolicy;

use crate::{Deployer, Scale};

/// An environment's load at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Load {
    /// When.
    pub at: DateTime<Utc>,
    /// Its live web instances.
    pub instances: usize,
    /// The CPU of all of them, in percent of one core.
    pub cpu_percent: f64,
    /// The memory of all of them, in bytes.
    pub memory_bytes: u64,
    /// Its background processes: they count for the server, and say nothing
    /// of how many instances it needs.
    pub beside: usize,
}

/// Where the load comes from.
pub trait LoadSource: Send + Sync {
    /// The load of `app` over the last `window`, oldest first.
    fn load(&self, app: AppId, window: Duration) -> Vec<Load>;
    /// The memory the server has free, in MiB; `None`: unknown.
    fn free_memory_mib(&self) -> Option<u64>;
}

/// What no policy may go past.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most instances of all the applications together.
    pub max_instances: usize,
    /// The free memory kept, in MiB.
    pub memory_reserve_mib: u64,
}

/// The server, when deciding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Server {
    /// Its limits.
    pub limits: Limits,
    /// The instances of all the applications now.
    pub instances: usize,
    /// Its free memory, in MiB.
    pub free_memory_mib: Option<u64>,
}

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Nothing, and why.
    Stay(String),
    /// One more: to this many.
    Out {
        /// The instances wanted.
        to: u16,
        /// Why.
        why: String,
    },
    /// One less: to this many.
    In {
        /// The instances wanted.
        to: u16,
        /// Why.
        why: String,
    },
}

/// The environment, when deciding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Environment {
    /// The instances its release runs.
    pub running: u16,
    /// Its bounds.
    pub min: u16,
    /// Its bounds.
    pub max: u16,
    /// What each instance may use, in percent of one core.
    pub cpu_capacity_percent: f64,
}

/// Samples of the last `secs`, when they cover that time.
fn sustained(samples: &[Load], now: DateTime<Utc>, secs: i64) -> Option<Vec<&Load>> {
    let since = now - chrono::Duration::seconds(secs);
    let within: Vec<&Load> = samples.iter().filter(|s| s.at >= since).collect();
    let (first, last) = (within.first()?, within.last()?);
    // Covered: from at most a fifth of the time after its start.
    let covered = (last.at - first.at).num_seconds() >= secs * 4 / 5;
    (covered && within.len() >= 2).then_some(within)
}

/// The CPU of each instance, in percent of what it may use.
fn busy(sample: &Load, capacity: f64) -> f64 {
    let instances = sample.instances.max(1) as f64;
    sample.cpu_percent / instances / capacity.max(1.0) * 100.0
}

/// What `policy` says for `environment` now.
pub fn decide(
    policy: &AutoscalePolicy,
    environment: Environment,
    samples: &[Load],
    now: DateTime<Utc>,
    server: Server,
) -> Decision {
    if let Some(at) = policy.last_change_at {
        let until = at + chrono::Duration::seconds(policy.cooldown_secs);
        if now < until {
            return Decision::Stay(format!("cooling down until {}", until.format("%H:%M:%S")));
        }
    }
    let capacity = environment.cpu_capacity_percent;
    let high = policy.cpu_high_percent as f64;
    let low = policy.cpu_low_percent as f64;
    if let Some(window) = sustained(samples, now, policy.out_after_secs)
        && window.iter().all(|s| busy(s, capacity) > high)
    {
        let least = window
            .iter()
            .map(|s| busy(s, capacity))
            .fold(f64::INFINITY, f64::min);
        if environment.running >= environment.max {
            return Decision::Stay(format!(
                "busy ({least:.0}% and more), but at its maximum of {}",
                environment.max
            ));
        }
        if server.instances >= server.limits.max_instances {
            return Decision::Stay(format!(
                "busy, but the server runs its most instances ({})",
                server.limits.max_instances
            ));
        }
        let last = window.last().copied().copied();
        let each_mib = last
            .map(|s| s.memory_bytes / s.instances.max(1) as u64 / (1024 * 1024))
            .unwrap_or(0);
        if let Some(free) = server.free_memory_mib
            && free.saturating_sub(each_mib) < server.limits.memory_reserve_mib
        {
            return Decision::Stay(format!(
                "busy, but one more instance ({each_mib} MiB) would leave less than {} MiB free",
                server.limits.memory_reserve_mib
            ));
        }
        return Decision::Out {
            to: environment.running + 1,
            why: format!(
                "each instance above {high:.0}% of its CPU for {} s (at least {least:.0}%)",
                policy.out_after_secs
            ),
        };
    }
    if let Some(window) = sustained(samples, now, policy.in_after_secs)
        && window.iter().all(|s| busy(s, capacity) < low)
    {
        if environment.running <= environment.min {
            return Decision::Stay(format!("idle, at its minimum of {}", environment.min));
        }
        return Decision::In {
            to: environment.running - 1,
            why: format!(
                "each instance below {low:.0}% of its CPU for {} s",
                policy.in_after_secs
            ),
        };
    }
    Decision::Stay("within its thresholds".into())
}

/// Follows the policies.
pub struct Autoscaler {
    deployer: Deployer,
    source: Arc<dyn LoadSource>,
    limits: Limits,
}

impl Autoscaler {
    /// Scales through `deployer`, measuring through `source`.
    pub fn new(deployer: Deployer, source: Arc<dyn LoadSource>, limits: Limits) -> Self {
        Autoscaler {
            deployer,
            source,
            limits,
        }
    }

    /// Looks at every policy once; what it did.
    pub async fn tick(&self) -> HostrixResult<Vec<(AppId, Decision)>> {
        let stores = &self.deployer.stores;
        let now = stores.clock().now();
        let policies = stores.environments().autoscaled().await?;
        let mut done = Vec::new();
        if policies.is_empty() {
            return Ok(done);
        }
        let apps = stores.apps().list().await?;
        let mut instances: usize = apps
            .iter()
            .filter_map(|a| {
                self.source
                    .load(a.id, Duration::from_secs(120))
                    .last()
                    .copied()
            })
            .map(|l| l.instances + l.beside)
            .sum();
        for policy in policies {
            let Ok(place) = stores.environments().get(policy.environment).await else {
                continue;
            };
            // Two releases share its traffic: neither load says how many
            // instances it needs, and the scale would wait for the canary.
            if self.deployer.canaries.status(place.id).is_some() {
                continue;
            }
            // Asleep, it is not to be started to be made smaller.
            if place.name == "production" && self.deployer.activity.asleep(place.app) {
                continue;
            }
            let Some(current) = place.current_release else {
                continue;
            };
            let release = stores.releases().get(current).await?;
            let frozen = hostrix_release::ReleaseConfig::parse(&release.config)?;
            let bounds = stores.environments().bounds(place.id).await?;
            let environment = Environment {
                running: frozen.instances.max(1),
                min: u16::try_from(bounds.min_instances).unwrap_or(1),
                max: u16::try_from(bounds.max_instances).unwrap_or(1),
                cpu_capacity_percent: frozen
                    .limits
                    .cpu_millis
                    .map_or(100.0, |m| f64::from(m) / 10.0),
            };
            let window = policy.out_after_secs.max(policy.in_after_secs);
            let samples = self.source.load(
                place.app,
                Duration::from_secs(u64::try_from(window).unwrap_or(600)),
            );
            let server = Server {
                limits: self.limits,
                instances,
                free_memory_mib: self.source.free_memory_mib(),
            };
            let decision = decide(&policy, environment, &samples, now, server);
            let to = match &decision {
                Decision::Out { to, .. } | Decision::In { to, .. } => *to,
                Decision::Stay(why) => {
                    tracing::debug!(app = %place.app, environment = %place.name, %why, "stays");
                    continue;
                }
            };
            stores.environments().autoscaled_now(place.id).await?;
            let why = match &decision {
                Decision::Out { why, .. } | Decision::In { why, .. } => why.clone(),
                Decision::Stay(_) => String::new(),
            };
            tracing::info!(app = %place.app, environment = %place.name, to, %why, "autoscaling");
            match self
                .deployer
                .scale(
                    place.app,
                    place.id,
                    Scale {
                        instances: Some(to),
                        ..Scale::default()
                    },
                )
                .await
            {
                Ok(_) => {
                    instances = (instances + usize::from(to))
                        .saturating_sub(usize::from(environment.running));
                    self.deployer.events.publish(Event::new(
                        stores.clock().as_ref(),
                        Some(place.app),
                        EventKind::Alert {
                            severity: Severity::Info,
                            message: format!(
                                "{} scaled to {to} instances by itself: {why}",
                                place.name
                            ),
                        },
                    ));
                    done.push((place.app, decision));
                }
                Err(error) => {
                    tracing::warn!(app = %place.app, %error, "the automatic scale failed");
                }
            }
        }
        Ok(done)
    }

    /// Looks every `every` until `stop` says so.
    pub async fn run(self, every: Duration, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut ticks = tokio::time::interval(every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = ticks.tick() => {
                    if let Err(error) = self.tick().await {
                        tracing::warn!(%error, "autoscaling skipped a round");
                    }
                }
                _ = stop.changed() => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use hostrix_core::id::EnvironmentId;

    use super::*;

    fn policy() -> AutoscalePolicy {
        AutoscalePolicy {
            id: 1,
            environment: EnvironmentId::new(),
            enabled: true,
            cpu_high_percent: 70,
            cpu_low_percent: 20,
            out_after_secs: 120,
            in_after_secs: 600,
            cooldown_secs: 300,
            last_change_at: None,
            updated_at: Utc::now(),
        }
    }

    const ENV: Environment = Environment {
        running: 2,
        min: 1,
        max: 4,
        cpu_capacity_percent: 100.0,
    };

    const SERVER: Server = Server {
        limits: Limits {
            max_instances: 32,
            memory_reserve_mib: 512,
        },
        instances: 2,
        free_memory_mib: Some(4096),
    };

    /// One sample every 15 s over the last `secs`, each instance at `each` %.
    fn samples(now: DateTime<Utc>, secs: i64, instances: usize, each: f64) -> Vec<Load> {
        (0..=secs / 15)
            .rev()
            .map(|i| Load {
                at: now - chrono::Duration::seconds(i * 15),
                instances,
                cpu_percent: each * instances as f64,
                memory_bytes: 256 * 1024 * 1024 * instances as u64,
                beside: 0,
            })
            .collect()
    }

    #[test]
    fn busy_for_long_enough_is_one_more() {
        let now = Utc::now();
        let decision = decide(&policy(), ENV, &samples(now, 150, 2, 90.0), now, SERVER);
        assert!(
            matches!(decision, Decision::Out { to: 3, .. }),
            "{decision:?}"
        );
        // Busy for a moment only: stays.
        let mut brief = samples(now, 600, 2, 10.0);
        let n = brief.len();
        for s in &mut brief[n - 3..] {
            s.cpu_percent = 190.0;
        }
        assert_eq!(
            decide(&policy(), ENV, &brief, now, SERVER),
            Decision::Stay("within its thresholds".into())
        );
        // Measured for too short a time: stays.
        let decision = decide(&policy(), ENV, &samples(now, 30, 2, 95.0), now, SERVER);
        assert!(matches!(decision, Decision::Stay(_)), "{decision:?}");
    }

    #[test]
    fn idle_for_long_enough_is_one_less_but_never_below_the_minimum() {
        let now = Utc::now();
        let decision = decide(&policy(), ENV, &samples(now, 600, 2, 5.0), now, SERVER);
        assert!(
            matches!(decision, Decision::In { to: 1, .. }),
            "{decision:?}"
        );
        let at_min = Environment { running: 1, ..ENV };
        let decision = decide(&policy(), at_min, &samples(now, 600, 1, 5.0), now, SERVER);
        assert_eq!(decision, Decision::Stay("idle, at its minimum of 1".into()));
    }

    #[test]
    fn the_cpu_is_that_each_instance_may_use() {
        let now = Utc::now();
        // Half a core each, 40% of one core used: 80% of what it may use.
        let half = Environment {
            cpu_capacity_percent: 50.0,
            ..ENV
        };
        let decision = decide(&policy(), half, &samples(now, 150, 2, 40.0), now, SERVER);
        assert!(
            matches!(decision, Decision::Out { to: 3, .. }),
            "{decision:?}"
        );
        let decision = decide(&policy(), ENV, &samples(now, 150, 2, 40.0), now, SERVER);
        assert!(matches!(decision, Decision::Stay(_)), "{decision:?}");
    }

    #[test]
    fn the_limits_hold() {
        let now = Utc::now();
        let busy = samples(now, 150, 2, 95.0);
        let at_max = Environment { running: 4, ..ENV };
        let Decision::Stay(why) = decide(&policy(), at_max, &busy, now, SERVER) else {
            panic!()
        };
        assert!(why.contains("at its maximum of 4"), "{why}");
        let full = Server {
            instances: 32,
            ..SERVER
        };
        let Decision::Stay(why) = decide(&policy(), ENV, &busy, now, full) else {
            panic!()
        };
        assert!(
            why.contains("the server runs its most instances (32)"),
            "{why}"
        );
        let short = Server {
            free_memory_mib: Some(700),
            ..SERVER
        };
        let Decision::Stay(why) = decide(&policy(), ENV, &busy, now, short) else {
            panic!()
        };
        assert!(why.contains("would leave less than 512 MiB free"), "{why}");
        // Cooling down after a change.
        let mut cooling = policy();
        cooling.last_change_at = Some(now - chrono::Duration::seconds(60));
        let Decision::Stay(why) = decide(&cooling, ENV, &busy, now, SERVER) else {
            panic!()
        };
        assert!(why.starts_with("cooling down"), "{why}");
    }
}
