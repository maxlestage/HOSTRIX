//! What each organisation uses and pays, month by month: where the month is
//! going, its budget, and its invoices to take away.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t, tw};
use crate::machines::Organization;
use crate::model::{bytes, day_time};
use crate::ui::{accent, amber, loading, muted, said};
use crate::ui_pages::{curve, title};
use crate::{Answer, Dashboard, Key, Load, Screen, model, parse, problem};

/// One unit of a currency: amounts are whole numbers of millionths.
const UNIT: i64 = 1_000_000;

/// What a month comes to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Month {
    /// The month (`2026-11`).
    pub month: String,
    /// The currency.
    pub currency: String,
    /// What was used.
    pub usage: i64,
    /// What there is to pay.
    pub total: i64,
    /// The number of its invoice; none: it is not closed.
    pub number: Option<String>,
}

/// The plan of a month.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Plan {
    /// Its name.
    pub name: String,
}

/// Where the month is going.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Forecast {
    /// What there would be to pay.
    pub total: i64,
    /// At the least.
    pub low: i64,
    /// At the most.
    pub high: i64,
}

/// What one thing cost.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Line {
    /// What it is.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// What it cost.
    pub amount: i64,
}

/// The bill of a month.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Bill {
    /// The month.
    pub month: String,
    /// The currency.
    pub currency: String,
    /// Whether there were prices.
    pub priced: bool,
    /// The plan.
    pub plan: Option<Plan>,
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
    /// The taxes.
    pub tax: i64,
    /// What there is to pay.
    pub total: i64,
    /// Thing by thing, the dearest first.
    pub lines: Vec<Line>,
    /// The number of its invoice.
    pub number: Option<String>,
    /// When it was closed.
    pub issued_at: Option<String>,
    /// Where it is going, while it is under way.
    pub forecast: Option<Forecast>,
}

/// How much was used.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Used {
    /// Hours of a core.
    pub cpu_hours: f64,
    /// Hours of a GiB of memory.
    pub memory_gib_hours: f64,
    /// Hours of a GiB of disk.
    pub disk_gib_hours: f64,
    /// The bytes sent.
    pub tx_bytes: u64,
    /// The requests answered.
    pub requests: u64,
}

/// What was used over a month.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Consumption {
    /// All together.
    pub total: Used,
    /// Day by day, the first one first.
    pub days: Vec<Used>,
}

/// What an organisation means to spend.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Terms {
    /// The currency.
    pub currency: String,
    /// A month at most; none: it was not said.
    pub budget: Option<i64>,
    /// How much of it was told to be spent this month, of a hundred.
    #[serde(default)]
    pub reached: Option<i64>,
    /// Whether it was told that this month would pass it.
    #[serde(default)]
    pub foretold: bool,
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Bills {
    /// The organisations.
    pub organizations: Load<Vec<Organization>>,
    /// The one shown.
    pub organization: String,
    /// Its months, the newest first.
    pub months: Load<Vec<Month>>,
    /// The month shown; empty: the one under way.
    pub month: String,
    /// Its bill.
    pub bill: Load<Bill>,
    /// What was used in it.
    pub used: Load<Consumption>,
    /// Its budget.
    pub terms: Load<Terms>,
    /// The budget typed, while it is being changed.
    pub typed: Option<String>,
    /// Whether an answer is awaited.
    pub sending: bool,
}

impl Bills {
    pub(crate) fn waiting(&self) -> bool {
        self.sending
            || matches!(self.organizations, Load::Loading)
            || matches!(self.months, Load::Loading)
            || matches!(self.bill, Load::Loading)
            || matches!(self.used, Load::Loading)
            || matches!(self.terms, Load::Loading)
    }
}

/// An amount as it is paid: two decimals, or the three of a few currencies.
pub(crate) fn money(amount: i64, currency: &str) -> String {
    let three = ["BHD", "IQD", "JOD", "KWD", "LYD", "OMR", "TND"];
    let places = if three.contains(&currency) { 3 } else { 2 };
    let step = if places == 3 { UNIT / 1000 } else { UNIT / 100 };
    let steps = (amount.unsigned_abs() + step.unsigned_abs() / 2) / step.unsigned_abs();
    let whole = (UNIT / step).unsigned_abs();
    let sign = if amount < 0 && steps > 0 { "-" } else { "" };
    let rest = steps % whole;
    format!("{sign}{}.{rest:0places$} {currency}", steps / whole)
}

