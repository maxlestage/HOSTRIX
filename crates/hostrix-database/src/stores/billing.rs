//! Prices, plans, credits, budgets and invoices.

use chrono::{DateTime, Datelike as _, Months, NaiveTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::db_error;
use crate::models::{
    BillingSettings, BudgetRecord, CreditRecord, DiscountRecord, GoneOrganization, InvoiceRecord,
    PlanRecord, SubscriptionRecord, TariffRecord,
};

/// Ends the plan of an organisation deleted at `at` with that month, and
/// forgets its budget.
pub(super) async fn end(
    tx: &nuage::EmbeddedTransaction,
    of: OrganizationId,
    at: DateTime<Utc>,
) -> memoire_orm::Result<()> {
    let next = at.date_naive().with_day(1).unwrap_or(at.date_naive()) + Months::new(1);
    let next = next.and_time(NaiveTime::MIN).and_utc();
    let all = SubscriptionRecord::query()
        .filter(SubscriptionRecord::ORGANIZATION.eq(of))
        .all(tx)
        .await?;
    for mut one in all {
        if one.since >= next {
            SubscriptionRecord::delete_by_key(tx, one.id).await?;
        } else if one.until.is_none_or(|until| until > next) {
            one.until = Some(next);
            one.update(tx).await?;
        }
    }
    BudgetRecord::delete_by_key(tx, of).await?;
    Ok(())
}

/// What is billed, and how.
#[derive(Debug, Clone, Copy)]
pub struct BillingStore<'a>(pub(super) &'a Stores);

