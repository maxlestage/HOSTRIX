//! `hostrix billing`: what the consumption costs, and who pays what.

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    Bill, BillMonth, Billing, BillingSettings, Invoice, Plan, Rates, Reconciliation, Tariff,
};

use crate::{Done, Failure, Out, table, write};

/// One unit of the currency, in millionths.
const UNIT: i64 = 1_000_000;

/// What the consumption costs: prices, plans, credits, budgets and invoices.
#[derive(Debug, Subcommand)]
pub enum Money {
    /// What a month costs an organisation, and where it is going.
    Bill {
        /// The organisation.
        org: String,
        /// A month (`2026-11`); the one under way when not said.
        #[arg(long)]
        month: Option<String>,
    },
    /// The last months of an organisation.
    Bills {
        /// The organisation.
        org: String,
        /// How many (12 when not said).
        #[arg(long)]
        months: Option<u32>,
    },
    /// An invoice, to keep.
    Invoice {
        /// Its number (`2026-00001`).
        number: String,
        /// The organisation it is for; to be said by who does not manage
        /// them all.
        #[arg(long, value_name = "ORGANISATION")]
        org: Option<String>,
        /// How it is written.
        #[arg(long, default_value = "markdown", value_parser = ["json", "csv", "markdown", "html"])]
        format: String,
    },
    /// The invoices of every organisation.
    Invoices {
        /// Those of a month (`2026-11`) only.
        #[arg(long)]
        month: Option<String>,
    },
    /// How an organisation is billed: its plan, credits, discount, budget.
    Show {
        /// The organisation.
        org: String,
    },
    /// What an organisation means to spend a month at most: it is told of
    /// at 80 %, at 100 %, and when the month is going past it.
    Budget {
        /// The organisation.
        org: String,
        /// How much (`50`); `none`: no budget.
        amount: String,
    },
    /// Who bills, in what, with which taxes; changes what is said.
    Settings(Settings),
    /// The prices there were, are and will be.
    Prices,
    /// New prices, from a day on: those not said stay as they are.
    SetPrices(SetPrices),
    /// Takes back prices that do not apply yet.
    DropPrices {
        /// Which ones, by number.
        id: i64,
    },
    /// What an organisation may subscribe to.
    Plans,
    /// Makes a plan, or changes it for who subscribes from now on.
    SetPlan {
        /// Its name.
        name: String,
        /// What it costs a month (`20`).
        #[arg(long, value_parser = money)]
        monthly: i64,
        /// The consumption it comes with (`25`).
        #[arg(long, value_parser = money, default_value = "0")]
        included: i64,
        /// What it is.
        #[arg(long, default_value = "")]
        description: String,
    },
    /// Offers a plan no more: who has it keeps it.
    DropPlan {
        /// Its name.
        name: String,
    },
    /// Subscribes an organisation to a plan: from this month on for a first
    /// one, else from the next.
    Subscribe {
        /// The organisation.
        org: String,
        /// The plan; `none`: no plan any more.
        plan: String,
        /// From this month on (`2026-11`).
        #[arg(long, value_name = "MONTH")]
        since: Option<String>,
    },
    /// Takes something off what an organisation pays.
    Discount {
        /// The organisation.
        org: String,
        /// How much, of a hundred; 0: nothing any more.
        percent: i64,
        /// Why.
        #[arg(long, default_value = "")]
        reason: String,
        /// From this month on (`2026-11`); the one under way when not said.
        #[arg(long, value_name = "MONTH")]
        since: Option<String>,
        /// To this month, included; for good when not said.
        #[arg(long, value_name = "MONTH")]
        until: Option<String>,
    },
    /// Gives a credit to an organisation.
    Credit {
        /// The organisation.
        org: String,
        /// How much (`10.50`).
        #[arg(value_parser = money)]
        amount: i64,
        /// Why.
        #[arg(long)]
        reason: String,
        /// The last day it is worth something (`2026-12-31`).
        #[arg(long, value_name = "DAY")]
        expires: Option<String>,
    },
    /// Takes back what is left of a credit.
    TakeCredit {
        /// The organisation.
        org: String,
        /// Which one, by number.
        id: i64,
    },
    /// Closes a month: an invoice for each organisation, that no longer
    /// changes.
    Close {
        /// The month (`2026-11`).
        month: String,
    },
    /// Compares what was counted in a month: with the invoices, with the
    /// measures, with the time there was.
    Check {
        /// The month (`2026-11`); the one under way when not said.
        #[arg(long)]
        month: Option<String>,
    },
}

