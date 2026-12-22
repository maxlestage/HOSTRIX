//! The audit log: who did what, and when.
//!
//! Every entry is chained to the one before it by a SHA-256 hash, and this
//! module offers no way to change or remove one. An entry changed or removed
//! behind HOSTRIX's back breaks the chain, and [`AuditLog::verify`] says
//! where. Entries removed from the end are found by comparing with a head
//! kept elsewhere ([`AuditLog::head`]: `hostrixd` writes it next to the
//! backups at each stop, and checks the log against it at each start).
//! The whole log is also copied apart from the database, entry by entry
//! ([`archive::AuditArchive`]): a database rewritten or replaced by an older
//! one no longer matches its copy.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> hostrix_core::HostrixResult<()> {
//! # use std::sync::Arc;
//! # use hostrix_contracts::prelude::*;
//! # use hostrix_database::{Database, DatabaseOptions, migrations, stores::Stores};
//! # let dir = tempfile::tempdir()?;
//! # let db = Database::open(DatabaseOptions::new(dir.path().join("db"), dir.path().join("key")))?;
//! # migrations::migrate(&db).await?;
//! # let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
//! use hostrix_database::audit::{Actor, NewEntry};
//!
//! let user = UserId::new();
//! stores
//!     .audit()
//!     .record(NewEntry::new(Actor::User(user), "app.create").target("app_shop"))
//!     .await?;
//! assert_eq!(stores.audit().verify().await?.entries, 1);
//! # Ok(()) }
//! ```

use chrono::{DateTime, SubsecRound, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db_error;
use crate::stores::Stores;

/// The hash before the first entry.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The kind of actor of an entry.
#[derive(DbEnum, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[memoire(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    /// A signed-in user.
    User,
    /// HOSTRIX itself (the recovery engine, the scheduler…).
    System,
    /// A webhook (GitHub…).
    Webhook,
}

/// Who did something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// A signed-in user.
    User(UserId),
    /// A part of HOSTRIX (`recovery`, `scheduler`…).
    System(String),
    /// A webhook, by its source (`github`).
    Webhook(String),
}

/// An entry of the audit log.
#[derive(Model, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[memoire(table = "audit_log")]
pub struct AuditEntry {
    /// Its number: 1, 2, 3… with no gap.
    #[memoire(primary_key)]
    pub seq: i64,
    /// When (to the microsecond).
    pub at: DateTime<Utc>,
    /// The kind of actor.
    pub actor_kind: ActorKind,
    /// The user, for a user.
    #[memoire(index)]
    pub actor_user: Option<UserId>,
    /// The part of HOSTRIX or the webhook source; empty for a user.
    pub actor_name: String,
    /// What was done: `app.create`, `secret.update`, `user.sign_in`…
    pub action: String,
    /// What it was done to (`app_…`, `shop.example.com`…).
    pub target: Option<String>,
    /// The application concerned.
    #[memoire(index)]
    pub app: Option<AppId>,
    /// The details, as JSON (never a secret value).
    pub details: String,
    /// The address of the request, if any.
    pub ip: Option<String>,
    /// The hash of the entry before.
    pub prev_hash: String,
    /// The hash of this entry and of the chain before it.
    pub hash: String,
}

impl AuditEntry {
    /// The actor of the entry.
    pub fn actor(&self) -> Actor {
        match (self.actor_kind, self.actor_user) {
            (ActorKind::User, Some(user)) => Actor::User(user),
            (ActorKind::Webhook, _) => Actor::Webhook(self.actor_name.clone()),
            _ => Actor::System(self.actor_name.clone()),
        }
    }

