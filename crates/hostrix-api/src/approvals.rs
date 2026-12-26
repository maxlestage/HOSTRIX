//! Everything that waits for the answer of the person who asks.
//!
//! `GET /v1/approvals`: the repairs HOSTRIX asks to make, what it recommends
//! and the measures of the security incidents, in one list: what is asked,
//! why, how sure it is, what it risks and costs, how to go back, until when;
//! and where to answer. Only what the caller may answer now: each is still
//! answered by its own route, which checks it again.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_healing::advisor::{self, Order};
use hostrix_healing::{Action, Risk, state as repair};
use hostrix_permissions::{Permission, Place};
use hostrix_security::incidents::Measure;
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::auth::caller;
use crate::{ApiError, state};

/// Something that waits for an answer.
#[derive(Debug, Serialize)]
struct Approval {
    /// `repair`, `recommendation` or `measure`.
    kind: &'static str,
    id: i64,
    /// What would be done: `restart`, `scale`, `lock_account`…
    action: String,
    /// What a scale would give.
    order: Option<Order>,
    subject: String,
    app: Option<AppId>,
    /// Why it is asked.
    why: String,
    evidence: Vec<String>,
    /// How sure it is, in percent.
    confidence: Option<i64>,
    risk: Risk,
    /// What it changes to what is paid a month, in millionths, at most.
    monthly_cost: Option<i64>,
    currency: Option<String>,
    /// How to go back.
    rollback: Option<String>,
    asked_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    /// Where to answer: a `POST` with `decision`, `approve` or `refuse`,
    /// and `conditions` as they are here, when there are some.
    answer: String,
    conditions: Option<String>,
}

async fn list(req: Request) -> Result<Json<Vec<Approval>>, ApiError> {
    let access = caller(&req).await?.access;
    let state = state(&req);
    let now = state.stores.now();
    let mut all = Vec::new();
    // Without what answers them, there is nobody to ask.
    if let Some(healer) = &state.healer {
        for one in state.stores.repairs().open().await? {
            let answered = one.state != repair::ASKED
                || !crate::incidents::shown(&access, one.app)
                || !crate::repairs::answerable(&access, &one);
            if answered {
                continue;
            }
            let action = Action::named(&one.action);
            all.push(Approval {
                kind: "repair",
                id: one.id,
                order: None,
                subject: one.subject,
                app: one.app,
                why: one.symptom,
                evidence: serde_json::from_str(&one.evidence).unwrap_or_default(),
                confidence: Some(one.confidence),
                risk: crate::repairs::risk_of(action),
                monthly_cost: None,
                currency: None,
                rollback: None,
                asked_at: one.created_at,
                expires_at: one.created_at + healer.answer_within(),
                answer: format!("/v1/repairs/{}", one.id),
                action: one.action,
                conditions: None,
            });
        }
    }
    if state.advisor.is_some() {
        let store = state.stores.recommendations();
        for one in store.in_states(&[advisor::stage::OPEN]).await? {
            if one.expires_at <= now || !crate::recommendations::answerable(&access, &one) {
                continue;
            }
            let order = serde_json::from_str::<Order>(&one.action).ok();
            all.push(Approval {
                kind: "recommendation",
                id: one.id,
                action: match order {
                    Some(Order::Scale { .. }) => "scale",
                    Some(Order::Restart) => "restart",
                    Some(Order::Look) | None => "look",
                }
                .to_owned(),
                order,
                subject: one.subject,
                app: one.app,
                why: one.cause,
                evidence: serde_json::from_str(&one.evidence).unwrap_or_default(),
                confidence: Some(one.confidence),
                risk: if one.risk == "safe" {
                    Risk::Safe
                } else {
                    Risk::Interrupts
                },
                monthly_cost: one.cost,
                currency: one.currency,
                rollback: Some(one.rollback),
                asked_at: one.created_at,
                expires_at: one.expires_at,
                answer: format!("/v1/recommendations/{}", one.id),
                conditions: Some(one.conditions),
            });
        }
    }
    if access.allows(Permission::LockUsers, &Place::INSTALLATION) {
        let security = state.stores.security();
        for incident in security.incidents(true, 100).await? {
            for one in security.containments(incident.id).await? {
                if one.state != "asked" || one.expires_at <= now {
                    continue;
                }
                // The account may be gone: there is nothing left to contain.
                let Ok(user) = state.stores.users().get(one.user).await else {
                    continue;
                };
                if access.check_lock(user.role).is_err() {
                    continue;
                }
                let known = Measure::named(&one.measure);
                all.push(Approval {
                    kind: "measure",
                    id: one.id,
                    action: one.measure,
                    order: None,
                    subject: user.email,
                    app: None,
                    why: one.why,
                    evidence: vec![incident.title.clone()],
                    confidence: incident.confidence,
                    risk: Risk::Interrupts,
                    monthly_cost: None,
                    currency: None,
                    rollback: known.map(|known| known.undone().to_owned()),
                    asked_at: one.asked_at,
                    expires_at: one.expires_at,
                    answer: format!("/v1/security-incidents/{}/measures/{}", incident.id, one.id),
                    conditions: None,
                });
            }
        }
    }
    all.sort_by_key(|one| one.expires_at);
    Ok(Json(all))
}

/// Adds the route.
pub fn routes(app: &mut App) {
    app.get("/v1/approvals", list)
        .doc(crate::openapi::operation("GET", "/v1/approvals"));
}
