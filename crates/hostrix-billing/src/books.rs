//! What each organisation pays, month by month: worked out while a month
//! is under way, written for good once it is closed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::{Filter, Resource, ResourceStore as _};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::prelude::*;
use hostrix_contracts::usage::{Cost, Costing, Quantities, Spent};
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{
    BillingSettings, BudgetRecord, CreditRecord, DiscountRecord, InvoiceRecord, SubscriptionRecord,
    UsageDay,
};
use hostrix_database::stores::Stores;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::meter::{COUNTED, day_of, name_of, taken};
use crate::price::{
    Amounts, Bill, Costs, Forecast, PlanOf, Seller, Tariff, Terms, forecast, lines, month_of,
    months_after, on, said, total,
};

/// How long after its end a month may be closed: what was used last is
/// counted by then.
const SETTLED: chrono::Duration = chrono::Duration::hours(2);

/// How long after its end it is closed by itself.
const BY_ITSELF: chrono::Duration = chrono::Duration::hours(24);

/// How often the budgets are looked at.
const LOOK: chrono::Duration = chrono::Duration::hours(1);

/// How many months back the credits are kept for those not closed yet.
const OPEN: u32 = 36;

/// How far it is told that a budget is spent, of a hundred.
const TOLD: [i64; 2] = [80, 100];

/// The bill of a month, closed or not.
#[derive(Debug, Clone, Serialize)]
pub struct Billed {
    /// The bill.
    #[serde(flatten)]
    pub bill: Bill,
    /// The number of its invoice; none: it is not closed.
    pub number: Option<String>,
    /// When it was closed.
    pub issued_at: Option<DateTime<Utc>>,
    /// Where it is going, while it is under way.
    pub forecast: Option<Forecast>,
}

/// One month of an organisation, among others.
#[derive(Debug, Clone, Serialize)]
pub struct Month {
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// The currency.
    pub currency: String,
    /// What it comes to.
    #[serde(flatten)]
    pub amounts: Amounts,
    /// The number of its invoice; none: it is not closed.
    pub number: Option<String>,
}

impl From<Billed> for Month {
    fn from(one: Billed) -> Self {
        Self {
            month: one.bill.month,
            currency: one.bill.currency,
            amounts: one.bill.amounts,
            number: one.number,
        }
    }
}

/// An invoice, among others.
#[derive(Debug, Clone, Serialize)]
pub struct Issued {
    /// Its number.
    pub number: String,
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// The organisation, by its name then.
    pub organization: String,
    /// Which one it is, renamed or gone since.
    pub organization_id: OrganizationId,
    /// The currency.
    pub currency: String,
    /// What there is to pay.
    pub total: i64,
    /// When it was made.
    pub issued_at: DateTime<Utc>,
}

impl Issued {
    /// The invoice `of` got.
    pub fn new(of: OrganizationId, one: Billed) -> Self {
        Self {
            number: one.number.unwrap_or_default(),
            month: one.bill.month,
            organization: one.bill.organization,
            organization_id: of,
            currency: one.bill.currency,
            total: one.bill.amounts.total,
            issued_at: one.issued_at.unwrap_or_default(),
        }
    }
}

/// Where something that is billed is.
#[derive(Debug, Clone, Copy)]
pub struct Spot<'a> {
    /// Whose it is; none: the installation.
    pub organization: Option<OrganizationId>,
    /// In which project.
    pub project: Option<ProjectId>,
    /// What it is.
    pub kind: &'a str,
    /// Which one.
    pub resource: &'a str,
}

impl<'a> Spot<'a> {
    /// Where `row` was counted.
    pub fn of(row: &'a UsageDay) -> Self {
        Self {
            organization: row.organization,
            project: row.project,
            kind: &row.kind,
            resource: &row.resource,
        }
    }
}

/// Something that does not add up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gap {
    /// What was compared: `invoice`, `measure`, `twice` or `unseen`.
    pub what: &'static str,
    /// Of which thing, by its identifier; for an invoice, its number.
    pub of: String,
    /// Its name.
    pub name: String,
    /// What it should be.
    pub expected: i64,
    /// What it is.
    pub found: i64,
}

