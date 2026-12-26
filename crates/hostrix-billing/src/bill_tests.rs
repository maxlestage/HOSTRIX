#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone as _, Utc};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_database::audit::{Actor, AuditQuery};
use hostrix_database::models::{
    AppUsage, BillingSettings, BudgetRecord, CreditRecord, DiscountRecord, PlanRecord,
    TariffRecord, UsageDay,
};
use hostrix_database::stores::{NewApp, Stores};
use hostrix_database::{Database, DatabaseOptions};

use crate::books::{Books, unsaid};
use crate::price::{Amounts, PlanOf, Prices, Rates, Tariff, Terms, UNIT, lines, said, total};
use crate::{export, price};

const HOUR: i64 = 3600;

#[derive(Debug, Default)]
struct Heard(Mutex<Vec<String>>);

impl EventSink for Heard {
    fn publish(&self, event: Event) {
        if let EventKind::BudgetAlert { message, .. } = event.kind {
            self.0.lock().unwrap().push(message);
        }
    }
}

struct Place {
    _dir: tempfile::TempDir,
    clock: ManualClock,
    stores: Stores,
    books: Books,
    heard: Arc<Heard>,
    acme: OrganizationId,
}

fn by() -> Actor {
    Actor::System("test".into())
}

fn day(month: u32, day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, month, day, 0, 0, 0).unwrap()
}

/// A core costs a unit an hour, and nothing else costs anything.
fn prices(cpu_hour: i64) -> Prices {
    Prices {
        rates: Rates {
            cpu_hour,
            ..Rates::default()
        },
        kinds: BTreeMap::new(),
    }
}

async fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    hostrix_database::migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::at(day(1, 1));
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let heard = Arc::new(Heard::default());
    let books = Books::new(stores.clone(), heard.clone());
    let acme = stores.organizations().create("acme", "", None).await;
    let acme = acme.unwrap().id;
    Place {
        _dir: dir,
        clock,
        stores,
        books,
        heard,
        acme,
    }
}

fn used(of: Option<OrganizationId>, name: &str, day: DateTime<Utc>, hours: i64) -> UsageDay {
    UsageDay {
        organization: of,
        cpu_milli_secs: hours * 1000 * HOUR,
        counted_secs: HOUR,
        ..UsageDay::nothing(name, "machine", name, day, day + chrono::Duration::hours(1))
    }
}

impl Place {
    fn goes_to(&self, at: DateTime<Utc>) {
        let ahead = (at - self.stores.now()).num_seconds();
        self.clock
            .advance(Duration::from_secs(ahead.unsigned_abs()));
    }

    async fn costs(&self, since: DateTime<Utc>, prices: &Prices) {
        let tariff = TariffRecord {
            id: 0,
            since,
            prices: serde_json::to_string(prices).unwrap(),
            set_by: None,
            created_at: since,
        };
        self.stores.billing().add_tariff(tariff).await.unwrap();
    }

    async fn uses(&self, name: &str, day: DateTime<Utc>, hours: i64) {
        let row = used(Some(self.acme), name, day, hours);
        self.stores.ledger().add(row).await.unwrap();
    }

    async fn credit(&self, amount: i64, expires: Option<DateTime<Utc>>) -> i64 {
        let credit = CreditRecord {
            id: 0,
            organization: self.acme,
            amount,
            left: amount,
            reason: "sorry".into(),
            expires,
            given_by: None,
            created_at: self.stores.now(),
        };
        let given = self.stores.billing().give_credit(credit).await;
        given.unwrap().id
    }

    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.0.lock().unwrap())
    }
}

