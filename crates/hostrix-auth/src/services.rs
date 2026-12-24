//! Service accounts: the programs that act on HOSTRIX by themselves.
//!
//! One is a user without a password, who signs in nowhere: it has a role, is
//! given others on one thing, and leaves entries in the audit log, as anyone
//! does. It signs its requests with
//!
//! - a **key**: an API token that always ends, and may be kept to a role or
//!   to one thing ([`Limits`]), as that of a person may;
//! - or **nothing kept anywhere**: whoever runs it (a CI, a cloud) signs a
//!   token that says which program it is; the account trusts that signer about
//!   that program ([`check_trust`]), and gets a key of an hour in exchange
//!   ([`Auth::act_as`]).

use std::time::Duration;

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{Role, ServiceTrust, TokenLimit, User};
use hostrix_database::stores::services::SERVICE_DOMAIN;
use hostrix_permissions::{Barrier, Permission, Reaches, Scope};

use crate::rules::limits;
use crate::{Auth, NewToken, unauthenticated};

/// The longest a key of a service account lasts, in days.
pub const MAX_KEY_DAYS: u32 = 365;

/// How long one lasts when nothing is said, in days.
pub const KEY_DAYS: u32 = 90;

/// How long what is given in exchange for a proof lasts.
pub const EXCHANGED_FOR: Duration = Duration::from_secs(3600);

/// The most programs one service account trusts.
const MAX_TRUSTS: usize = 20;

/// Whether `user` is a service account, as its address says: nobody else is
/// given one of that domain.
pub fn is_service(user: &User) -> bool {
    of_services(&user.email)
}

/// Whether `email` is of the domain kept for the service accounts.
pub(crate) fn of_services(email: &str) -> bool {
    email
        .rsplit_once('@')
        .is_some_and(|(_, domain)| domain.trim().eq_ignore_ascii_case(SERVICE_DOMAIN))
}

/// What a token does not go beyond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    /// This role.
    pub role: Option<Role>,
    /// This one thing.
    pub on: Option<Scope>,
}

impl Limits {
    /// Those a record says; `None` for the thing when it is not understood.
    pub fn read(limit: &TokenLimit) -> Limits {
        Limits {
            role: limit.role,
            on: scope_of(limit),
        }
    }

    pub(crate) fn written(self, token: ApiTokenId) -> Option<TokenLimit> {
        if self == Limits::default() {
            return None;
        }
        let on = self.on.map(Scope::written);
        Some(TokenLimit {
            token,
            role: self.role,
            scope: on.as_ref().map(|on| on.0.to_owned()),
            target: on.as_ref().map(|on| on.1.clone()),
            app: on.and_then(|on| on.2),
        })
    }
}

fn scope_of(limit: &TokenLimit) -> Option<Scope> {
    Scope::read(limit.scope.as_deref()?, limit.target.as_deref()?, limit.app)
}

/// What stands in the way of a token of this `limit`.
pub(crate) fn barriers(limit: &TokenLimit) -> Vec<Barrier> {
    let on = match (&limit.scope, scope_of(limit)) {
        (None, _) => None,
        (Some(_), Some(scope)) => Some(Reaches::Beyond(scope)),
        // Not understood: nothing at all.
        (Some(_), None) => Some(Reaches::Everywhere),
    };
    limits(limit.role, on)
}

/// A service account makes no key of its own: one that leaked would outlive
/// its end.
pub(crate) fn keyless() -> Barrier {
    Barrier {
        permissions: vec![Permission::ManageOwnTokens],
        on: Reaches::Everywhere,
        why: "the keys of a service account are made by whoever manages it".to_owned(),
    }
}

/// Who a program proved it is, once the signature was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvenProgram {
    /// Who says so.
    pub issuer: String,
    /// The program, there (`repo:acme/shop:ref:refs/heads/main`).
    pub subject: String,
    /// For whom the proof was made.
    pub audiences: Vec<String>,
}

