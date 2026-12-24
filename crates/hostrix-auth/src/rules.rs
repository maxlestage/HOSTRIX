//! The rules of access: what is asked of a request beside a role.
//!
//! A role says what someone may do; a rule says **from where, when and how**
//! they may: from these networks, at these hours, with a second factor, from
//! a session opened a short while ago. Every rule that applies to a request
//! must be met; the first one that is not refuses it, and says why. A rule
//! never gives anything.
//!
//! What a rule applies to is narrowed by who asks ([`AccessRule::roles`],
//! [`AccessRule::users`], [`AccessRule::kinds`]), by what is asked
//! ([`AccessRule::permissions`]) and by what it is asked on
//! ([`AccessRule::on`]); each, left empty, takes everything.

use std::fmt::Write as _;
use std::net::IpAddr;

use hostrix_contracts::prelude::*;
use hostrix_database::models::{AccessRuleRecord, Role, User};
use hostrix_permissions::{Barrier, Permission, Reaches, Scope, role_name};
use ipnet::IpNet;
use jiff::civil::{Time, Weekday};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::Credential;

/// The most rules an installation has: each is read at each request.
pub const MAX_RULES: usize = 50;

/// The most networks, users or permissions one rule names.
const MAX_NAMED: usize = 100;

/// What signs a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A person, signed in.
    Session,
    /// An API token of a person.
    Token,
    /// A service account.
    Service,
}

/// A day of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Day {
    fn of(day: Weekday) -> Day {
        match day {
            Weekday::Monday => Day::Mon,
            Weekday::Tuesday => Day::Tue,
            Weekday::Wednesday => Day::Wed,
            Weekday::Thursday => Day::Thu,
            Weekday::Friday => Day::Fri,
            Weekday::Saturday => Day::Sat,
            Weekday::Sunday => Day::Sun,
        }
    }
}

/// Hours of the week.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hours {
    /// The days they begin on; none: every day.
    #[serde(default)]
    pub days: Vec<Day>,
    /// From (`08:00`).
    pub from: String,
    /// Until, excluded (`19:00`); before `from`, it is of the next day.
    pub to: String,
    /// The time zone (`Europe/Paris`).
    #[serde(default = "utc")]
    pub zone: String,
}

fn utc() -> String {
    "UTC".to_owned()
}

fn time(text: &str) -> HostrixResult<Time> {
    let wrong = || HostrixError::invalid(format!("`{text}` is not an hour: write it `08:30`"));
    let (hour, minute) = text.split_once(':').ok_or_else(wrong)?;
    if hour.len() != 2 || minute.len() != 2 {
        return Err(wrong());
    }
    let (hour, minute) = (hour.parse(), minute.parse());
    let (Ok(hour), Ok(minute)) = (hour, minute) else {
        return Err(wrong());
    };
    Time::new(hour, minute, 0, 0).map_err(|_| wrong())
}

impl Hours {
    /// Whether `now` is in them.
    pub fn hold(&self, now: Timestamp) -> HostrixResult<bool> {
        let (from, to) = (time(&self.from)?, time(&self.to)?);
        let zone = TimeZone::get(&self.zone).map_err(|_| {
            HostrixError::invalid(format!(
                "`{}` is not a time zone: write it as `Europe/Paris`",
                self.zone
            ))
        })?;
        let here = jiff::Timestamp::from_second(now.timestamp())
            .map_err(|e| HostrixError::other(format!("the time is out of reach: {e}")))?
            .to_zoned_datetime(zone);
        let begins = |day: Weekday| self.days.is_empty() || self.days.contains(&Day::of(day));
        let (time, today) = (here.time(), here.weekday());
        Ok(if from < to {
            begins(today) && time >= from && time < to
        } else {
            // Over midnight; the same hour twice is a whole day.
            (begins(today) && time >= from) || (begins(today.previous()) && time < to)
        })
    }

