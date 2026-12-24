//! The keys of the server: what they protect, how old they are, and their
//! replacement.
//!
//! - `GET /v1/keys`: each key, by a fingerprint, never by its value.
//! - `POST /v1/keys/rotate`: replaces `secrets` (the master key: every data
//!   key is wrapped again, nothing stops), `identities` (what signs who
//!   enters the applications) or `nodes` (the authority of the nodes and of
//!   the regions: the two are trusted until each has its next certificate).
//! - `DELETE /v1/keys/retired`: forgets the master keys replaced, kept until
//!   then for the backups made with them.
//!
//! The key of the database and the one of the backups are made once: they
//! are listed, to compare a copy kept elsewhere with what is in use.

use std::path::Path;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_oidc::issuer::Issuer;
use hostrix_permissions::Permission;
use hostrix_secrets::Vault;
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::auth::{body, require};
use crate::{ApiError, ApiState, record, state};

/// The name of the key that signs who enters the applications.
pub const IDENTITIES: &str = "identities";

/// What a key protects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum KeyKind {
    /// The secrets, and the keys of the buckets and of the databases.
    Secrets,
    /// Who enters the applications, signed.
    Identities,
    /// The database of HOSTRIX.
    Database,
    /// The backups.
    Backups,
    /// The certificates of the nodes and of the regions.
    Nodes,
}

#[derive(Debug, Serialize)]
struct KeyView {
    key: KeyKind,
    /// The start of its SHA-256.
    id: String,
    /// `active`, `next` while it takes the place of the one in use, or
    /// `retired` once it was replaced.
    state: &'static str,
    /// Since when; null when it is not known.
    since: Option<DateTime<Utc>>,
    /// How many keys it protects, for the master keys.
    wraps: Option<usize>,
    /// Whether `POST /v1/keys/rotate` replaces it.
    rotates: bool,
    /// When it ends, for the authority of the nodes: it is replaced by itself
    /// a year before.
    ends: Option<DateTime<Utc>>,
    /// The nodes and the regions that do not have a certificate of the next
    /// one yet.
    awaited: Vec<String>,
}