/// What may be changed of who bills.
#[derive(Debug, Args)]
pub struct Settings {
    /// The currency (`EUR`).
    #[arg(long)]
    currency: Option<String>,
    /// Who bills.
    #[arg(long)]
    seller: Option<String>,
    /// Its address (`\n` between the lines).
    #[arg(long)]
    address: Option<String>,
    /// Its number for the taxes.
    #[arg(long)]
    tax_number: Option<String>,
    /// The taxes, in percent (`20`, `5.5`).
    #[arg(long, value_parser = percent)]
    tax: Option<i64>,
    /// What is written at the end of the invoices.
    #[arg(long)]
    terms: Option<String>,
    /// Whether a month is closed by itself, a day after its end.
    #[arg(long)]
    automatic: Option<bool>,
}

/// New prices.
#[derive(Debug, Args)]
#[group(id = "prices", required = true, multiple = true, args = ["cpu", "memory", "disk", "traffic", "requests"])]
pub struct SetPrices {
    /// From this day on (`2026-11-01`); today when not said.
    #[arg(long, value_name = "DAY")]
    since: Option<String>,
    /// For these only: application, machine, database, volume, bucket or
    /// backups.
    #[arg(long)]
    kind: Option<String>,
    /// A core for an hour (`0.02`).
    #[arg(long, value_parser = money)]
    cpu: Option<i64>,
    /// A GiB of memory for an hour.
    #[arg(long, value_parser = money)]
    memory: Option<i64>,
    /// A GiB of disk for a month.
    #[arg(long, value_parser = money)]
    disk: Option<i64>,
    /// A GiB sent.
    #[arg(long, value_parser = money)]
    traffic: Option<i64>,
    /// A million requests.
    #[arg(long, value_parser = money)]
    requests: Option<i64>,
}

/// A number written with a dot, as a whole number of its `decimals`.
fn decimal(said: &str, decimals: usize) -> Result<i64, String> {
    let wrong = || format!("{said} is not a number with {decimals} decimals at most");
    let (whole, rest) = said.split_once('.').unwrap_or((said, ""));
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(rest) || rest.len() > decimals {
        return Err(wrong());
    }
    format!("{whole}{rest:0<decimals$}")
        .parse()
        .map_err(|_| wrong())
}

fn money(said: &str) -> Result<i64, String> {
    decimal(said, 6)
}

fn percent(said: &str) -> Result<i64, String> {
    decimal(said, 2)
}

/// An amount for people: two decimals, or as many as it takes under a cent.
fn shown(amount: i64) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let (whole, rest) = (amount.abs() / UNIT, amount.abs() % UNIT);
    let mut rest = format!("{rest:06}");
    while rest.len() > 2 && rest.ends_with('0') {
        rest.pop();
    }
    format!("{sign}{whole}.{rest}")
}

/// Rounded to a cent.
fn cents(amount: i64) -> String {
    paid(amount, "")
}

/// Rounded to what can be paid in `currency`: a cent, but for a few.
pub(crate) fn paid(amount: i64, currency: &str) -> String {
    let three = ["BHD", "IQD", "JOD", "KWD", "LYD", "OMR", "TND"];
    let least = UNIT / if three.contains(&currency) { 1000 } else { 100 };
    shown((amount.abs() + least / 2) / least * least * amount.signum())
}

