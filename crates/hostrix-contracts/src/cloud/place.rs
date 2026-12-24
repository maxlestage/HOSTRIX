//! Where resources are: the regions and their availability zones.
//!
//! One server alone is a region of its own, [`LOCAL_REGION`], with one zone,
//! [`LOCAL_ZONE`]: nothing has to be said for it, and what was there before
//! the regions is there.

use hostrix_core::error::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use super::{DatabaseSpec, MachineSpec, NewResource, Operation, Quota, ResourceId, ResourceKind};

/// The region of the server of the control plane.
pub const LOCAL_REGION: &str = "local";
/// Its zone.
pub const LOCAL_ZONE: &str = "local-a";

/// What is particular to a region.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RegionSpec {
    /// Its name for people (`Paris`).
    pub title: String,
    /// The country it is in, two capital letters (`FR`); none: not said.
    pub country: Option<String>,
}

/// What is particular to an availability zone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZoneSpec {
    /// Its name for people.
    pub title: String,
}

/// Checks the `spec` of the kinds whose shape is known here.
pub(super) fn check_spec(kind: ResourceKind, spec: &serde_json::Value) -> HostrixResult<()> {
    let wrong = |e: serde_json::Error| HostrixError::invalid(format!("this {kind}: {e}"));
    let title = match kind {
        ResourceKind::Region => {
            let region = RegionSpec::deserialize(spec).map_err(wrong)?;
            if let Some(country) = &region.country
                && !(country.len() == 2 && country.bytes().all(|b| b.is_ascii_uppercase()))
            {
                return Err(HostrixError::invalid(format!(
                    "`{country}` is not a country: two capital letters, as FR"
                )));
            }
            region.title
        }
        ResourceKind::AvailabilityZone => ZoneSpec::deserialize(spec).map_err(wrong)?.title,
        ResourceKind::ResourceQuota => {
            Quota::deserialize(spec).map_err(wrong)?;
            return Ok(());
        }
        ResourceKind::Instance => {
            return MachineSpec::deserialize(spec).map_err(wrong)?.check();
        }
        ResourceKind::Database => {
            return DatabaseSpec::deserialize(spec).map_err(wrong)?.check();
        }
        _ if spec.is_object() => return Ok(()),
        _ => {
            return Err(HostrixError::invalid(format!(
                "what is particular to a {kind} is an object"
            )));
        }
    };
    if title.chars().count() > 80 || title.chars().any(char::is_control) {
        return Err(HostrixError::invalid("a title has 80 characters at most"));
    }
    Ok(())
}

/// The operations that make the region and the zone of one server alone:
/// the first, then the second once the region is there. The same at each
/// start, they are done once.
pub fn local_place() -> (Operation, impl Fn(ResourceId) -> Operation) {
    (
        Operation::create(
            "hostrix:local-region",
            NewResource::new(ResourceKind::Region, LOCAL_REGION),
        ),
        |region| {
            Operation::create(
                "hostrix:local-zone",
                NewResource::new(ResourceKind::AvailabilityZone, LOCAL_ZONE).inside(region),
            )
        },
    )
}