/// An amount typed, `12.50` or `12,50`, in millionths; none: it is not one.
pub(crate) fn typed(text: &str) -> Option<i64> {
    let text = text.trim().replace(',', ".");
    let (whole, rest) = text.split_once('.').unwrap_or((&text, ""));
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(rest) || rest.len() > 6 {
        return None;
    }
    let amount = format!("{whole}{rest:0<6}").parse().ok()?;
    (1..=1_000_000_000 * UNIT)
        .contains(&amount)
        .then_some(amount)
}

impl Dashboard {
    /// Asks for the organisations, then for the bills of one.
    pub(crate) fn ask_bills(&mut self) {
        self.bills.organizations = Load::Loading;
        let path = "/v1/organizations".to_owned();
        self.ask(Key::BillOrganizations, "GET", path, None);
    }

    fn of_bills(&self, what: &str) -> String {
        let organization = model::encode(&self.bills.organization);
        format!("/v1/organizations/{organization}/{what}")
    }

    /// Shows what `organization` pays.
    pub fn show_bills(&mut self, organization: &str) {
        self.bills = Bills {
            organizations: std::mem::take(&mut self.bills.organizations),
            organization: organization.to_owned(),
            months: Load::Loading,
            terms: Load::Loading,
            ..Bills::default()
        };
        let of = || organization.to_owned();
        self.ask(Key::Months(of()), "GET", self.of_bills("bills"), None);
        self.ask(Key::Terms(of()), "GET", self.of_bills("billing"), None);
        self.show_month("");
    }

    /// Shows the month `month` (`2026-11`); empty: the one under way.
    pub fn show_month(&mut self, month: &str) {
        month.clone_into(&mut self.bills.month);
        self.bills.bill = Load::Loading;
        self.bills.used = Load::Loading;
        let which = match month {
            "" => String::new(),
            month => format!("?month={}", model::encode(month)),
        };
        let of = (self.bills.organization.clone(), month.to_owned());
        let bill = self.of_bills(&format!("bill{which}"));
        self.ask(Key::Bill(of.0.clone(), of.1.clone()), "GET", bill, None);
        let used = self.of_bills(&format!("consumption{which}"));
        self.ask(Key::Used(of.0, of.1), "GET", used, None);
    }

    /// Sets the budget typed; an empty one: none any more.
    pub fn set_budget(&mut self) {
        let Some(text) = self.bills.typed.clone() else {
            return;
        };
        let amount = typed(&text);
        if (amount.is_none() && !text.trim().is_empty())
            || std::mem::replace(&mut self.bills.sending, true)
        {
            return;
        }
        self.said = None;
        let body = serde_json::json!({ "amount": amount }).to_string();
        let of = self.bills.organization.clone();
        let path = self.of_bills("budget");
        self.ask(Key::BudgetSet(of), "PUT", path, Some(body));
    }

    /// Asks for the invoice `number`, to be saved as a file.
    pub fn take_invoice(&mut self, number: &str, format: &str, end: &str) {
        self.said = None;
        let number = model::encode(number);
        let path = self.of_bills(&format!("invoices/{number}?format={format}"));
        let name = format!("invoice-{number}.{end}");
        self.ask(Key::InvoiceFile(name), "GET", path, None);
    }

