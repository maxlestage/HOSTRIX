//! What HOSTRIX recommends: found by looking at what was measured, spent
//! and broken; applied when a person says so, never by itself.
//!
//! Every hour, [`Advisor::look`] finds:
//!
//! - what is given **too much** (`oversized`) or nearly too little
//!   (`tight`): [`hostrix_metrics::advice`];
//! - what **will** be too little, from where its days are going (`growth`),
//!   and this server too (`capacity`): [`crate::foresight`];
//! - instances that are all in **one place**, or on a node that is to be
//!   emptied (`placement`);
//! - a day that **cost** far more than the others (`cost`);
//! - what goes wrong **again and again** (`recurring`);
//! - what is kept and serves nobody (`unused`).
//!
//! Each one says why, from what, how sure it is, what would be done, what
//! that risks and costs, how to go back, and until when it holds. The same
//! thing is one recommendation: put right when what it proposes changes,
//! closed when it no longer holds. **What is applied is what was read**: an
//! approval names the conditions read ([`RecommendationRecord::conditions`]),
//! and they are worked out again before anything is done.
//!
//! Then it is followed: whether it is in place, and, days later, whether it
//! held. What did not hold makes the next one less sure.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_agent_protocol::Capacity;
use hostrix_contracts::cloud::{
    DatabaseSpec, Filter, MachineSpec, Power, ResourceKind, ResourceState, ResourceStore as _,
    VolumeSpec,
};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::model::Spread;
use hostrix_contracts::prelude::*;
use hostrix_contracts::usage::{Cost, Costing, Quantities, Spent, day_of};
use hostrix_database::models::{App, Environment, IncidentRecord, RecommendationRecord};
use hostrix_database::stores::Stores;
use hostrix_metrics::{
    Advice, Allocation, Finding, Metrics, Observed, Policy, advise, observe, sized, usage,
};
use hostrix_nodes::Registry;
use hostrix_nodes::placement::{Candidate, Request, place};
use hostrix_nodes::simulate::{Running, Scenario, Simulated, simulate};
use hostrix_release::ReleaseConfig;
use hostrix_runtime::Instances;
use serde::{Deserialize, Serialize};

use crate::diagnosis::Risk;
use crate::foresight::{Trend, jump, pattern, trend};

/// The states of a recommendation, as kept.
pub mod stage {
    /// A person is asked.
    pub const OPEN: &str = "open";
    /// Approved, and asked of what does it.
    pub const APPLYING: &str = "applying";
    /// In place, or taken up by a person.
    pub const DONE: &str = "done";
    /// Approved, but not in place.
    pub const FAILED: &str = "failed";
    /// A person refused it.
    pub const REFUSED: &str = "refused";
    /// Nobody answered in time.
    pub const EXPIRED: &str = "expired";
    /// It no longer holds.
    pub const OBSOLETE: &str = "obsolete";
}

/// What an applied recommendation gave.
pub mod result {
    /// What was expected of it happened.
    pub const HELD: &str = "held";
    /// It did not.
    pub const NOT_HELD: &str = "not_held";
    /// Nothing says.
    pub const UNKNOWN: &str = "unknown";
}

/// The hours of a month, for what costs so much a month.
const MONTH_HOURS: i64 = 730;

/// The days an environment is sized on.
const SIZED_ON: i64 = 7;

/// The days a trend is worked out from, at most.
const TREND_DAYS: i64 = 30;

/// How long before it reaches its limit something is said.
const SOON: u32 = 14;

/// How long a refusal is kept to, when nothing changed since.
const REFUSED_FOR: chrono::Duration = chrono::Duration::days(30);

/// How long what was approved has to be in place.
const APPLIED_WITHIN: chrono::Duration = chrono::Duration::hours(1);

/// How long what is off, or attached to nothing, is left before it is said.
const UNUSED_AFTER: chrono::Duration = chrono::Duration::days(14);

/// How long what is over is kept.
const KEPT: chrono::Duration = chrono::Duration::days(365);

/// The name of this server among the nodes.
pub const HERE: &str = "this-server";

/// What a recommendation is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// Given more than it takes.
    Oversized,
    /// It nearly reached what it is given.
    Tight,
    /// It will reach it.
    Growth,
    /// Its instances are not where they should be.
    Placement,
    /// It cost far more than usual.
    Cost,
    /// It goes wrong again and again.
    Recurring,
    /// Kept, and used by nobody.
    Unused,
    /// This server will be full.
    Capacity,
}

impl What {
    /// Every one.
    pub const ALL: [What; 8] = [
        What::Oversized,
        What::Tight,
        What::Growth,
        What::Placement,
        What::Cost,
        What::Recurring,
        What::Unused,
        What::Capacity,
    ];

    /// Its name, as kept.
    pub const fn name(self) -> &'static str {
        match self {
            What::Oversized => "oversized",
            What::Tight => "tight",
            What::Growth => "growth",
            What::Placement => "placement",
            What::Cost => "cost",
            What::Recurring => "recurring",
            What::Unused => "unused",
            What::Capacity => "capacity",
        }
    }

    /// How long after it is done one looks whether it held.
    fn looked_at_after(self) -> chrono::Duration {
        chrono::Duration::days(match self {
            What::Oversized | What::Tight | What::Growth | What::Placement => 1,
            What::Cost => 3,
            What::Recurring | What::Unused | What::Capacity => 7,
        })
    }
}

/// What is done once it is approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Order {
    /// Gives an environment something else: what is said, the rest stays.
    Scale {
        /// How many instances.
        instances: Option<u16>,
        /// The memory of one, in MiB.
        memory_mib: Option<u32>,
        /// The CPU of one, in thousandths.
        cpu_millis: Option<u32>,
    },
    /// Starts production again: its instances are placed anew.
    Restart,
    /// Nothing: a person looks at it, and says they did.
    Look,
}

/// Something found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// What it is about, the same each time.
    pub key: String,
    /// What it is.
    pub what: What,
    /// What it is about, for people.
    pub subject: String,
    /// The application, if any.
    pub app: Option<AppId>,
    /// Its environment.
    pub environment: Option<EnvironmentId>,
    /// The organisation, if any.
    pub organization: Option<OrganizationId>,
    /// The project, if any.
    pub project: Option<ProjectId>,
    /// Why.
    pub cause: String,
    /// What was measured.
    pub evidence: Vec<String>,
    /// How sure it is, in percent.
    pub confidence: u8,
    /// What would be done.
    pub order: Order,
    /// What it holds for.
    pub conditions: String,
    /// What doing it risks.
    pub risk: Risk,
    /// What it changes to what is paid a month, at most.
    pub cost: Option<Cost>,
    /// How to go back.
    pub rollback: String,
}

/// What a look found.
#[derive(Debug, Default)]
struct Found {
    proposals: Vec<Proposal>,
    /// What could not be looked at: keys that begin so are left as they are.
    unsure: Vec<String>,
}

impl Found {
    fn add(&mut self, scope: &str, found: HostrixResult<Option<Proposal>>) {
        match found {
            Ok(found) => self.proposals.extend(found),
            Err(error) => {
                tracing::warn!(%scope, %error, "not looked at this time");
                self.unsure.push(scope.to_owned());
            }
        }
    }

    fn sure_of(&self, key: &str) -> bool {
        !self.unsure.iter().any(|scope| key.starts_with(scope))
    }

