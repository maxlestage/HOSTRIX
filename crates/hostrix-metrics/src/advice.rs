//! Resource intelligence: what an environment is given against what its
//! instances took.
//!
//! An instance is given so much memory and CPU (its limits), and an
//! environment so many instances. From what each instance really took
//! hour by hour ([`hostrix_database::models::InstancePeak`]), [`advise`]
//! says where the environment is **over-allocated** (it never came near
//! what it is given), where it is **tight** (it nearly reached it), what
//! to give it instead, and what that frees on the server.
//!
//! It only says: nothing here changes anything. What it proposes is
//! applied when a person asks for it, naming the advice they read
//! ([`Advice::id`]), so that what is applied is what was validated.
//!
//! The rules, all in [`Policy`]:
//!
//! - nothing is proposed before enough hours were measured (a day by
//!   default): a quiet hour says nothing of a busy one;
//! - a limit is sized on the **highest** one instance took over the
//!   period, plus a margin (30 %), rounded up (to 16 MiB, to 50
//!   thousandths of a CPU), never under a floor (32 MiB, 50 thousandths);
//! - lowering is proposed only when it frees a fifth of the limit or
//!   more; raising, once the highest reached nine tenths of it;
//! - one instance fewer is proposed only when there are several, each
//!   nearly idle on average and far from its limit at its highest, never
//!   under the fewest the environment keeps, and never together with a
//!   change of its CPU (with one fewer, the others take more: that is
//!   measured first);
//! - what has no limit is left without one.

use hostrix_database::models::InstancePeak;
use serde::{Deserialize, Serialize};

/// What an environment is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allocation {
    /// How many instances run.
    pub instances: u32,
    /// The memory of an instance, in MiB; `None`: no limit.
    pub memory_mib: Option<u32>,
    /// Thousandths of a CPU for an instance; `None`: no limit.
    pub cpu_millis: Option<u32>,
}

impl Allocation {
    /// How an allocation is written in the id of an advice: `2x512m/500c`,
    /// `-` for no limit.
    fn written(&self) -> String {
        let limit = |limit: Option<u32>| limit.map_or("-".to_owned(), |l| l.to_string());
        format!(
            "{}x{}m/{}c",
            self.instances,
            limit(self.memory_mib),
            limit(self.cpu_millis)
        )
    }
}

/// What the instances of an environment took over a period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Observed {
    /// The hours something was measured in.
    pub hours: u64,
    /// How many times its instances were measured.
    pub samples: u64,
    /// The most instances at once.
    pub instances_max: u32,
    /// The highest memory of one instance, in MiB (rounded up).
    pub memory_peak_mib: u32,
    /// The memory of an instance on average, in MiB.
    pub memory_avg_mib: u32,
    /// The highest CPU of one instance, in thousandths of a CPU.
    pub cpu_peak_millis: u32,
    /// The CPU of an instance on average, in thousandths of a CPU.
    pub cpu_avg_millis: u32,
}