/// What came out of comparing the counts of a month with one another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reconciled {
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// How many comparisons were made.
    pub compared: usize,
    /// Those that do not add up.
    pub gaps: Vec<Gap>,
}

/// Who bills, when nobody said.
pub fn unsaid(now: DateTime<Utc>) -> BillingSettings {
    BillingSettings {
        id: 1,
        currency: "EUR".to_owned(),
        seller: String::new(),
        address: String::new(),
        tax_number: String::new(),
        tax_bps: 0,
        terms: String::new(),
        automatic: false,
        updated_at: now,
    }
}

fn named(month: DateTime<Utc>) -> String {
    month.format("%Y-%m").to_string()
}

/// Every day of the month that starts at `month`.
fn days(month: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let end = months_after(month, 1);
    let next = |day: &DateTime<Utc>| Some(*day + chrono::Duration::days(1));
    std::iter::successors(Some(month), next)
        .take_while(|day| *day < end)
        .collect()
}

/// The bills. A clone is the same.
#[derive(Clone)]
pub struct Books {
    stores: Stores,
    events: Arc<dyn EventSink>,
    looked: Arc<Mutex<Option<DateTime<Utc>>>>,
}

impl std::fmt::Debug for Books {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Books").finish_non_exhaustive()
    }
}

/// What a month is worked out from.
struct Known {
    settings: BillingSettings,
    tariffs: Vec<Tariff>,
}

/// Who a month is worked out for.
struct Whose {
    name: String,
    since: DateTime<Utc>,
    subscriptions: Vec<SubscriptionRecord>,
    discounts: Vec<DiscountRecord>,
    /// What is left of its credits, the first to end first.
    credits: Vec<CreditRecord>,
}

impl Whose {
    fn terms(&self, month: DateTime<Utc>, settings: &BillingSettings) -> Terms {
        let on = |since: DateTime<Utc>, until: Option<DateTime<Utc>>| {
            since <= month && until.is_none_or(|until| until > month)
        };
        let plan = self.subscriptions.iter().find(|s| on(s.since, s.until));
        let discount = self.discounts.iter().find(|d| on(d.since, d.until));
        let credits = self.credits.iter().filter(|c| pays(c, month));
        Terms {
            currency: settings.currency.clone(),
            plan: plan.map(|plan| PlanOf {
                name: plan.plan.clone(),
                monthly: plan.monthly,
                included: plan.included,
            }),
            discount_percent: discount.map_or(0, |discount| discount.percent),
            credits: credits.fold(0, |sum, c| sum.saturating_add(c.left)),
            tax_bps: settings.tax_bps,
        }
    }

    /// Takes `amount` off the credits, for `month`: how much of each.
    fn pay(&mut self, mut amount: i64, month: DateTime<Utc>) -> Vec<(i64, i64)> {
        let mut taken = Vec::new();
        for credit in self.credits.iter_mut().filter(|c| pays(c, month)) {
            let takes = credit.left.min(amount);
            if takes > 0 {
                taken.push((credit.id, takes));
                credit.left -= takes;
                amount -= takes;
            }
        }
        taken
    }
}

/// Whether `credit` may pay the month `month`.
fn pays(credit: &CreditRecord, month: DateTime<Utc>) -> bool {
    credit.left > 0 && credit.expires.is_none_or(|end| end > month)
}

/// A month that is not closed.
struct Open {
    month: DateTime<Utc>,
    bill: Bill,
    terms: Terms,
    rows: Vec<UsageDay>,
    /// What it takes of each credit.
    credits: Vec<(i64, i64)>,
    since: DateTime<Utc>,
}

impl Books {
    /// Works out what `stores` counted, and tells `events` of the budgets.
    pub fn new(stores: Stores, events: Arc<dyn EventSink>) -> Self {
        Self {
            stores,
            events,
            looked: Arc::default(),
        }
    }

    /// Who bills, and in what.
    pub async fn settings(&self) -> HostrixResult<BillingSettings> {
        let said = self.stores.billing().settings().await?;
        Ok(said.unwrap_or_else(|| unsaid(self.stores.now())))
    }