    fn written(&self) -> String {
        let mut text = format!("from {} to {} ({})", self.from, self.to, self.zone);
        if !self.days.is_empty() {
            let days: Vec<String> = self
                .days
                .iter()
                .map(|day| format!("{day:?}").to_lowercase())
                .collect();
            let _ = write!(text, " on {}", days.join(", "));
        }
        text
    }
}

/// A rule of access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRule {
    /// Its name.
    pub name: String,
    /// What it is for.
    #[serde(default)]
    pub description: String,
    /// Whether it counts.
    #[serde(default = "yes")]
    pub enabled: bool,

    /// Those who have one of these roles on the installation.
    #[serde(default)]
    pub roles: Vec<Role>,
    /// These users.
    #[serde(default)]
    pub users: Vec<UserId>,
    /// Requests signed with one of these.
    #[serde(default)]
    pub kinds: Vec<Kind>,
    /// What is asked for.
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// On what, and what is in it.
    #[serde(default)]
    pub on: Option<On>,

    /// Refused, whatever the request brings.
    #[serde(default)]
    pub never: bool,
    /// From one of these networks.
    #[serde(default)]
    pub networks: Vec<IpNet>,
    /// At these hours.
    #[serde(default)]
    pub hours: Option<Hours>,
    /// By an account whose second factor is on.
    #[serde(default)]
    pub two_factor: bool,
    /// From a session opened less than so many minutes ago.
    #[serde(default)]
    pub session_minutes: Option<u32>,
}

fn yes() -> bool {
    true
}

/// The one thing a rule, or a token, is about, by its identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct On {
    /// Its kind: `organization`, `project`, `app` or `environment`.
    pub kind: String,
    /// Its identifier.
    pub id: String,
    /// The application of an environment.
    #[serde(default)]
    pub app: Option<AppId>,
}

impl On {
    /// What the database and the rules write of `scope`.
    pub fn of(scope: Scope) -> On {
        let (kind, id, app) = scope.written();
        On {
            kind: kind.to_owned(),
            id,
            app,
        }
    }

    /// The scope it is.
    pub fn scope(&self) -> Option<Scope> {
        Scope::read(&self.kind, &self.id, self.app)
    }
}

/// What a request brings, for the rules.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// Who makes it.
    pub user: &'a User,
    /// With what.
    pub kind: Kind,
    /// Since when they are signed in, for a session.
    pub since: Option<Timestamp>,
    /// From where.
    pub from: Option<IpAddr>,
    /// When.
    pub now: Timestamp,
}

impl Kind {
    /// What `via` is, for a `service` account or a person.
    pub fn of(via: Credential, service: bool) -> Kind {
        match via {
            _ if service => Kind::Service,
            Credential::Session(_) => Kind::Session,
            Credential::Token(_) => Kind::Token,
        }
    }
}

impl AccessRule {
    /// Reads the rule of a record.
    pub fn read(record: &AccessRuleRecord) -> HostrixResult<AccessRule> {
        let mut rule: AccessRule = serde_json::from_str(&record.content).map_err(|e| {
            HostrixError::invalid(format!(
                "the access rule `{}` is not understood: {e}",
                record.name
            ))
        })?;
        rule.name.clone_from(&record.name);
        rule.enabled = record.enabled;
        Ok(rule)
    }

    /// Checks that it says something, and nothing that never holds.
    pub fn check(&self) -> HostrixResult<()> {
        let invalid = |why: &str| Err(HostrixError::invalid(why));
        let asks = !self.networks.is_empty()
            || self.hours.is_some()
            || self.two_factor
            || self.session_minutes.is_some();
        if self.never == asks {
            return invalid(
                "a rule asks for something (networks, hours, two_factor, session_minutes), or \
                 refuses whatever is brought (never): one of the two",
            );
        }
        if self.session_minutes == Some(0) {
            return invalid("session_minutes must be at least 1");
        }
        if [
            self.networks.len(),
            self.users.len(),
            self.permissions.len(),
        ]
        .into_iter()
        .any(|named| named > MAX_NAMED)
        {
            return invalid("a rule names at most 100 networks, users or permissions");
        }
        if self.description.chars().count() > 200 {
            return invalid("the description is longer than 200 characters");
        }
        if let Some(hours) = &self.hours {
            hours.hold(Timestamp::UNIX_EPOCH)?;
        }
        if self.on.as_ref().is_some_and(|on| on.scope().is_none()) {
            return invalid("what the rule is on is not understood");
        }
        Ok(())
    }