impl KeyView {
    fn new(key: KeyKind, id: String) -> Self {
        Self {
            key,
            id,
            state: "active",
            since: None,
            wraps: None,
            rotates: false,
            ends: None,
            awaited: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RotateBody {
    key: KeyKind,
    /// Ends the replacement of the authority of the nodes without those still
    /// awaited.
    #[serde(default)]
    leave: bool,
}

#[derive(Debug, Serialize)]
struct RotatedView {
    key: KeyKind,
    id: String,
    /// The one before.
    before: String,
    /// How many keys were wrapped again.
    wrapped: usize,
    /// The nodes and the regions still awaited, or left.
    awaited: Vec<String>,
}

fn at(seconds: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(seconds, 0)
}

fn vault(state: &ApiState) -> HostrixResult<&Vault> {
    let none = "this server keeps no secrets (no keyring)";
    let vault = state.secrets.as_ref();
    vault.ok_or_else(|| HostrixError::Unavailable(none.into()))
}

/// What signs who enters the applications of the HOSTRIX at `url`.
pub async fn issuer(vault: &Vault, url: &str, clock: SharedClock) -> HostrixResult<Issuer> {
    let seed = vault.data_key(IDENTITIES).await?;
    Issuer::new(seed.expose(), url, clock)
}

/// The key of `file`; `None` when it is not there (given by the
/// configuration, or never made).
fn on_disk(kind: KeyKind, file: &Path) -> Option<KeyView> {
    let text = std::fs::read(file).ok()?;
    let digest = Sha256::digest(text.trim_ascii());
    let since = file.metadata().and_then(|m| m.modified()).ok();
    let id = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    Some(KeyView {
        since: since.map(DateTime::from),
        ..KeyView::new(kind, id)
    })
}

async fn list(req: Request) -> Result<Json<Vec<KeyView>>, ApiError> {
    require(&req, Permission::ViewAudit).await?;
    let state = state(&req);
    let mut out = Vec::new();
    if let Some(vault) = &state.secrets {
        let masters = vault.master_keys().await?.into_iter();
        out.extend(masters.map(|key| KeyView {
            state: if key.active { "active" } else { "retired" },
            since: Some(key.since),
            wraps: Some(key.wraps),
            rotates: key.active,
            ..KeyView::new(KeyKind::Secrets, key.id)
        }));
    }
    if let Some(issuer) = &state.issuer {
        let made = state.stores.objects().data_key(IDENTITIES).await?;
        out.push(KeyView {
            since: made.map(|key| key.created_at),
            rotates: true,
            ..KeyView::new(KeyKind::Identities, issuer.id())
        });
    }
    if let Some(nodes) = &state.nodes {
        let authority = nodes.authority().await?;
        let of = |one: hostrix_agent_protocol::tls::Described| KeyView {
            since: at(one.since),
            ends: at(one.ends),
            ..KeyView::new(KeyKind::Nodes, one.id)
        };
        out.push(KeyView {
            rotates: authority.next.is_none(),
            ..of(authority.active)
        });
        out.extend(authority.next.map(|next| KeyView {
            state: "next",
            awaited: authority.awaited,
            ..of(next)
        }));
    }
    if let Some(dir) = state.key_files.clone() {
        let read = move || {
            [
                (KeyKind::Database, "database.key"),
                (KeyKind::Backups, "backup.key"),
            ]
            .into_iter()
            .filter_map(|(kind, file)| on_disk(kind, &dir.join(file)))
            .collect::<Vec<_>>()
        };
        let found = tokio::task::spawn_blocking(read).await;
        out.extend(found.map_err(|e| HostrixError::other(e.to_string()))?);
    }
    Ok(Json(out))
}

async fn rotate(req: Request) -> Result<Json<RotatedView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let asked: RotateBody = body(&req).await?;
    let state = state(&req);
    if asked.leave && asked.key != KeyKind::Nodes {
        return Err(HostrixError::invalid("`leave` is for the key `nodes`").into());
    }
    let rotated = match asked.key {
        KeyKind::Secrets => {
            let done = vault(state)?.rotate_master_key(None).await?;
            RotatedView {
                key: asked.key,
                id: done.id,
                before: done.before,
                wrapped: done.wrapped,
                awaited: Vec::new(),
            }
        }
        KeyKind::Identities => {
            let none = "this HOSTRIX has no address (`api.public_url`)";
            let issuer = state.issuer.as_ref();
            let issuer = issuer.ok_or_else(|| HostrixError::Unavailable(none.into()))?;
            let vault = vault(state)?;
            let before = issuer.id();
            vault.forget_data_key(IDENTITIES).await?;
            issuer.renew(vault.data_key(IDENTITIES).await?.expose())?;
            RotatedView {
                key: asked.key,
                id: issuer.id(),
                before,
                wrapped: 0,
                awaited: Vec::new(),
            }
        }
        KeyKind::Nodes => {
            let none = "this server has no nodes (`[cluster] listen`)";
            let nodes = state.nodes.as_ref();
            let nodes = nodes.ok_or_else(|| HostrixError::Unavailable(none.into()))?;
            let before = nodes.authority().await?.active.id;
            let awaited = if asked.leave {
                nodes.leave_behind().await?
            } else {
                nodes.replace_authority().await?.awaited
            };
            let now = nodes.authority().await?;
            RotatedView {
                key: asked.key,
                id: now.next.unwrap_or(now.active).id,
                before,
                wrapped: 0,
                awaited,
            }
        }
        KeyKind::Database | KeyKind::Backups => {
            return Err(HostrixError::invalid(
                "this key is made once: only `secrets`, `identities` and `nodes` are replaced",
            )
            .into());
        }
    };
    let entry = NewEntry::new(Actor::User(who.user.id), "key.rotate")
        .target(match asked.key {
            KeyKind::Secrets => "secrets",
            KeyKind::Nodes => "nodes",
            _ => IDENTITIES,
        })
        .details(json!({
            "id": rotated.id, "before": rotated.before, "wrapped": rotated.wrapped,
            "awaited": rotated.awaited, "leave": asked.leave,
        }));
    record(&req, entry).await;
    Ok(Json(rotated))
}

async fn forget(req: Request) -> Result<Json<serde_json::Value>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let ids = vault(state(&req))?.forget_retired(None).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "key.forget")
        .target("secrets")
        .details(json!({ "ids": ids }));
    record(&req, entry).await;
    Ok(Json(json!({ "forgotten": ids })))
}

/// Adds the routes.
pub(crate) fn routes(app: &mut App) {
    use crate::openapi::operation;
    const ALL: &str = "/v1/keys";
    const ROTATE: &str = "/v1/keys/rotate";
    const RETIRED: &str = "/v1/keys/retired";
    app.get(ALL, list).doc(operation("GET", ALL));
    app.post(ROTATE, rotate).doc(operation("POST", ROTATE));
    app.delete(RETIRED, forget)
        .doc(operation("DELETE", RETIRED));
}