    fn about(&self, key: &str) -> Option<&Proposal> {
        self.proposals.iter().find(|one| one.key == key)
    }
}

/// What is advised for an environment, from what its instances took.
#[derive(Debug, Clone, Serialize)]
pub struct Sizing {
    /// From when.
    pub since: DateTime<Utc>,
    /// Until when.
    pub until: DateTime<Utc>,
    /// Whether it scales by itself: its instances are then left to that.
    pub autoscaled: bool,
    /// What is advised.
    #[serde(flatten)]
    pub advice: Advice,
}

/// What a release says its environment is given.
fn allocation(config: &ReleaseConfig) -> Allocation {
    Allocation {
        instances: u32::from(config.instances),
        memory_mib: config.limits.memory_mib,
        cpu_millis: config.limits.cpu_millis,
    }
}

/// The release running in `environment`, or why it cannot be said.
async fn running(
    stores: &Stores,
    environment: &Environment,
) -> HostrixResult<Result<ReleaseConfig, &'static str>> {
    let Some(release) = environment.current_release else {
        return Ok(Err("nothing runs in this environment"));
    };
    let release = stores.releases().get(release).await?;
    Ok(ReleaseConfig::parse(&release.config)
        .map_err(|_| "its release does not say what it is given: deploy it again first"))
}

/// What is advised for `environment` over the last `days`.
pub async fn sizing(
    stores: &Stores,
    metrics: &Metrics,
    environment: &Environment,
    days: i64,
) -> HostrixResult<Sizing> {
    let now = stores.clock().now();
    let since = usage::hour_of(now) - chrono::Duration::hours(days * 24 - 1);
    let until = usage::hour_of(now) + chrono::Duration::hours(1);
    let hours = metrics
        .peaks(environment.id, since, until)
        .await?
        .ok_or_else(|| {
            HostrixError::Unavailable("this server does not keep the hours of use".into())
        })?;
    let bounds = stores.environments().bounds(environment.id).await?;
    let autoscaled = stores
        .environments()
        .autoscaling(environment.id)
        .await?
        .enabled;
    let advice = match running(stores, environment).await? {
        Ok(config) => {
            let current = allocation(&config);
            let policy = Policy {
                // Scaling by itself, its instances are its own business.
                min_instances: if autoscaled {
                    current.instances
                } else {
                    u32::try_from(bounds.min_instances).unwrap_or(1)
                },
                ..Policy::default()
            };
            advise(current, observe(&hours), &policy)
        }
        Err(why) => {
            let nothing = Allocation {
                instances: 0,
                memory_mib: None,
                cpu_millis: None,
            };
            let mut advice = advise(nothing, Observed::default(), &Policy::default());
            advice.note = Some(why.to_owned());
            advice
        }
    };
    Ok(Sizing {
        since,
        until,
        autoscaled,
        advice,
    })
}

/// Where one thing an environment is given is going.
#[derive(Debug, Clone, Serialize)]
pub struct Outlook {
    /// `memory_mib` or `cpu_millis`, of one instance.
    pub setting: &'static str,
    /// What an instance may take; `None`: no limit.
    pub limit: Option<u32>,
    /// The highest of each whole day, the oldest first.
    pub days: Vec<Peak>,
    /// Where it is going; `None`: not enough days.
    pub trend: Option<Trend>,
    /// Whether it really goes up.
    pub grows: bool,
    /// Its highest in thirty days, if it goes on.
    pub in_30_days: Option<i64>,
    /// When it reaches its limit, if it goes on.
    pub reaches_limit_on: Option<DateTime<Utc>>,
}

/// The highest of a day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Peak {
    /// When the day starts.
    pub day: DateTime<Utc>,
    /// The highest one instance took.
    pub peak: i64,
}

/// What a deployment, or a scale, would cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Estimate {
    /// What it is given now; `None`: nothing runs.
    pub given: Option<Allocation>,
    /// What it would be given.
    pub wanted: Allocation,
    /// The currency; `None`: there is no price.
    pub currency: Option<String>,
    /// Whether what it takes was measured, over a day or more.
    pub measured: bool,
    /// What it costs a month now.
    pub now: Option<Between>,
    /// What it would cost.
    pub then: Between,
    /// Whether there is room for it where it would go.
    pub room: Option<hostrix_nodes::simulate::Fits>,
}

/// An amount a month, in millionths of the currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Between {
    /// If it goes on taking what it takes; `None`: it was not measured.
    pub usual: Option<i64>,
    /// If it takes all it may, all month; `None`: it has no limit.
    pub most: Option<i64>,
}

/// What finds, asks, applies and follows the recommendations.
pub struct Advisor {
    /// The data.
    pub stores: Stores,
    /// What was measured.
    pub metrics: Option<Arc<Metrics>>,
    /// What runs, and where.
    pub instances: Option<Instances>,
    /// The nodes of the cluster, when there is one.
    pub nodes: Option<Registry>,
    /// Who knows what things cost.
    pub costs: Arc<dyn Costing>,
    /// Where what is approved is asked, and what changes is said.
    pub events: Arc<dyn EventSink>,
    /// How long a recommendation can be approved.
    pub valid: chrono::Duration,
    /// One decision at a time: the same thing is not applied twice.
    pub deciding: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for Advisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Advisor")
            .field("valid", &self.valid)
            .field("cluster", &self.nodes.is_some())
            .finish_non_exhaustive()
    }
}

/// What so much, kept for a month, comes to.
fn for_a_month(cpu_millis: i64, memory_mib: i64, disk_mib: i64) -> Quantities {
    let secs = MONTH_HOURS * 3600;
    Quantities {
        cpu_milli_secs: cpu_millis.saturating_mul(secs),
        memory_mib_secs: memory_mib.saturating_mul(secs),
        disk_mib_secs: disk_mib.saturating_mul(secs),
        ..Quantities::default()
    }
}

/// An amount, for people.
fn money(amount: i64, currency: &str) -> String {
    let cents = (i128::from(amount.abs()) + 5000) / 10_000;
    let sign = if amount < 0 && cents > 0 { "-" } else { "" };
    format!("{sign}{}.{:02} {currency}", cents / 100, cents % 100)
}

fn said(given: &Allocation) -> String {
    let limit = |limit: Option<u32>, unit: &str| {
        limit.map_or_else(|| format!("no limit of {unit}"), |l| format!("{l} {unit}"))
    };
    format!(
        "{} instance(s), {}, {}",
        given.instances,
        limit(given.memory_mib, "MiB"),
        limit(given.cpu_millis, "thousandths of a CPU")
    )
}

fn written<T: Serialize>(value: &T) -> HostrixResult<String> {
    serde_json::to_string(value).map_err(|e| HostrixError::other(e.to_string()))
}

