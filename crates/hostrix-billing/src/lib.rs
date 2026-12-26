//! What the installation used, and what it costs.
//!
//! - [`meter`]: what each application, machine, database, disk and bucket
//!   took, day by day; it stays once the thing is gone;
//! - [`price`]: what a month of it costs, prices, plan, discount, credits
//!   and taxes applied;
//! - [`books`]: the bills, the invoices, the budgets, and the comparison of
//!   the counts with one another; [`export`]: an invoice to take away.
//!
//! Nothing here asks a payment provider for anything.

pub mod books;
pub mod export;
pub mod meter;
pub mod price;

#[cfg(test)]
mod bill_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod year_tests;
