//! An invoice, or a bill under way, to take away: as Markdown, as CSV, or
//! as a page to print.

use std::fmt::Write as _;

use crate::books::Billed;
use crate::price::said;

/// A field of a CSV line: quoted when it must be, and never read as a
/// formula by a spreadsheet.
fn field(text: &str) -> String {
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// Millionths, exact: `0.000120`.
fn exact(amount: i64) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let amount = amount.unsigned_abs();
    format!("{sign}{}.{:06}", amount / 1_000_000, amount % 1_000_000)
}

/// Thing by thing, then what it comes to: one amount a line.
pub fn csv(billed: &Billed) -> String {
    let bill = &billed.bill;
    let mut out = "what,name,kind,cpu,memory,disk,traffic,requests,amount,currency\n".to_owned();
    for line in &bill.lines {
        let c = &line.costs;
        let amounts = [c.cpu, c.memory, c.disk, c.traffic, c.requests, line.amount].map(exact);
        let _ = writeln!(
            out,
            "line,{},{},{},{}",
            field(&line.name),
            line.kind,
            amounts.join(","),
            bill.currency
        );
    }
    for (what, amount) in sums(billed) {
        let _ = writeln!(out, "{what},,,,,,,,{},{}", exact(amount), bill.currency);
    }
    out
}

/// What it comes to, step by step.
fn sums(billed: &Billed) -> Vec<(&'static str, i64)> {
    let a = &billed.bill.amounts;
    vec![
        ("usage", a.usage),
        ("included", -a.included),
        ("subscription", a.subscription),
        ("discount", -a.discount),
        ("credit", -a.credit),
        ("net", a.net),
        ("tax", a.tax),
        ("total", a.total),
    ]
}

/// The same, for people: each step that counts, and its amount.
fn steps(billed: &Billed) -> Vec<(String, i64)> {
    let bill = &billed.bill;
    let a = &bill.amounts;
    let mut steps = vec![("Consumption".to_owned(), a.usage)];
    if let Some(plan) = &bill.plan {
        steps.push((format!("Included in the plan {}", plan.name), -a.included));
        steps.push((format!("Plan {}", plan.name), a.subscription));
    }
    if a.discount > 0 {
        let percent = bill.discount_percent;
        steps.push((format!("Discount ({percent} %)"), -a.discount));
    }
    if a.credit > 0 {
        steps.push(("Credit".to_owned(), -a.credit));
    }
    steps.push(("Total before taxes".to_owned(), a.net));
    let (whole, rest) = (bill.tax_bps / 100, bill.tax_bps % 100);
    let percent = match rest {
        0 => whole.to_string(),
        rest => format!("{whole}.{rest:02}"),
    };
    steps.push((format!("Taxes ({percent} %)"), a.tax));
    steps
}

fn title(billed: &Billed) -> String {
    match &billed.number {
        Some(number) => format!("Invoice {number}"),
        None => "Bill under way".to_owned(),
    }
}

/// `text` in one line, that says nothing to Markdown.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' | '#' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// As Markdown.
pub fn markdown(billed: &Billed) -> String {
    let bill = &billed.bill;
    let by = &bill.seller;
    let money = |amount| format!("{} {}", said(amount, &bill.currency), bill.currency);
    let mut out = format!("# {}\n\n", title(billed));
    if !by.name.is_empty() {
        let _ = writeln!(out, "**{}**  ", plain(&by.name));
    }
    for line in by.address.lines() {
        let _ = writeln!(out, "{}  ", plain(line));
    }
    if !by.tax_number.is_empty() {
        let _ = writeln!(out, "{}  ", plain(&by.tax_number));
    }
    let _ = writeln!(out, "\nTo: **{}**  ", plain(&bill.organization));
    let _ = writeln!(out, "Month: {} (UTC)  ", bill.month);
    if let Some(at) = billed.issued_at {
        let _ = writeln!(out, "Made on: {}  ", at.format("%Y-%m-%d"));
    }
    out.push_str("\n| What | Name | Amount |\n| --- | --- | ---: |\n");
    for line in &bill.lines {
        let (name, amount) = (plain(&line.name), money(line.amount));
        let _ = writeln!(out, "| {} | {name} | {amount} |", line.kind);
    }
    out.push_str("\n| | |\n| --- | ---: |\n");
    for (what, amount) in steps(billed) {
        let _ = writeln!(out, "| {} | {} |", plain(&what), money(amount));
    }
    let _ = writeln!(out, "| **Total** | **{}** |", money(bill.amounts.total));
    for line in by.terms.lines() {
        let _ = write!(out, "\n{}  ", plain(line));
    }
    out.trim_end().to_owned() + "\n"
}

fn safe(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// As a page to print, or to keep as a PDF: it asks for nothing elsewhere.
pub fn page(billed: &Billed) -> String {
    let bill = &billed.bill;
    let by = &bill.seller;
    let money = |amount| format!("{} {}", said(amount, &bill.currency), bill.currency);
    let lines = |text: &str| text.lines().map(safe).collect::<Vec<_>>().join("<br>");
    let mut rows = String::new();
    for line in &bill.lines {
        let _ = write!(
            rows,
            "<tr><td>{}</td><td>{}</td><td class=\"n\">{}</td></tr>",
            safe(&line.name),
            line.kind,
            money(line.amount)
        );
    }
    let mut sums = String::new();
    for (what, amount) in steps(billed) {
        let (what, amount) = (safe(&what), money(amount));
        let _ = write!(
            sums,
            "<tr><td>{what}</td><td class=\"n\">{amount}</td></tr>"
        );
    }
    let made = billed.issued_at.map_or(String::new(), |at| {
        format!("<br>Made on {}", at.format("%Y-%m-%d"))
    });
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title}</title><style>\
         body{{font:15px/1.5 system-ui,sans-serif;max-width:46rem;margin:2rem auto;padding:0 1rem;\
         color:#111;background:#fff}}table{{width:100%;border-collapse:collapse;margin:1.5rem 0}}\
         td,th{{padding:.4rem .5rem;border-bottom:1px solid #ddd;text-align:left;\
         overflow-wrap:anywhere}}.n{{text-align:right;white-space:nowrap}}\
         .t td{{font-weight:700;border-top:2px solid #111}}</style></head><body>\
         <h1>{title}</h1><p><strong>{seller}</strong><br>{address}<br>{tax}</p>\
         <p>To <strong>{to}</strong><br>{month} (UTC){made}</p>\
         <table><tr><th>Name</th><th>What</th><th class=\"n\">Amount</th></tr>{rows}</table>\
         <table>{sums}<tr class=\"t\"><td>Total</td><td class=\"n\">{total}</td></tr></table>\
         <p>{terms}</p></body></html>",
        title = title(billed),
        seller = safe(&by.name),
        address = lines(&by.address),
        tax = safe(&by.tax_number),
        to = safe(&bill.organization),
        month = bill.month,
        total = money(bill.amounts.total),
        terms = lines(&by.terms),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn less_than_a_unit_keeps_its_sign() {
        let said = [-500_000, -1_500_000, 120, 0].map(super::exact);
        assert_eq!(said, ["-0.500000", "-1.500000", "0.000120", "0.000000"]);
    }
}
