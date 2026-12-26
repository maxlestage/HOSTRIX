//! What a month costs: prices, a plan, a discount, credits and taxes, from
//! what was counted.
//!
//! Money is in whole numbers, millionths of the currency. Each line is
//! exact to the millionth; what is summed up is rounded to what can be paid
//! (a cent for most), once, before the rest is worked out:
//!
//! 1. the consumption, line by line;
//! 2. less what the plan comes with, plus what it costs;
//! 3. less the discount;
//! 4. less the credits;
//! 5. plus the taxes.

use std::collections::BTreeMap;

use chrono::{DateTime, Months, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::UsageDay;
use serde::{Deserialize, Serialize};

use crate::meter::{Quantities, taken};

/// One unit of the currency.
pub const UNIT: i64 = 1_000_000;

/// The highest price, or amount, that is taken: a billion.
pub const MOST: i64 = 1_000_000_000 * UNIT;

/// What can have its own prices.
pub const KINDS: [&str; 6] = [
    "application",
    "machine",
    "database",
    "volume",
    "bucket",
    "backups",
];

/// The hours of a month, for the prices said by the month.
pub const HOURS: i64 = 730;

/// What each measure costs, in millionths of the currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rates {
    /// A core for an hour.
    pub cpu_hour: i64,
    /// A GiB of memory for an hour.
    pub memory_gib_hour: i64,
    /// A GiB of disk for a month of 730 hours.
    pub disk_gib_month: i64,
    /// A GiB sent.
    pub traffic_gib: i64,
    /// A million requests.
    pub million_requests: i64,
}

impl Rates {
    fn check(&self) -> HostrixResult<()> {
        let all = [
            self.cpu_hour,
            self.memory_gib_hour,
            self.disk_gib_month,
            self.traffic_gib,
            self.million_requests,
        ];
        if all.iter().any(|price| !(0..=MOST).contains(price)) {
            return Err(HostrixError::invalid(
                "a price is from 0 to a billion, in millionths",
            ));
        }
        Ok(())
    }
}

/// What things cost.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prices {
    /// For everything.
    pub rates: Rates,
    /// For what has its own, by kind: in place of the others, all of them.
    pub kinds: BTreeMap<String, Rates>,
}

impl Prices {
    /// Checks what someone wrote.
    pub fn check(&self) -> HostrixResult<()> {
        self.rates.check()?;
        for (kind, rates) in &self.kinds {
            if !KINDS.contains(&kind.as_str()) {
                return Err(HostrixError::invalid(format!(
                    "{kind} is not one of {}",
                    KINDS.join(", ")
                )));
            }
            rates.check()?;
        }
        Ok(())
    }

    pub(crate) fn of(&self, kind: &str) -> &Rates {
        self.kinds.get(kind).unwrap_or(&self.rates)
    }
}

/// What things cost, from a day on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tariff {
    /// Which one.
    pub id: i64,
    /// The first day it applies.
    pub since: DateTime<Utc>,
    /// The prices.
    #[serde(flatten)]
    pub prices: Prices,
}

/// The tariff of a day: the last one to have started by then.
pub(crate) fn on(tariffs: &[Tariff], day: DateTime<Utc>) -> Option<&Tariff> {
    let started = tariffs.iter().filter(|tariff| tariff.since <= day);
    started.max_by_key(|tariff| (tariff.since, tariff.id))
}

/// `amount`, rounded to a whole number of `step`, a half up.
fn rounded(amount: i128, step: i128) -> i128 {
    (amount + step / 2).div_euclid(step) * step
}

fn small(value: i128) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// The least of a currency that can be paid, in millionths.
pub fn least(currency: &str) -> i64 {
    match currency {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => UNIT,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => UNIT / 1000,
        _ => UNIT / 100,
    }
}

/// What each measure came to, in millionths of the currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Costs {
    /// The processor.
    pub cpu: i64,
    /// The memory.
    pub memory: i64,
    /// The disk.
    pub disk: i64,
    /// What was sent.
    pub traffic: i64,
    /// The requests.
    pub requests: i64,
}

impl Costs {
    /// What `taken` comes to, at `rates`.
    pub fn of(taken: Quantities, rates: &Rates) -> Self {
        let cost = |much: i64, price: i64, per: i128| {
            small((i128::from(much) * i128::from(price) + per / 2).div_euclid(per))
        };
        let hour = 3600;
        Self {
            cpu: cost(taken.cpu_milli_secs, rates.cpu_hour, 1000 * hour),
            memory: cost(taken.memory_mib_secs, rates.memory_gib_hour, 1024 * hour),
            disk: cost(
                taken.disk_mib_secs,
                rates.disk_gib_month,
                1024 * hour * i128::from(HOURS),
            ),
            traffic: cost(taken.tx_bytes, rates.traffic_gib, 1 << 30),
            requests: cost(taken.requests, rates.million_requests, 1_000_000),
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.saturating_add(other.cpu),
            memory: self.memory.saturating_add(other.memory),
            disk: self.disk.saturating_add(other.disk),
            traffic: self.traffic.saturating_add(other.traffic),
            requests: self.requests.saturating_add(other.requests),
        }
    }

