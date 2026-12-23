//! What resources take, and the most an owner may have.

use std::collections::BTreeMap;
use std::fmt;

use hostrix_core::error::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use super::ResourceKind;

/// What something offers or takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capacity {
    /// Processor, in thousandths of a core.
    pub cpu_millis: u64,
    /// Memory.
    pub memory_mib: u64,
    /// Disk.
    pub disk_mib: u64,
    /// Graphics cards.
    pub gpus: u64,
}

impl Capacity {
    /// What is left of it once `taken` is; none when it does not hold it.
    pub fn less(&self, taken: &Capacity) -> Option<Capacity> {
        Some(Capacity {
            cpu_millis: self.cpu_millis.checked_sub(taken.cpu_millis)?,
            memory_mib: self.memory_mib.checked_sub(taken.memory_mib)?,
            disk_mib: self.disk_mib.checked_sub(taken.disk_mib)?,
            gpus: self.gpus.checked_sub(taken.gpus)?,
        })
    }

    /// Both together; none beyond what can be counted.
    pub fn plus(&self, other: &Capacity) -> Option<Capacity> {
        Some(Capacity {
            cpu_millis: self.cpu_millis.checked_add(other.cpu_millis)?,
            memory_mib: self.memory_mib.checked_add(other.memory_mib)?,
            disk_mib: self.disk_mib.checked_add(other.disk_mib)?,
            gpus: self.gpus.checked_add(other.gpus)?,
        })
    }

    /// What it has more than `other`, each measure on its own.
    pub fn beyond(&self, other: &Capacity) -> Capacity {
        Capacity {
            cpu_millis: self.cpu_millis.saturating_sub(other.cpu_millis),
            memory_mib: self.memory_mib.saturating_sub(other.memory_mib),
            disk_mib: self.disk_mib.saturating_sub(other.disk_mib),
            gpus: self.gpus.saturating_sub(other.gpus),
        }
    }
}

/// What a quota counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Meter {
    /// Processor, in thousandths of a core.
    CpuMillis,
    /// Memory, in MiB.
    MemoryMib,
    /// Disk, in MiB.
    DiskMib,
    /// Graphics cards.
    Gpus,
    /// Clusters.
    Clusters,
    /// Nodes.
    Nodes,
    /// Instances.
    Instances,
    /// Volumes.
    Volumes,
    /// Buckets.
    Buckets,
    /// Databases.
    Databases,
    /// Networks.
    Networks,
    /// Snapshots.
    Snapshots,
}

impl Meter {
    /// What counts the resources of a kind; none: they are not counted here.
    pub fn of(kind: ResourceKind) -> Option<Meter> {
        match kind {
            ResourceKind::Cluster => Some(Meter::Clusters),
            ResourceKind::Node => Some(Meter::Nodes),
            ResourceKind::Instance => Some(Meter::Instances),
            ResourceKind::Volume => Some(Meter::Volumes),
            ResourceKind::Bucket => Some(Meter::Buckets),
            ResourceKind::Database => Some(Meter::Databases),
            ResourceKind::Network => Some(Meter::Networks),
            ResourceKind::Snapshot => Some(Meter::Snapshots),
            _ => None,
        }
    }
}

impl fmt::Display for Meter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Meter::CpuMillis => "cpu_millis",
            Meter::MemoryMib => "memory_mib",
            Meter::DiskMib => "disk_mib",
            Meter::Gpus => "gpus",
            Meter::Clusters => "clusters",
            Meter::Nodes => "nodes",
            Meter::Instances => "instances",
            Meter::Volumes => "volumes",
            Meter::Buckets => "buckets",
            Meter::Databases => "databases",
            Meter::Networks => "networks",
            Meter::Snapshots => "snapshots",
        })
    }
}

/// How much of each; what is not said is none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Usage(BTreeMap<Meter, u64>);

impl Usage {
    /// How much of `meter`.
    pub fn get(&self, meter: Meter) -> u64 {
        self.0.get(&meter).copied().unwrap_or(0)
    }

    /// Adds `much` of `meter`; refused beyond what can be counted, never
    /// wrapped.
    pub fn add(&mut self, meter: Meter, much: u64) -> HostrixResult<()> {
        if much == 0 {
            return Ok(());
        }
        let total = self
            .get(meter)
            .checked_add(much)
            .ok_or_else(|| HostrixError::invalid(format!("{meter}: more than can be counted")))?;
        self.0.insert(meter, total);
        Ok(())
    }

    /// Adds what a resource takes.
    pub fn add_capacity(&mut self, capacity: &Capacity) -> HostrixResult<()> {
        self.add(Meter::CpuMillis, capacity.cpu_millis)?;
        self.add(Meter::MemoryMib, capacity.memory_mib)?;
        self.add(Meter::DiskMib, capacity.disk_mib)?;
        self.add(Meter::Gpus, capacity.gpus)
    }
}

/// What would go over a quota.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exceeded {
    /// What.
    pub meter: Meter,
    /// The most.
    pub limit: u64,
    /// What there is.
    pub used: u64,
    /// What was asked.
    pub asked: u64,
}

/// The most an owner may have; what is not said has no limit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Quota(pub BTreeMap<Meter, u64>);

impl Quota {
    /// With at most `limit` of `meter`.
    pub fn limit(mut self, meter: Meter, limit: u64) -> Self {
        self.0.insert(meter, limit);
        self
    }

    /// Everything `asked` would put over a limit. What is over already, the
    /// limit lowered since, only stops what asks for more of it.
    pub fn exceeded(&self, used: &Usage, asked: &Usage) -> Vec<Exceeded> {
        self.0
            .iter()
            .filter_map(|(&meter, &limit)| {
                let (used, asked) = (used.get(meter), asked.get(meter));
                let over = asked > 0 && used.checked_add(asked).is_none_or(|all| all > limit);
                over.then_some(Exceeded {
                    meter,
                    limit,
                    used,
                    asked,
                })
            })
            .collect()
    }

    /// Refuses what goes over a limit, saying every one of them.
    pub fn admit(&self, used: &Usage, asked: &Usage) -> HostrixResult<()> {
        let over = self.exceeded(used, asked);
        if over.is_empty() {
            return Ok(());
        }
        let said: Vec<String> = over
            .iter()
            .map(|e| {
                format!(
                    "{}: {} asked, {} of {} used",
                    e.meter, e.asked, e.used, e.limit
                )
            })
            .collect();
        Err(HostrixError::LimitExceeded(format!(
            "the quota of the organisation: {}",
            said.join("; ")
        )))
    }
}