    /// The prices, the first to apply first.
    pub async fn tariffs(&self) -> HostrixResult<Vec<Tariff>> {
        let all = self.stores.billing().tariffs().await?.into_iter();
        all.map(|one| {
            let prices = serde_json::from_str(&one.prices)
                .map_err(|e| HostrixError::other(format!("the tariff {}: {e}", one.id)))?;
            Ok(Tariff {
                id: one.id,
                since: one.since,
                prices,
            })
        })
        .collect()
    }

    async fn known(&self) -> HostrixResult<Known> {
        Ok(Known {
            settings: self.settings().await?,
            tariffs: self.tariffs().await?,
        })
    }

    /// Who `of` is, or was.
    async fn whose(&self, of: OrganizationId) -> HostrixResult<Whose> {
        let store = self.stores.billing();
        let (name, since) = match self.stores.organizations().get(of).await {
            Ok(organization) => (organization.name, organization.created_at),
            // It is gone: what it used is not.
            Err(HostrixError::NotFound { .. }) => {
                let gone = store.gone().await?.into_iter().find(|one| one.id == of);
                gone.map_or_else(
                    || (of.to_string(), DateTime::UNIX_EPOCH),
                    |gone| (gone.name, gone.created_at),
                )
            }
            Err(error) => return Err(error),
        };
        let mut credits = store.credits(of).await?;
        credits.retain(|one| one.left > 0);
        credits.sort_by_key(|one| (one.expires.is_none(), one.expires, one.id));
        Ok(Whose {
            name,
            since,
            subscriptions: store.subscriptions(Some(of)).await?,
            discounts: store.discounts(of).await?,
            credits,
        })
    }

    /// The months of `of` from `first` to `last` that are not closed, the
    /// oldest first. The credits go to the oldest months that are not
    /// closed, those before `first` included: none pays twice.
    async fn open(
        &self,
        of: OrganizationId,
        (first, last): (DateTime<Utc>, DateTime<Utc>),
        known: &Known,
    ) -> HostrixResult<Vec<Open>> {
        let closed = self.stores.billing().invoices(Some(of)).await?;
        let closed: BTreeSet<DateTime<Utc>> = closed.iter().map(|one| one.month).collect();
        let mut whose = self.whose(of).await?;
        let mut month = first;
        if !whose.credits.is_empty() {
            let back = first.checked_sub_months(chrono::Months::new(OPEN));
            month = first.min(month_of(whose.since).max(back.unwrap_or(first)));
        }
        let mut all = Vec::new();
        while month <= last {
            if !closed.contains(&month) {
                let rows = self.stores.ledger().of(days(month), Some(of)).await?;
                let terms = whose.terms(month, &known.settings);
                let bill = worked_out(&whose.name, month, known, &terms, &rows);
                let credits = whose.pay(bill.amounts.credit, month);
                if month >= first {
                    all.push(Open {
                        month,
                        bill,
                        terms,
                        rows,
                        credits,
                        since: whose.since,
                    });
                }
            }
            month = months_after(month, 1);
        }
        Ok(all)
    }

    /// `open`, with where it is going when it is under way.
    async fn shown(&self, open: Open, known: &Known) -> HostrixResult<Billed> {
        let now = self.stores.now();
        let mut going = None;
        if month_of(now) == open.month
            && let Some(first) = self.stores.ledger().first().await?
        {
            // Neither the day it was made nor the first one counted here is
            // whole.
            let started = open.since.max(first);
            let whole = if started < open.month {
                open.month
            } else {
                day_of(started) + chrono::Duration::days(1)
            };
            going = forecast(&open.rows, &known.tariffs, &open.terms, whole, now);
        }
        Ok(Billed {
            bill: open.bill,
            number: None,
            issued_at: None,
            forecast: going,
        })
    }

    /// The month `month` of `of`: as it was closed, or as it is now.
    pub async fn bill(&self, of: OrganizationId, month: DateTime<Utc>) -> HostrixResult<Billed> {
        let known = self.known().await?;
        // One that is closed meanwhile is in one or the other.
        let open = self.open(of, (month, month), &known).await?;
        if let Some(open) = open.into_iter().next() {
            return self.shown(open, &known).await;
        }
        let closed = self.stores.billing().invoices_of(month).await?;
        let closed = closed.into_iter().find(|one| one.organization == of);
        read(closed.ok_or_else(|| HostrixError::not_found("invoice", named(month)))?)
    }

