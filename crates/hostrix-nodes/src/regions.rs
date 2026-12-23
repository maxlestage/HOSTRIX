//! What becomes of the regions and their zones, from what becomes of the
//! nodes in them.
//!
//! A region, or a zone, is **lost** (`unreachable`) when none of its nodes
//! answers, **degraded** when some do not, and active again as soon as they
//! do. That of this server is never lost: this server answers. One that a
//! person drained stays so. Each change is an event, and what ran in a lost
//! region starts elsewhere as for any node lost, where its application may
//! run.

use hostrix_contracts::cloud::{
    Change, Filter, LOCAL_REGION, LOCAL_ZONE, Operation, RegionSpec, Resource, ResourceKind,
    ResourceState, ResourceStore as _,
};
use hostrix_contracts::events::{Event, EventKind};
use hostrix_contracts::prelude::{ErrorKind, HostrixResult};
use hostrix_core::id::TaskId;

use crate::Registry;
use crate::placement::Candidate;

/// What a place becomes, from the states of its nodes; `None`: nothing is
/// known of it, no node ever answered there.
fn health(states: &[&str], this_server: bool) -> Option<ResourceState> {
    let lost = states.iter().filter(|s| **s == "lost").count();
    let online = states.iter().filter(|s| **s == "online").count();
    match (lost, online) {
        (0, 0) => this_server.then_some(ResourceState::Active),
        (0, _) => Some(ResourceState::Active),
        (_, 0) if !this_server => Some(ResourceState::Unreachable),
        _ => Some(ResourceState::Degraded),
    }
}

impl Registry {
    /// The regions.
    pub async fn regions(&self) -> HostrixResult<Vec<Resource>> {
        let regions = Filter::kind(ResourceKind::Region);
        self.stores.resources().list(&regions).await
    }

    /// The country of the region `name`, when it is said.
    pub(crate) async fn country_of(&self, name: &str) -> HostrixResult<Option<String>> {
        match self.regions().await?.iter().find(|r| r.name == name) {
            Some(region) => Ok(region.spec::<RegionSpec>()?.country),
            None => Ok(None),
        }
    }

    /// Follows the regions and the zones: moves those whose nodes were lost
    /// or came back, and says so.
    pub(crate) async fn follow_regions(&self) -> HostrixResult<()> {
        let nodes = self.candidates().await?;
        let zones = Filter::kind(ResourceKind::AvailabilityZone);
        let zones = self.stores.resources().list(&zones).await?;
        for region in self.regions().await? {
            let here = region.name == LOCAL_REGION;
            let inside: Vec<&Candidate> =
                nodes.iter().filter(|n| n.region() == region.name).collect();
            for zone in zones.iter().filter(|z| z.parent == Some(region.id)) {
                let place = (region.name.as_str(), zone.name.as_str());
                let states: Vec<&str> = inside
                    .iter()
                    .filter(|n| n.zone() == place)
                    .map(|n| n.state.as_str())
                    .collect();
                let becomes = health(&states, here && zone.name == LOCAL_ZONE);
                self.becomes(zone, becomes, &region.name, Some(&zone.name))
                    .await?;
            }
            let states: Vec<&str> = inside.iter().map(|n| n.state.as_str()).collect();
            self.becomes(&region, health(&states, here), &region.name, None)
                .await?;
        }
        Ok(())
    }

    async fn becomes(
        &self,
        place: &Resource,
        state: Option<ResourceState>,
        region: &str,
        zone: Option<&str>,
    ) -> HostrixResult<()> {
        let followed = matches!(
            place.state,
            ResourceState::Active | ResourceState::Degraded | ResourceState::Unreachable
        );
        let Some(state) = state.filter(|s| followed && *s != place.state) else {
            return Ok(());
        };
        let change = Change::Move {
            id: place.id,
            expect: Some(place.version),
            to: state,
        };
        let operation = Operation::new(format!("health:{}", TaskId::new()), change);
        match self.stores.resources().apply(&operation).await {
            Ok(_) => {}
            // A person changed it, or took it away, just now: next round.
            Err(e) if matches!(e.kind(), ErrorKind::Conflict | ErrorKind::NotFound) => {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        if state == ResourceState::Active {
            tracing::info!(region, zone, "region answers again");
        } else {
            tracing::warn!(region, zone, %state, "nodes of this region do not answer");
        }
        self.events.publish(Event::new(
            self.clock.as_ref(),
            None,
            EventKind::RegionChanged {
                region: region.to_owned(),
                zone: zone.map(str::to_owned),
                state,
            },
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_lost_when_none_of_its_nodes_answers() {
        use ResourceState::{Active, Degraded, Unreachable};
        for (states, elsewhere, here) in [
            (&["online", "online"][..], Some(Active), Some(Active)),
            (&["online", "lost"], Some(Degraded), Some(Degraded)),
            (
                &["lost", "lost", "revoked"],
                Some(Unreachable),
                Some(Degraded),
            ),
            (&["registered", "revoked"], None, Some(Active)),
            (&[], None, Some(Active)),
        ] {
            assert_eq!(health(states, false), elsewhere, "{states:?}");
            assert_eq!(health(states, true), here, "{states:?}");
        }
    }
}