/// Whether `subject` is one `pattern` describes: `*` stands for anything.
fn describes(pattern: &str, subject: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = subject.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// Checks whom a service account is told to trust.
pub fn check_trust(issuer: &str, subject: &str, audience: &str) -> HostrixResult<()> {
    let invalid = |why: &str| Err(HostrixError::invalid(why));
    if [issuer, subject, audience]
        .iter()
        .any(|part| part.is_empty() || part.len() > 255 || part.chars().any(char::is_whitespace))
    {
        return invalid(
            "the issuer, the subject and the audience take 1 to 255 characters, no space",
        );
    }
    if subject
        .split('*')
        .next()
        .is_none_or(|start| start.len() < 8)
    {
        return invalid(
            "the subject must begin with what sets the program apart, before any `*`: anyone \
             whom the issuer knows would act as this account",
        );
    }
    Ok(())
}

impl Auth {
    /// Lets whoever `issuer` says is `subject`, for `audience`, act as the
    /// service account `user`.
    pub async fn trust(
        &self,
        user: UserId,
        issuer: &str,
        subject: &str,
        audience: &str,
        by: Option<UserId>,
    ) -> HostrixResult<ServiceTrust> {
        check_trust(issuer, subject, audience)?;
        let services = self.stores.services();
        if services.trusts(user).await?.len() >= MAX_TRUSTS {
            return Err(HostrixError::LimitExceeded(format!(
                "a service account trusts at most {MAX_TRUSTS} programs"
            )));
        }
        let trust = ServiceTrust {
            id: 0,
            user,
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
            audience: audience.to_owned(),
            created_at: self.now(),
            created_by: by,
        };
        services.trust(trust).await
    }

    /// Whether the service account `name` trusts someone `issuer` speaks of:
    /// asked before anything is read from there.
    pub async fn trusts_issuer(&self, name: &str, issuer: &str) -> HostrixResult<bool> {
        let services = self.stores.services();
        let account = match services.by_name(name).await {
            Ok(account) => account,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let trusts = services.trusts(account.user).await?;
        Ok(trusts.iter().any(|trust| trust.issuer == issuer))
    }

    /// A key of an hour for the service account `name`, for the program that
    /// proved it is `who`. Whether the account does not exist, or trusts
    /// someone else, the answer is the same.
    pub async fn act_as(
        &self,
        name: &str,
        who: &ProvenProgram,
        from: Option<&str>,
    ) -> HostrixResult<NewToken> {
        let services = self.stores.services();
        let account = match services.by_name(name).await {
            Ok(account) => Some(account),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let mut trusted = None;
        if let Some(account) = &account {
            trusted = services.trusts(account.user).await?.into_iter().find(|t| {
                t.issuer == who.issuer
                    && who.audiences.contains(&t.audience)
                    && describes(&t.subject, &who.subject)
            });
        }
        let said = serde_json::json!({ "issuer": who.issuer, "subject": who.subject });
        let from_there = |entry: NewEntry| match from {
            Some(ip) => entry.ip(ip),
            None => entry,
        };
        let Some(trust) = trusted else {
            let entry = NewEntry::new(Actor::System("auth".into()), "service.exchange_failed")
                .target(name)
                .details(said);
            self.audit(from_there(entry)).await;
            return Err(unauthenticated(NOT_TRUSTED));
        };
        let who_for: String = who.subject.chars().take(48).collect();
        let name = format!("{who_for} {}", crate::random_hex(8)?);
        let made = self
            .make_token(trust.user, &name, Some(EXCHANGED_FOR), Limits::default())
            .await?;
        let entry = NewEntry::new(Actor::User(trust.user), "service.exchange")
            .target(made.record.id.to_string())
            .details(said);
        self.audit(from_there(entry)).await;
        Ok(made)
    }
}

/// The answer to a program no service account of that name trusts.
pub const NOT_TRUSTED: &str = "no service account of this name trusts this program";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_describes_what_it_says_alone() {
        let main = "repo:acme/shop:ref:refs/heads/main";
        assert!(describes(main, main));
        assert!(!describes(main, "repo:acme/shop:ref:refs/heads/main2"));
        assert!(describes("repo:acme/shop:*", main));
        assert!(!describes("repo:acme/shop:*", "repo:acme/shop-evil:ref:x"));
        assert!(describes("repo:acme/*:ref:*/main", main));
        assert!(!describes(
            "repo:acme/*:ref:*/main",
            "repo:acme/shop:pull_request"
        ));
        // What is before and after a star do not overlap.
        assert!(!describes("repo:aba*aba", "repo:aba"));
        assert!(describes("repo:aba*aba", "repo:abaaba"));
    }

    #[test]
    fn whoever_the_issuer_knows_is_not_trusted() {
        let issuer = "https://ci.example.com";
        check_trust(issuer, "repo:acme/*", "hostrix").unwrap();
        for subject in ["*", "repo:*", "", "a b", "repo*acme/shop"] {
            assert!(
                check_trust(issuer, subject, "hostrix").is_err(),
                "{subject}"
            );
        }
        assert!(check_trust(issuer, "repo:acme/shop", "").is_err());
    }
}