    /// The last `count` months of `of`, the newest first; those before
    /// anything was used are left out.
    pub async fn months(&self, of: OrganizationId, count: u32) -> HostrixResult<Vec<Billed>> {
        let last = month_of(self.stores.now());
        let back = chrono::Months::new(count.saturating_sub(1));
        let first = last.checked_sub_months(back).unwrap_or(last);
        let known = self.known().await?;
        let mut all = BTreeMap::new();
        for open in self.open(of, (first, last), &known).await? {
            all.insert(open.month, self.shown(open, &known).await?);
        }
        for invoice in self.stores.billing().invoices(Some(of)).await? {
            if (first..=last).contains(&invoice.month) {
                all.insert(invoice.month, read(invoice)?);
            }
        }
        let nothing = |one: &Billed| {
            one.bill.lines.is_empty()
                && one.number.is_none()
                && one.bill.amounts == Amounts::default()
        };
        let all = all.into_values().skip_while(nothing);
        let mut all: Vec<Billed> = all.collect();
        all.reverse();
        Ok(all)
    }

    /// The invoices of `month`, or all of them, the newest first, and whose
    /// each is.
    pub async fn invoices(
        &self,
        month: Option<DateTime<Utc>>,
    ) -> HostrixResult<Vec<(OrganizationId, Billed)>> {
        let store = self.stores.billing();
        let mut all = store.invoices(None).await?;
        all.retain(|one| month.is_none_or(|month| one.month == month));
        let read = |one: InvoiceRecord| Ok((one.organization, read(one)?));
        all.into_iter().map(read).collect()
    }

    /// The invoice `number`, of `of` when it is said, and whose it is.
    pub async fn invoice(
        &self,
        of: Option<OrganizationId>,
        number: &str,
    ) -> HostrixResult<(OrganizationId, Billed)> {
        let all = self.stores.billing().invoices(of).await?;
        let found = all.into_iter().find(|one| one.number == number);
        let found = found.ok_or_else(|| HostrixError::not_found("invoice", number))?;
        Ok((found.organization, read(found)?))
    }

    /// Closes `month` for every organisation that used or subscribed to
    /// something: the numbers of the invoices made now, each written in the
    /// audit log as made by `by`.
    pub async fn close(&self, month: DateTime<Utc>, by: Actor) -> HostrixResult<Vec<String>> {
        if self.stores.now() < months_after(month, 1) + SETTLED {
            return Err(HostrixError::Conflict(format!(
                "{} is not over, or what was used last is still being counted: two hours after \
                 its end",
                named(month)
            )));
        }
        let known = self.known().await?;
        let store = self.stores.billing();
        let rows = self.stores.ledger().of(days(month), None).await?;
        let mut all: BTreeSet<OrganizationId> =
            rows.iter().filter_map(|r| r.organization).collect();
        all.extend(
            self.stores
                .organizations()
                .list()
                .await?
                .iter()
                .map(|o| o.id),
        );
        let gone = store.gone().await?.into_iter();
        all.extend(gone.filter(|one| one.gone_at >= month).map(|one| one.id));
        let mut made = Vec::new();
        for organization in all {
            let open = self.open(organization, (month, month), &known).await?;
            let Some(Open { bill, credits, .. }) = open.into_iter().next() else {
                continue;
            };
            if bill.amounts.usage == 0 && bill.amounts.subscription == 0 {
                continue;
            }
            let text = serde_json::to_string(&bill)
                .map_err(|e| HostrixError::other(format!("a bill: {e}")))?;
            // Closed at the same time by another, or a credit went: again
            // the next time.
            let Some(invoice) = store.close(organization, month, &text, &credits).await? else {
                continue;
            };
            let entry = NewEntry::new(by.clone(), "billing.invoice")
                .target(&bill.organization)
                .details(serde_json::json!({
                    "invoice": invoice.number,
                    "month": bill.month,
                    "currency": bill.currency,
                    "total": bill.amounts.total,
                    "credit": bill.amounts.credit,
                }));
            if let Err(error) = self.stores.audit().record(entry).await {
                tracing::error!(%error, invoice = invoice.number, "an invoice is not in the audit log");
            }
            made.push(invoice.number);
        }
        Ok(made)
    }