    fn concerns(&self, context: &Context<'_>) -> bool {
        self.enabled
            && (self.roles.is_empty() || self.roles.contains(&context.user.role))
            && (self.users.is_empty() || self.users.contains(&context.user.id))
            && (self.kinds.is_empty() || self.kinds.contains(&context.kind))
    }

    /// What the request does not bring of what is asked.
    fn missing(&self, context: &Context<'_>) -> Option<String> {
        if self.never {
            return Some("it refuses this".to_owned());
        }
        if !self.networks.is_empty() {
            let from = context.from.map(|ip| ip.to_canonical());
            if !from.is_some_and(|ip| self.networks.iter().any(|net| net.contains(&ip))) {
                return Some(match from {
                    Some(ip) => format!("not from {ip}"),
                    None => "the address of the request is not known".to_owned(),
                });
            }
        }
        if let Some(hours) = &self.hours {
            match hours.hold(context.now) {
                Ok(true) => {}
                Ok(false) => return Some(hours.written()),
                Err(error) => return Some(error.to_string()),
            }
        }
        if self.two_factor && context.user.totp_secret.is_none() {
            return Some("with two-factor authentication on".to_owned());
        }
        if let Some(minutes) = self.session_minutes {
            let recent = context
                .since
                .is_some_and(|since| (context.now - since).num_minutes() < i64::from(minutes));
            if !recent {
                return Some(format!(
                    "from a session opened less than {minutes} minutes ago: sign in again"
                ));
            }
        }
        None
    }

    /// What stands in the way of the request of `context`, if it concerns it
    /// and is not met.
    pub fn barrier(&self, context: &Context<'_>) -> Option<Barrier> {
        if !self.concerns(context) {
            return None;
        }
        let missing = self.missing(context)?;
        let on = match &self.on {
            None => Reaches::Everywhere,
            // Not understood: it stands everywhere rather than nowhere.
            Some(on) => on.scope().map_or(Reaches::Everywhere, Reaches::Within),
        };
        Some(Barrier {
            permissions: if self.permissions.is_empty() {
                Permission::ALL.to_vec()
            } else {
                self.permissions.clone()
            },
            on,
            why: format!("the access rule `{}`: {missing}", self.name),
        })
    }
}

/// What a token that does not go beyond `role`, on `on` alone, is refused.
pub fn limits(role: Option<Role>, on: Option<Reaches>) -> Vec<Barrier> {
    let mut barriers = Vec::new();
    let held = |p: &Permission| role.is_none_or(|r| hostrix_permissions::allows(r, *p));
    let refused: Vec<Permission> = Permission::ALL
        .into_iter()
        // It would make one without its limits.
        .filter(|p| *p == Permission::ManageOwnTokens || !held(p))
        .collect();
    barriers.push(Barrier {
        permissions: refused,
        on: Reaches::Everywhere,
        why: match role {
            Some(role) => format!(
                "this API token is limited to what the {} role may do",
                role_name(role)
            ),
            None => "an API token with limits makes no other".to_owned(),
        },
    });
    if let Some(on) = on {
        barriers.push(Barrier {
            permissions: Permission::ALL.to_vec(),
            on,
            why: "this API token is limited to something else".to_owned(),
        });
    }
    barriers
}

#[cfg(test)]
mod tests;