    /// The hash this entry must have, from its content and `prev_hash`.
    pub fn expected_hash(&self) -> String {
        // A JSON array: unambiguous, and the same on every platform.
        let content = serde_json::json!([
            self.prev_hash,
            self.seq,
            self.at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            self.actor_kind,
            self.actor_user.map(|u| u.to_string()),
            self.actor_name,
            self.action,
            self.target,
            self.app.map(|a| a.to_string()),
            self.details,
            self.ip,
        ]);
        let digest = Sha256::digest(content.to_string().as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// An entry to record.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEntry {
    actor: Actor,
    action: String,
    target: Option<String>,
    app: Option<AppId>,
    details: serde_json::Value,
    ip: Option<String>,
}

impl NewEntry {
    /// `actor` did `action`.
    pub fn new(actor: Actor, action: impl Into<String>) -> Self {
        Self {
            actor,
            action: action.into(),
            target: None,
            app: None,
            details: serde_json::Value::Null,
            ip: None,
        }
    }

    /// To what.
    pub fn target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    /// The application concerned.
    pub fn app(mut self, app: AppId) -> Self {
        self.app = Some(app);
        self
    }

    /// Details (never a secret value).
    pub fn details(mut self, details: serde_json::Value) -> Self {
        self.details = details;
        self
    }

    /// The address of the request.
    pub fn ip(mut self, ip: impl Into<String>) -> Self {
        self.ip = Some(ip.into());
        self
    }
}

/// An action: lower-case words joined by dots, at least two (`app.create`).
pub fn check_action(action: &str) -> HostrixResult<()> {
    let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    if action.len() <= 64 && action.split('.').count() >= 2 && action.split('.').all(word) {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "`{action}` is not an audit action (like `app.create`)"
        )))
    }
}

/// What to look for in the log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditQuery {
    /// Done by this user.
    pub user: Option<UserId>,
    /// About this application.
    pub app: Option<AppId>,
    /// Actions starting with this (`app.` or `app.create`).
    pub action: Option<String>,
    /// Only entries before this number (to page back).
    pub before: Option<i64>,
    /// At most this many (100 when 0).
    pub limit: u64,
}

/// The end of the chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditHead {
    /// The number of the last entry (0 when empty).
    pub seq: i64,
    /// Its hash ([`GENESIS`] when empty).
    pub hash: String,
}

/// The result of a check of the whole log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    /// How many entries were checked.
    pub entries: u64,
    /// The end of the chain.
    pub head: AuditHead,
}

/// The audit log.
#[derive(Debug, Clone, Copy)]
pub struct AuditLog<'a>(pub(crate) &'a Stores);