#[test]
fn each_measure_has_its_price_and_a_kind_may_have_its_own() {
    let rates = Rates {
        cpu_hour: 20_000,
        memory_gib_hour: 5_000,
        disk_gib_month: 100_000,
        traffic_gib: 10_000,
        million_requests: 300_000,
    };
    let own = Rates {
        cpu_hour: 40_000,
        ..Rates::default()
    };
    let tariffs = [Tariff {
        id: 1,
        since: day(1, 1),
        prices: Prices {
            rates,
            kinds: [("database".to_owned(), own)].into(),
        },
    }];
    let row = UsageDay {
        cpu_milli_secs: 500 * 24 * HOUR,
        memory_mib_secs: 2048 * 24 * HOUR,
        disk_mib_secs: 10 * 1024 * price::HOURS * HOUR,
        rx_bytes: 1 << 40,
        tx_bytes: 3 << 30,
        requests: 500_000,
        ..used(None, "web", day(1, 2), 0)
    };
    let database = UsageDay {
        kind: "database".into(),
        resource: "main".into(),
        ..row.clone()
    };
    let (lines, priced) = lines(&[row, database], &tariffs);
    assert!(priced);
    let web = &lines[0];
    assert_eq!(web.name, "web");
    // What comes in costs nothing.
    let c = web.costs;
    assert_eq!(
        (c.cpu, c.memory, c.disk, c.traffic, c.requests),
        (240_000, 240_000, 1_000_000, 30_000, 150_000)
    );
    assert_eq!(web.amount, 1_660_000);
    assert_eq!(lines[1].amount, 480_000);
}

#[test]
fn prices_change_from_a_day_on_and_crumbs_are_not_lost() {
    let tariff = |id, since, cpu_hour| Tariff {
        id,
        since,
        prices: prices(cpu_hour),
    };
    let tariffs = [tariff(1, day(1, 2), UNIT), tariff(2, day(1, 4), 3 * UNIT)];
    let rows: Vec<UsageDay> = (1..=4).map(|d| used(None, "web", day(1, d), 1)).collect();
    // The first day: before any price.
    assert_eq!(total(&lines(&rows, &tariffs).0), 5 * UNIT);
    assert!(!lines(&rows[..1], &tariffs).1);

    // A millionth of a unit an hour, an hour at a time split in thirty days.
    let crumbs: Vec<UsageDay> = (2..=31)
        .map(|d| UsageDay {
            cpu_milli_secs: 1000 * HOUR / 30,
            ..used(None, "web", day(1, d), 0)
        })
        .collect();
    assert_eq!(total(&lines(&crumbs, &[tariff(1, day(1, 1), 1)]).0), 1);
}

#[test]
fn a_plan_a_discount_credits_and_taxes_come_in_that_order() {
    let terms = Terms {
        currency: "EUR".into(),
        plan: Some(PlanOf {
            name: "pro".into(),
            monthly: 20 * UNIT,
            included: 25 * UNIT,
        }),
        discount_percent: 10,
        credits: 5 * UNIT,
        tax_bps: 2000,
    };
    // 40.005 rounds to 40.01: 15.01 over, 35.01 with the plan.
    let a = Amounts::of(40 * UNIT + 5_000, &terms);
    assert_eq!((a.usage, a.included), (40_010_000, 25 * UNIT));
    assert_eq!((a.discount, a.credit), (3_500_000, 5 * UNIT));
    assert_eq!((a.net, a.tax, a.total), (26_510_000, 5_300_000, 31_810_000));
    // Less than the plan comes with: the plan, and no less.
    let a = Amounts::of(UNIT, &terms);
    assert_eq!((a.included, a.net), (UNIT, 13 * UNIT));
    // Credits pay no more than there is.
    let rich = Terms {
        credits: 500 * UNIT,
        ..terms
    };
    let a = Amounts::of(UNIT, &rich);
    assert_eq!((a.credit, a.total), (18 * UNIT, 0));
    // A currency without cents.
    let yen = Terms {
        currency: "JPY".into(),
        ..Terms::default()
    };
    assert_eq!(Amounts::of(1_500_000, &yen).total, 2 * UNIT);
    assert_eq!(said(1_234_560_000, "EUR"), "1234.56");
    assert_eq!(said(-1_500_000, "EUR"), "-1.50");
    assert_eq!(said(1_500_000, "JPY"), "2");
    assert_eq!(said(1_500_000, "TND"), "1.500");
}

