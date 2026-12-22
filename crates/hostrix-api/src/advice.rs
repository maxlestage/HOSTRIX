//! Resource intelligence: where an environment is given more than its
//! instances take, what to give it instead, and what that frees.
//!
//! - `GET /v1/apps/:id/environments/:env/advice?days=`: what the instances
//!   of the environment took over the last `days` (7 by default), what it
//!   is given, and the changes advised, each with its reason (who may see
//!   its metrics);
//! - `POST /v1/apps/:id/environments/:env/advice/apply` `{advice}`:
//!   applies the changes of the advice named, as a scale by hand: a new
//!   version of the same build, the one before running until it is
//!   healthy (who may deploy it);
//! - `GET /v1/advice?days=`: every environment the caller may see the
//!   metrics of where something is advised, and what it frees together.
//!
//! HOSTRIX never applies an advice by itself. What is applied is what was
//! read: the advice is worked out again when it is applied, and refused
//! when it is no longer the one named (the environment was scaled since,
//! or took more).

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{App as AppModel, Environment};
use hostrix_metrics::{Advice, Allocation, Observed, Policy, advise, observe, usage};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_environment};
use crate::auth::{body, require_somewhere};
use crate::{ApiError, state};

/// The most days an advice looks back.
const MAX_DAYS: i64 = 90;

/// What is advised for an environment, as the API answers it.
#[derive(Debug, Serialize)]
struct AdviceView {
    /// The application.
    app: String,
    /// The environment.
    environment: String,
    /// The days looked at.
    days: i64,
    /// From when.
    since: DateTime<Utc>,
    /// Until when.
    until: DateTime<Utc>,
    /// Whether it scales by itself: its instances are then left to that.
    autoscaled: bool,
    #[serde(flatten)]
    advice: Advice,
}

/// `days`: 7 by default.
fn days(req: &Request) -> Result<i64, ApiError> {
    match req.query("days") {
        None => Ok(7),
        Some(text) => text
            .parse::<i64>()
            .ok()
            .filter(|days| (1..=MAX_DAYS).contains(days))
            .ok_or_else(|| HostrixError::invalid("`days` is a number from 1 to 90").into()),
    }
}

/// What `environment` is given now: what its release running says; or
/// why it cannot be said.
async fn given(
    req: &Request,
    environment: &Environment,
) -> Result<Result<Allocation, &'static str>, ApiError> {
    let Some(release) = environment.current_release else {
        return Ok(Err("nothing runs in this environment"));
    };
    let release = state(req).stores.releases().get(release).await?;
    let Ok(config) = hostrix_release::ReleaseConfig::parse(&release.config) else {
        return Ok(Err(
            "its release does not say what it is given: deploy it again first",
        ));
    };
    Ok(Ok(Allocation {
        instances: u32::from(config.instances),
        memory_mib: config.limits.memory_mib,
        cpu_millis: config.limits.cpu_millis,
    }))
}

/// What is advised for `environment` of `app` over the last `days`.
async fn advice_for(
    req: &Request,
    app: &AppModel,
    environment: &Environment,
    days: i64,
) -> Result<AdviceView, ApiError> {
    let metrics = state(req)
        .metrics
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server keeps no metrics".into()))?;
    let stores = &state(req).stores;
    let now = Utc::now();
    let since = usage::hour_of(now) - chrono::Duration::hours(days * 24 - 1);
    let until = usage::hour_of(now) + chrono::Duration::hours(1);
    let hours = metrics
        .peaks(environment.id, since, until)
        .await?
        .ok_or_else(|| {
            HostrixError::Unavailable("this server does not keep the hours of use".into())
        })?;
    let bounds = stores.environments().bounds(environment.id).await?;
    let autoscaled = stores
        .environments()
        .autoscaling(environment.id)
        .await?
        .enabled;
    let advice = match given(req, environment).await? {
        Ok(current) => {
            let policy = Policy {
                // Scaling by itself, its instances are its own business.
                min_instances: if autoscaled {
                    current.instances
                } else {
                    u32::try_from(bounds.min_instances).unwrap_or(1)
                },
                ..Policy::default()
            };
            advise(current, observe(&hours), &policy)
        }
        Err(why) => {
            let nothing = Allocation {
                instances: 0,
                memory_mib: None,
                cpu_millis: None,
            };
            let mut advice = advise(nothing, Observed::default(), &Policy::default());
            advice.note = Some(why.to_owned());
            advice
        }
    };
    Ok(AdviceView {
        app: app.name.clone(),
        environment: environment.name.clone(),
        days,
        since,
        until,
        autoscaled,
        advice,
    })
}