    /// What is done by itself, once an hour at most: the budgets are looked
    /// at, and last month closed when it is said to be.
    pub async fn look(&self) -> HostrixResult<()> {
        let now = self.stores.now();
        let mut looked = self.looked.lock().await;
        if looked.is_some_and(|before| now >= before && now - before < LOOK) {
            return Ok(());
        }
        let month = month_of(now);
        if self.settings().await?.automatic && now >= month + BY_ITSELF {
            let last = month_of(month - chrono::Duration::days(1));
            match self.close(last, Actor::System("billing".into())).await {
                Ok(made) if made.is_empty() => {}
                Ok(made) => {
                    let (month, invoices) = (named(last), made.len());
                    tracing::info!(month, invoices, "a month is closed");
                }
                // The budgets are looked at all the same.
                Err(error) => {
                    tracing::warn!(%error, month = named(last), "a month was not closed");
                }
            }
        }
        for budget in self.stores.billing().budgets().await? {
            let of = budget.organization;
            if let Err(error) = self.compare(budget, month).await {
                tracing::warn!(%error, organization = %of, "a budget was not looked at");
            }
        }
        *looked = Some(now);
        Ok(())
    }

    /// Tells of a budget that is spent, or is going to be: once each a
    /// month.
    async fn compare(&self, budget: BudgetRecord, month: DateTime<Utc>) -> HostrixResult<()> {
        let of = budget.organization;
        match self.stores.organizations().get(of).await {
            Err(HostrixError::NotFound { .. }) => {
                return self.stores.billing().remove_budget(of).await;
            }
            other => drop(other?),
        }
        let billed = self.bill(of, month).await?;
        let mut told = budget.clone();
        if told.month != Some(month) {
            (told.month, told.told, told.foretold) = (Some(month), 0, false);
        }
        let (bill, spent) = (&billed.bill, billed.bill.amounts.total);
        let money = |amount| format!("{} {}", said(amount, &bill.currency), bill.currency);
        let far = i128::from(spent) * 100 / i128::from(budget.amount.max(1));
        let reached = TOLD.into_iter().rfind(|step| far >= i128::from(*step));
        let whose = format!(
            "the budget of {} for {} ({})",
            bill.organization,
            bill.month,
            money(budget.amount)
        );
        if let Some(step) = reached.filter(|step| *step > told.told) {
            told.told = step;
            // It is over: that it would be needs no telling.
            told.foretold |= step == 100;
            self.tell(of, format!("{whose} is {far} % spent: {}", money(spent)));
        }
        if let Some(forecast) = billed.forecast
            && forecast.total > budget.amount
            && !told.foretold
        {
            told.foretold = true;
            let would = money(forecast.total);
            self.tell(of, format!("{whose} would be passed by its end: {would}"));
        }
        if told != budget {
            self.stores.billing().told(told).await?;
        }
        Ok(())
    }

    fn tell(&self, organization: OrganizationId, message: String) {
        let kind = EventKind::BudgetAlert {
            organization,
            message,
        };
        let clock = self.stores.clock();
        self.events.publish(Event::new(clock.as_ref(), None, kind));
    }