    /// All together.
    pub fn sum(&self) -> i64 {
        [
            self.cpu,
            self.memory,
            self.disk,
            self.traffic,
            self.requests,
        ]
        .into_iter()
        .fold(0, i64::saturating_add)
    }
}

/// What one thing cost over the month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// Which one.
    pub resource: String,
    /// What it is.
    pub kind: String,
    /// Its last name.
    pub name: String,
    /// In which project.
    pub project: Option<ProjectId>,
    /// Measure by measure.
    #[serde(flatten)]
    pub costs: Costs,
    /// All together.
    pub amount: i64,
}

/// The plan of a month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanOf {
    /// Its name.
    pub name: String,
    /// What it costs a month.
    pub monthly: i64,
    /// The consumption it comes with.
    pub included: i64,
}

/// What applies to a month, apart from what was used.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Terms {
    /// The currency.
    pub currency: String,
    /// The plan.
    pub plan: Option<PlanOf>,
    /// Taken off, of a hundred.
    pub discount_percent: i64,
    /// The credits there are.
    pub credits: i64,
    /// The taxes, in hundredths of a percent.
    pub tax_bps: i64,
}

/// What there is to pay, and how it comes to that: in millionths of the
/// currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amounts {
    /// What was used.
    pub usage: i64,
    /// Of it, what the plan comes with.
    pub included: i64,
    /// What the plan costs.
    pub subscription: i64,
    /// What the discount takes off.
    pub discount: i64,
    /// What the credits pay.
    pub credit: i64,
    /// What is left, before the taxes.
    pub net: i64,
    /// The taxes.
    pub tax: i64,
    /// What there is to pay.
    pub total: i64,
}

impl Amounts {
    /// What `usage` comes to, `terms` applied.
    pub fn of(usage: i64, terms: &Terms) -> Self {
        let step = i128::from(least(&terms.currency));
        let usage = small(rounded(i128::from(usage), step));
        let whole = |amount: i64| small(rounded(i128::from(amount), step));
        let (monthly, comes_with) = match &terms.plan {
            Some(plan) => (whole(plan.monthly), whole(plan.included)),
            None => (0, 0),
        };
        let included = usage.min(comes_with);
        let all = (usage - included).saturating_add(monthly);
        let percent = i128::from(terms.discount_percent.clamp(0, 100));
        let discount = small(rounded(i128::from(all) * percent / 100, step)).min(all);
        // Less than can be paid is left on them.
        let credits = terms.credits.max(0) / least(&terms.currency) * least(&terms.currency);
        let credit = (all - discount).min(credits);
        let net = all - discount - credit;
        let bps = i128::from(terms.tax_bps.max(0));
        let tax = small(rounded(i128::from(net) * bps / 10_000, step));
        Self {
            usage,
            included,
            subscription: monthly,
            discount,
            credit,
            net,
            tax,
            total: net.saturating_add(tax),
        }
    }
}

/// Who bills, as it was said then.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seller {
    /// Its name.
    pub name: String,
    /// Its address, on several lines.
    pub address: String,
    /// Its number for the taxes.
    pub tax_number: String,
    /// What is written at the end.
    pub terms: String,
}

/// What a month costs an organisation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bill {
    /// Who bills.
    pub seller: Seller,
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// The organisation, by its name then.
    pub organization: String,
    /// The currency.
    pub currency: String,
    /// Whether there were prices.
    pub priced: bool,
    /// The plan.
    pub plan: Option<PlanOf>,
    /// The discount, of a hundred.
    pub discount_percent: i64,
    /// The taxes, in hundredths of a percent.
    pub tax_bps: i64,
    /// What it comes to.
    #[serde(flatten)]
    pub amounts: Amounts,
    /// Thing by thing, the dearest first.
    pub lines: Vec<Line>,
}

/// The first instant of the month `at` is in.
pub fn month_of(at: DateTime<Utc>) -> DateTime<Utc> {
    use chrono::Datelike as _;
    let day = at.date_naive().with_day(1).unwrap_or(at.date_naive());
    day.and_time(chrono::NaiveTime::MIN).and_utc()
}

/// The first instant of the month `months` after that of `at`.
pub fn months_after(at: DateTime<Utc>, months: u32) -> DateTime<Utc> {
    month_of(at) + Months::new(months)
}