    /// The answers of this page.
    pub(crate) fn bills_data(&mut self, key: &Key, answer: &Answer) {
        let bills = &mut self.bills;
        let shown = |of: &str, month: &str| of == bills.organization && month == bills.month;
        match key {
            Key::BillOrganizations => {
                bills.organizations = parse(answer);
                let Load::Loaded(all) = &bills.organizations else {
                    return;
                };
                let shown = all.iter().find(|o| o.name == bills.organization);
                if let Some(name) = shown.or(all.first()).map(|o| o.name.clone()) {
                    self.show_bills(&name);
                }
            }
            Key::Months(of) if *of == bills.organization => bills.months = parse(answer),
            Key::Terms(of) if *of == bills.organization => bills.terms = parse(answer),
            Key::Bill(of, month) if shown(of, month) => bills.bill = parse(answer),
            Key::Used(of, month) if shown(of, month) => bills.used = parse(answer),
            Key::BudgetSet(of) if *of == bills.organization => {
                bills.sending = false;
                match answer {
                    Ok(_) => {
                        bills.typed = None;
                        bills.terms = parse(answer);
                    }
                    Err(failure) => self.said = Some((false, problem(failure))),
                }
            }
            Key::InvoiceFile(name) => match answer {
                Ok(text) => self.platform.save(name, text),
                Err(failure) => self.said = Some((false, problem(failure))),
            },
            _ => {}
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Billing")) {
        d.open(Screen::Bills);
        return;
    }
    said(d, ui);
    if loading(ui, &d.bills.organizations) {
        return;
    }
    let Load::Loaded(organizations) = d.bills.organizations.clone() else {
        return;
    };
    if organizations.is_empty() {
        let why = t("Bills are those of an organisation. Make the first one.");
        crate::organizations::first(d, ui, why);
        return;
    }
    if organizations.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for one in &organizations {
                let shown = one.name == d.bills.organization;
                if ui.selectable_label(shown, &one.name).clicked() && !shown {
                    d.show_bills(&one.name);
                }
            }
        });
    }
    if !loading(ui, &d.bills.bill)
        && let Load::Loaded(bill) = d.bills.bill.clone()
    {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, &bill);
        });
    }
    budget(d, ui);
    ui.add_space(8.0);
    used(d, ui);
    ui.add_space(8.0);
    months(d, ui);
}

/// The bill of a month.
fn one(d: &mut Dashboard, ui: &mut egui::Ui, bill: &Bill) {
    let paid = |amount: i64| money(amount, &bill.currency);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&bill.month).strong());
        ui.label(RichText::new(paid(bill.total)).strong().color(accent()));
        let state = match (&bill.number, &bill.issued_at) {
            (Some(number), Some(at)) => fill(t("Invoice {} of {} (UTC)"), &[number, &day_time(at)]),
            _ => t("Not closed").to_owned(),
        };
        ui.label(RichText::new(state).color(muted()));
    });
    if let Some(to) = &bill.forecast {
        ui.label(fill(
            t("By the end of the month: {} (from {} to {})"),
            &[&paid(to.total), &paid(to.low), &paid(to.high)],
        ));
    }
    if !bill.priced && !bill.lines.is_empty() {
        let text = t("No price was set for this month: what is used costs nothing.");
        ui.label(RichText::new(text).color(amber()));
    }
    let plan = bill.plan.as_ref().map_or("", |plan| plan.name.as_str());
    let steps = [
        (t("What was used").to_owned(), bill.usage, true),
        (
            fill(t("Plan {}"), &[plan]),
            bill.subscription,
            bill.plan.is_some(),
        ),
        (t("Included in the plan").to_owned(), -bill.included, false),
        (t("Discount").to_owned(), -bill.discount, false),
        (t("Credit").to_owned(), -bill.credit, false),
        (t("Taxes").to_owned(), bill.tax, false),
    ];
    for (what, amount, always) in steps {
        if always || amount != 0 {
            ui.label(format!("{what} · {}", paid(amount)));
        }
    }
    if let Some(number) = &bill.number {
        ui.horizontal_wrapped(|ui| {
            for (text, format, end) in [
                (n("Save it to print"), "html", "html"),
                (n("Save it as a table"), "csv", "csv"),
            ] {
                if ui.button(t(text)).clicked() {
                    d.take_invoice(number, format, end);
                }
            }
        });
    }
    if !bill.lines.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new(t("Thing by thing")).strong());
    }
    for line in &bill.lines {
        ui.horizontal_wrapped(|ui| {
            ui.label(&line.name);
            ui.label(RichText::new(tw(&line.kind)).color(muted()));
            ui.label(paid(line.amount));
        });
    }
}

