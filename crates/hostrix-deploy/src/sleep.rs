//! An application nobody uses sleeps: its instances are stopped after
//! `[run] sleep_after_secs`, in production, and the next request starts them
//! again.
//!
//! Its routes and its service port stay; the proxy and the internal network
//! hold the request until it is awake ([`Activity`]). What starts is the
//! release that ran, as it was frozen: no deployment is recorded for it.

use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::activity::{Activity, Waker};
use hostrix_contracts::events::Severity;
use hostrix_contracts::prelude::*;
use hostrix_release::ReleaseConfig;

use crate::{Deployer, RouteChange, Tracker};

/// How long one that sleeps has to answer what was sent to it before.
const STOPS_IN: Duration = Duration::from_secs(10);

impl Deployer {
    /// Which applications are used, and which sleep.
    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// Stops the instances of `app` if its release says so and nothing used
    /// it for long: whether it sleeps now. `after`: that long, whatever its
    /// release says.
    pub async fn sleep(&self, app: AppId, after: Option<Duration>) -> HostrixResult<bool> {
        let place = self.stores.environments().production(app).await?;
        let Some(current) = place.current_release else {
            return Ok(false);
        };
        let release = self.stores.releases().get(current).await?;
        let Ok(frozen) = ReleaseConfig::parse(&release.config) else {
            return Ok(false);
        };
        // No request would ever start it again.
        if crate::Front::of(&frozen).quiet {
            return Ok(false);
        }
        let said = frozen
            .sleep_after_secs
            .map(|secs| Duration::from_secs(u64::from(secs)));
        let Some(idle) = after.or(said) else {
            return Ok(false);
        };
        // Being deployed, it is not idle.
        let turn = self.turn_of(app);
        let Ok(_turn) = turn.try_lock() else {
            return Ok(false);
        };
        let now = self.stores.environments().get(place.id).await?;
        let alive = self.alive_in(app, place.id, &[]).await?;
        // Kept to switch back to, another release is needed for a while.
        if now.current_release != Some(current)
            || alive.is_empty()
            || alive.iter().any(|instance| instance.release != current)
            || self.blue_green.standby(place.id).is_some()
            || !self.activity.fall_asleep(app, idle)
        {
            return Ok(false);
        }
        // From here a request waits for this turn, then starts it again.
        if let Some(proxy) = &self.proxy {
            let set = self
                .routes_to(app, place.id, &[], &[], &crate::Front::of(&frozen))
                .await?;
            if !set.is_empty() {
                let change = RouteChange {
                    set,
                    remove: Vec::new(),
                };
                if let Err(error) = proxy.apply(change).await {
                    // Still routed to what runs: it stays awake.
                    self.activity.awake(app);
                    return Err(error);
                }
            }
        }
        self.expose(app, &[]).await;
        for instance in alive {
            self.node.retire(instance.id, STOPS_IN).await;
            self.node.forget(instance.id);
        }
        tracing::info!(%app, version = release.version, ?idle, "asleep until the next request");
        Ok(true)
    }

    /// Starts the release `app` ran before it slept.
    async fn wake_up(&self, app: AppId) -> HostrixResult<()> {
        // The end of what put it to sleep.
        drop(self.turn_of(app).lock().await);
        let place = self.stores.environments().production(app).await?;
        let Some(current) = place.current_release else {
            return Err(HostrixError::Conflict("nothing was deployed".into()));
        };
        if let Some(quarantine) = self.stores.apps().quarantined(app).await? {
            return Err(HostrixError::Conflict(format!(
                "in quarantine: {}",
                quarantine.reason
            )));
        }
        if !self.alive_in(app, place.id, &[]).await?.is_empty() {
            return Ok(());
        }
        let release = self.stores.releases().get(current).await?;
        let frozen = ReleaseConfig::parse(&release.config)?;
        let mut quiet = Tracker {
            deployer: self,
            deployment: DeploymentId::new(),
            app,
            next: 0,
            running: None,
            records: Vec::new(),
            quiet: true,
            fresh: false,
            waits: None,
        };
        self.go_back(&mut quiet, place.id, &release, &frozen)
            .await?;
        tracing::info!(%app, version = release.version, "awake");
        Ok(())
    }

    /// Has those nobody uses sleep, looked at every `every`, until `stop`.
    pub async fn put_to_sleep(self, every: Duration, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut ticks = tokio::time::interval(every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while !*stop.borrow() {
            tokio::select! {
                _ = ticks.tick() => {}
                _ = stop.changed() => return,
            }
            let apps = match self.stores.apps().list().await {
                Ok(apps) => apps,
                Err(error) => {
                    tracing::warn!(%error, "who could sleep is not known");
                    continue;
                }
            };
            for app in apps {
                if let Err(error) = self.sleep(app.id, None).await {
                    tracing::warn!(app = %app.name, %error, "it does not sleep");
                }
            }
        }
    }
}

#[async_trait]
impl Waker for Deployer {
    async fn wake(&self, app: AppId) -> HostrixResult<()> {
        self.wake_up(app).await.inspect_err(|error| {
            self.alert(
                app,
                Severity::Warning,
                format!("asleep, it did not start again at a request: {error}"),
            );
        })
    }
}
