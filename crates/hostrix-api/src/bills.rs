//! What the consumption costs ([`crate::billing`] says what it is).
//!
//! - `GET`, `PUT /v1/billing/settings`: who bills, in what, with which taxes;
//! - `GET`, `POST /v1/billing/tariffs`, `DELETE …/:tariff`: the prices, from
//!   a day on;
//! - `GET /v1/billing/plans`, `PUT`, `DELETE …/:plan`: what one may
//!   subscribe to;
//! - `POST /v1/billing/close`: closes a month; `GET
//!   /v1/billing/reconciliation` (`month`): compares what was counted;
//! - `GET /v1/billing/invoices` (`month`), `…/:number` (`format`): those of
//!   every organisation, the gone ones too;
//! - `GET /v1/organizations/:org/bill` (`month`), `…/bills` (`months`),
//!   `…/invoices/:number` (`format`): what an organisation pays;
//! - `GET /v1/organizations/:org/billing`, `PUT …/plan`, `…/discount`,
//!   `…/budget`, `POST …/credits`, `DELETE …/credits/:credit`: how.
//!
//! Whoever is billed reads (`view_metrics`) and sets a budget
//! (`manage_apps`); the rest takes `manage_organizations` on the whole
//! installation: a role on an organisation gives no credit to it. Amounts
//! are whole numbers, millionths of the currency.

use chrono::{DateTime, NaiveTime, Utc};
use hostrix_billing::books::{Billed, Books, Issued, Month, Reconciled, Spot};
use hostrix_billing::meter::day_of;
use hostrix_billing::price::{MOST, Prices, Tariff, month_of, month_said, months_after};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{
    BillingSettings, BudgetRecord, CreditRecord, DiscountRecord, Organization, PlanRecord,
    TariffRecord,
};
use hostrix_permissions::{Access, Permission};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body, require, require_role};
use crate::billing::seen_billed;
use crate::clusters::param;
use crate::organizations::on_org;
use crate::{ApiError, record, state};

fn query<T: serde::de::DeserializeOwned>(req: &Request) -> HostrixResult<T> {
    req.query_as()
        .map_err(|e| HostrixError::invalid(e.to_string()))
}

/// What works the bills out.
fn books(req: &Request) -> Books {
    let state = state(req);
    Books::new(state.stores.clone(), state.events.clone())
}

async fn note(
    req: &Request,
    by: UserId,
    action: &'static str,
    of: impl Into<String>,
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(by), action);
    record(req, entry.target(of).details(details)).await;
}

/// Who sets what things cost, on the whole installation, and the
/// organisation it is about.
async fn on_books(req: &Request) -> Result<(Caller, Organization), ApiError> {
    let caller = require_role(req, Permission::ManageOrganizations).await?;
    let organizations = state(req).stores.organizations();
    let organization = organizations.find(&param(req, "org")).await?;
    Ok((caller, organization))
}

/// Refuses who may not see how `organization` is billed: what they change
/// answers with it.
fn sees(caller: &Caller, organization: &Organization) -> HostrixResult<()> {
    let place = hostrix_permissions::Scope::Organization(organization.id).place();
    caller.access.check(Permission::ViewMetrics, &place)
}

/// What may be null, and must be said: left out, it is not taken for null.
fn said<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

/// Refuses a text that is empty or too long to be on an invoice.
fn text(name: &str, said: &str, most: usize) -> HostrixResult<()> {
    if said.chars().count() > most || said.chars().any(|c| c.is_control() && c != '\n') {
        return Err(HostrixError::invalid(format!(
            "{name}: {most} characters at most, and no control ones"
        )));
    }
    Ok(())
}

fn amount(name: &str, said: i64, least: i64) -> HostrixResult<()> {
    if !(least..=MOST).contains(&said) {
        return Err(HostrixError::invalid(format!(
            "{name}: from {least} to {MOST}, in millionths of the currency"
        )));
    }
    Ok(())
}

// ----- the installation ---------------------------------------------------