fn small(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

/// What `hours` say together.
pub fn observe(hours: &[InstancePeak]) -> Observed {
    const MIB: i64 = 1 << 20;
    let measured: Vec<&InstancePeak> = hours.iter().filter(|h| h.samples > 0).collect();
    let instance_samples: i64 = measured.iter().map(|h| h.instance_samples).sum();
    let average = |sum: i64| sum.checked_div(instance_samples).unwrap_or(0);
    let highest = |of: fn(&InstancePeak) -> i64| measured.iter().map(|h| of(h)).max().unwrap_or(0);
    Observed {
        hours: measured.len() as u64,
        samples: measured
            .iter()
            .map(|h| u64::try_from(h.samples).unwrap_or(0))
            .sum(),
        instances_max: small(highest(|h| h.instances_max)),
        memory_peak_mib: small((highest(|h| h.memory_peak) + MIB - 1) / MIB),
        memory_avg_mib: small(average(measured.iter().map(|h| h.memory_sum).sum()) / MIB),
        cpu_peak_millis: small(highest(|h| h.cpu_milli_peak)),
        cpu_avg_millis: small(average(measured.iter().map(|h| h.cpu_milli_sum).sum())),
    }
}

/// The rules an advice follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// The fewest hours measured before anything is proposed.
    pub min_hours: u64,
    /// The margin kept over the highest measured, in percent.
    pub headroom_percent: u32,
    /// Lowering is proposed when it frees this share of the limit, in
    /// percent, or more.
    pub worth_percent: u32,
    /// Raising is proposed once the highest reached this share of the
    /// limit, in percent.
    pub tight_percent: u32,
    /// The least memory proposed, in MiB, and what it is rounded up to.
    pub memory_floor_mib: u32,
    /// What a proposed memory is rounded up to, in MiB.
    pub memory_step_mib: u32,
    /// The least CPU proposed, and what it is rounded up to, in
    /// thousandths.
    pub cpu_step_millis: u32,
    /// The fewest instances the environment keeps: never fewer proposed.
    pub min_instances: u32,
    /// An instance fewer only when each uses on average less than this
    /// share of its CPU, in percent…
    pub idle_percent: u32,
    /// …and at its highest less than this share.
    pub calm_percent: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            min_hours: 24,
            headroom_percent: 30,
            worth_percent: 20,
            tight_percent: 90,
            memory_floor_mib: 32,
            memory_step_mib: 16,
            cpu_step_millis: 50,
            min_instances: 1,
            idle_percent: 10,
            calm_percent: 40,
        }
    }
}

/// What an advice says of one thing an environment is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Finding {
    /// Given much more than it took: lowering is proposed.
    OverAllocated,
    /// It nearly reached what it is given: raising is proposed.
    Tight,
}

/// One change an advice proposes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// `memory_mib`, `cpu_millis` or `instances`.
    pub setting: String,
    /// What was found.
    pub finding: Finding,
    /// What it is now.
    pub current: u32,
    /// What is proposed.
    pub proposed: u32,
    /// Why, for people to read.
    pub why: String,
}

/// What the changes of an advice free on the server, every instance
/// counted; negative: what they take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Saving {
    /// Memory, in MiB.
    pub memory_mib: i64,
    /// Thousandths of a CPU.
    pub cpu_millis: i64,
}

/// What is advised for an environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advice {
    /// What names this advice when a person asks to apply it: what the
    /// environment is given, and what is proposed.
    pub id: String,
    /// Whether enough was measured to propose anything.
    pub enough: bool,
    /// Why nothing is proposed, when nothing is.
    pub note: Option<String>,
    /// Whether it is given more than it needs somewhere.
    pub over_allocated: bool,
    /// What its instances took.
    pub observed: Observed,
    /// What it is given.
    pub current: Allocation,
    /// What it would be given with every change applied.
    pub proposed: Allocation,
    /// The changes, none when it fits.
    pub changes: Vec<Change>,
    /// What they free on the server.
    pub saving: Saving,
}

fn rounded_up(value: u64, step: u32) -> u32 {
    let step = u64::from(step.max(1));
    u32::try_from(value.div_ceil(step) * step).unwrap_or(u32::MAX)
}

/// The limit to give for a highest of `peak`: the margin over it, rounded
/// up to `step`, `floor` at least.
pub fn sized(peak: u32, policy: &Policy, step: u32, floor: u32) -> u32 {
    let with_margin = u64::from(peak) * u64::from(100 + policy.headroom_percent);
    rounded_up(with_margin.div_ceil(100), step).max(floor)
}

/// What to do with a limit of `current` when the highest was `peak`.
fn limit(
    setting: &str,
    unit: &str,
    current: u32,
    peak: u32,
    wanted: u32,
    policy: &Policy,
) -> Option<Change> {
    let share = |percent: u32| u64::from(current) * u64::from(percent) / 100;
    if u64::from(peak) >= share(policy.tight_percent) && wanted > current {
        return Some(Change {
            setting: setting.to_owned(),
            finding: Finding::Tight,
            current,
            proposed: wanted,
            why: format!(
                "an instance reached {peak} {unit} of the {current} it may take: {wanted} keeps a margin of {} %",
                policy.headroom_percent
            ),
        });
    }
    if u64::from(wanted) + share(policy.worth_percent) <= u64::from(current) {
        return Some(Change {
            setting: setting.to_owned(),
            finding: Finding::OverAllocated,
            current,
            proposed: wanted,
            why: format!(
                "no instance took more than {peak} {unit} of the {current} it may take: {wanted} keeps a margin of {} %",
                policy.headroom_percent
            ),
        });
    }
    None
}