#[test]
fn what_makes_no_sense_is_refused() {
    let mut wrong = prices(-1);
    assert!(wrong.check().is_err());
    wrong = prices(1);
    wrong.kinds.insert("planet".into(), Rates::default());
    assert!(wrong.check().is_err());
    assert!(prices(UNIT).check().is_ok());
    for month in ["2026-13", "2026-1", "hier", "2026-11-01"] {
        assert!(price::month_said(month).is_err(), "{month}");
    }
    assert_eq!(price::month_said("2026-11").unwrap(), day(11, 1));
}

#[tokio::test]
async fn a_month_is_closed_once_and_stays_as_it_was() {
    let p = place().await;
    p.costs(day(1, 1), &prices(UNIT)).await;
    p.uses("web", day(1, 10), 7).await;
    // It ends before the other, so it goes first.
    let lasting = p.credit(4 * UNIT, None).await;
    let short = p.credit(2 * UNIT, Some(day(3, 1))).await;
    p.credit(100 * UNIT, Some(day(1, 1))).await;
    p.goes_to(day(1, 20));
    assert!(p.books.close(day(1, 1), by()).await.is_err(), "not over");

    p.goes_to(day(2, 2));
    let made = p.books.close(day(1, 1), by()).await.unwrap();
    assert_eq!(made, ["2026-00001"]);
    assert!(
        p.books.close(day(1, 1), by()).await.unwrap().is_empty(),
        "once"
    );
    let bill = p.books.bill(p.acme, day(1, 1)).await.unwrap();
    assert_eq!(bill.number.as_deref(), Some("2026-00001"));
    assert_eq!(
        (bill.bill.amounts.credit, bill.bill.amounts.total),
        (6 * UNIT, UNIT)
    );
    let credits = p.stores.billing().credits(p.acme).await.unwrap();
    let left = |id| credits.iter().find(|c| c.id == id).unwrap().left;
    assert_eq!((left(lasting), left(short)), (0, 0));

    // Counted late: the invoice does not move, and it is told.
    p.uses("web", day(1, 11), 3).await;
    let again = p.books.bill(p.acme, day(1, 1)).await.unwrap();
    assert_eq!(again.bill, bill.bill);
    let found = p.books.reconcile(day(1, 1), |_| true).await.unwrap();
    let gap = found.gaps.iter().find(|gap| gap.what == "invoice").unwrap();
    assert_eq!((gap.expected, gap.found), (10 * UNIT, 7 * UNIT));

    // The next month has the next number, and the currency stays.
    p.uses("web", day(2, 1), 1).await;
    p.goes_to(day(3, 2));
    assert_eq!(
        p.books.close(day(2, 1), by()).await.unwrap(),
        ["2026-00002"]
    );
    let dollars = BillingSettings {
        currency: "USD".into(),
        ..unsaid(p.stores.now())
    };
    p.stores
        .billing()
        .set_settings(unsaid(p.stores.now()))
        .await
        .unwrap();
    let refused = p.stores.billing().set_settings(dollars).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    let months = p.books.months(p.acme, 12).await.unwrap();
    let months: Vec<&str> = months.iter().map(|m| m.bill.month.as_str()).collect();
    assert_eq!(months, ["2026-03", "2026-02", "2026-01"]);
}