async fn environment_advice(req: Request) -> Result<Json<AdviceView>, ApiError> {
    let (_, app, environment) = on_environment(&req, Permission::ViewMetrics).await?;
    let days = days(&req)?;
    Ok(Json(advice_for(&req, &app, &environment, days).await?))
}

/// Which advice to apply: the one read.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyBody {
    /// Its `id`.
    advice: String,
}

/// What was asked of the deployer.
#[derive(Debug, Serialize)]
struct Applied {
    /// The advice applied.
    advice: String,
    /// The scale asked for: only what changes.
    scale: Scale,
}

/// A scale: what is said changes, the rest stays.
#[derive(Debug, Default, Serialize)]
struct Scale {
    instances: Option<u16>,
    memory_mib: Option<u32>,
    cpu_millis: Option<u32>,
}

async fn apply_advice(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let input: ApplyBody = body(&req).await?;
    let days = days(&req)?;
    let view = advice_for(&req, &app, &environment, days).await?;
    let advice = &view.advice;
    if advice.changes.is_empty() {
        return Err(HostrixError::Conflict(format!(
            "nothing to apply: {}",
            advice.note.as_deref().unwrap_or("nothing is advised")
        ))
        .into());
    }
    if input.advice != advice.id {
        return Err(HostrixError::Conflict(format!(
            "the advice is no longer `{}` but `{}`: read it again before applying it",
            input.advice, advice.id
        ))
        .into());
    }
    let changed = |setting: &str| {
        advice
            .changes
            .iter()
            .find(|change| change.setting == setting)
            .map(|change| change.proposed)
    };
    let scale = Scale {
        instances: changed("instances").and_then(|n| u16::try_from(n).ok()),
        memory_mib: changed("memory_mib"),
        cpu_millis: changed("cpu_millis"),
    };
    let stores = &state(&req).stores;
    state(&req).events.publish(Event::new(
        stores.clock().as_ref(),
        Some(app.id),
        EventKind::ScaleRequested {
            environment: environment.name.clone(),
            instances: scale.instances,
            memory_mib: scale.memory_mib,
            cpu_millis: scale.cpu_millis,
        },
    ));
    audit(
        &req,
        who.user.id,
        "environment.advice.apply",
        &app,
        serde_json::json!({
            "environment": environment.name,
            "advice": advice.id,
            "days": days,
            "changes": advice.changes,
            "saving": advice.saving,
        }),
    )
    .await;
    let applied = Applied {
        advice: advice.id.clone(),
        scale,
    };
    Ok((202, Json(applied)).into_response())
}

/// Every advice the caller may read, and what they free together.
#[derive(Debug, Serialize)]
struct Overview {
    /// The days looked at.
    days: i64,
    /// The environments where something is advised: those given too much
    /// first, the most memory freed first.
    advised: Vec<AdviceView>,
    /// What lowering frees, over the environments given too much, in MiB.
    memory_mib: i64,
    /// The same, in thousandths of a CPU.
    cpu_millis: i64,
}

async fn overview(req: Request) -> Result<Json<Overview>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewMetrics).await?;
    let days = days(&req)?;
    let stores = &state(&req).stores;
    let mut advised = Vec::new();
    for app in stores.apps().list().await? {
        for environment in stores.environments().of_app(app.id).await? {
            if !caller.access.allows(
                Permission::ViewMetrics,
                &Place::environment(app.id, environment.id),
            ) {
                continue;
            }
            let view = advice_for(&req, &app, &environment, days).await?;
            if !view.advice.changes.is_empty() {
                advised.push(view);
            }
        }
    }
    advised.sort_by_key(|view| {
        (
            !view.advice.over_allocated,
            -view.advice.saving.memory_mib,
            view.app.clone(),
            view.environment.clone(),
        )
    });
    let freed = |of: fn(&Advice) -> i64| {
        advised
            .iter()
            .filter(|view| view.advice.over_allocated)
            .map(|view| of(&view.advice).max(0))
            .sum()
    };
    Ok(Json(Overview {
        days,
        memory_mib: freed(|advice| advice.saving.memory_mib),
        cpu_millis: freed(|advice| advice.saving.cpu_millis),
        advised,
    }))
}

/// Adds the routes of the advice.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/advice", overview)
        .doc(operation("GET", "/v1/advice"));
    app.get("/v1/apps/:id/environments/:env/advice", environment_advice)
        .doc(operation("GET", "/v1/apps/:id/environments/:env/advice"));
    app.post("/v1/apps/:id/environments/:env/advice/apply", apply_advice)
        .doc(operation(
            "POST",
            "/v1/apps/:id/environments/:env/advice/apply",
        ));
}