fn a_bill(bill: &Bill) -> String {
    let a = &bill.amounts;
    let mut out = match &bill.number {
        Some(number) => format!(
            "{} for {}: invoice {number}\n",
            bill.month, bill.organization
        ),
        None => format!("{} for {}: not closed\n", bill.month, bill.organization),
    };
    if !bill.priced && !bill.lines.is_empty() {
        out += "No price was set for that month: `hostrix billing set-prices` sets some.\n";
    }
    let rows: Vec<Vec<String>> = bill
        .lines
        .iter()
        .map(|l| {
            let costs = [l.cpu, l.memory, l.disk, l.traffic, l.requests, l.amount];
            let mut cells = vec![l.kind.clone(), l.name.clone()];
            cells.extend(costs.map(|cost| paid(cost, &bill.currency)));
            cells
        })
        .collect();
    let head = [
        "KIND", "NAME", "CPU", "MEMORY", "DISK", "TRAFFIC", "REQUESTS", "AMOUNT",
    ];
    if !rows.is_empty() {
        out += &table(&head, &rows);
        out.push('\n');
    }
    let mut steps = vec![vec![
        "Consumption".to_owned(),
        paid(a.usage, &bill.currency),
    ]];
    if let Some(plan) = &bill.plan {
        steps.push(vec![
            format!("Included in {}", plan.name),
            paid(-a.included, &bill.currency),
        ]);
        steps.push(vec![
            format!("Plan {}", plan.name),
            paid(a.subscription, &bill.currency),
        ]);
    }
    if a.discount > 0 {
        let what = format!("Discount ({} %)", bill.discount_percent);
        steps.push(vec![what, paid(-a.discount, &bill.currency)]);
    }
    if a.credit > 0 {
        steps.push(vec!["Credit".to_owned(), paid(-a.credit, &bill.currency)]);
    }
    steps.push(vec!["Taxes".to_owned(), paid(a.tax, &bill.currency)]);
    out += &table(&["", &bill.currency], &steps);
    out += &format!(
        "\nTo pay: {} {}\n",
        paid(a.total, &bill.currency),
        bill.currency
    );
    if let Some(f) = &bill.forecast {
        out += &format!(
            "By the end of the month: {} {} (from {} to {}, going by {} days)\n",
            paid(f.total, &bill.currency),
            bill.currency,
            paid(f.low, &bill.currency),
            paid(f.high, &bill.currency),
            f.days
        );
    }
    out
}

fn months(all: &[BillMonth]) -> String {
    if all.is_empty() {
        return "Nothing was used yet.\n".to_owned();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|m| {
            vec![
                m.month.clone(),
                paid(m.amounts.usage, &m.currency),
                paid(m.amounts.net, &m.currency),
                paid(m.amounts.total, &m.currency),
                m.currency.clone(),
                m.number.clone().unwrap_or_else(|| "not closed".to_owned()),
            ]
        })
        .collect();
    let head = [
        "MONTH",
        "CONSUMPTION",
        "BEFORE TAXES",
        "TO PAY",
        "",
        "INVOICE",
    ];
    table(&head, &rows)
}