    /// Compares what was counted in `month` with what else is known of it:
    /// the invoices with what is counted now, the applications with their
    /// hours of use, each thing with the time there was. Nothing is said of
    /// what `seen` keeps.
    pub async fn reconcile(
        &self,
        month: DateTime<Utc>,
        seen: impl Fn(Spot<'_>) -> bool + Send + Sync,
    ) -> HostrixResult<Reconciled> {
        let now = self.stores.now();
        let end = months_after(month, 1).min(now);
        let known = self.known().await?;
        let mut rows = self.stores.ledger().of(days(month), None).await?;
        // Of what is kept in part, all is: the rest would not add up.
        let kept = rows.iter().filter(|row| !seen(Spot::of(row)));
        let (mut resources, mut organizations) = (BTreeSet::new(), BTreeSet::new());
        for row in kept {
            resources.insert(row.resource.clone());
            organizations.extend(row.organization);
        }
        let (mut compared, mut gaps) = (0, Vec::new());
        for invoice in self.stores.billing().invoices_of(month).await? {
            let its = invoice.organization;
            let number = invoice.number.clone();
            let bill = read(invoice)?.bill;
            let spot = |project, kind, resource| Spot {
                organization: Some(its),
                project,
                kind,
                resource,
            };
            let mut lines_of = bill.lines.iter();
            if organizations.contains(&its)
                || !seen(spot(None, "", ""))
                || !lines_of.all(|l| seen(spot(l.project, &l.kind, &l.resource)))
            {
                continue;
            }
            let of: Vec<UsageDay> = rows
                .iter()
                .filter(|r| r.organization == Some(its))
                .cloned()
                .collect();
            let terms = Terms {
                currency: bill.currency.clone(),
                ..Terms::default()
            };
            let usage = Amounts::of(total(&lines(&of, &known.tariffs).0), &terms).usage;
            compared += 1;
            if usage != bill.amounts.usage {
                gaps.push(Gap {
                    what: "invoice",
                    of: number,
                    name: bill.organization,
                    expected: usage,
                    found: bill.amounts.usage,
                });
            }
        }
        rows.retain(|row| !resources.contains(&row.resource));
        // What each took, whoever had it.
        let mut each: BTreeMap<&str, (&UsageDay, i64)> = BTreeMap::new();
        for row in &rows {
            let one = each.entry(&row.resource).or_insert((row, 0));
            one.1 += row.counted_secs;
        }
        let there = self.stores.resources().list(&Filter::default()).await?;
        let there: BTreeMap<String, Resource> = there
            .into_iter()
            .filter(|r| COUNTED.contains(&r.kind()))
            .map(|r| (r.id.to_string(), r))
            .collect();
        // Before the first day anything was counted, nothing was missed.
        let counting = self.stores.ledger().first().await?;
        let counting = match counting {
            Some(first) if first < month => month,
            Some(first) => first + chrono::Duration::days(1),
            None => end,
        };
        // How long it should have been seen, when that is not as long as it
        // was: an hour or two, and one part in a hundred, are let go.
        let unseen = |made: DateTime<Utc>, secs: i64| {
            let expected = (end - counting.max(made)).num_seconds();
            let missing = expected - secs;
            (missing > 3600 * 2 && missing > expected / 100).then_some(expected)
        };
        for (id, one) in &there {
            let spot = Spot {
                organization: one.organization,
                project: None,
                kind: name_of(one.kind()),
                resource: id,
            };
            if each.contains_key(id.as_str()) || resources.contains(id) || !seen(spot) {
                continue;
            }
            compared += 1;
            if let Some(expected) = unseen(one.audit.created_at, 0) {
                gaps.push(Gap {
                    what: "unseen",
                    of: id.clone(),
                    name: one.name.clone(),
                    expected,
                    found: 0,
                });
            }
        }
        for (id, (row, secs)) in each {
            let mut gap = |what, expected, found| {
                gaps.push(Gap {
                    what,
                    of: id.to_owned(),
                    name: row.name.clone(),
                    expected,
                    found,
                });
            };
            // No longer than there was, but for what a look may be late.
            let most = (end - month).num_seconds();
            compared += 1;
            if secs > most + 900 {
                gap("twice", most, secs);
            }
            if row.kind == "application" {
                let Ok(app) = id.parse::<AppId>() else {
                    continue;
                };
                let hours = self.stores.usage().of(app, month, end).await?;
                // Only the days both know: the hours of use are not kept as
                // long, and the first day left of them may be cut.
                let mut by_day: BTreeMap<DateTime<Utc>, (i64, i64)> = BTreeMap::new();
                for hour in &hours {
                    let day = by_day.entry(day_of(hour.hour)).or_default();
                    day.0 = day.0.saturating_add(hour.samples);
                    day.1 = day.1.saturating_add(hour.cpu_milli_sum);
                }
                if by_day.len() > 1 && hours.first().is_some_and(|h| h.hour != day_of(h.hour)) {
                    by_day.pop_first();
                }
                let (mut expected, mut found) = (0i64, 0i64);
                for row in rows.iter().filter(|row| row.resource == id) {
                    let Some((samples, sum)) = by_day.get(&row.day) else {
                        continue;
                    };
                    // What was measured on average, for as long as it was;
                    // in thousandths of a percent.
                    let took = i128::from(*sum) * i128::from(row.counted_secs)
                        / i128::from(100 * (*samples).max(1));
                    expected = expected.saturating_add(i64::try_from(took).unwrap_or(i64::MAX));
                    found = found.saturating_add(row.cpu_milli_secs);
                }
                if by_day.is_empty() {
                    continue;
                }
                compared += 1;
                let apart = expected.abs_diff(found);
                // A tenth, and a core for an hour.
                if apart > expected.unsigned_abs() / 10 && apart > 3_600_000 {
                    gap("measure", expected, found);
                }
            } else if let Some(one) = there.get(id) {
                compared += 1;
                if let Some(expected) = unseen(one.audit.created_at, secs) {
                    gap("unseen", expected, secs);
                }
            }
        }
        Ok(Reconciled {
            month: named(month),
            compared,
            gaps,
        })
    }
}

#[async_trait::async_trait]
impl Costing for Books {
    async fn price(&self, kind: &str, much: Quantities) -> HostrixResult<Option<Cost>> {
        let tariffs = self.tariffs().await?;
        let Some(tariff) = on(&tariffs, self.stores.now()) else {
            return Ok(None);
        };
        Ok(Some(Cost {
            amount: Costs::of(much, tariff.prices.of(kind)).sum(),
            currency: self.settings().await?.currency,
        }))
    }

