//! A year of three organisations, drawn at random: what they use, prices
//! that change in the middle of a month, plans, discounts, credits, months
//! closed by several at once. Each invoice is what an accountant who shares
//! none of the code finds.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike as _, TimeZone as _, Utc};
use hostrix_contracts::events::{Event, EventSink};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_database::audit::Actor;
use hostrix_database::models::{
    BillingSettings, CreditRecord, DiscountRecord, PlanRecord, TariffRecord, UsageDay,
};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions};

use crate::books::{Books, unsaid};
use crate::price::{Prices, Rates, UNIT};

struct Nobody;

impl EventSink for Nobody {
    fn publish(&self, _: Event) {}
}

/// The same draws for the same seed.
struct Draw(u64);

impl Draw {
    fn under(&mut self, most: i64) -> i64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        i64::try_from((z ^ (z >> 31)) % most.unsigned_abs()).unwrap()
    }
}

fn day(month: u32, day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, month, day, 0, 0, 0).unwrap()
}

fn after(month: u32) -> DateTime<Utc> {
    if month == 12 {
        Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap()
    } else {
        day(month + 1, 1)
    }
}

/// The first day of some prices, a month and a day of it, and what each
/// measure costs by kind; `""`: the kinds that have no price of their own.
type Priced = ((u32, u32), BTreeMap<String, [i128; 5]>);

/// What the accountant writes down of one organisation.
#[derive(Default)]
struct Page {
    /// Per thing, day and measure: how much.
    used: BTreeMap<(String, String, u32, u32), [i128; 5]>,
    /// The plan of each month, if any: what it costs and comes with.
    plans: BTreeMap<u32, (i128, i128)>,
    /// The discount of each month.
    discounts: BTreeMap<u32, i128>,
    /// What is left of each credit, and the first month it does not pay.
    credits: Vec<(i64, i128, Option<u32>)>,
}

/// `a / b`, to the nearest, a half up, all of it positive.
fn nearest(a: i128, b: i128) -> i128 {
    (2 * a + b) / (2 * b)
}

/// What a unit of each measure is, in what is counted: a core for an hour in
/// thousandths and seconds, a GiB for an hour in MiB and seconds, a GiB for
/// 730 hours, a GiB in bytes, a million.
const UNITS: [i128; 5] = [
    3_600_000,
    3_686_400,
    2_691_072_000,
    1_073_741_824,
    1_000_000,
];

impl Page {
    /// What there is to pay for `month`, `cents` being the least that can
    /// be; the credits are used up on the way.
    fn owes(&mut self, month: u32, prices: &[Priced], cents: i128, tax: i128) -> i128 {
        // Added up under each price first.
        let mut under: BTreeMap<(&str, usize), (&str, [i128; 5])> = BTreeMap::new();
        for ((thing, kind, of, date), much) in &self.used {
            let since = prices.iter().rposition(|(since, _)| *since <= (*of, *date));
            if let (true, Some(price)) = (*of == month, since) {
                let sum = under.entry((thing, price)).or_insert((kind, [0; 5]));
                for (sum, much) in sum.1.iter_mut().zip(much) {
                    *sum += much;
                }
            }
        }
        let mut usage = 0;
        for ((_, price), (kind, much)) in under {
            let own = &prices[price].1;
            let rates = own.get(kind).unwrap_or(&own[""]);
            for n in 0..5 {
                usage += nearest(much[n] * rates[n], UNITS[n]);
            }
        }
        // In the least that can be paid from here on.
        let used = nearest(usage, cents);
        let (monthly, comes_with) = self.plans.get(&month).copied().unwrap_or_default();
        let all = (used - nearest(comes_with, cents)).max(0) + nearest(monthly, cents);
        let percent = self.discounts.get(&month).copied().unwrap_or_default();
        let mut left = all - nearest(all * percent, 100);
        // The credits that end first go first; all together, whole cents.
        let mut may: Vec<&mut (i64, i128, Option<u32>)> = self
            .credits
            .iter_mut()
            .filter(|(_, left, end)| *left > 0 && end.is_none_or(|end| end > month))
            .collect();
        may.sort_by_key(|(id, _, end)| (end.is_none(), *end, *id));
        let there = may.iter().map(|(_, left, _)| *left).sum::<i128>() / cents;
        let mut paid = left.min(there) * cents;
        left -= left.min(there);
        for (_, credit, _) in may {
            let takes = paid.min(*credit);
            *credit -= takes;
            paid -= takes;
        }
        (left + nearest(left * tax, 10_000)) * cents
    }
}