async fn settings(req: Request) -> Result<Json<BillingSettings>, ApiError> {
    require(&req, Permission::ViewMetrics).await?;
    Ok(Json(books(&req).settings().await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    currency: String,
    #[serde(default)]
    seller: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    tax_number: String,
    #[serde(default)]
    tax_bps: i64,
    #[serde(default)]
    terms: String,
    #[serde(default)]
    automatic: bool,
}

async fn set_settings(req: Request) -> Result<Json<BillingSettings>, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let new: SettingsBody = body(&req).await?;
    if new.currency.len() != 3 || !new.currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(HostrixError::invalid("a currency is three capital letters (EUR)").into());
    }
    if !(0..=10_000).contains(&new.tax_bps) {
        return Err(HostrixError::invalid("tax_bps: from 0 to 10000 (100 %)").into());
    }
    for (name, said, most) in [
        ("seller", &new.seller, 200),
        ("address", &new.address, 500),
        ("tax_number", &new.tax_number, 100),
        ("terms", &new.terms, 2000),
    ] {
        text(name, said, most)?;
    }
    let stores = &state(&req).stores;
    let before = books(&req).settings().await?;
    let settings = BillingSettings {
        id: 1,
        currency: new.currency,
        seller: new.seller,
        address: new.address,
        tax_number: new.tax_number,
        tax_bps: new.tax_bps,
        terms: new.terms,
        automatic: new.automatic,
        updated_at: stores.now(),
    };
    stores.billing().set_settings(settings.clone()).await?;
    // What every invoice says from now on: what it said before is kept.
    let (was, is) = (serde_json::json!(before), serde_json::json!(settings));
    let mut changed = serde_json::Map::new();
    for (field, is) in is.as_object().into_iter().flatten() {
        if field != "updated_at" && was[field] != *is {
            let both = serde_json::json!({ "from": was[field], "to": is });
            changed.insert(field.clone(), both);
        }
    }
    let details = serde_json::Value::Object(changed);
    note(&req, who.user.id, "billing.settings", "billing", details).await;
    Ok(Json(settings))
}