/// What is advised for an environment given `current`, whose instances
/// took `observed`.
pub fn advise(current: Allocation, observed: Observed, policy: &Policy) -> Advice {
    let mut proposed = current;
    let mut changes = Vec::new();
    let mut note = None;
    let enough = observed.hours >= policy.min_hours;
    if !enough {
        note = Some(format!(
            "{} hour(s) measured, {} needed before anything is proposed",
            observed.hours, policy.min_hours
        ));
    } else {
        if let Some(memory) = current.memory_mib {
            let wanted = sized(
                observed.memory_peak_mib,
                policy,
                policy.memory_step_mib,
                policy.memory_floor_mib,
            );
            if let Some(change) = limit(
                "memory_mib",
                "MiB",
                memory,
                observed.memory_peak_mib,
                wanted,
                policy,
            ) {
                proposed.memory_mib = Some(change.proposed);
                changes.push(change);
            }
        }
        if let Some(cpu) = current.cpu_millis {
            let wanted = sized(
                observed.cpu_peak_millis,
                policy,
                policy.cpu_step_millis,
                policy.cpu_step_millis,
            );
            if let Some(change) = limit(
                "cpu_millis",
                "thousandths of a CPU",
                cpu,
                observed.cpu_peak_millis,
                wanted,
                policy,
            ) {
                proposed.cpu_millis = Some(change.proposed);
                changes.push(change);
            }
        }
        // One instance fewer: several, each nearly idle, none near what it
        // may take (as it is given now), nothing tight, and its CPU left as
        // it is: with one fewer, each of the others takes more, which is
        // measured before anything else is lowered.
        let allowance = u64::from(current.cpu_millis.unwrap_or(1000));
        let idle =
            u64::from(observed.cpu_avg_millis) * 100 < allowance * u64::from(policy.idle_percent);
        let calm =
            u64::from(observed.cpu_peak_millis) * 100 < allowance * u64::from(policy.calm_percent);
        let tight = changes
            .iter()
            .any(|c| c.finding == Finding::Tight || c.setting == "cpu_millis");
        if current.instances >= 2
            && current.instances > policy.min_instances.max(1)
            && observed.instances_max <= current.instances
            && idle
            && calm
            && !tight
        {
            proposed.instances = current.instances - 1;
            changes.push(Change {
                setting: "instances".to_owned(),
                finding: Finding::OverAllocated,
                current: current.instances,
                proposed: proposed.instances,
                why: format!(
                    "each of its {} instances uses {} thousandths of a CPU on average and {} at its highest, of the {allowance} it may take: {} are enough",
                    current.instances,
                    observed.cpu_avg_millis,
                    observed.cpu_peak_millis,
                    proposed.instances
                ),
            });
        }
        if changes.is_empty() {
            note = Some(
                if current.memory_mib.is_none() && current.cpu_millis.is_none() {
                    "its instances have no limit of memory or CPU: nothing to size"
                } else {
                    "what it is given fits what it took"
                }
                .to_owned(),
            );
        }
    }
    let total = |allocation: &Allocation, limit: Option<u32>| {
        i64::from(allocation.instances) * i64::from(limit.unwrap_or(0))
    };
    let saving = Saving {
        memory_mib: total(&current, current.memory_mib) - total(&proposed, proposed.memory_mib),
        cpu_millis: total(&current, current.cpu_millis) - total(&proposed, proposed.cpu_millis),
    };
    Advice {
        id: format!("{}>{}", current.written(), proposed.written()),
        enough,
        note,
        over_allocated: changes.iter().any(|c| c.finding == Finding::OverAllocated),
        observed,
        current,
        proposed,
        changes,
        saving,
    }
}