/// Why the instances of `one` should be placed again, and where they would
/// go; `None` when they are fine there, or when nothing better is possible.
pub fn misplaced(
    one: &Running,
    nodes: &[Candidate],
) -> Option<(Vec<String>, BTreeMap<String, u16>)> {
    // Its data keeps it where it is.
    if one.nodes.is_empty() || !one.request.volumes.is_empty() {
        return None;
    }
    let by = |name: &str| nodes.iter().find(|node| node.name == name);
    let mut why = Vec::new();
    for (name, count) in &one.nodes {
        let held = match by(name) {
            Some(node) if node.state != "online" => Some(node.state.clone()),
            Some(node) => node.held.clone(),
            None => Some("it is no longer a node".to_owned()),
        };
        if let Some(held) = held {
            why.push(format!(
                "{count} on {name}, which takes nothing new: {held}"
            ));
        }
    }
    let count: u16 = one.nodes.values().sum();
    // As if they were not there yet.
    let mut free = nodes.to_vec();
    for node in &mut free {
        let here = u64::from(one.nodes.get(&node.name).copied().unwrap_or(0));
        node.capacity.memory_mib += one.request.memory_mib * here;
        node.capacity.cpu_millis += one.request.cpu_millis * here;
        node.capacity.ports += u32::try_from(here).unwrap_or(0);
    }
    let request = Request {
        instances: count,
        ..one.request.clone()
    };
    let better = place(&free, &request).ok()?.nodes;
    if why.is_empty() && count >= 2 {
        let spread = one.request.placement.spread;
        let places = |on: &BTreeMap<String, u16>| {
            let all = on.keys().filter_map(|name| by(name));
            let all = all.map(|node| {
                let label = |of: &str| node.labels.get(of).cloned().unwrap_or_default();
                match spread {
                    Spread::Node => node.name.clone(),
                    Spread::Zone => format!("{}/{}", node.region(), label("zone")),
                    Spread::Region => node.region().to_owned(),
                }
            });
            all.collect::<BTreeSet<String>>()
        };
        let now = places(&one.nodes);
        if now.len() == 1 && places(&better).len() > 1 {
            let place = now.into_iter().next().unwrap_or_default();
            why.push(format!(
                "its {count} instances are all in one place: {place}"
            ));
        }
    }
    (!why.is_empty()).then_some((why, better))
}

impl Advisor {
    fn now(&self) -> DateTime<Utc> {
        self.stores.clock().now()
    }

    fn say(&self, one: &RecommendationRecord) {
        self.events.publish(Event::new(
            self.stores.clock().as_ref(),
            one.app,
            EventKind::RecommendationChanged {
                recommendation: one.id,
                what: one.kind.clone(),
                organization: one.organization,
                state: one.state.clone(),
            },
        ));
    }

    /// What it changes to go from `before` to `after`, a month.
    async fn change(
        &self,
        kind: &str,
        before: Quantities,
        after: Quantities,
    ) -> HostrixResult<Option<Cost>> {
        let before = self.costs.price(kind, before).await?;
        let after = self.costs.price(kind, after).await?;
        Ok(after.zip(before).map(|(after, before)| Cost {
            amount: after.amount.saturating_sub(before.amount),
            currency: after.currency,
        }))
    }

    // ----- what is found ----------------------------------------------------

    /// The highest of each whole day of `environment`: memory, then CPU.
    async fn days_of(&self, environment: EnvironmentId) -> HostrixResult<[Vec<Peak>; 2]> {
        let today = day_of(self.now());
        let Some(metrics) = &self.metrics else {
            return Ok(Default::default());
        };
        let since = today - chrono::Duration::days(TREND_DAYS);
        let hours = metrics.peaks(environment, since, today).await?;
        let mut days: BTreeMap<DateTime<Utc>, (i64, i64)> = BTreeMap::new();
        for hour in hours.unwrap_or_default() {
            if hour.samples > 0 {
                let day = days.entry(day_of(hour.hour)).or_default();
                day.0 = day.0.max((hour.memory_peak + (1 << 20) - 1) >> 20);
                day.1 = day.1.max(hour.cpu_milli_peak);
            }
        }
        let memory = days.iter().map(|(day, (memory, _))| Peak {
            day: *day,
            peak: *memory,
        });
        let cpu = days.iter().map(|(day, (_, cpu))| Peak {
            day: *day,
            peak: *cpu,
        });
        Ok([memory.collect(), cpu.collect()])
    }

    /// Where what `environment` takes is going.
    pub async fn outlook(&self, environment: &Environment) -> HostrixResult<Vec<Outlook>> {
        let given = running(&self.stores, environment).await?.ok();
        let given = given.as_ref().map(allocation);
        let [memory, cpu] = self.days_of(environment.id).await?;
        let today = day_of(self.now());
        let of = |setting, limit: Option<u32>, days: Vec<Peak>| {
            let points: Vec<_> = days.iter().map(|one| (one.day, one.peak)).collect();
            let trend = trend(&points);
            let last = days.last().map_or(today, |one| one.day);
            let reaches = trend.zip(limit).and_then(|(t, l)| t.reaches(i64::from(l)));
            Outlook {
                setting,
                limit,
                grows: trend.is_some_and(|t| t.grows()),
                in_30_days: trend.map(|t| t.after(30)),
                reaches_limit_on: reaches
                    .map(|days| (last + chrono::Duration::days(i64::from(days))).max(today)),
                days,
                trend,
            }
        };
        Ok(vec![
            of("memory_mib", given.and_then(|g| g.memory_mib), memory),
            of("cpu_millis", given.and_then(|g| g.cpu_millis), cpu),
        ])
    }

