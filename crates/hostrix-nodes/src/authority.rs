//! The certificates of the nodes and of the regions, and the authority that
//! signs them.
//!
//! - **Renewed over the channel**: a certificate that ends within a month is
//!   replaced by the next one, on a connection that already proves who it is;
//!   the one of the Control Plane too, by itself.
//! - **The authority is replaced with nobody left out**
//!   ([`Registry::replace_authority`]): the next one is trusted beside the one
//!   in use, each peer gets its certificate from it as soon as it is
//!   connected, and the first is forgotten when all of them have theirs. One
//!   that is away for long holds that back, until it comes, is revoked, or is
//!   left ([`Registry::leave_behind`]).
//! - **By itself** a year before it ends.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use hostrix_agent_protocol::tls::{self, Described, Identity};
use hostrix_contracts::prelude::*;

use crate::Registry;

/// Between two looks at the certificate of a peer connected.
pub(crate) const CARE_EVERY: Duration = Duration::from_secs(3600);

/// An authority that ends within this is replaced.
const REPLACE_BEFORE: i64 = 365 * 24 * 3600;

/// The authority of the nodes and of the regions, as it is.
#[derive(Debug, Clone)]
pub struct Authority {
    /// The one that signs for the Control Plane.
    pub active: Described,
    /// The one that replaces it, while it does.
    pub next: Option<Described>,
    /// The nodes and the regions that do not have a certificate of the next
    /// one yet.
    pub awaited: Vec<String>,
}

/// When the certificate of a peer is to be looked at: every hour, and each
/// time the authorities change.
pub(crate) async fn due(
    care: &mut tokio::time::Interval,
    turned: &mut tokio::sync::watch::Receiver<u64>,
) {
    tokio::select! {
        _ = care.tick() => {}
        Ok(()) = turned.changed() => {}
    }
}

impl Registry {
    /// What the Control Plane proves itself with, made again when it ends
    /// soon or when its authority was replaced.
    pub(crate) fn control_identity(&self) -> HostrixResult<Arc<Identity>> {
        let mut control = self.control.lock().unwrap_or_else(PoisonError::into_inner);
        if !self
            .ca
            .serves(control.serial, self.renew_before.num_seconds())
        {
            *control = Arc::new(self.ca.control_identity()?);
            tracing::info!(
                serial = control.serial,
                "the certificate of the Control Plane was renewed"
            );
        }
        Ok(Arc::clone(&control))
    }

    /// The next certificate of the peer `name`, when it needs one.
    pub(crate) fn next_identity(&self, name: &str) -> HostrixResult<Option<Identity>> {
        if self.ca.up_to_date(name, self.renew_before.num_seconds()) {
            return Ok(None);
        }
        let next = self.ca.renew(name, false)?;
        tracing::info!(name, serial = next.serial, "next certificate given");
        Ok(Some(next))
    }

    /// The peer `name` keeps the certificate `serial`.
    pub(crate) async fn took(&self, name: &str, serial: u64) -> HostrixResult<()> {
        self.ca.holds(name, serial)?;
        self.settle_authority().await
    }

    async fn awaited(&self) -> HostrixResult<Vec<String>> {
        let nodes = self.stores.nodes().list().await?;
        let nodes = nodes.into_iter().filter(|node| node.state != "revoked");
        let clusters = self.stores.clusters().list().await?;
        let names: Vec<String> = nodes
            .map(|node| tls::node_name(&node.name))
            .chain(clusters.iter().map(|c| tls::cluster_name(&c.name)))
            .collect();
        Ok(self.ca.awaited(&names))
    }

    /// Forgets the authority replaced once every peer has the next one.
    async fn settle_authority(&self) -> HostrixResult<()> {
        if self.ca.replacing() && self.awaited().await?.is_empty() {
            self.ca.settle()?;
            self.turned.send_modify(|times| *times += 1);
            tracing::info!("the authority of the nodes and of the regions was replaced");
        }
        Ok(())
    }

    /// The authority, and who is awaited while it is replaced.
    pub async fn authority(&self) -> HostrixResult<Authority> {
        let mut all = self.ca.authorities()?.into_iter();
        let none = || HostrixError::other("no authority");
        let short = |name: String| {
            let of = |domain| name.strip_suffix(domain).and_then(|n| n.strip_suffix('.'));
            let node = of(tls::NODES_DOMAIN).map(str::to_owned);
            let region = || of(tls::CLUSTERS_DOMAIN).map(str::to_owned);
            node.or_else(region).unwrap_or(name.clone())
        };
        Ok(Authority {
            active: all.next().ok_or_else(none)?,
            next: all.next(),
            awaited: self.awaited().await?.into_iter().map(short).collect(),
        })
    }

    /// Begins to replace the authority; done at once when nobody is awaited.
    pub async fn replace_authority(&self) -> HostrixResult<Authority> {
        self.ca.introduce()?;
        tracing::info!("the authority of the nodes and of the regions is being replaced");
        self.turned.send_modify(|times| *times += 1);
        self.settle_authority().await?;
        self.authority().await
    }

    /// Ends the replacement of the authority without those still awaited:
    /// they are to be revoked and registered again.
    pub async fn leave_behind(&self) -> HostrixResult<Vec<String>> {
        if !self.ca.replacing() {
            return Err(HostrixError::Conflict(
                "the authority of the nodes is not being replaced".into(),
            ));
        }
        let left = self.authority().await?.awaited;
        self.ca.settle()?;
        self.turned.send_modify(|times| *times += 1);
        tracing::warn!(
            ?left,
            "the authority of the nodes was replaced without those awaited"
        );
        Ok(left)
    }

    /// Goes on with a replacement whose last awaited was removed, and begins
    /// one when the authority ends within a year.
    pub(crate) async fn follow_authority(&self) -> HostrixResult<()> {
        if self.ca.replacing() {
            return self.settle_authority().await;
        }
        let now = chrono::Utc::now().timestamp();
        if self.ca.authority_ends()? - now < REPLACE_BEFORE {
            self.replace_authority().await?;
        }
        Ok(())
    }
}