fn terms(of: &Billing) -> String {
    let month = |at: chrono::DateTime<chrono::Utc>| at.format("%Y-%m").to_string();
    // The first without it is said: the last with it is shown.
    let last = |at: Option<chrono::DateTime<chrono::Utc>>| {
        at.map_or(String::new(), |at| {
            format!(" to {}", month(at - chrono::Duration::days(1)))
        })
    };
    let mut out = String::new();
    for s in &of.subscriptions {
        let (monthly, included) = (
            paid(s.monthly, &of.currency),
            paid(s.included, &of.currency),
        );
        out += &format!(
            "Plan {} from {}{}: {monthly} {} a month, {included} included\n",
            s.plan,
            month(s.since),
            last(s.until),
            of.currency
        );
    }
    for d in &of.discounts {
        let (since, until) = (month(d.since), last(d.until));
        out += &format!(
            "Discount of {} % from {since}{until}: {}\n",
            d.percent, d.reason
        );
    }
    for c in &of.credits {
        let until = c.expires.map_or(String::new(), |end| {
            let last = end - chrono::Duration::days(1);
            format!(", until {}", last.format("%Y-%m-%d"))
        });
        out += &format!(
            "Credit {} of {} {}: {} left{until}: {}\n",
            c.id,
            paid(c.amount, &of.currency),
            of.currency,
            paid(c.left, &of.currency),
            c.reason
        );
    }
    match of.budget {
        Some(budget) => {
            out += &format!(
                "Budget: {} {} a month\n",
                paid(budget, &of.currency),
                of.currency
            );
            if let Some(far) = of.reached {
                out += &format!("  {far} % of it is spent this month\n");
            } else if of.foretold {
                out += "  This month is going past it\n";
            }
        }
        None => out += "No budget.\n",
    }
    out
}

fn prices(all: &[Tariff]) -> String {
    if all.is_empty() {
        return "No price was set: `hostrix billing set-prices` sets some.\n".to_owned();
    }
    let row = |t: &Tariff, kind: &str, r: &Rates| {
        let mut cells = vec![
            t.id.to_string(),
            t.since.format("%Y-%m-%d").to_string(),
            kind.to_owned(),
        ];
        let all = [
            r.cpu_hour,
            r.memory_gib_hour,
            r.disk_gib_month,
            r.traffic_gib,
            r.million_requests,
        ];
        cells.extend(all.map(shown));
        cells
    };
    let mut rows = Vec::new();
    for tariff in all {
        rows.push(row(tariff, "all", &tariff.rates));
        for (kind, rates) in &tariff.kinds {
            rows.push(row(tariff, kind, rates));
        }
    }
    let head = [
        "NUMBER",
        "SINCE",
        "FOR",
        "CORE/HOUR",
        "GIB OF MEMORY/HOUR",
        "GIB OF DISK/MONTH",
        "GIB SENT",
        "MILLION REQUESTS",
    ];
    table(&head, &rows)
}

fn who(s: &BillingSettings) -> String {
    let or = |text: &str| match text {
        "" => "not said".to_owned(),
        text => text.replace('\n', ", "),
    };
    format!(
        "Currency: {}\nSeller: {}\nAddress: {}\nTax number: {}\nTaxes: {}.{:02} %\nTerms: {}\n\
         Months are closed {}\n",
        s.currency,
        or(&s.seller),
        or(&s.address),
        or(&s.tax_number),
        s.tax_bps / 100,
        s.tax_bps % 100,
        or(&s.terms),
        if s.automatic {
            "by themselves, a day after their end"
        } else {
            "when asked"
        }
    )
}

fn gaps(found: &Reconciliation) -> String {
    let mut out = format!("{}: {} comparisons", found.month, found.compared);
    if found.gaps.is_empty() {
        return out + ", all add up.\n";
    }
    out += &format!(", {} that do not add up.\n", found.gaps.len());
    let line = |g: &hostrix_sdk::models::Gap| {
        let (e, f) = (g.expected, g.found);
        let hours = |secs: i64| format!("{} h", secs / 3600);
        #[allow(clippy::cast_precision_loss)]
        let cores = |milli: i64| format!("{:.1} core-hours", milli as f64 / 3_600_000.0);
        let said = match g.what.as_str() {
            "invoice" => format!(
                "invoice {}: {} billed, {} counted now",
                g.of,
                cents(f),
                cents(e)
            ),
            "measure" => format!("counted {}, measured {}", cores(f), cores(e)),
            "twice" => format!("counted for {}, of {} there were", hours(f), hours(e)),
            _ => format!("seen for {}, of {} there were", hours(f), hours(e)),
        };
        format!("- {}: {said}\n", g.name)
    };
    found.gaps.iter().map(line).fold(out, |out, l| out + &l)
}