#[tokio::test]
async fn a_plan_changes_with_the_month_and_keeps_what_was_signed() {
    let p = place().await;
    let store = p.stores.billing();
    let plan = |monthly| PlanRecord {
        id: 0,
        name: "pro".into(),
        description: String::new(),
        monthly,
        included: 0,
    };
    let first = store.set_plan(plan(10 * UNIT)).await.unwrap();
    store
        .subscribe(p.acme, day(1, 1), Some(first))
        .await
        .unwrap();
    // Dearer, for who comes after.
    let second = store.set_plan(plan(30 * UNIT)).await.unwrap();
    let january = p.books.bill(p.acme, day(1, 1)).await.unwrap().bill;
    assert_eq!(january.amounts.subscription, 10 * UNIT);
    let discount = DiscountRecord {
        id: 0,
        organization: p.acme,
        percent: 50,
        reason: "a friend".into(),
        since: day(2, 1),
        until: Some(day(3, 1)),
    };
    store.set_discount(discount).await.unwrap();
    store
        .subscribe(p.acme, day(2, 1), Some(second))
        .await
        .unwrap();
    store.subscribe(p.acme, day(4, 1), None).await.unwrap();
    let mut totals = Vec::new();
    for month in 1..=4 {
        let bill = p.books.bill(p.acme, day(month, 1)).await.unwrap().bill;
        totals.push(bill.amounts.total / UNIT);
    }
    assert_eq!(totals, [10, 15, 30, 0]);
}

#[tokio::test]
async fn a_month_goes_where_its_days_say() {
    let p = place().await;
    p.costs(day(1, 1), &prices(UNIT)).await;
    p.goes_to(day(4, 1) + chrono::Duration::hours(12));
    let bill = p.books.bill(p.acme, day(4, 1)).await.unwrap();
    assert_eq!(bill.forecast, None, "nothing to go by");
    // Ten days: a unit a day, then the last at three.
    for d in 1..=10 {
        p.uses("web", day(4, d), if d == 10 { 3 } else { 1 }).await;
    }
    p.goes_to(day(4, 11) + chrono::Duration::hours(6));
    let bill = p.books.bill(p.acme, day(4, 1)).await.unwrap();
    let forecast = bill.forecast.unwrap();
    assert_eq!(forecast.days, 7);
    assert_eq!(forecast.low, (12 + 20) * UNIT);
    assert_eq!(forecast.high, (12 + 60) * UNIT);
    // Nine units in seven days, for twenty more.
    assert_eq!(forecast.total / 10_000, 1200 + 2571);
}