    /// What `environment` of `app` is given, against what it takes and will.
    async fn size(&self, app: &App, environment: &Environment) -> HostrixResult<Option<Proposal>> {
        let Some(metrics) = &self.metrics else {
            return Ok(None);
        };
        let sizing = sizing(&self.stores, metrics, environment, SIZED_ON).await?;
        let advice = &sizing.advice;
        let current = advice.current;
        if current.instances == 0 {
            return Ok(None);
        }
        let outlook = self.outlook(environment).await?;
        let policy = Policy::default();
        let mut proposed = current;
        let mut evidence = Vec::new();
        let mut tight = false;
        let mut growing = None;
        for change in &advice.changes {
            let going = outlook.iter().find(|one| one.setting == change.setting);
            let trend = going.and_then(|one| one.trend).filter(Trend::grows);
            // What is lowered today is not raised again in two weeks.
            let ahead = trend.map_or(0, |trend| trend.after(SOON));
            if change.finding == Finding::OverAllocated && ahead >= i64::from(change.proposed) {
                continue;
            }
            match change.setting.as_str() {
                "memory_mib" => proposed.memory_mib = Some(change.proposed),
                "cpu_millis" => proposed.cpu_millis = Some(change.proposed),
                _ => proposed.instances = change.proposed,
            }
            tight |= change.finding == Finding::Tight;
            evidence.push(change.why.clone());
        }
        for one in &outlook {
            let (Some(trend), Some(limit)) = (one.trend, one.limit) else {
                continue;
            };
            let set = match one.setting {
                "memory_mib" => &mut proposed.memory_mib,
                _ => &mut proposed.cpu_millis,
            };
            let soon = trend.reaches(i64::from(limit)).filter(|days| *days <= SOON);
            let (Some(days), true) = (soon, *set == Some(limit)) else {
                continue;
            };
            if !trend.grows() {
                continue;
            }
            let peak = u32::try_from(trend.after(30)).unwrap_or(u32::MAX);
            let wanted = match one.setting {
                "memory_mib" => sized(
                    peak,
                    &policy,
                    policy.memory_step_mib,
                    policy.memory_floor_mib,
                ),
                _ => sized(
                    peak,
                    &policy,
                    policy.cpu_step_millis,
                    policy.cpu_step_millis,
                ),
            };
            if wanted > limit {
                *set = Some(wanted);
                evidence.push(format!(
                    "its highest goes from {} to {limit} ({}) in {days} day(s) if it goes on as the last {} days",
                    trend.level, one.setting, trend.days
                ));
                growing = Some(trend.confidence());
            }
        }
        if proposed == current {
            return Ok(None);
        }
        let hours = advice.observed.hours;
        evidence.push(format!(
            "{hours} hours measured in the last {SIZED_ON} days"
        ));
        let what = match (tight, growing) {
            (true, _) => What::Tight,
            (false, Some(_)) => What::Growth,
            (false, None) => What::Oversized,
        };
        // What was reached was; what was not may be, once in a while.
        let share = u8::try_from(hours * 30 / (24 * 7)).unwrap_or(30).min(30);
        let confidence = match what {
            What::Tight => 95,
            What::Growth => growing.unwrap_or(0),
            _ => 60 + share,
        };
        let raised =
            proposed.memory_mib > current.memory_mib || proposed.cpu_millis > current.cpu_millis;
        let lowered = proposed.memory_mib < current.memory_mib
            || proposed.cpu_millis < current.cpu_millis
            || proposed.instances < current.instances;
        let observed = &advice.observed;
        let fewer = i64::from(current.instances) - i64::from(proposed.instances);
        // It pays for what it takes: more room costs nothing until it is
        // taken; an instance fewer takes no memory any more.
        let more = |after: Option<u32>, before: Option<u32>| {
            let more = i64::from(after.unwrap_or(0)) - i64::from(before.unwrap_or(0));
            more.max(0) * i64::from(proposed.instances)
        };
        let cost = self
            .change(
                "application",
                for_a_month(0, i64::from(observed.memory_avg_mib) * fewer, 0),
                for_a_month(
                    more(proposed.cpu_millis, current.cpu_millis),
                    more(proposed.memory_mib, current.memory_mib),
                    0,
                ),
            )
            .await?;
        if what == What::Oversized {
            evidence.push(format!(
                "it frees {} MiB and {} thousandths of a CPU here; an application pays for what it takes, not for what it may take",
                advice.saving.memory_mib.max(0),
                advice.saving.cpu_millis.max(0)
            ));
        }
        let cause = match what {
            What::Tight => "it nearly reached what it may take: past it, it is stopped or slowed",
            What::Growth => "it takes more every day, and will reach what it may take",
            _ => "it is given more than it takes",
        };
        let changed = |after: Option<u32>, before: Option<u32>| after.filter(|_| after != before);
        Ok(Some(Proposal {
            key: format!("size:{}", environment.id),
            what,
            subject: format!("{}, {}", app.name, environment.name),
            app: Some(app.id),
            environment: Some(environment.id),
            organization: None,
            project: None,
            cause: format!("{cause}: from {} to {}", said(&current), said(&proposed)),
            evidence,
            confidence,
            order: Order::Scale {
                instances: (fewer != 0)
                    .then(|| u16::try_from(proposed.instances).ok())
                    .flatten(),
                memory_mib: changed(proposed.memory_mib, current.memory_mib),
                cpu_millis: changed(proposed.cpu_millis, current.cpu_millis),
            },
            conditions: format!("{} > {}", said(&current), said(&proposed)),
            risk: if lowered || !raised {
                Risk::Interrupts
            } else {
                Risk::Safe
            },
            cost,
            rollback: format!("scale it back to {}", said(&current)),
        }))
    }

    /// The instances of `environment` that run on the nodes of the cluster,
    /// or here when there is none.
    async fn spread_of(
        &self,
        app: &App,
        environment: &Environment,
    ) -> HostrixResult<Option<Running>> {
        let (Some(instances), Some(release)) = (&self.instances, environment.current_release)
        else {
            return Ok(None);
        };
        let Ok(config) = running(&self.stores, environment).await? else {
            return Ok(None);
        };
        let mut nodes: BTreeMap<String, u16> = BTreeMap::new();
        for one in instances.of_app(app.id) {
            if one.release == release
                && one.process.is_none()
                && hostrix_runtime::is_alive(one.status.state)
            {
                let node = instances.machine(one.id);
                if node.is_some() || self.nodes.is_none() {
                    *nodes
                        .entry(node.unwrap_or_else(|| HERE.into()))
                        .or_default() += 1;
                }
            }
        }
        let homes = self.stores.nodes().volume_homes(app.id).await?;
        Ok(Some(Running {
            name: format!("{}, {}", app.name, environment.name),
            request: Request {
                instances: config.instances,
                memory_mib: config.limits.memory_mib.unwrap_or(0).into(),
                cpu_millis: config.limits.cpu_millis.unwrap_or(0).into(),
                volumes: config.volumes.iter().map(|v| v.name.clone()).collect(),
                homes: homes.into_iter().map(|h| (h.volume, h.node)).collect(),
                constraints: config.placement.labels.clone(),
                placement: config.placement,
                ..Request::default()
            },
            nodes,
        }))
    }

    async fn placed(
        &self,
        app: &App,
        environment: &Environment,
        nodes: &[Candidate],
    ) -> HostrixResult<Option<Proposal>> {
        let Some(running) = self.spread_of(app, environment).await? else {
            return Ok(None);
        };
        let Some((evidence, better)) = misplaced(&running, nodes) else {
            return Ok(None);
        };
        let list = |on: &BTreeMap<String, u16>| {
            let all: Vec<String> = on.iter().map(|(n, c)| format!("{c} on {n}")).collect();
            all.join(", ")
        };
        let production = environment.name == "production";
        Ok(Some(Proposal {
            key: format!("place:{}", environment.id),
            what: What::Placement,
            subject: running.name,
            app: Some(app.id),
            environment: Some(environment.id),
            organization: None,
            project: None,
            cause: format!(
                "its instances could be better placed: {} rather than {}",
                list(&better),
                list(&running.nodes)
            ),
            evidence,
            confidence: 90,
            order: if production {
                Order::Restart
            } else {
                Order::Look
            },
            conditions: list(&running.nodes),
            risk: Risk::Interrupts,
            cost: None,
            rollback: "nothing to undo: the same release runs, the next deployment places it again"
                .into(),
        }))
    }