async fn settings(hostrix: &Client, out: &Out, new: Settings) -> Done {
    let mut now = hostrix.billing_settings().await?;
    let before = now.clone();
    let lines = |text: String| text.replace("\\n", "\n");
    if let Some(currency) = new.currency {
        now.currency = currency.to_uppercase();
    }
    if let Some(seller) = new.seller {
        now.seller = seller;
    }
    if let Some(address) = new.address {
        now.address = lines(address);
    }
    if let Some(number) = new.tax_number {
        now.tax_number = number;
    }
    if let Some(tax) = new.tax {
        now.tax_bps = tax;
    }
    if let Some(terms) = new.terms {
        now.terms = lines(terms);
    }
    if let Some(automatic) = new.automatic {
        now.automatic = automatic;
    }
    if now != before {
        now = hostrix.set_billing_settings(&now).await?;
    }
    out.show(&now, who)
}

async fn set_prices(hostrix: &Client, out: &Out, new: SetPrices) -> Done {
    // Those in force that day, or the last ones before it.
    let since = new.since.as_deref().map(|said| {
        chrono::NaiveDate::parse_from_str(said, "%Y-%m-%d")
            .map_err(|_| Failure::usage(format!("{said} is not a day (2027-01-31)")))
    });
    let since = since.transpose()?;
    let all = hostrix.tariffs().await?;
    let last = match since {
        Some(since) => all.iter().rfind(|t| t.since.date_naive() <= since),
        None => all.iter().rfind(|t| t.since <= chrono::Utc::now()),
    };
    let (mut rates, mut kinds) = last.map(|t| (t.rates, t.kinds.clone())).unwrap_or_default();
    let of = match new.kind {
        Some(kind) => kinds.entry(kind).or_insert(rates),
        None => &mut rates,
    };
    for (price, said) in [
        (&mut of.cpu_hour, new.cpu),
        (&mut of.memory_gib_hour, new.memory),
        (&mut of.disk_gib_month, new.disk),
        (&mut of.traffic_gib, new.traffic),
        (&mut of.million_requests, new.requests),
    ] {
        *price = said.unwrap_or(*price);
    }
    let since = since.map(|day| day.format("%Y-%m-%d").to_string());
    let made = hostrix.add_tariff(since.as_deref(), &rates, &kinds).await?;
    out.show(&made, |made| prices(std::slice::from_ref(made)))
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Money) -> Done {
    match asked {
        Money::Bill { org, month } => {
            let bill = hostrix.bill(&org, month.as_deref()).await?;
            out.show(&bill, a_bill)
        }
        Money::Bills { org, months: last } => {
            let all = hostrix.bills(&org, last).await?;
            out.show(&all, |all| months(all))
        }
        Money::Invoice {
            org,
            number,
            format,
        } => {
            let text = hostrix.invoice(org.as_deref(), &number, &format).await?;
            write(&text)
        }
        Money::Invoices { month } => {
            let all = hostrix.invoices(month.as_deref()).await?;
            out.show(&all, |all| {
                let row = |i: &Invoice| {
                    vec![
                        i.number.clone(),
                        i.month.clone(),
                        i.organization.clone(),
                        format!("{} {}", paid(i.total, &i.currency), i.currency),
                    ]
                };
                let rows: Vec<Vec<String>> = all.iter().map(row).collect();
                table(&["NUMBER", "MONTH", "ORGANISATION", "TO PAY"], &rows)
            })
        }
        Money::Show { org } => out.show(&hostrix.billing(&org).await?, terms),
        Money::Budget { org, amount } => {
            let amount = match amount.as_str() {
                "none" => None,
                said => Some(money(said).map_err(Failure::usage)?),
            };
            out.show(&hostrix.set_budget(&org, amount).await?, terms)
        }
        Money::Settings(new) => settings(hostrix, out, new).await,
        Money::Prices => out.show(&hostrix.tariffs().await?, |all| prices(all)),
        Money::SetPrices(new) => set_prices(hostrix, out, new).await,
        Money::DropPrices { id } => {
            hostrix.delete_tariff(id).await?;
            write(&format!("The prices {id} will not apply.\n"))
        }
        Money::Plans => {
            let all = hostrix.plans().await?;
            out.show(&all, |all| {
                let row = |p: &Plan| {
                    vec![
                        p.name.clone(),
                        cents(p.monthly),
                        cents(p.included),
                        p.description.clone(),
                    ]
                };
                let rows: Vec<Vec<String>> = all.iter().map(row).collect();
                table(&["NAME", "A MONTH", "INCLUDED", "WHAT"], &rows)
            })
        }
        Money::SetPlan {
            name,
            monthly,
            included,
            description,
        } => {
            let plan = Plan {
                name,
                description,
                monthly,
                included,
            };
            let plan = hostrix.set_plan(&plan).await?;
            out.show(&plan, |p| {
                let (monthly, included) = (cents(p.monthly), cents(p.included));
                format!("{}: {monthly} a month, {included} included\n", p.name)
            })
        }
        Money::DropPlan { name } => {
            hostrix.delete_plan(&name).await?;
            write(&format!(
                "{name} is offered no more: who has it keeps it.\n"
            ))
        }
        Money::Subscribe { org, plan, since } => {
            let plan = (plan != "none").then_some(plan);
            let of = hostrix.subscribe(&org, plan.as_deref(), since.as_deref());
            out.show(&of.await?, terms)
        }
        Money::Discount {
            org,
            percent,
            reason,
            since,
            until,
        } => {
            let (since, until) = (since.as_deref(), until.as_deref());
            let of = hostrix.set_discount(&org, percent, &reason, since, until);
            out.show(&of.await?, terms)
        }
        Money::Credit {
            org,
            amount,
            reason,
            expires,
        } => {
            let given = hostrix.give_credit(&org, amount, &reason, expires.as_deref());
            let given = given.await?;
            out.show(&given, |c| {
                format!("Credit {} of {}\n", c.id, cents(c.amount))
            })
        }
        Money::TakeCredit { org, id } => {
            hostrix.take_credit_back(&org, id).await?;
            write(&format!("Nothing is left of the credit {id}.\n"))
        }
        Money::Close { month } => {
            let made = hostrix.close_month(&month).await?;
            out.show(&made, |made| match made.is_empty() {
                true => format!("{month}: nothing to close.\n"),
                false => format!("{month} is closed: {}\n", made.join(", ")),
            })
        }
        Money::Check { month } => {
            let found = hostrix.reconciliation(month.as_deref()).await?;
            out.show(&found, gaps)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn amounts_are_exact_both_ways() {
        assert_eq!(money("0.02").unwrap(), 20_000);
        assert_eq!(money("12").unwrap(), 12 * UNIT);
        assert_eq!(money("0.000001").unwrap(), 1);
        assert_eq!(percent("5.5").unwrap(), 550);
        for wrong in [
            "",
            ".5",
            "-1",
            "1,5",
            "0.0000001",
            "1e3",
            "99999999999999999",
        ] {
            assert!(money(wrong).is_err(), "{wrong}");
        }
        assert_eq!(shown(20_000), "0.02");
        assert_eq!(shown(1_500), "0.0015");
        assert_eq!(shown(-12 * UNIT), "-12.00");
        assert_eq!(cents(1_005_000), "1.01");
        assert_eq!(cents(-1_004_999), "-1.00");
        assert_eq!(cents(0), "0.00");
        assert_eq!(paid(1_234_500, "KWD"), "1.235");
    }
}