/// What it means to spend.
fn budget(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(terms) = d.bills.terms.clone() else {
        return;
    };
    ui.add_space(8.0);
    ui.label(RichText::new(t("Budget")).strong());
    let Some(mut text) = d.bills.typed.clone() else {
        ui.horizontal_wrapped(|ui| {
            match terms.budget {
                Some(most) => {
                    let most = money(most, &terms.currency);
                    ui.label(fill(t("{} a month: told of at 80 and 100 %"), &[&most]));
                    let far = terms.reached.map(|far| far.to_string());
                    let far = far.map(|far| fill(t("{} % of it is spent this month"), &[&far]));
                    let going = || t("This month is going past it").to_owned();
                    if let Some(told) = far.or_else(|| terms.foretold.then(going)) {
                        ui.label(RichText::new(told).strong());
                    }
                }
                None => {
                    ui.label(RichText::new(t("None: nothing is told of.")).color(muted()));
                }
            }
            if ui.button(t("Change")).clicked() {
                let now = terms.budget.map(|most| money(most, ""));
                d.bills.typed = Some(now.unwrap_or_default().trim().to_owned());
            }
        });
        return;
    };
    ui.label(fill(
        t("A month at most, in {}; empty: none"),
        &[&terms.currency],
    ));
    if ui.text_edit_singleline(&mut text).changed() {
        d.bills.typed = Some(text.clone());
    }
    ui.horizontal_wrapped(|ui| {
        let fine = text.trim().is_empty() || typed(&text).is_some();
        let save = egui::Button::new(t("Save"));
        if ui.add_enabled(fine && !d.bills.sending, save).clicked() {
            d.set_budget();
        }
        if ui.button(t("Cancel")).clicked() {
            d.bills.typed = None;
        }
    });
}

/// What was used in the month shown, whatever it costs.
fn used(d: &Dashboard, ui: &mut egui::Ui) {
    if loading(ui, &d.bills.used) {
        return;
    }
    let Load::Loaded(used) = &d.bills.used else {
        return;
    };
    ui.label(RichText::new(t("What was used")).strong());
    let all = &used.total;
    ui.label(fill(
        t("{} core-hours · {} GiB-hours of memory · {} GiB-hours of disk"),
        &[
            &format!("{:.1}", all.cpu_hours),
            &format!("{:.1}", all.memory_gib_hours),
            &format!("{:.1}", all.disk_gib_hours),
        ],
    ));
    ui.label(fill(
        t("{} sent · {} requests"),
        &[&bytes(all.tx_bytes), &all.requests.to_string()],
    ));
    if used.days.len() > 1 {
        for (what, of) in [
            (
                n("CPU, by day"),
                (|d: &Used| d.cpu_hours) as fn(&Used) -> f64,
            ),
            (n("Memory, by day"), |d| d.memory_gib_hours),
        ] {
            let days: Vec<f64> = used.days.iter().map(of).collect();
            let most = days.iter().copied().fold(0.1, f64::max) * 1.2;
            ui.label(RichText::new(t(what)).color(muted()));
            curve(ui, &days, most, accent());
        }
    }
}

/// The months there were.
fn months(d: &mut Dashboard, ui: &mut egui::Ui) {
    if loading(ui, &d.bills.months) {
        return;
    }
    let Load::Loaded(all) = d.bills.months.clone() else {
        return;
    };
    ui.label(RichText::new(t("Month by month")).strong());
    if all.is_empty() {
        ui.label(RichText::new(t("Nothing was used yet.")).color(muted()));
    }
    #[allow(clippy::cast_precision_loss)]
    let paid: Vec<f64> = all.iter().rev().map(|one| one.total as f64).collect();
    if paid.len() > 1 {
        let most = paid.iter().copied().fold(1.0, f64::max) * 1.2;
        curve(ui, &paid, most, accent());
    }
    for one in &all {
        let shown = match &d.bills.bill {
            Load::Loaded(bill) => bill.month == one.month,
            _ => false,
        };
        let state = one.number.as_deref().unwrap_or(t("Not closed"));
        let total = money(one.total, &one.currency);
        let text = format!("{} · {total} · {state}", one.month);
        if ui.selectable_label(shown, text).clicked() && !shown {
            d.show_month(&one.month);
        }
    }
}
