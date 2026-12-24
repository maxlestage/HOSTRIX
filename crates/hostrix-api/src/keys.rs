//! The keys of the server: what they protect, how old they are, and their
//! replacement.
//!
//! - `GET /v1/keys`: each key, by a fingerprint, never by its value.
//! - `POST /v1/keys/rotate`: replaces `secrets` (the master key: every data
//!   key is wrapped again, nothing stops) or `identities` (what signs who
//!   enters the applications).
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
}

#[derive(Debug, Serialize)]
struct KeyView {
    key: KeyKind,
    /// The start of its SHA-256.
    id: String,
    /// `active`, or `retired` once it was replaced.
    state: &'static str,
    /// Since when; null when it is not known.
    since: Option<DateTime<Utc>>,
    /// How many keys it protects, for the master keys.
    wraps: Option<usize>,
    /// Whether `POST /v1/keys/rotate` replaces it.
    rotates: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RotateBody {
    key: KeyKind,
}

#[derive(Debug, Serialize)]
struct RotatedView {
    key: KeyKind,
    id: String,
    /// The one before.
    before: String,
    /// How many keys were wrapped again.
    wrapped: usize,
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
    Some(KeyView {
        key: kind,
        id: digest[..8].iter().map(|b| format!("{b:02x}")).collect(),
        state: "active",
        since: since.map(DateTime::from),
        wraps: None,
        rotates: false,
    })
}

async fn list(req: Request) -> Result<Json<Vec<KeyView>>, ApiError> {
    require(&req, Permission::ViewAudit).await?;
    let state = state(&req);
    let mut out = Vec::new();
    if let Some(vault) = &state.secrets {
        let masters = vault.master_keys().await?.into_iter();
        out.extend(masters.map(|key| KeyView {
            key: KeyKind::Secrets,
            state: if key.active { "active" } else { "retired" },
            since: Some(key.since),
            wraps: Some(key.wraps),
            rotates: key.active,
            id: key.id,
        }));
    }
    if let Some(issuer) = &state.issuer {
        let made = state.stores.objects().data_key(IDENTITIES).await?;
        out.push(KeyView {
            key: KeyKind::Identities,
            id: issuer.id(),
            state: "active",
            since: made.map(|key| key.created_at),
            wraps: None,
            rotates: true,
        });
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
    let rotated = match asked.key {
        KeyKind::Secrets => {
            let done = vault(state)?.rotate_master_key(None).await?;
            RotatedView {
                key: asked.key,
                id: done.id,
                before: done.before,
                wrapped: done.wrapped,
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
            }
        }
        KeyKind::Database | KeyKind::Backups => {
            return Err(HostrixError::invalid(
                "this key is made once: only `secrets` and `identities` are replaced",
            )
            .into());
        }
    };
    let entry = NewEntry::new(Actor::User(who.user.id), "key.rotate")
        .target(match asked.key {
            KeyKind::Secrets => "secrets",
            _ => IDENTITIES,
        })
        .details(json!({
            "id": rotated.id, "before": rotated.before, "wrapped": rotated.wrapped,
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