/// `2026-11`: the first instant of it.
pub fn month_said(said: &str) -> HostrixResult<DateTime<Utc>> {
    chrono::NaiveDate::parse_from_str(&format!("{said}-01"), "%Y-%m-%d")
        .ok()
        .filter(|_| said.len() == 7)
        .map(|day| day.and_time(chrono::NaiveTime::MIN).and_utc())
        .ok_or_else(|| HostrixError::invalid(format!("{said} is not a month (2026-11)")))
}

/// What `rows` cost, thing by thing; the second: whether there were prices.
pub fn lines(rows: &[UsageDay], tariffs: &[Tariff]) -> (Vec<Line>, bool) {
    // All a thing took under the same prices is worked out at once: a day
    // too small to cost anything is not lost.
    let mut under: BTreeMap<(&str, i64), (&UsageDay, Quantities, &Tariff)> = BTreeMap::new();
    let mut names: BTreeMap<&str, &UsageDay> = BTreeMap::new();
    for row in rows {
        let last = names.entry(&row.resource).or_insert(row);
        if row.day >= last.day {
            *last = row;
        }
        let Some(tariff) = on(tariffs, row.day) else {
            continue;
        };
        let nothing = (row, Quantities::default(), tariff);
        let one = under.entry((&row.resource, tariff.id)).or_insert(nothing);
        one.1 = one.1.plus(taken(row));
    }
    let priced = !under.is_empty();
    let mut costs: BTreeMap<&str, Costs> = BTreeMap::new();
    for ((resource, _), (row, taken, tariff)) in under {
        let one = costs.entry(resource).or_default();
        *one = one.plus(Costs::of(taken, tariff.prices.of(&row.kind)));
    }
    let mut lines: Vec<Line> = names
        .into_iter()
        .map(|(resource, row)| {
            let costs = costs.get(resource).copied().unwrap_or_default();
            Line {
                resource: resource.to_owned(),
                kind: row.kind.clone(),
                name: row.name.clone(),
                project: row.project,
                costs,
                amount: costs.sum(),
            }
        })
        .collect();
    lines.sort_by(|a, b| b.amount.cmp(&a.amount).then_with(|| a.name.cmp(&b.name)));
    (lines, priced)
}

/// All of `lines` together.
pub fn total(lines: &[Line]) -> i64 {
    lines
        .iter()
        .fold(0, |sum, line| sum.saturating_add(line.amount))
}

/// Where a month is going, from what its days cost so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Forecast {
    /// The whole days it is worked out from, seven at most.
    pub days: usize,
    /// What there would be to pay, if the days left cost what these did on
    /// average.
    pub total: i64,
    /// The same, before the taxes.
    pub net: i64,
    /// What there would be to pay if they all cost what the cheapest did.
    pub low: i64,
    /// What there would be to pay if they all cost what the dearest did.
    pub high: i64,
}

/// Where the month of `now` is going, from its whole days since `whole`, the
/// first one there was; `None` before one.
pub fn forecast(
    rows: &[UsageDay],
    tariffs: &[Tariff],
    terms: &Terms,
    whole: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<Forecast> {
    let (month, today) = (month_of(now), crate::meter::day_of(now));
    let day = chrono::Duration::days(1);
    let from = month.max(whole);
    let cost = |at: DateTime<Utc>| {
        let of: Vec<UsageDay> = rows.iter().filter(|row| row.day == at).cloned().collect();
        total(&lines(&of, tariffs).0)
    };
    let mut days = Vec::new();
    let mut at = today - day;
    while at >= from && days.len() < 7 {
        days.push(cost(at));
        at -= day;
    }
    let (low, high) = (*days.iter().min()?, *days.iter().max()?);
    let sum = days.iter().fold(0i64, |sum, one| sum.saturating_add(*one));
    let mean = sum / i64::try_from(days.len()).ok()?;
    let before: Vec<UsageDay> = rows.iter().filter(|row| row.day < today).cloned().collect();
    let before = total(&lines(&before, tariffs).0);
    let left = (months_after(month, 1) - today).num_days();
    // What today took already is not less than that.
    let now = cost(today);
    let would = |each: i64| {
        let rest = each.saturating_mul(left - 1).saturating_add(each.max(now));
        Amounts::of(before.saturating_add(rest), terms)
    };
    let middle = would(mean);
    Some(Forecast {
        days: days.len(),
        total: middle.total,
        net: middle.net,
        low: would(low).total,
        high: would(high).total,
    })
}

/// `amount` for people: `12.50`.
pub fn said(amount: i64, currency: &str) -> String {
    let decimals = match least(currency) {
        UNIT => 0,
        step if step == UNIT / 1000 => 3,
        _ => 2,
    };
    let step = i128::from(least(currency));
    let whole = rounded(i128::from(amount.abs()), step);
    let sign = if amount < 0 && whole > 0 { "-" } else { "" };
    let unit = i128::from(UNIT);
    if decimals == 0 {
        return format!("{sign}{}", whole / unit);
    }
    format!("{sign}{}.{:0decimals$}", whole / unit, whole % unit / step)
}