    /// What goes wrong again and again.
    async fn recurring(&self) -> HostrixResult<Vec<Proposal>> {
        let now = self.now();
        let week = now - chrono::Duration::days(7);
        let all = self.stores.incidents().between(week, now).await?;
        let mut groups: BTreeMap<(String, String), Vec<&IncidentRecord>> = BTreeMap::new();
        for one in all.iter().filter(|one| one.started_at >= week) {
            let key = (one.subject.clone(), one.fault.clone());
            groups.entry(key).or_default().push(one);
        }
        let mut found = Vec::new();
        for ((subject, fault), incidents) in groups {
            let app = incidents.last().and_then(|one| one.app);
            let mut releases = Vec::new();
            if let Some(app) = app
                && let Ok(production) = self.stores.environments().production(app).await
            {
                let store = self.stores.releases();
                let last = store.of_environment(production.id, 100).await?;
                releases = last.into_iter().map(|r| r.created_at).collect();
            }
            let Some(pattern) = pattern(&incidents, &releases) else {
                continue;
            };
            let mut evidence = vec![format!(
                "{} incident(s) in 7 days, one every {} minutes about",
                pattern.incidents, pattern.every_minutes
            )];
            let mut cause = format!("{fault} went wrong {} times in 7 days", pattern.times);
            if pattern.after_releases * 2 > pattern.incidents {
                cause
                    .push_str(", mostly right after a release: look at what the last ones changed");
                evidence.push(format!(
                    "{} began within half an hour of a release",
                    pattern.after_releases
                ));
            } else if let Some(at) = pattern.around {
                cause.push_str(", always at the same time: look at what is scheduled then");
                evidence.push(format!(
                    "they begin around {:02}:{:02} UTC",
                    at / 60,
                    at % 60
                ));
            } else if pattern.repaired * 2 > pattern.incidents {
                cause.push_str(", and what repairs it does not last: look for what causes it");
            }
            if pattern.repaired > 0 {
                evidence.push(format!("{} were over once repaired", pattern.repaired));
            }
            if let Some(last) = incidents.last() {
                evidence.push(format!("the last one: {}", last.message));
            }
            let mut step = 3;
            while pattern.times >= step * 2 {
                step *= 2;
            }
            found.push(Proposal {
                key: format!("again:{subject}:{fault}"),
                what: What::Recurring,
                subject,
                app,
                environment: None,
                organization: None,
                project: None,
                cause,
                evidence,
                confidence: 90,
                order: Order::Look,
                conditions: format!("{step} times or more"),
                risk: Risk::Safe,
                cost: None,
                rollback: "nothing is changed".into(),
            });
        }
        Ok(found)
    }

    /// What cost far more yesterday than the days before.
    async fn dearer(&self) -> HostrixResult<Vec<Proposal>> {
        let yesterday = day_of(self.now()) - chrono::Duration::days(1);
        let spent = self
            .costs
            .spent(yesterday - chrono::Duration::days(14))
            .await?;
        let mut things: BTreeMap<String, Vec<Spent>> = BTreeMap::new();
        for one in spent {
            if one.day <= yesterday {
                things.entry(one.resource.clone()).or_default().push(one);
            }
        }
        let mut found = Vec::new();
        for (resource, days) in things {
            let (last, before): (Vec<Spent>, Vec<Spent>) =
                days.into_iter().partition(|one| one.day == yesterday);
            let Some(whose) = last.last() else { continue };
            let by_day = |of: &dyn Fn(&Spent) -> i64| {
                let mut days: BTreeMap<DateTime<Utc>, i64> = BTreeMap::new();
                for one in &before {
                    *days.entry(one.day).or_default() += of(one);
                }
                days.into_values().collect::<Vec<i64>>()
            };
            let total: i64 = last.iter().map(Spent::amount).sum();
            let Some(jumped) = jump(&by_day(&Spent::amount), total) else {
                continue;
            };
            // Less than a unit of the currency a month is not worth a look.
            if (jumped.last - jumped.usual) * 30 < 1_000_000 {
                continue;
            }
            let part = |one: &Spent, name: &str| {
                let parts = one.parts.iter().filter(|(of, _)| *of == name);
                parts.map(|(_, amount)| *amount).sum::<i64>()
            };
            let more = |name: &str| {
                let mut before = by_day(&|one| part(one, name));
                before.sort_unstable();
                let usual = before.get((before.len() - 1) / 2).copied().unwrap_or(0);
                last.iter().map(|one| part(one, name)).sum::<i64>() - usual
            };
            let names = whose.parts.iter().map(|(name, _)| *name);
            let most = names.max_by_key(|name| more(name)).unwrap_or("cpu");
            let app = (whose.kind == "application")
                .then(|| resource.parse::<AppId>().ok())
                .flatten();
            found.push(Proposal {
                key: format!("cost:{resource}"),
                what: What::Cost,
                subject: format!("{} {}", whose.kind, whose.name),
                app,
                environment: None,
                organization: whose.organization,
                project: whose.project,
                cause: format!(
                    "it cost {} on {}, against {} a day usually, mostly for {most}",
                    money(jumped.last, &whose.currency),
                    yesterday.format("%Y-%m-%d"),
                    money(jumped.usual, &whose.currency)
                ),
                evidence: vec![
                    format!(
                        "{} days before it to compare with",
                        by_day(&Spent::amount).len()
                    ),
                    format!(
                        "{most}: {} more than usual",
                        money(more(most), &whose.currency)
                    ),
                ],
                confidence: 85,
                order: Order::Look,
                conditions: format!("{} times the usual or more", jumped.step()),
                risk: Risk::Safe,
                cost: Some(Cost {
                    amount: (jumped.last - jumped.usual).saturating_mul(30),
                    currency: whose.currency.clone(),
                }),
                rollback: "nothing is changed".into(),
            });
        }
        Ok(found)
    }

    /// What is kept, and used by nobody for two weeks.
    async fn unused(&self) -> HostrixResult<Vec<Proposal>> {
        let before = self.now() - UNUSED_AFTER;
        let mut found = Vec::new();
        for kind in [
            ResourceKind::Instance,
            ResourceKind::Database,
            ResourceKind::Volume,
        ] {
            for one in self.stores.resources().list(&Filter::kind(kind)).await? {
                if one.state != ResourceState::Active || one.audit.updated_at > before {
                    continue;
                }
                let (billed, why) = match kind {
                    ResourceKind::Instance if one.spec::<MachineSpec>()?.power != Power::On => {
                        ("machine", "it is off, and its disk is still kept")
                    }
                    ResourceKind::Database if one.spec::<DatabaseSpec>()?.power != Power::On => {
                        ("database", "it is off, and its disk is still kept")
                    }
                    ResourceKind::Volume if one.spec::<VolumeSpec>()?.machine.is_none() => {
                        ("volume", "no machine has it")
                    }
                    _ => continue,
                };
                let disk = i64::try_from(one.capacity.disk_mib).unwrap_or(i64::MAX);
                let saved = self.costs.price(billed, for_a_month(0, 0, disk)).await?;
                found.push(Proposal {
                    key: format!("unused:{}", one.id),
                    what: What::Unused,
                    subject: format!("{billed} {}", one.name),
                    app: None,
                    environment: None,
                    organization: one.organization,
                    project: None,
                    cause: format!("{why}, for more than two weeks"),
                    evidence: vec![
                        format!(
                            "nothing changed since {}",
                            one.audit.updated_at.format("%Y-%m-%d")
                        ),
                        format!("{disk} MiB of disk kept"),
                    ],
                    confidence: 70,
                    order: Order::Look,
                    conditions: why.to_owned(),
                    risk: Risk::Safe,
                    cost: saved.map(|cost| Cost {
                        amount: -cost.amount,
                        ..cost
                    }),
                    rollback: "nothing is changed: back it up before deleting it".into(),
                });
            }
        }
        Ok(found)
    }