impl BillingStore<'_> {
    /// Who bills, and in what; `None`: nothing was said yet.
    pub async fn settings(&self) -> HostrixResult<Option<BillingSettings>> {
        BillingSettings::find(self.0.db(), 1)
            .await
            .map_err(db_error)
    }

    /// Says who bills, and in what. The currency stays once something was
    /// billed in it.
    pub async fn set_settings(&self, mut settings: BillingSettings) -> HostrixResult<()> {
        settings.id = 1;
        match self.settings().await? {
            Some(now) => {
                if now.currency != settings.currency && !self.invoices(None).await?.is_empty() {
                    return Err(HostrixError::Conflict(format!(
                        "there are invoices in {}: the currency stays",
                        now.currency
                    )));
                }
                settings.update(self.0.db()).await.map_err(db_error)
            }
            None => settings.insert(self.0.db()).await.map_err(db_error),
        }
    }

    /// Every tariff, the first to apply first.
    pub async fn tariffs(&self) -> HostrixResult<Vec<TariffRecord>> {
        TariffRecord::query()
            .order_by(TariffRecord::SINCE.asc())
            .order_by(TariffRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Adds one.
    pub async fn add_tariff(&self, mut tariff: TariffRecord) -> HostrixResult<TariffRecord> {
        tariff.id = 0;
        tariff.insert(self.0.db()).await.map_err(db_error)?;
        Ok(tariff)
    }

    /// Forgets one.
    pub async fn remove_tariff(&self, id: i64) -> HostrixResult<()> {
        TariffRecord::delete_by_key(self.0.db(), id)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Every plan, by name.
    pub async fn plans(&self) -> HostrixResult<Vec<PlanRecord>> {
        PlanRecord::query()
            .order_by(PlanRecord::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// One of them.
    pub async fn plan(&self, name: &str) -> HostrixResult<PlanRecord> {
        PlanRecord::query()
            .filter(PlanRecord::NAME.eq(name.to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| HostrixError::not_found("plan", name))
    }

    /// Makes a plan, or changes it for who subscribes from now on.
    pub async fn set_plan(&self, mut plan: PlanRecord) -> HostrixResult<PlanRecord> {
        match self.plan(&plan.name).await {
            Ok(now) => {
                plan.id = now.id;
                plan.update(self.0.db()).await.map_err(db_error)?;
            }
            Err(HostrixError::NotFound { .. }) => {
                plan.id = 0;
                plan.insert(self.0.db()).await.map_err(db_error)?;
            }
            Err(error) => return Err(error),
        }
        Ok(plan)
    }

    /// Offers it no more: who has it keeps it.
    pub async fn remove_plan(&self, name: &str) -> HostrixResult<()> {
        let plan = self.plan(name).await?;
        PlanRecord::delete_by_key(self.0.db(), plan.id)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// The organisations that are deleted.
    pub async fn gone(&self) -> HostrixResult<Vec<GoneOrganization>> {
        GoneOrganization::query()
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The subscriptions of one organisation, or all, the oldest first.
    pub async fn subscriptions(
        &self,
        of: Option<OrganizationId>,
    ) -> HostrixResult<Vec<SubscriptionRecord>> {
        SubscriptionRecord::query()
            .when_some(of, |q, of| {
                q.filter(SubscriptionRecord::ORGANIZATION.eq(of))
            })
            .order_by(SubscriptionRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// `organization` has `new` from the month `since` on; `None`: no plan.
    pub async fn subscribe(
        &self,
        organization: OrganizationId,
        since: DateTime<Utc>,
        new: Option<PlanRecord>,
    ) -> HostrixResult<()> {
        self.0
            .database()
            .transaction(|tx| {
                let new = new.clone();
                Box::pin(async move {
                    let all = SubscriptionRecord::query()
                        .filter(SubscriptionRecord::ORGANIZATION.eq(organization))
                        .all(tx)
                        .await?;
                    for mut one in all {
                        if one.since >= since {
                            SubscriptionRecord::delete_by_key(tx, one.id).await?;
                        } else if one.until.is_none_or(|until| until > since) {
                            one.until = Some(since);
                            one.update(tx).await?;
                        }
                    }
                    if let Some(plan) = new {
                        let mut one = SubscriptionRecord {
                            id: 0,
                            organization,
                            plan: plan.name,
                            monthly: plan.monthly,
                            included: plan.included,
                            since,
                            until: None,
                        };
                        one.insert(tx).await?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// The credits of an organisation, the oldest first.
    pub async fn credits(&self, of: OrganizationId) -> HostrixResult<Vec<CreditRecord>> {
        CreditRecord::query()
            .filter(CreditRecord::ORGANIZATION.eq(of))
            .order_by(CreditRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Gives one.
    pub async fn give_credit(&self, mut credit: CreditRecord) -> HostrixResult<CreditRecord> {
        credit.id = 0;
        credit.insert(self.0.db()).await.map_err(db_error)?;
        Ok(credit)
    }

    /// Takes back what is left of one.
    pub async fn take_credit_back(&self, of: OrganizationId, id: i64) -> HostrixResult<()> {
        self.0
            .database()
            .transaction(|tx| {
                Box::pin(async move {
                    let found = CreditRecord::find(tx, id).await?;
                    let Some(mut credit) = found.filter(|credit| credit.organization == of) else {
                        return Ok(false);
                    };
                    credit.left = 0;
                    credit.update(tx).await?;
                    Ok(true)
                })
            })
            .await
            .map_err(db_error)?
            .then_some(())
            .ok_or_else(|| HostrixError::not_found("credit", id))
    }

    /// What was taken off for an organisation, the oldest first.
    pub async fn discounts(&self, of: OrganizationId) -> HostrixResult<Vec<DiscountRecord>> {
        DiscountRecord::query()
            .filter(DiscountRecord::ORGANIZATION.eq(of))
            .order_by(DiscountRecord::SINCE.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Takes `new.percent` off from `new.since` to `new.until`, in place of
    /// what was: that comes back after. Nothing at 0.
    pub async fn set_discount(&self, new: DiscountRecord) -> HostrixResult<()> {
        self.0
            .database()
            .transaction(|tx| {
                let mut new = new.clone();
                Box::pin(async move {
                    let all = DiscountRecord::query()
                        .filter(DiscountRecord::ORGANIZATION.eq(new.organization))
                        .all(tx)
                        .await?;
                    for mut one in all {
                        let goes_past =
                            |at: DateTime<Utc>| one.until.is_none_or(|until| until > at);
                        // What is over before, or starts after, stays.
                        if !goes_past(new.since) || new.until.is_some_and(|end| one.since >= end) {
                            continue;
                        }
                        let after = new.until.filter(|end| goes_past(*end));
                        let after = after.map(|end| DiscountRecord {
                            id: 0,
                            since: end,
                            ..one.clone()
                        });
                        if one.since >= new.since {
                            DiscountRecord::delete_by_key(tx, one.id).await?;
                        } else {
                            one.until = Some(new.since);
                            one.update(tx).await?;
                        }
                        if let Some(mut after) = after {
                            after.insert(tx).await?;
                        }
                    }
                    if new.percent > 0 {
                        new.id = 0;
                        new.insert(tx).await?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// The invoices of one organisation, or all, the newest first.
    pub async fn invoices(&self, of: Option<OrganizationId>) -> HostrixResult<Vec<InvoiceRecord>> {
        InvoiceRecord::query()
            .when_some(of, |q, of| q.filter(InvoiceRecord::ORGANIZATION.eq(of)))
            .order_by(InvoiceRecord::ID.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Those of a month.
    pub async fn invoices_of(&self, month: DateTime<Utc>) -> HostrixResult<Vec<InvoiceRecord>> {
        InvoiceRecord::query()
            .filter(InvoiceRecord::MONTH.eq(month))
            .order_by(InvoiceRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Closes the month `month` of an organisation with `bill`, and takes
    /// what it uses of its credits. `None`: it was closed already, or one of
    /// the credits is no longer what it was.
    pub async fn close(
        &self,
        organization: OrganizationId,
        month: DateTime<Utc>,
        bill: &str,
        credits: &[(i64, i64)],
    ) -> HostrixResult<Option<InvoiceRecord>> {
        let now = self.0.now();
        self.0
            .database()
            .transaction(|tx| {
                let (bill, credits) = (bill.to_owned(), credits.to_vec());
                Box::pin(async move {
                    let same = InvoiceRecord::query()
                        .filter(InvoiceRecord::MONTH.eq(month))
                        .all(tx)
                        .await?;
                    if same.iter().any(|one| one.organization == organization) {
                        return Ok(None);
                    }
                    let mut used = Vec::new();
                    for (id, amount) in credits {
                        match CreditRecord::find(tx, id).await? {
                            Some(mut credit) if credit.left >= amount => {
                                credit.left -= amount;
                                used.push(credit);
                            }
                            _ => return Ok(None),
                        }
                    }
                    for credit in used {
                        credit.update(tx).await?;
                    }
                    let year = i64::from(now.year());
                    let last = InvoiceRecord::query()
                        .filter(InvoiceRecord::YEAR.eq(year))
                        .order_by(InvoiceRecord::ID.desc())
                        .first(tx)
                        .await?;
                    let rank = last.map_or(0, |last| last.rank) + 1;
                    let mut invoice = InvoiceRecord {
                        id: 0,
                        number: format!("{year}-{rank:05}"),
                        year,
                        rank,
                        organization,
                        month,
                        bill,
                        issued_at: now,
                    };
                    invoice.insert(tx).await?;
                    Ok(Some(invoice))
                })
            })
            .await
            .map_err(db_error)
    }

    /// Every budget.
    pub async fn budgets(&self) -> HostrixResult<Vec<BudgetRecord>> {
        BudgetRecord::query()
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The budget of an organisation.
    pub async fn budget(&self, of: OrganizationId) -> HostrixResult<Option<BudgetRecord>> {
        BudgetRecord::find(self.0.db(), of).await.map_err(db_error)
    }

    /// Writes what was told of a budget, unless it was changed since.
    pub async fn told(&self, budget: BudgetRecord) -> HostrixResult<()> {
        self.0
            .database()
            .transaction(|tx| {
                let budget = budget.clone();
                Box::pin(async move {
                    let now = BudgetRecord::find(tx, budget.organization).await?;
                    if now.is_some_and(|now| now.amount == budget.amount) {
                        budget.update(tx).await?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// Sets it.
    pub async fn set_budget(&self, mut budget: BudgetRecord) -> HostrixResult<()> {
        match self.budget(budget.organization).await? {
            Some(_) => budget.update(self.0.db()).await.map_err(db_error),
            None => budget.insert(self.0.db()).await.map_err(db_error),
        }
    }

    /// Forgets it.
    pub async fn remove_budget(&self, of: OrganizationId) -> HostrixResult<()> {
        BudgetRecord::delete_by_key(self.0.db(), of)
            .await
            .map_err(db_error)?;
        Ok(())
    }
}