async fn tariffs(req: Request) -> Result<Json<Vec<Tariff>>, ApiError> {
    require(&req, Permission::ViewMetrics).await?;
    Ok(Json(books(&req).tariffs().await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TariffBody {
    #[serde(default)]
    since: Option<chrono::NaiveDate>,
    #[serde(default)]
    rates: hostrix_billing::price::Rates,
    #[serde(default)]
    kinds: std::collections::BTreeMap<String, hostrix_billing::price::Rates>,
}

async fn add_tariff(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let new: TariffBody = body(&req).await?;
    let state = state(&req);
    let today = day_of(state.stores.now());
    let since = new
        .since
        .map_or(today, |day| day.and_time(NaiveTime::MIN).and_utc());
    // The first one may say what the past costs: nothing did.
    if since < today && !books(&req).tariffs().await?.is_empty() {
        return Err(HostrixError::invalid(
            "`since` is past: what was used then has its prices already",
        )
        .into());
    }
    let prices = Prices {
        rates: new.rates,
        kinds: new.kinds,
    };
    prices.check()?;
    let text = serde_json::to_string(&prices).map_err(|e| HostrixError::other(e.to_string()))?;
    let store = state.stores.billing();
    let made = store.add_tariff(TariffRecord {
        id: 0,
        since,
        prices: text,
        set_by: Some(who.user.id),
        created_at: state.stores.now(),
    });
    let made = Tariff {
        id: made.await?.id,
        since,
        prices,
    };
    let details = serde_json::json!({ "since": since, "prices": made.prices });
    note(&req, who.user.id, "billing.tariff", "billing", details).await;
    Ok(Json(made).into_response().status(201))
}

fn number(req: &Request, name: &'static str) -> HostrixResult<i64> {
    let said = param(req, name);
    said.parse()
        .map_err(|_| HostrixError::not_found(name, said))
}

async fn remove_tariff(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let id = number(&req, "tariff")?;
    let state = state(&req);
    let all = books(&req).tariffs().await?;
    let one = all.iter().find(|one| one.id == id);
    let one = one.ok_or_else(|| HostrixError::not_found("tariff", id))?;
    if one.since <= state.stores.now() {
        return Err(HostrixError::Conflict(
            "it applies already: it stays, and another may replace it from today on".into(),
        )
        .into());
    }
    state.stores.billing().remove_tariff(id).await?;
    let details = serde_json::json!({ "since": one.since });
    note(
        &req,
        who.user.id,
        "billing.tariff_removed",
        "billing",
        details,
    )
    .await;
    Ok(Response::new().status(204))
}

async fn plans(req: Request) -> Result<Json<Vec<PlanRecord>>, ApiError> {
    require(&req, Permission::ViewMetrics).await?;
    Ok(Json(state(&req).stores.billing().plans().await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanBody {
    #[serde(default)]
    description: String,
    monthly: i64,
    #[serde(default)]
    included: i64,
}

async fn set_plan(req: Request) -> Result<Json<PlanRecord>, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let name = param(&req, "plan");
    let fine = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if name.is_empty() || name.len() > 40 || !name.chars().all(fine) {
        return Err(HostrixError::invalid(
            "the name of a plan: 40 lowercase letters, digits and dashes at most",
        )
        .into());
    }
    let new: PlanBody = body(&req).await?;
    text("description", &new.description, 500)?;
    amount("monthly", new.monthly, 0)?;
    amount("included", new.included, 0)?;
    let plan = PlanRecord {
        id: 0,
        name: name.clone(),
        description: new.description,
        monthly: new.monthly,
        included: new.included,
    };
    let plan = state(&req).stores.billing().set_plan(plan).await?;
    let details = serde_json::json!({ "monthly": plan.monthly, "included": plan.included });
    note(&req, who.user.id, "billing.plan", name, details).await;
    Ok(Json(plan))
}

async fn remove_plan(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let name = param(&req, "plan");
    state(&req).stores.billing().remove_plan(&name).await?;
    let nothing = serde_json::Value::Null;
    note(&req, who.user.id, "billing.plan_removed", name, nothing).await;
    Ok(Response::new().status(204))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OfMonth {
    month: String,
}

#[derive(Debug, Serialize)]
struct Closed {
    /// The numbers of the invoices made now.
    invoices: Vec<String>,
}

async fn close(req: Request) -> Result<Json<Closed>, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let asked: OfMonth = body(&req).await?;
    let month = month_said(&asked.month)?;
    let by = Actor::User(who.user.id);
    let invoices = books(&req).close(month, by).await?;
    let details = serde_json::json!({ "invoices": invoices });
    note(&req, who.user.id, "billing.close", asked.month, details).await;
    Ok(Json(Closed { invoices }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    month: Option<String>,
}

impl Asked {
    fn month(&self, now: DateTime<Utc>) -> HostrixResult<DateTime<Utc>> {
        let month = self.month.as_deref().map(month_said).transpose()?;
        let month = month.unwrap_or_else(|| month_of(now));
        if month > now {
            return Err(HostrixError::invalid("that month is to come"));
        }
        Ok(month)
    }
}

async fn reconcile(req: Request) -> Result<Json<Reconciled>, ApiError> {
    let caller = require_role(&req, Permission::ManageOrganizations).await?;
    let state = state(&req);
    let month = query::<Asked>(&req)?.month(state.stores.now())?;
    let seen = |spot: Spot<'_>| crate::billing::seen(&caller.access, spot);
    Ok(Json(books(&req).reconcile(month, seen).await?))
}

// ----- an organisation ----------------------------------------------------

fn kept() -> ApiError {
    HostrixError::Permission("a rule of access keeps a part of what it uses from you".into()).into()
}

/// The organisation, for who may see all that it uses: a rule that keeps a
/// part of it from them keeps its bills too.
async fn billed(req: &Request) -> Result<(Access, Organization), ApiError> {
    let (caller, organization) = on_org(req, Permission::ViewMetrics).await?;
    if !crate::billing::seen_whole(&caller.access, organization.id) {
        return Err(kept());
    }
    Ok((caller.access, organization))
}

/// `one`, of `organization`, unless something in it is kept from `access`.
fn shown(access: &Access, organization: OrganizationId, one: Billed) -> Result<Billed, ApiError> {
    match seen_billed(access, organization, &one.bill) {
        true => Ok(one),
        false => Err(kept()),
    }
}

async fn bill(req: Request) -> Result<Json<Billed>, ApiError> {
    let (access, organization) = billed(&req).await?;
    let state = state(&req);
    let month = query::<Asked>(&req)?.month(state.stores.now())?;
    let bill = books(&req).bill(organization.id, month).await?;
    Ok(Json(shown(&access, organization.id, bill)?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Last {
    months: Option<u32>,
}

async fn bills(req: Request) -> Result<Json<Vec<Month>>, ApiError> {
    let (access, organization) = billed(&req).await?;
    let months = query::<Last>(&req)?.months.unwrap_or(12);
    if !(1..=36).contains(&months) {
        return Err(HostrixError::invalid("months: from 1 to 36").into());
    }
    let all = books(&req).months(organization.id, months).await?;
    let all = all.into_iter();
    let all = all.map(|one| Ok(shown(&access, organization.id, one)?.into()));
    Ok(Json(all.collect::<Result<_, ApiError>>()?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Format {
    format: Option<String>,
}

async fn invoice(req: Request) -> Result<Response, ApiError> {
    let (access, organization) = billed(&req).await?;
    written(&req, &access, Some(organization.id)).await
}

async fn invoice_of_all(req: Request) -> Result<Response, ApiError> {
    let caller = require_role(&req, Permission::ManageOrganizations).await?;
    written(&req, &caller.access, None).await
}

async fn invoices(req: Request) -> Result<Json<Vec<Issued>>, ApiError> {
    let caller = require_role(&req, Permission::ManageOrganizations).await?;
    let month = query::<Asked>(&req)?.month;
    let month = month.as_deref().map(month_said).transpose()?;
    let mut all = books(&req).invoices(month).await?;
    all.retain(|(of, one)| seen_billed(&caller.access, *of, &one.bill));
    let all = all.into_iter().map(|(of, one)| Issued::new(of, one));
    Ok(Json(all.collect()))
}

/// The invoice that is asked for, the way it is.
async fn written(
    req: &Request,
    access: &Access,
    of: Option<OrganizationId>,
) -> Result<Response, ApiError> {
    use hostrix_billing::export;
    let books = books(req);
    let format = query::<Format>(req)?.format;
    let number = param(req, "number");
    let (of, invoice) = books.invoice(of, &number).await?;
    let invoice = shown(access, of, invoice)?;
    let file = |kind: &str, end: &str, text: String| {
        Response::new()
            .content_type(kind)
            .attachment(&format!("invoice-{number}.{end}"))
            .send(text)
    };
    Ok(match format.as_deref().unwrap_or("json") {
        "json" => Json(invoice).into_response(),
        "csv" => file("text/csv; charset=utf-8", "csv", export::csv(&invoice)),
        "markdown" => {
            let text = export::markdown(&invoice);
            file("text/markdown; charset=utf-8", "md", text)
        }
        "html" => {
            let page = export::page(&invoice);
            file("text/html; charset=utf-8", "html", page)
        }
        _ => return Err(HostrixError::invalid("format: json, csv, markdown or html").into()),
    })
}

#[derive(Debug, Serialize)]
struct SubscriptionView {
    plan: String,
    monthly: i64,
    included: i64,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct CreditView {
    id: i64,
    amount: i64,
    left: i64,
    reason: String,
    expires: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

impl From<CreditRecord> for CreditView {
    fn from(credit: CreditRecord) -> Self {
        Self {
            id: credit.id,
            amount: credit.amount,
            left: credit.left,
            reason: credit.reason,
            expires: credit.expires,
            created_at: credit.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct DiscountView {
    percent: i64,
    reason: String,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
}

/// How an organisation is billed.
#[derive(Debug, Serialize)]
struct BillingView {
    currency: String,
    /// The plans it had, has and will have, the oldest first.
    subscriptions: Vec<SubscriptionView>,
    discounts: Vec<DiscountView>,
    credits: Vec<CreditView>,
    /// What it means to spend a month at most.
    budget: Option<i64>,
    /// How far it was told to be spent this month, of a hundred: 80 or 100.
    reached: Option<i64>,
    /// Whether it was told that this month would pass it.
    foretold: bool,
}

async fn view(req: &Request, of: OrganizationId) -> Result<Json<BillingView>, ApiError> {
    let state = state(req);
    let store = state.stores.billing();
    let subscriptions = store.subscriptions(Some(of)).await?.into_iter();
    let discounts = store.discounts(of).await?.into_iter();
    let budget = store.budget(of).await?;
    let now = month_of(state.stores.now());
    let told = budget.as_ref().filter(|budget| budget.month == Some(now));
    Ok(Json(BillingView {
        currency: books(req).settings().await?.currency,
        subscriptions: subscriptions
            .map(|one| SubscriptionView {
                plan: one.plan,
                monthly: one.monthly,
                included: one.included,
                since: one.since,
                until: one.until,
            })
            .collect(),
        discounts: discounts
            .map(|one| DiscountView {
                percent: one.percent,
                reason: one.reason,
                since: one.since,
                until: one.until,
            })
            .collect(),
        credits: store
            .credits(of)
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
        reached: told.map(|told| told.told).filter(|far| *far > 0),
        foretold: told.is_some_and(|told| told.foretold),
        budget: budget.map(|budget| budget.amount),
    }))
}

async fn show(req: Request) -> Result<Json<BillingView>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewMetrics).await?;
    view(&req, organization.id).await
}

/// The month something starts with: not one that is over.
fn starts(
    said: Option<&str>,
    otherwise: DateTime<Utc>,
    now: DateTime<Utc>,
) -> HostrixResult<DateTime<Utc>> {
    let month = said.map(month_said).transpose()?.unwrap_or(otherwise);
    if month < month_of(now) {
        return Err(HostrixError::invalid("that month is over"));
    }
    Ok(month)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscribe {
    /// None: no plan any more.
    #[serde(deserialize_with = "said")]
    plan: Option<String>,
    #[serde(default)]
    since: Option<String>,
}

async fn subscribe(req: Request) -> Result<Json<BillingView>, ApiError> {
    let (caller, organization) = on_books(&req).await?;
    sees(&caller, &organization)?;
    let asked: Subscribe = body(&req).await?;
    let stores = &state(&req).stores;
    let (store, now) = (stores.billing(), stores.now());
    let plan = match &asked.plan {
        Some(name) => Some(store.plan(name).await?),
        None => None,
    };
    // A first plan is for the month under way; another waits for the next.
    let has = store.subscriptions(Some(organization.id)).await?;
    let has = has.iter().any(|s| s.until.is_none_or(|until| until > now));
    let otherwise = months_after(now, u32::from(has));
    let since = starts(asked.since.as_deref(), otherwise, now)?;
    store.subscribe(organization.id, since, plan).await?;
    let details = serde_json::json!({ "plan": asked.plan, "since": since });
    let by = caller.who.user.id;
    note(&req, by, "billing.subscribe", &organization.name, details).await;
    view(&req, organization.id).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Discount {
    /// 0: none.
    percent: i64,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
}

async fn discount(req: Request) -> Result<Json<BillingView>, ApiError> {
    let (caller, organization) = on_books(&req).await?;
    sees(&caller, &organization)?;
    let asked: Discount = body(&req).await?;
    if !(0..=100).contains(&asked.percent) {
        return Err(HostrixError::invalid("percent: from 0 to 100").into());
    }
    text("reason", &asked.reason, 200)?;
    let stores = &state(&req).stores;
    let now = stores.now();
    let since = starts(asked.since.as_deref(), month_of(now), now)?;
    // The last month with it is said: it ends with the next.
    let until = asked.until.as_deref().map(month_said).transpose()?;
    let until = until.map(|last| months_after(last, 1));
    if until.is_some_and(|until| until <= since) {
        return Err(HostrixError::invalid("`until` is before `since`").into());
    }
    let new = DiscountRecord {
        id: 0,
        organization: organization.id,
        percent: asked.percent,
        reason: asked.reason,
        since,
        until,
    };
    let details = serde_json::json!({
        "percent": new.percent, "reason": new.reason, "since": since, "until": until,
    });
    stores.billing().set_discount(new).await?;
    let by = caller.who.user.id;
    note(&req, by, "billing.discount", &organization.name, details).await;
    view(&req, organization.id).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Budget {
    /// None: no budget.
    #[serde(deserialize_with = "said")]
    amount: Option<i64>,
}

async fn budget(req: Request) -> Result<Json<BillingView>, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    sees(&caller, &organization)?;
    let asked: Budget = body(&req).await?;
    let store = state(&req).stores.billing();
    match asked.amount {
        Some(most) => {
            amount("amount", most, 1)?;
            let new = BudgetRecord {
                organization: organization.id,
                amount: most,
                month: None,
                told: 0,
                foretold: false,
            };
            store.set_budget(new).await?;
        }
        None => store.remove_budget(organization.id).await?,
    }
    let details = serde_json::json!({ "amount": asked.amount });
    let by = caller.who.user.id;
    note(&req, by, "billing.budget", &organization.name, details).await;
    view(&req, organization.id).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Credit {
    amount: i64,
    reason: String,
    /// The last day it is worth something.
    #[serde(default)]
    expires: Option<chrono::NaiveDate>,
}

async fn give_credit(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_books(&req).await?;
    let asked: Credit = body(&req).await?;
    amount("amount", asked.amount, 1)?;
    text("reason", &asked.reason, 200)?;
    let stores = &state(&req).stores;
    let expires = asked.expires.and_then(|last| last.succ_opt());
    let expires = expires.map(|day| day.and_time(NaiveTime::MIN).and_utc());
    if expires.is_some_and(|end| end <= stores.now()) {
        return Err(HostrixError::invalid("`expires` is past").into());
    }
    let by = caller.who.user.id;
    let store = stores.billing();
    let given = store.give_credit(CreditRecord {
        id: 0,
        organization: organization.id,
        amount: asked.amount,
        left: asked.amount,
        reason: asked.reason,
        expires,
        given_by: Some(by),
        created_at: stores.now(),
    });
    let given = CreditView::from(given.await?);
    let details = serde_json::json!({
        "credit": given.id, "amount": given.amount, "reason": given.reason, "expires": expires,
    });
    note(&req, by, "billing.credit", &organization.name, details).await;
    Ok(Json(given).into_response().status(201))
}

async fn take_credit_back(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_books(&req).await?;
    let id = number(&req, "credit")?;
    let store = state(&req).stores.billing();
    store.take_credit_back(organization.id, id).await?;
    let details = serde_json::json!({ "credit": id });
    let by = caller.who.user.id;
    note(
        &req,
        by,
        "billing.credit_taken_back",
        &organization.name,
        details,
    )
    .await;
    Ok(Response::new().status(204))
}

/// Its routes.
pub fn routes(app: &mut App) {
    use crate::openapi::operation as op;
    let at = "/v1/billing/settings";
    app.get(at, settings).doc(op("GET", at));
    app.put(at, set_settings).doc(op("PUT", at));
    let at = "/v1/billing/tariffs";
    app.get(at, tariffs).doc(op("GET", at));
    app.post(at, add_tariff).doc(op("POST", at));
    let at = "/v1/billing/tariffs/:tariff";
    app.delete(at, remove_tariff).doc(op("DELETE", at));
    let at = "/v1/billing/plans";
    app.get(at, plans).doc(op("GET", at));
    let at = "/v1/billing/plans/:plan";
    app.put(at, set_plan).doc(op("PUT", at));
    app.delete(at, remove_plan).doc(op("DELETE", at));
    let at = "/v1/billing/close";
    app.post(at, close).doc(op("POST", at));
    let at = "/v1/billing/reconciliation";
    app.get(at, reconcile).doc(op("GET", at));
    let at = "/v1/billing/invoices";
    app.get(at, invoices).doc(op("GET", at));
    let at = "/v1/billing/invoices/:number";
    app.get(at, invoice_of_all).doc(op("GET", at));
    let at = "/v1/organizations/:org/billing";
    app.get(at, show).doc(op("GET", at));
    let at = "/v1/organizations/:org/bill";
    app.get(at, bill).doc(op("GET", at));
    let at = "/v1/organizations/:org/bills";
    app.get(at, bills).doc(op("GET", at));
    let at = "/v1/organizations/:org/invoices/:number";
    app.get(at, invoice).doc(op("GET", at));
    let at = "/v1/organizations/:org/plan";
    app.put(at, subscribe).doc(op("PUT", at));
    let at = "/v1/organizations/:org/discount";
    app.put(at, discount).doc(op("PUT", at));
    let at = "/v1/organizations/:org/budget";
    app.put(at, budget).doc(op("PUT", at));
    let at = "/v1/organizations/:org/credits";
    app.post(at, give_credit).doc(op("POST", at));
    let at = "/v1/organizations/:org/credits/:credit";
    app.delete(at, take_credit_back).doc(op("DELETE", at));
}