    /// Whether this server, alone, will lack memory for what runs on it.
    async fn full(&self, all: &[(App, Vec<Environment>)]) -> HostrixResult<Option<Proposal>> {
        if self.nodes.is_some() {
            return Ok(None);
        }
        let host = self.metrics.as_ref().and_then(|metrics| {
            let host = metrics.host(std::time::Duration::from_secs(300)).latest;
            host.map(|host| host.memory_total >> 20)
        });
        let Some(total) = host.filter(|total| *total > 0) else {
            return Ok(None);
        };
        let mut days: BTreeMap<DateTime<Utc>, i64> = BTreeMap::new();
        for environment in all.iter().flat_map(|(_, environments)| environments) {
            let count = match running(&self.stores, environment).await? {
                Ok(config) => i64::from(config.instances),
                Err(_) => continue,
            };
            let [memory, _] = self.days_of(environment.id).await?;
            for one in memory {
                *days.entry(one.day).or_default() += one.peak * count;
            }
        }
        // The system, and HOSTRIX, take their part.
        let room = i64::try_from(total).unwrap_or(i64::MAX) / 10 * 9;
        let points: Vec<_> = days.into_iter().collect();
        let Some(trend) = trend(&points).filter(Trend::grows) else {
            return Ok(None);
        };
        let Some(within) = trend.reaches(room).filter(|days| *days <= 30) else {
            return Ok(None);
        };
        Ok(Some(Proposal {
            key: "capacity".into(),
            what: What::Capacity,
            subject: "this server".into(),
            app: None,
            environment: None,
            organization: None,
            project: None,
            cause: format!(
                "its applications will take the memory it has in {within} day(s): a larger server, a second one, or less given to some"
            ),
            evidence: vec![
                format!("they take {} MiB at their highest, of {total}", trend.level),
                format!("worked out from {} days", trend.days),
            ],
            confidence: trend.confidence(),
            order: Order::Look,
            conditions: "full within a month".into(),
            risk: Risk::Safe,
            cost: None,
            rollback: "nothing is changed".into(),
        }))
    }

    /// Everything there is to recommend now; about one environment only, for
    /// its size and its place, when `only` says so.
    async fn find(&self, only: Option<EnvironmentId>) -> HostrixResult<Found> {
        let mut found = Found::default();
        let nodes = match &self.nodes {
            Some(registry) => registry.candidates().await?,
            None => Vec::new(),
        };
        let mut all = Vec::new();
        for app in self.stores.apps().list().await? {
            let mut environments = self.stores.environments().of_app(app.id).await?;
            environments.retain(|one| only.is_none_or(|only| only == one.id));
            for environment in &environments {
                let key = format!("size:{}", environment.id);
                found.add(&key, self.size(&app, environment).await);
                if !nodes.is_empty() {
                    let key = format!("place:{}", environment.id);
                    found.add(&key, self.placed(&app, environment, &nodes).await);
                }
                tokio::task::yield_now().await;
            }
            all.push((app, environments));
        }
        if only.is_none() {
            for (scope, some) in [
                ("again:", self.recurring().await),
                ("cost:", self.dearer().await),
                ("unused:", self.unused().await),
            ] {
                match some {
                    Ok(some) => found.proposals.extend(some),
                    Err(error) => found.add(scope, Err(error)),
                }
            }
            found.add("capacity", self.full(&all).await);
        }
        Ok(found)
    }

    // ----- what is asked ----------------------------------------------------

    /// Writes what was found into `record`.
    fn write(&self, record: &mut RecommendationRecord, one: &Proposal) -> HostrixResult<()> {
        let now = self.now();
        let risk = serde_json::to_value(one.risk).ok();
        record.key.clone_from(&one.key);
        one.what.name().clone_into(&mut record.kind);
        record.subject.clone_from(&one.subject);
        record.app = one.app;
        record.environment = one.environment;
        record.organization = one.organization;
        record.project = one.project;
        record.cause.clone_from(&one.cause);
        record.evidence = written(&one.evidence)?;
        record.confidence = i64::from(one.confidence);
        record.action = written(&one.order)?;
        record.conditions.clone_from(&one.conditions);
        record.risk = risk
            .and_then(|risk| risk.as_str().map(str::to_owned))
            .unwrap_or_default();
        record.cost = one.cost.as_ref().map(|cost| cost.amount);
        record.currency = one.cost.as_ref().map(|cost| cost.currency.clone());
        record.rollback.clone_from(&one.rollback);
        record.updated_at = now;
        record.expires_at = now + self.valid;
        Ok(())
    }

    async fn close(
        &self,
        mut one: RecommendationRecord,
        state: &str,
        why: &str,
    ) -> HostrixResult<()> {
        state.clone_into(&mut one.state);
        one.ended_at = Some(self.now());
        one.outcome = Some(why.to_owned());
        self.stores.recommendations().save(&one).await?;
        self.say(&one);
        Ok(())
    }

    /// Looks at everything: what is new is kept and said, what changed is put
    /// right, what no longer holds is closed. How many are open.
    pub async fn look(&self) -> HostrixResult<usize> {
        let _one = self.deciding.lock().await;
        let store = self.stores.recommendations();
        let mut found = self.find(None).await?;
        let now = self.now();
        let mut open = store.in_states(&[stage::OPEN]).await?;
        let applying = store.in_states(&[stage::APPLYING]).await?;
        let mut count = 0;
        for proposal in &mut found.proposals {
            // It is being done: said again once it is, if it still holds.
            if applying.iter().any(|one| one.key == proposal.key) {
                continue;
            }
            let answered = store.answered(&proposal.key).await?;
            if let Some(before) = &answered {
                let when = before.decided_at.unwrap_or(before.created_at);
                let same = before.conditions == proposal.conditions;
                // Refused, or being looked at by who took it up.
                let refused = before.state == stage::REFUSED && now - when < REFUSED_FOR;
                let taken = before.state == stage::DONE && before.result.is_none();
                if (same && refused) || taken {
                    continue;
                }
                if before.result.as_deref() == Some(result::NOT_HELD)
                    && before.kind == proposal.what.name()
                {
                    proposal.confidence = proposal.confidence.saturating_sub(20);
                    proposal.evidence.push(format!(
                        "the last time, it did not hold: {}",
                        before
                            .result_note
                            .as_deref()
                            .unwrap_or("nothing more is known")
                    ));
                }
            }
            count += 1;
            let known = open.iter().position(|one| one.key == proposal.key);
            if let Some(at) = known {
                let mut one = open.swap_remove(at);
                if one.conditions != proposal.conditions || one.kind != proposal.what.name() {
                    self.write(&mut one, proposal)?;
                    store.save(&one).await?;
                    self.say(&one);
                } else if one.expires_at <= now {
                    count -= 1;
                    self.close(one, stage::EXPIRED, "nobody answered in time")
                        .await?;
                }
                continue;
            }
            let mut new = RecommendationRecord {
                id: 0,
                key: String::new(),
                kind: String::new(),
                subject: String::new(),
                app: None,
                environment: None,
                organization: None,
                project: None,
                cause: String::new(),
                evidence: String::new(),
                confidence: 0,
                action: String::new(),
                conditions: String::new(),
                risk: String::new(),
                cost: None,
                currency: None,
                rollback: String::new(),
                state: stage::OPEN.into(),
                created_at: now,
                updated_at: now,
                expires_at: now,
                decided_by: None,
                decided_at: None,
                note: None,
                ended_at: None,
                outcome: None,
                result: None,
                result_note: None,
                judged_at: None,
            };
            self.write(&mut new, proposal)?;
            self.say(&store.create(new).await?);
        }
        for one in open {
            if found.sure_of(&one.key) {
                self.close(one, stage::OBSOLETE, "it no longer holds")
                    .await?;
            }
        }
        self.judge(&found).await?;
        store.prune(now - KEPT).await?;
        Ok(count)
    }