async fn year(seed: u64, currency: &str, cents: i64) {
    let mut draw = Draw(seed);
    let dir = tempfile::tempdir().unwrap();
    let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    hostrix_database::migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::at(day(1, 1));
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let books = Books::new(stores.clone(), Arc::new(Nobody));
    let by = || Actor::System("test".into());
    let tax = [0, 550, 2000, 2125][usize::try_from(draw.under(4)).unwrap()];
    let settings = BillingSettings {
        currency: currency.into(),
        tax_bps: tax,
        ..unsaid(day(1, 1))
    };
    stores.billing().set_settings(settings).await.unwrap();

    // Nothing costs anything before the 5th of January; the prices change
    // five times, on any day.
    let mut prices = Vec::new();
    let mut since: Vec<(u32, u32)> = (0..5)
        .map(|_| {
            let month = u32::try_from(2 + draw.under(11)).unwrap();
            (month, u32::try_from(1 + draw.under(28)).unwrap())
        })
        .collect();
    since.push((1, 5));
    since.sort_unstable();
    since.dedup();
    for (month, date) in since {
        let mut drawn = || Rates {
            cpu_hour: draw.under(60_000),
            memory_gib_hour: draw.under(9_000),
            disk_gib_month: draw.under(150_000),
            traffic_gib: draw.under(20_000),
            million_requests: draw.under(400_000),
        };
        let own = Prices {
            rates: drawn(),
            kinds: BTreeMap::from([("machine".to_owned(), drawn())]),
        };
        let tariff = TariffRecord {
            id: 0,
            since: day(month, date),
            prices: serde_json::to_string(&own).unwrap(),
            set_by: None,
            created_at: day(1, 1),
        };
        stores.billing().add_tariff(tariff).await.unwrap();
        let of = |rates: &Rates| {
            [
                rates.cpu_hour,
                rates.memory_gib_hour,
                rates.disk_gib_month,
                rates.traffic_gib,
                rates.million_requests,
            ]
            .map(i128::from)
        };
        let mut all = BTreeMap::from([(String::new(), of(&own.rates))]);
        all.insert("machine".to_owned(), of(&own.kinds["machine"]));
        prices.push(((month, date), all));
    }

    let mut pages: BTreeMap<OrganizationId, Page> = BTreeMap::new();
    for name in ["acme", "rival", "quiet"] {
        let made = stores.organizations().create(name, "", None).await;
        pages.insert(made.unwrap().id, Page::default());
    }
    let mut numbers = Vec::new();
    for month in 1..=12u32 {
        for (of, page) in &mut pages {
            // What was agreed for the month, before it begins to count.
            if draw.under(4) == 0 {
                let plan = (draw.under(3) > 0).then(|| PlanRecord {
                    id: 0,
                    name: format!("plan-{month}"),
                    description: String::new(),
                    monthly: draw.under(40 * UNIT),
                    included: draw.under(30 * UNIT),
                });
                for later in month..=12 {
                    page.plans.remove(&later);
                    if let Some(plan) = &plan {
                        let terms = (plan.monthly.into(), plan.included.into());
                        page.plans.insert(later, terms);
                    }
                }
                let store = stores.billing();
                store.subscribe(*of, day(month, 1), plan).await.unwrap();
            }
            if draw.under(4) == 0 {
                let percent = draw.under(101);
                for later in month..=12 {
                    page.discounts.insert(later, percent.into());
                }
                let discount = DiscountRecord {
                    id: 0,
                    organization: *of,
                    percent,
                    reason: String::new(),
                    since: day(month, 1),
                    until: None,
                };
                stores.billing().set_discount(discount).await.unwrap();
            }
            if draw.under(3) == 0 {
                let amount = 1 + draw.under(25 * UNIT);
                let ends = u32::try_from(draw.under(6)).unwrap();
                let ends = (ends > 0 && month + ends <= 12).then_some(month + ends);
                let credit = CreditRecord {
                    id: 0,
                    organization: *of,
                    amount,
                    left: amount,
                    reason: "sorry".into(),
                    expires: ends.map(|end| day(end, 1)),
                    given_by: None,
                    created_at: stores.now(),
                };
                let id = stores.billing().give_credit(credit).await.unwrap().id;
                page.credits.push((id, amount.into(), ends));
            }
            // What was used, counted a little at a time, by several at once.
            let mut counted = Vec::new();
            for _ in 0..draw.under(25) {
                let kind = ["machine", "database"][usize::try_from(draw.under(2)).unwrap()];
                let thing = format!("{of}-{kind}-{}", draw.under(3));
                let date = u32::try_from(1 + draw.under(28)).unwrap();
                let much = [
                    draw.under(400_000_000),
                    draw.under(700_000_000),
                    draw.under(90_000_000_000),
                    draw.under(40_000_000_000),
                    draw.under(9_000_000),
                ];
                let key = (thing.clone(), kind.to_owned(), month, date);
                let sum = page.used.entry(key).or_default();
                for (sum, much) in sum.iter_mut().zip(much) {
                    *sum += i128::from(much);
                }
                let at = day(month, date);
                let row = UsageDay {
                    organization: Some(*of),
                    counted_secs: 60,
                    cpu_milli_secs: much[0],
                    memory_mib_secs: much[1],
                    disk_mib_secs: much[2],
                    tx_bytes: much[3],
                    requests: much[4],
                    ..UsageDay::nothing(&thing, kind, &thing, at, at + Duration::from_secs(60))
                };
                let stores = stores.clone();
                counted.push(tokio::spawn(async move { stores.ledger().add(row).await }));
            }
            for one in counted {
                one.await.unwrap().unwrap();
            }
        }

        // Closed by three at once, until there is nothing left to close.
        let over = after(month) + Duration::from_secs(3 * 3600);
        let ahead = (over - stores.now()).num_seconds().unsigned_abs();
        clock.advance(Duration::from_secs(ahead));
        loop {
            let closers = (0..3).map(|_| {
                let books = books.clone();
                tokio::spawn(async move { books.close(day(month, 1), by()).await })
            });
            let closers: Vec<_> = closers.collect();
            let before = numbers.len();
            for closer in closers {
                numbers.extend(closer.await.unwrap().unwrap());
            }
            if numbers.len() == before {
                break;
            }
        }
        let invoices = books.invoices(Some(day(month, 1))).await.unwrap();
        let once: BTreeSet<_> = invoices.iter().map(|(of, _)| *of).collect();
        assert_eq!(once.len(), invoices.len(), "seed {seed}: billed twice");
        for (of, page) in &mut pages {
            let invoice = invoices.iter().find(|(whose, _)| whose == of);
            let owes = page.owes(month, &prices, cents.into(), tax.into());
            let billed = invoice.map_or(0, |(_, one)| one.bill.amounts.total);
            assert_eq!(
                i128::from(billed),
                owes,
                "seed {seed}, {month}/{}: {invoice:?}",
                day(month, 1).year()
            );
            let credits = stores.billing().credits(*of).await.unwrap();
            for (id, left, _) in &page.credits {
                let found = credits.iter().find(|credit| credit.id == *id).unwrap();
                assert_eq!(i128::from(found.left), *left, "seed {seed}: a credit");
            }
        }
        let found = books.reconcile(day(month, 1), |_| true).await.unwrap();
        let moved: Vec<_> = found.gaps.iter().filter(|g| g.what == "invoice").collect();
        assert!(moved.is_empty(), "seed {seed}: {moved:?}");
    }
    // One after the other in the year they are made in, none left out.
    let mut all: Vec<String> = Vec::new();
    for (_, one) in books.invoices(None).await.unwrap() {
        all.push(one.number.unwrap());
    }
    all.sort();
    numbers.sort();
    assert_eq!(all, numbers, "seed {seed}");
    let mut last: BTreeMap<String, usize> = BTreeMap::new();
    for number in &numbers {
        let (year, n) = number.split_once('-').unwrap();
        let last = last.entry(year.to_owned()).or_default();
        *last += 1;
        assert_eq!(n.parse(), Ok(*last), "seed {seed}: {numbers:?}");
    }
    assert!(numbers.len() > 20, "seed {seed}: {}", numbers.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_year_is_billed_as_an_accountant_would() {
    for seed in 0..3 {
        year(seed, "EUR", UNIT / 100).await;
    }
    year(3, "JPY", UNIT).await;
    year(4, "KWD", UNIT / 1000).await;
}