#[tokio::test]
async fn a_budget_is_told_of_once_a_month() {
    let p = place().await;
    p.costs(day(1, 1), &prices(UNIT)).await;
    let budget = BudgetRecord {
        organization: p.acme,
        amount: 31 * UNIT,
        month: None,
        told: 0,
        foretold: false,
    };
    p.stores.billing().set_budget(budget).await.unwrap();
    p.uses("web", day(1, 1), 1).await;
    p.goes_to(day(1, 2));
    p.books.look().await.unwrap();
    assert!(p.told().is_empty(), "a unit a day is just enough");

    p.uses("web", day(1, 2), 24).await;
    p.goes_to(day(1, 3));
    p.books.look().await.unwrap();
    let told = p.told();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told[0].contains("acme") && told[0].contains("80 % spent"),
        "{told:?}"
    );
    assert!(told[1].contains("would be passed"), "{told:?}");
    p.goes_to(day(1, 4));
    p.books.look().await.unwrap();
    assert!(p.told().is_empty(), "told once");
    p.uses("web", day(1, 4), 10).await;
    p.goes_to(day(1, 5));
    p.books.look().await.unwrap();
    assert_eq!(p.told().len(), 1);

    // Another month, another count; the one before is closed by itself.
    let settings = BillingSettings {
        automatic: true,
        ..unsaid(p.stores.now())
    };
    p.stores.billing().set_settings(settings).await.unwrap();
    p.uses("web", day(2, 1), 40).await;
    p.goes_to(day(2, 1) + chrono::Duration::hours(3));
    p.books.look().await.unwrap();
    assert_eq!(p.told().len(), 1);
    assert!(p.stores.billing().invoices(None).await.unwrap().is_empty());
    p.goes_to(day(2, 2));
    p.books.look().await.unwrap();
    assert_eq!(p.stores.billing().invoices(None).await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_invoice_is_taken_away_and_says_nothing_it_should_not() {
    let p = place().await;
    p.costs(day(1, 1), &prices(UNIT)).await;
    p.uses("=cmd|<b>x</b>", day(1, 10), 7).await;
    p.goes_to(day(2, 2));
    let seller = BillingSettings {
        seller: "Hosts & co".into(),
        address: "1 street\nTown".into(),
        ..unsaid(p.stores.now())
    };
    p.stores
        .billing()
        .set_settings(seller.clone())
        .await
        .unwrap();
    p.books.close(day(1, 1), by()).await.unwrap();
    // Who bills moves: the invoice says where it was.
    let moved = BillingSettings {
        address: "elsewhere".into(),
        ..seller
    };
    p.stores.billing().set_settings(moved).await.unwrap();
    let (of, invoice) = p.books.invoice(None, "2026-00001").await.unwrap();
    assert_eq!(of, p.acme);
    assert!(p.books.invoice(Some(p.acme), "2026-00002").await.is_err());
    let csv = export::csv(&invoice);
    assert!(
        csv.contains("line,'=cmd|<b>x</b>,machine,7.000000"),
        "{csv}"
    );
    assert!(csv.ends_with("total,,,,,,,,7.000000,EUR\n"), "{csv}");
    let markdown = export::markdown(&invoice);
    assert!(markdown.starts_with("# Invoice 2026-00001\n"), "{markdown}");
    assert!(
        markdown.contains("| **Total** | **7.00 EUR** |"),
        "{markdown}"
    );
    assert!(markdown.contains("=cmd\\|\\<b\\>"), "{markdown}");
    let page = export::page(&invoice);
    assert!(page.contains("=cmd|&lt;b&gt;x&lt;/b&gt;"), "{page}");
    assert!(page.contains("Hosts &amp; co") && page.contains("1 street<br>Town"));
    assert!(!page.contains("http"), "it asks for nothing elsewhere");
}

#[tokio::test]
async fn counts_are_compared_with_one_another() {
    let p = place().await;
    let app = p.stores.apps().create(NewApp::new("shop")).await.unwrap();
    let hour = |cpu: i64| AppUsage {
        samples: 240,
        cpu_milli_sum: 240 * cpu,
        ..AppUsage::nothing(app.id, day(1, 2))
    };
    // A core for an hour, as measured; ten, as counted.
    p.stores.usage().add(&hour(100_000)).await.unwrap();
    let id = app.id.to_string();
    let row = UsageDay {
        kind: "application".into(),
        name: "shop".into(),
        ..used(None, &id, day(1, 2), 10)
    };
    p.stores.ledger().add(row).await.unwrap();
    // More time than there was.
    let row = UsageDay {
        counted_secs: 2 * 86_400,
        ..used(None, "web", day(1, 2), 1)
    };
    p.stores.ledger().add(row).await.unwrap();
    p.goes_to(day(1, 3));
    let found = p.books.reconcile(day(1, 1), |_| true).await.unwrap();
    let gap = |what| found.gaps.iter().find(|gap| gap.what == what);
    let measure = gap("measure").unwrap();
    assert_eq!((measure.expected, measure.found), (3_600_000, 36_000_000));
    assert_eq!(gap("twice"), None, "two days there were");
    p.stores
        .ledger()
        .add(UsageDay {
            counted_secs: 86_400,
            ..used(None, "web", day(1, 1), 1)
        })
        .await
        .unwrap();
    let found = p.books.reconcile(day(1, 1), |_| true).await.unwrap();
    assert!(
        found.gaps.iter().any(|gap| gap.what == "twice"),
        "{found:?}"
    );
}

#[tokio::test]
async fn a_credit_pays_one_month_only() {
    let p = place().await;
    p.costs(day(1, 1), &prices(UNIT)).await;
    p.uses("web", day(1, 10), 60).await;
    p.uses("web", day(2, 3), 45).await;
    p.credit(50 * UNIT, None).await;
    let budget = BudgetRecord {
        organization: p.acme,
        amount: 40 * UNIT,
        month: None,
        told: 0,
        foretold: false,
    };
    p.stores.billing().set_budget(budget).await.unwrap();
    p.goes_to(day(2, 4));
    // January is not closed: the credit is for it, whichever is looked at.
    let totals = async || {
        let months = p.books.months(p.acme, 12).await.unwrap();
        let of = |one: &crate::books::Billed| one.bill.amounts.total / UNIT;
        months.iter().map(of).collect::<Vec<i64>>()
    };
    assert_eq!(totals().await, [45, 10]);
    let february = p.books.bill(p.acme, day(2, 1)).await.unwrap();
    assert_eq!(february.bill.amounts.credit, 0);
    p.books.look().await.unwrap();
    assert!(p.told()[0].contains("112 % spent"));

    p.books.close(day(1, 1), by()).await.unwrap();
    assert_eq!(totals().await, [45, 10], "closed, and nothing moved");
    let entries = p.stores.audit().list(&AuditQuery::default()).await.unwrap();
    let made = entries.iter().find(|e| e.action == "billing.invoice");
    assert!(made.unwrap().details.contains("2026-00001"));
}

#[tokio::test]
async fn an_organisation_that_is_gone_pays_its_last_month_under_its_name() {
    let p = place().await;
    p.costs(day(1, 1), &prices(UNIT)).await;
    let plan = PlanRecord {
        id: 0,
        name: "pro".into(),
        description: String::new(),
        monthly: 10 * UNIT,
        included: 0,
    };
    let store = p.stores.billing();
    store
        .subscribe(p.acme, day(1, 1), Some(plan))
        .await
        .unwrap();
    // It used nothing, and goes before the month is closed.
    p.goes_to(day(2, 1));
    p.stores.organizations().delete(p.acme).await.unwrap();
    p.goes_to(day(3, 2));
    for month in [1, 2] {
        assert_eq!(p.books.close(day(month, 1), by()).await.unwrap().len(), 1);
    }
    p.goes_to(day(4, 2));
    let after = p.books.close(day(3, 1), by()).await.unwrap();
    assert!(after.is_empty(), "its plan ended with its last month");
    let invoices = p.books.invoices(None).await.unwrap();
    for (of, one) in invoices {
        assert_eq!((of, one.bill.organization.as_str()), (p.acme, "acme"));
        assert_eq!(one.bill.amounts.total, 10 * UNIT);
    }
}

#[tokio::test]
async fn a_discount_for_a_time_leaves_the_others() {
    let p = place().await;
    let store = p.stores.billing();
    let discount = |percent, since, until| DiscountRecord {
        id: 0,
        organization: p.acme,
        percent,
        reason: String::new(),
        since,
        until,
    };
    let seen = async || {
        let all = store.discounts(p.acme).await.unwrap().into_iter();
        all.map(|d| (d.percent, d.since, d.until))
            .collect::<Vec<_>>()
    };
    let good = |percent, since| discount(percent, since, None);
    store.set_discount(good(10, day(1, 1))).await.unwrap();
    // A gesture for a month, then a pause of two.
    let gesture = discount(50, day(3, 1), Some(day(4, 1)));
    store.set_discount(gesture).await.unwrap();
    let pause = discount(0, day(6, 1), Some(day(8, 1)));
    store.set_discount(pause).await.unwrap();
    assert_eq!(
        seen().await,
        [
            (10, day(1, 1), Some(day(3, 1))),
            (50, day(3, 1), Some(day(4, 1))),
            (10, day(4, 1), Some(day(6, 1))),
            (10, day(8, 1), None),
        ]
    );
    // For good: nothing comes back.
    store.set_discount(good(5, day(2, 1))).await.unwrap();
    assert_eq!(
        seen().await,
        [(10, day(1, 1), Some(day(2, 1))), (5, day(2, 1), None)]
    );
}

#[tokio::test]
async fn only_whole_days_say_where_a_month_goes() {
    let p = place().await;
    p.costs(day(1, 1), &prices(UNIT)).await;
    // Counted here since January: February began with nothing.
    p.uses("old", day(1, 1), 1).await;
    p.uses("web", day(2, 10), 30).await;
    p.goes_to(day(2, 11));
    let bill = p.books.bill(p.acme, day(2, 1)).await.unwrap();
    let forecast = bill.forecast.unwrap();
    assert_eq!((forecast.days, forecast.low), (7, 30 * UNIT));
    assert_eq!(forecast.total / 10_000, 3000 + 7714);

    // Another starts in the evening: that day says nothing.
    p.goes_to(day(3, 10) + chrono::Duration::hours(22));
    let late = p.stores.organizations().create("late", "", None).await;
    let late = late.unwrap().id;
    let row = |at, hours| used(Some(late), "vm", at, hours);
    p.stores.ledger().add(row(day(3, 10), 2)).await.unwrap();
    p.goes_to(day(3, 11) + chrono::Duration::hours(1));
    let bill = p.books.bill(late, day(3, 1)).await.unwrap();
    assert_eq!(bill.forecast, None);
    p.stores.ledger().add(row(day(3, 11), 24)).await.unwrap();
    p.goes_to(day(3, 12));
    let bill = p.books.bill(late, day(3, 1)).await.unwrap();
    assert_eq!(bill.forecast.unwrap().total, (26 + 20 * 24) * UNIT);
}

#[tokio::test]
async fn what_was_never_seen_is_missed_and_what_is_kept_is_not_named() {
    use hostrix_contracts::cloud::{NewResource, Operation, ResourceKind, ResourceStore as _};
    let p = place().await;
    p.uses("web", day(1, 1), 1).await;
    let mut disk = NewResource::new(ResourceKind::Volume, "forgotten");
    disk.organization = Some(p.acme);
    let disk = Operation::create("make", disk);
    p.stores.resources().apply(&disk).await.unwrap();
    p.goes_to(day(2, 10));
    let all = p.books.reconcile(day(2, 1), |_| true).await.unwrap();
    assert_eq!(all.gaps.len(), 1, "{all:?}");
    let gap = &all.gaps[0];
    assert_eq!((gap.what, gap.name.as_str()), ("unseen", "forgotten"));
    assert_eq!((gap.expected, gap.found), (9 * 86_400, 0));
    let acme = Some(p.acme);
    let kept = p
        .books
        .reconcile(day(2, 1), |spot| spot.organization != acme);
    assert_eq!(kept.await.unwrap().gaps, []);
}

#[tokio::test]
async fn hours_that_are_no_longer_kept_are_not_missed() {
    let p = place().await;
    let app = p.stores.apps().create(NewApp::new("shop")).await.unwrap();
    let id = app.id.to_string();
    // A core all month, a measure every twenty seconds; the hours before
    // the tenth at noon are forgotten.
    for d in 1..=20 {
        let row = UsageDay {
            kind: "application".into(),
            counted_secs: 86_400,
            ..used(None, &id, day(1, d), 24)
        };
        p.stores.ledger().add(row).await.unwrap();
        for hour in 0..24 {
            if d > 10 || (d == 10 && hour >= 12) {
                let hour = AppUsage {
                    samples: 180,
                    cpu_milli_sum: 180 * 100_000,
                    ..AppUsage::nothing(app.id, day(1, d) + chrono::Duration::hours(hour))
                };
                p.stores.usage().add(&hour).await.unwrap();
            }
        }
    }
    p.goes_to(day(1, 21));
    let found = p.books.reconcile(day(1, 1), |_| true).await.unwrap();
    assert_eq!(found.gaps, []);
}