    /// A person answers the recommendation `id`, whose `conditions` they
    /// read: they are worked out again before anything is done, and it is
    /// refused (a conflict) when they are no longer those.
    pub async fn answer(
        &self,
        id: i64,
        who: UserId,
        yes: bool,
        conditions: &str,
        note: Option<String>,
    ) -> HostrixResult<RecommendationRecord> {
        let _one = self.deciding.lock().await;
        let store = self.stores.recommendations();
        let mut one = store.get(id).await?;
        let conflict = |why: String| Err(HostrixError::Conflict(why));
        if one.state != stage::OPEN {
            return conflict(format!(
                "the recommendation {id} is {}: nothing is asked any more",
                one.state
            ));
        }
        let now = self.now();
        if yes && one.expires_at <= now {
            self.close(one, stage::EXPIRED, "nobody answered in time")
                .await?;
            return conflict(format!(
                "the recommendation {id} is too old: wait for the next one"
            ));
        }
        if yes && one.conditions != conditions {
            return conflict(format!(
                "the recommendation {id} changed since it was read: read it again"
            ));
        }
        one.decided_by = Some(who);
        one.decided_at = Some(now);
        one.note = note;
        if !yes {
            one.state = stage::REFUSED.into();
            one.ended_at = Some(now);
            store.save(&one).await?;
            self.say(&one);
            return Ok(one);
        }
        let order: Order = serde_json::from_str(&one.action).map_err(|_| {
            HostrixError::Conflict(format!("this HOSTRIX does not know `{}`", one.action))
        })?;
        if order != Order::Look {
            let found = self.find(one.environment).await?;
            if !found.sure_of(&one.key) {
                return Err(HostrixError::Unavailable(
                    "whether it still holds cannot be said now: try again later".into(),
                ));
            }
            match found.about(&one.key) {
                Some(still) if still.conditions == one.conditions => {}
                Some(other) => {
                    // The next to read it reads what holds.
                    let mut one = store.get(id).await?;
                    self.write(&mut one, other)?;
                    store.save(&one).await?;
                    self.say(&one);
                    return conflict(format!(
                        "what the recommendation {id} was based on changed: read it again"
                    ));
                }
                None => {
                    self.close(store.get(id).await?, stage::OBSOLETE, "it no longer holds")
                        .await?;
                    return conflict(format!("the recommendation {id} no longer holds"));
                }
            }
        }
        let asked = match &order {
            Order::Look => None,
            Order::Restart => Some(EventKind::RestartRequested {
                environment: "production".into(),
            }),
            Order::Scale {
                instances,
                memory_mib,
                cpu_millis,
            } => {
                let environment = one.environment.ok_or_else(|| {
                    HostrixError::other(format!("the recommendation {id} says no environment"))
                })?;
                Some(EventKind::ScaleRequested {
                    environment: self.stores.environments().get(environment).await?.name,
                    instances: *instances,
                    memory_mib: *memory_mib,
                    cpu_millis: *cpu_millis,
                })
            }
        };
        if asked.is_none() {
            one.state = stage::DONE.into();
            one.ended_at = Some(now);
            one.outcome = Some("taken up by a person".into());
        } else {
            one.state = stage::APPLYING.into();
        }
        // Written first: cut short here, it is followed, not asked twice.
        store.save(&one).await?;
        if let Some(asked) = asked {
            self.events
                .publish(Event::new(self.stores.clock().as_ref(), one.app, asked));
        }
        self.say(&one);
        Ok(one)
    }

    // ----- what becomes of it -----------------------------------------------

