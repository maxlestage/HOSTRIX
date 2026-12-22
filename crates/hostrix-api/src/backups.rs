//! The backups an application has of its own (besides those of the whole
//! server).
//!
//! - `GET /v1/apps/:id/backups`: its policy, its backups, how they go and
//!   when the next one is due (viewers and above);
//! - `PUT /v1/apps/:id/backups`: how often, what is kept, on which
//!   destinations (who manages the application). Audited;
//! - `POST /v1/apps/:id/backups`: one now, in the background (who deploys
//!   it). Audited.

use chrono::{DateTime, Utc};
use hostrix_backup::{AppBackups, Health, Standing};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{AppBackup, names_in};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app};
use crate::auth::body;
use crate::{ApiError, state};

fn backups(req: &Request) -> Result<AppBackups, ApiError> {
    state(req).backups.clone().ok_or_else(|| {
        HostrixError::Unavailable(
            "no backup destination is configured ([backups] of hostrix.toml)".into(),
        )
        .into()
    })
}

/// The policy, as asked and answered.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    enabled: bool,
    every_hours: i64,
    keep_last: i64,
    keep_daily: i64,
    keep_weekly: i64,
    keep_monthly: i64,
    /// Empty: every destination.
    #[serde(default)]
    destinations: Vec<String>,
}

#[derive(Serialize)]
struct BackupView {
    name: String,
    taken_at: DateTime<Utc>,
    took_secs: i64,
    bytes: i64,
    destinations: Vec<String>,
}

impl From<AppBackup> for BackupView {
    fn from(backup: AppBackup) -> Self {
        BackupView {
            destinations: names_in(&backup.kept_on),
            name: backup.name,
            taken_at: backup.taken_at,
            took_secs: backup.took_secs,
            bytes: backup.bytes,
        }
    }
}

#[derive(Serialize)]
struct BackupsView {
    health: Health,
    policy: Policy,
    /// Those a policy may name.
    destinations: Vec<String>,
    next_at: Option<DateTime<Utc>>,
    running: bool,
    error: Option<String>,
    backups: Vec<BackupView>,
}

fn view(own: &AppBackups, standing: Standing) -> BackupsView {
    let policy = standing.policy;
    BackupsView {
        health: standing.health,
        policy: Policy {
            enabled: policy.enabled,
            every_hours: policy.every_hours,
            keep_last: policy.keep_last,
            keep_daily: policy.keep_daily,
            keep_weekly: policy.keep_weekly,
            keep_monthly: policy.keep_monthly,
            destinations: names_in(&policy.destinations),
        },
        destinations: own.destinations(),
        next_at: standing.next_at,
        running: standing.running,
        error: standing.error,
        backups: standing.backups.into_iter().map(Into::into).collect(),
    }
}

async fn list_backups(req: Request) -> Result<Json<BackupsView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let own = backups(&req)?;
    let standing = own.standing(app.id).await?;
    Ok(Json(view(&own, standing)))
}

async fn set_policy(req: Request) -> Result<Json<BackupsView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let own = backups(&req)?;
    let input: Policy = body(&req).await?;
    let stores = &state(&req).stores;
    let mut policy = stores.backups().policy(app.id).await?;
    policy.enabled = input.enabled;
    policy.every_hours = input.every_hours;
    policy.keep_last = input.keep_last;
    policy.keep_daily = input.keep_daily;
    policy.keep_weekly = input.keep_weekly;
    policy.keep_monthly = input.keep_monthly;
    policy.destinations = own.choose(&input.destinations)?;
    stores.backups().set_policy(policy).await?;
    audit(
        &req,
        who.user.id,
        "app.backup_policy",
        &app,
        serde_json::to_value(&input).unwrap_or_default(),
    )
    .await;
    let standing = own.standing(app.id).await?;
    Ok(Json(view(&own, standing)))
}

async fn back_up_now(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::Deploy).await?;
    let own = backups(&req)?;
    let before = own.standing(app.id).await?;
    if before.running {
        return Err(
            HostrixError::Conflict(format!("{} is already being backed up", app.name)).into(),
        );
    }
    if own.is_empty(app.id)? {
        return Err(HostrixError::Conflict(format!(
            "{} has no volume: there is nothing to back up",
            app.name
        ))
        .into());
    }
    audit(&req, who.user.id, "app.backup", &app, serde_json::json!({})).await;
    let mut answer = view(&own, before);
    answer.running = true;
    // Large volumes take minutes: how it went is in the list, and alerted
    // when it fails.
    tokio::spawn(async move {
        if let Err(error) = own.run(app.id).await {
            tracing::error!(app = %app.name, %error, "the backup asked for failed");
        }
    });
    Ok(Response::new().status(202).json(&answer))
}

/// Adds the routes of the backups.
pub fn routes(app: &mut App) {
    app.get("/v1/apps/:id/backups", list_backups)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/backups"));
    app.put("/v1/apps/:id/backups", set_policy)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/backups"));
    app.post("/v1/apps/:id/backups", back_up_now)
        .doc(crate::openapi::operation("POST", "/v1/apps/:id/backups"));
}
