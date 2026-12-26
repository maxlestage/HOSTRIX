//! # Hostrix hostrix-healing
//!
//! What the monitor finds wrong, repaired within what is allowed:
//!
//! 1. **diagnosis** ([`diagnose`]): what it probably is, how sure that is
//!    and why, and what could repair it, the least first;
//! 2. **policy** ([`Policies`], `[healing]` of the configuration): for each
//!    kind of fault, whether HOSTRIX repairs by itself, asks a person or
//!    only alerts; how bad, how sure and how old it must be; how many times
//!    to try, and how long between two;
//! 3. **decision** ([`decide`]): act, ask, wait, or leave it to a person.
//!
//! One rule is not a setting: an action that may lose data
//! ([`Risk::Destroys`]) is never done without a person saying so.
//!
//! The [`Healer`] follows the reports of the monitor and does what is
//! decided through [`Hands`]. Every repair, asked or made, is kept in the
//! database: the tries are still counted after a restart, and who allowed
//! what is known.
//!
//! The [`Recorder`] keeps the history: each incident with what was measured
//! and said at the time, how it ended, and how long it took.
//!
//! The [`Advisor`] looks further than what is broken: what is given too
//! much, what will lack, what costs or fails more than it should. It only
//! recommends; a person decides, and what it gave is looked at after.

pub mod advisor;
mod diagnosis;
pub mod foresight;
mod healer;
mod incidents;
mod policy;

pub use advisor::Advisor;
pub use diagnosis::{Action, Diagnosis, Risk, diagnose};
pub use healer::{Hands, Healer};
pub use incidents::{Change, Recorder, how};
pub use policy::{Decision, Mode, Now, Policies, Policy, decide};

/// The states of a repair, as kept.
pub mod state {
    /// A person is asked.
    pub const ASKED: &str = "asked";
    /// It is being made.
    pub const RUNNING: &str = "running";
    /// It was made; whether the fault is gone, the next reports say.
    pub const DONE: &str = "done";
    /// It could not be made, this time.
    pub const FAILED: &str = "failed";
    /// It cannot be made: trying again would change nothing.
    pub const IMPOSSIBLE: &str = "impossible";
    /// A person refused it.
    pub const REFUSED: &str = "refused";
    /// Nobody answered in time.
    pub const EXPIRED: &str = "expired";
    /// The fault went before anyone answered.
    pub const OBSOLETE: &str = "obsolete";

    /// Whether something is still expected of it.
    pub fn is_open(state: &str) -> bool {
        state == ASKED || state == RUNNING
    }
}

#[cfg(test)]
mod tests;