    /// Whether what `order` gives to `environment` is what it has.
    async fn in_place(&self, environment: EnvironmentId, order: &Order) -> HostrixResult<bool> {
        let environment = match self.stores.environments().get(environment).await {
            Ok(environment) => environment,
            Err(HostrixError::NotFound { .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        let Ok(config) = running(&self.stores, &environment).await? else {
            return Ok(false);
        };
        let given = allocation(&config);
        Ok(match order {
            Order::Scale {
                instances,
                memory_mib,
                cpu_millis,
            } => {
                instances.is_none_or(|n| given.instances == u32::from(n))
                    && memory_mib.is_none_or(|m| given.memory_mib == Some(m))
                    && cpu_millis.is_none_or(|c| given.cpu_millis == Some(c))
            }
            Order::Restart | Order::Look => true,
        })
    }

    /// Follows what was approved: in place, or not after an hour.
    pub async fn follow(&self) -> HostrixResult<()> {
        let _one = self.deciding.lock().await;
        let store = self.stores.recommendations();
        for one in store.in_states(&[stage::APPLYING]).await? {
            let (Ok(order), Some(environment)) =
                (serde_json::from_str::<Order>(&one.action), one.environment)
            else {
                self.close(one, stage::FAILED, "this HOSTRIX does not know it")
                    .await?;
                continue;
            };
            let there = match &order {
                Order::Restart => {
                    let found = self.find(Some(environment)).await?;
                    found.sure_of(&one.key) && found.about(&one.key).is_none()
                }
                _ => self.in_place(environment, &order).await?,
            };
            let asked = one.decided_at.unwrap_or(one.updated_at);
            if there {
                self.close(one, stage::DONE, "it is in place").await?;
            } else if self.now() - asked > APPLIED_WITHIN {
                let why = "it was not in place an hour later: see the last deployments";
                self.close(one, stage::FAILED, why).await?;
            }
        }
        Ok(())
    }

    /// Looks at what was done some time ago: whether it held.
    async fn judge(&self, found: &Found) -> HostrixResult<()> {
        let store = self.stores.recommendations();
        let now = self.now();
        for mut one in store.in_states(&[stage::DONE]).await? {
            let (None, Some(done)) = (&one.result, one.ended_at) else {
                continue;
            };
            let what = What::ALL.into_iter().find(|what| what.name() == one.kind);
            let after = what.map_or(chrono::Duration::days(1), What::looked_at_after);
            if now - done < after {
                continue;
            }
            let order = serde_json::from_str::<Order>(&one.action).unwrap_or(Order::Look);
            let verdict = match (&order, one.environment) {
                (Order::Scale { .. }, Some(environment)) => {
                    match self.scaled_well(&one, environment, &order, done).await {
                        Ok(verdict) => verdict,
                        Err(error) => {
                            tracing::warn!(recommendation = one.id, %error, "not judged this time");
                            None
                        }
                    }
                }
                _ if !found.sure_of(&one.key) => None,
                _ => Some(match found.about(&one.key) {
                    Some(still) => (result::NOT_HELD, still.cause.clone()),
                    None => (result::HELD, "it was not found again since".to_owned()),
                }),
            };
            if let Some((result, note)) = verdict {
                one.result = Some(result.to_owned());
                one.result_note = Some(note);
                one.judged_at = Some(now);
                store.save(&one).await?;
                self.say(&one);
            }
        }
        Ok(())
    }

    /// Whether what was given to `environment` since `done` is enough;
    /// `None`: too early to say.
    async fn scaled_well(
        &self,
        one: &RecommendationRecord,
        environment: EnvironmentId,
        order: &Order,
        done: DateTime<Utc>,
    ) -> HostrixResult<Option<(&'static str, String)>> {
        let now = self.now();
        let wrong = self.stores.incidents().between(done, now).await?;
        let wrong = wrong.iter().find(|incident| {
            incident.app == one.app
                && incident.started_at > done
                && matches!(incident.fault.as_str(), "memory" | "process" | "cpu")
        });
        if let Some(incident) = wrong {
            let why = format!("{} went wrong since: {}", incident.fault, incident.message);
            return Ok(Some((result::NOT_HELD, why)));
        }
        if !self.in_place(environment, order).await? {
            let why = "it was given something else since".to_owned();
            return Ok(Some((result::UNKNOWN, why)));
        }
        let Some(metrics) = &self.metrics else {
            let why = "nothing is measured here".to_owned();
            return Ok(Some((result::UNKNOWN, why)));
        };
        let from = usage::hour_of(done) + chrono::Duration::hours(1);
        let until = usage::hour_of(now) + chrono::Duration::hours(1);
        let hours = metrics.peaks(environment, from, until).await?;
        let observed = observe(&hours.unwrap_or_default());
        if observed.hours < 20 {
            // Asleep, or stopped, since.
            let late = now - done > chrono::Duration::days(4);
            let why = format!("{} hours measured since, too few", observed.hours);
            return Ok(late.then_some((result::UNKNOWN, why)));
        }
        let environment = self.stores.environments().get(environment).await?;
        let Ok(config) = running(&self.stores, &environment).await? else {
            return Ok(None);
        };
        let given = allocation(&config);
        let tight = Policy::default().tight_percent;
        for (peak, limit, unit) in [
            (observed.memory_peak_mib, given.memory_mib, "MiB"),
            (
                observed.cpu_peak_millis,
                given.cpu_millis,
                "thousandths of a CPU",
            ),
        ] {
            if let Some(limit) = limit
                && u64::from(peak) * 100 >= u64::from(limit) * u64::from(tight)
            {
                let why = format!("an instance reached {peak} {unit} of the {limit} it may take");
                return Ok(Some((result::NOT_HELD, why)));
            }
        }
        Ok(Some((
            result::HELD,
            format!(
                "{} hours later, no instance took more than {} MiB and {} thousandths of a CPU",
                observed.hours, observed.memory_peak_mib, observed.cpu_peak_millis
            ),
        )))
    }

    // ----- before anything is done ------------------------------------------

    /// This server, as a node.
    fn here(&self) -> Option<Candidate> {
        let host = self.metrics.as_ref();
        let host = host.and_then(|m| m.host(std::time::Duration::from_secs(300)).latest);
        let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let cpus = u64::try_from(cpus).unwrap_or(1) * 1000;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let free = host.as_ref().map_or(cpus, |host| {
            (cpus as f64 * (100.0 - host.cpu_percent.clamp(0.0, 100.0)) / 100.0) as u64
        });
        let host = host.as_ref()?;
        // Not measured: nothing is known of what is left.
        let memory_mib = host.available_memory_mib()?;
        Some(Candidate {
            name: HERE.into(),
            state: "online".into(),
            held: None,
            labels: BTreeMap::new(),
            country: None,
            capacity: Capacity {
                cpu_millis: free,
                memory_mib,
                disk_mib: host.free_disk_mib().unwrap_or(0),
                ports: 1000,
            },
        })
    }

    /// The nodes there are; this server alone, without a cluster.
    async fn candidates(&self) -> HostrixResult<Vec<Candidate>> {
        match &self.nodes {
            Some(registry) => registry.candidates().await,
            None => match self.here() {
                Some(here) => Ok(vec![here]),
                None => Err(HostrixError::Unavailable(
                    "what this server has left was not measured yet".into(),
                )),
            },
        }
    }

    /// What `scenario` would give. Nothing is asked of anyone.
    pub async fn simulate(&self, scenario: &Scenario) -> HostrixResult<Simulated> {
        let nodes = self.candidates().await?;
        let mut all = Vec::new();
        if !scenario.lose.is_empty() {
            for app in self.stores.apps().list().await? {
                for environment in self.stores.environments().of_app(app.id).await? {
                    all.extend(self.spread_of(&app, &environment).await?);
                }
            }
        }
        simulate(&nodes, &all, scenario).map_err(HostrixError::invalid)
    }

    /// What it would cost, a month, to give `environment` what is said, the
    /// rest as it is; and whether there is room for it.
    pub async fn estimate(
        &self,
        app: &App,
        environment: &Environment,
        instances: Option<u16>,
        memory_mib: Option<u32>,
        cpu_millis: Option<u32>,
    ) -> HostrixResult<Estimate> {
        let config = running(&self.stores, environment).await?.ok();
        let given = config.as_ref().map(allocation);
        let wanted = Allocation {
            instances: instances
                .map(u32::from)
                .or(given.map(|g| g.instances))
                .unwrap_or(1),
            memory_mib: memory_mib.or(given.and_then(|g| g.memory_mib)),
            cpu_millis: cpu_millis.or(given.and_then(|g| g.cpu_millis)),
        };
        let mut observed = None;
        if let (Some(metrics), Some(_)) = (&self.metrics, given) {
            let sizing = sizing(&self.stores, metrics, environment, SIZED_ON).await;
            observed = sizing.ok().map(|sizing| sizing.advice.observed);
        }
        let observed = observed.filter(|observed| observed.hours >= 24);
        let currency = self
            .costs
            .price("application", Quantities::default())
            .await?
            .map(|cost| cost.currency);
        let at = async |of: Allocation| -> HostrixResult<Between> {
            let count = i64::from(of.instances);
            let price = async |cpu: i64, memory: i64| -> HostrixResult<Option<i64>> {
                let much = for_a_month(cpu, memory, 0);
                let cost = self.costs.price("application", much).await?;
                Ok(cost.map(|cost| cost.amount))
            };
            let usual = match (&observed, given) {
                (Some(observed), Some(now)) => {
                    let under = |much: i64, limit: Option<u32>| {
                        limit.map_or(much, |limit| much.min(i64::from(limit) * count))
                    };
                    // The same work, shared by more or fewer.
                    let cpu = i64::from(observed.cpu_avg_millis) * i64::from(now.instances);
                    let memory = i64::from(observed.memory_avg_mib) * count;
                    price(under(cpu, of.cpu_millis), under(memory, of.memory_mib)).await?
                }
                _ => None,
            };
            let most = match (of.cpu_millis, of.memory_mib) {
                (Some(cpu), Some(memory)) => {
                    price(i64::from(cpu) * count, i64::from(memory) * count).await?
                }
                _ => None,
            };
            Ok(Between { usual, most })
        };
        let now = match given {
            Some(given) => Some(at(given).await?),
            None => None,
        };
        let then = at(wanted).await?;
        // The ones there are run until the new ones are healthy: all of the
        // new ones need a place.
        let mut request = self.spread_of(app, environment).await?.map(|r| r.request);
        let request = request.get_or_insert_with(Request::default);
        request.instances = u16::try_from(wanted.instances).unwrap_or(u16::MAX);
        request.memory_mib = wanted.memory_mib.unwrap_or(0).into();
        request.cpu_millis = wanted.cpu_millis.unwrap_or(0).into();
        let scenario = Scenario {
            place: Some(request.clone()),
            ..Scenario::default()
        };
        let room = match self.simulate(&scenario).await {
            Ok(after) => after.placed,
            // What there is left is not known: nothing is said of it.
            Err(HostrixError::Unavailable(_)) => None,
            Err(error) => return Err(error),
        };
        Ok(Estimate {
            given,
            wanted,
            currency,
            measured: observed.is_some(),
            now,
            then,
            room,
        })
    }
}