impl AuditLog<'_> {
    /// Adds an entry at the end of the chain.
    pub async fn record(&self, entry: NewEntry) -> HostrixResult<AuditEntry> {
        check_action(&entry.action)?;
        let (actor_kind, actor_user, actor_name) = match entry.actor {
            Actor::User(user) => (ActorKind::User, Some(user), String::new()),
            Actor::System(name) => (ActorKind::System, None, name),
            Actor::Webhook(name) => (ActorKind::Webhook, None, name),
        };
        if actor_kind != ActorKind::User && actor_name.trim().is_empty() {
            return Err(HostrixError::invalid("the actor has no name"));
        }
        let draft = AuditEntry {
            seq: 0,
            at: self.0.now().trunc_subsecs(6),
            actor_kind,
            actor_user,
            actor_name,
            action: entry.action,
            target: entry.target,
            app: entry.app,
            details: entry.details.to_string(),
            ip: entry.ip,
            prev_hash: String::new(),
            hash: String::new(),
        };
        // Two entries recorded at once that read the same end of the chain
        // collide on the number; the second one reads the end again.
        let mut attempt = 0;
        loop {
            attempt += 1;
            let result = self
                .0
                .database()
                .transaction(|tx| {
                    let mut entry = draft.clone();
                    Box::pin(async move {
                        let last = AuditEntry::query()
                            .order_by(AuditEntry::SEQ.desc())
                            .first(tx)
                            .await?;
                        (entry.seq, entry.prev_hash) =
                            last.map_or((1, GENESIS.to_string()), |l| (l.seq + 1, l.hash));
                        entry.hash = entry.expected_hash();
                        entry.insert(tx).await?;
                        Ok(entry)
                    })
                })
                .await;
            match result {
                Err(e) if e.is_unique_violation() && attempt < 16 => continue,
                result => return result.map_err(db_error),
            }
        }
    }

    /// The entries asked for, newest first.
    pub async fn list(&self, query: &AuditQuery) -> HostrixResult<Vec<AuditEntry>> {
        let limit = if query.limit == 0 { 100 } else { query.limit };
        AuditEntry::query()
            .when_some(query.user, |q, user| {
                q.filter(AuditEntry::ACTOR_USER.eq(user))
            })
            .when_some(query.app, |q, app| q.filter(AuditEntry::APP.eq(app)))
            .when_some(query.action.as_deref(), |q, action| {
                q.filter(AuditEntry::ACTION.starts_with(action))
            })
            .when_some(query.before, |q, before| {
                q.filter(AuditEntry::SEQ.lt(before))
            })
            .order_by(AuditEntry::SEQ.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The end of the chain, to keep elsewhere.
    pub async fn head(&self) -> HostrixResult<AuditHead> {
        let last = AuditEntry::query()
            .order_by(AuditEntry::SEQ.desc())
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(last.map_or(
            AuditHead {
                seq: 0,
                hash: GENESIS.into(),
            },
            |l| AuditHead {
                seq: l.seq,
                hash: l.hash,
            },
        ))
    }

    /// Checks the whole chain: every number, every link, every hash. The
    /// error names the first entry that was changed, removed or added.
    pub async fn verify(&self) -> HostrixResult<Verification> {
        let mut head = AuditHead {
            seq: 0,
            hash: GENESIS.into(),
        };
        let mut chunks = AuditEntry::query()
            .order_by(AuditEntry::SEQ.asc())
            .chunks(500);
        while let Some(chunk) = chunks.next(self.0.db()).await.map_err(db_error)? {
            for entry in chunk {
                let broken = |why: &str| {
                    HostrixError::Conflict(format!(
                        "the audit log is broken at entry {}: {why}",
                        head.seq + 1
                    ))
                };
                if entry.seq != head.seq + 1 {
                    return Err(broken(&format!("entry {} comes next instead", entry.seq)));
                }
                if entry.prev_hash != head.hash {
                    return Err(broken("it does not follow the entry before"));
                }
                if entry.hash != entry.expected_hash() {
                    return Err(broken("its content was changed"));
                }
                head = AuditHead {
                    seq: entry.seq,
                    hash: entry.hash,
                };
            }
        }
        Ok(Verification {
            entries: u64::try_from(head.seq).unwrap_or_default(),
            head,
        })
    }

    /// The entries after number `seq`, in order, `limit` at most.
    pub async fn after(&self, seq: i64, limit: u64) -> HostrixResult<Vec<AuditEntry>> {
        AuditEntry::query()
            .filter(AuditEntry::SEQ.gt(seq))
            .order_by(AuditEntry::SEQ.asc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Checks that the log still holds the entry `kept` ends with, as it
    /// was: a quick check, the chain itself is not read again.
    pub async fn continues(&self, kept: &AuditHead) -> HostrixResult<()> {
        if kept.seq == 0 {
            return Ok(());
        }
        let entry = AuditEntry::find(self.0.db(), kept.seq)
            .await
            .map_err(db_error)?;
        match entry {
            None => Err(HostrixError::Conflict(format!(
                "the audit log ends at entry {} but had reached entry {}: entries were removed, \
                 or the database was replaced by an older one",
                self.head().await?.seq,
                kept.seq
            ))),
            Some(entry) if entry.hash != kept.hash => Err(HostrixError::Conflict(format!(
                "the audit log was rewritten up to entry {}",
                kept.seq
            ))),
            Some(_) => Ok(()),
        }
    }

    /// Checks the chain and that it still reaches `kept`, a head written
    /// elsewhere earlier: entries removed from the end are found too.
    pub async fn verify_against(&self, kept: &AuditHead) -> HostrixResult<Verification> {
        let verification = self.verify().await?;
        if kept.seq == 0 {
            return Ok(verification);
        }
        let entry = AuditEntry::find(self.0.db(), kept.seq)
            .await
            .map_err(db_error)?
            .ok_or_else(|| {
                HostrixError::Conflict(format!(
                    "the audit log ends at entry {} but had reached entry {}",
                    verification.head.seq, kept.seq
                ))
            })?;
        if entry.hash != kept.hash {
            return Err(HostrixError::Conflict(format!(
                "the audit log was rewritten up to entry {}",
                kept.seq
            )));
        }
        Ok(verification)
    }
}

pub mod archive;

#[cfg(test)]
mod tests;