    async fn spent(&self, from: DateTime<Utc>) -> HostrixResult<Vec<Spent>> {
        let known = self.known().await?;
        let (mut days, now) = (vec![day_of(from)], self.stores.now());
        while let Some(last) = days.last().copied().filter(|last| *last < day_of(now)) {
            days.push(last + chrono::Duration::days(1));
        }
        let rows = self.stores.ledger().of(days, None).await?;
        let rows = rows.into_iter().filter_map(|row| {
            let costs = Costs::of(
                taken(&row),
                on(&known.tariffs, row.day)?.prices.of(&row.kind),
            );
            Some(Spent {
                resource: row.resource,
                kind: row.kind,
                name: row.name,
                organization: row.organization,
                project: row.project,
                day: row.day,
                parts: vec![
                    ("cpu", costs.cpu),
                    ("memory", costs.memory),
                    ("disk", costs.disk),
                    ("traffic", costs.traffic),
                    ("requests", costs.requests),
                ],
                currency: known.settings.currency.clone(),
            })
        });
        Ok(rows.collect())
    }
}

fn read(invoice: InvoiceRecord) -> HostrixResult<Billed> {
    let bill = serde_json::from_str(&invoice.bill)
        .map_err(|e| HostrixError::other(format!("the invoice {}: {e}", invoice.number)))?;
    Ok(Billed {
        bill,
        number: Some(invoice.number),
        issued_at: Some(invoice.issued_at),
        forecast: None,
    })
}

/// The bill of `month`, from what was counted in it and what applies to it.
fn worked_out(
    organization: &str,
    month: DateTime<Utc>,
    known: &Known,
    terms: &Terms,
    rows: &[UsageDay],
) -> Bill {
    let (lines, priced) = lines(rows, &known.tariffs);
    let by = &known.settings;
    Bill {
        seller: Seller {
            name: by.seller.clone(),
            address: by.address.clone(),
            tax_number: by.tax_number.clone(),
            terms: by.terms.clone(),
        },
        month: named(month),
        organization: organization.to_owned(),
        currency: terms.currency.clone(),
        priced,
        plan: terms.plan.clone(),
        discount_percent: terms.discount_percent,
        tax_bps: terms.tax_bps,
        amounts: Amounts::of(total(&lines), terms),
        lines,
    }
}
