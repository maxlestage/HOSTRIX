//! What the applications are made of, and the vulnerabilities known in it.
//!
//! - `GET /v1/vulnerabilities`: each application that is shown, with how many
//!   it has;
//! - `GET /v1/apps/:id/vulnerabilities`: those of what each of its
//!   environments runs;
//! - `POST /v1/apps/:id/vulnerabilities/look`: looks them up now;
//! - `PUT`, `DELETE /v1/apps/:id/vulnerabilities/waivers/:advisory`: the
//!   application lives with one, for a time and for a reason. Audited;
//! - `GET /v1/apps/:id/builds/:build/sbom`: what a build is made of
//!   (CycloneDX); `current` is the one production runs;
//! - `GET /v1/apps/:id/builds/:build/provenance`: what made it, signed;
//! - `GET /v1/anomalies[?open=true&limit=]`: what was unusual in the audit
//!   log; `PUT /v1/anomalies/:id` (`{"expected": true}`): someone knows why;
//! - `GET /v1/compliance`, `POST /v1/compliance/look`: what the installation
//!   asks of itself (`[compliance]`), and who does not follow it; the second
//!   writes what changed in the audit log, as each night. Whoever sees the
//!   audit log;
//! - `GET /v1/provenance-key`: the public key that checks it.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{AnomalyRecord, App as AppModel, Build, VulnerabilityWaiver};
use hostrix_permissions::Permission;
use hostrix_security::advisories::{Found, Rating};
use hostrix_security::bill::{self, Built, Signer};
use hostrix_security::compliance::Rule;
use hostrix_security::parts::Parts;
use hostrix_security::watch::{Standing, Watch, parts_of, waived};
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::apps::{audit, on_app};
use crate::auth::{body, require, require_somewhere};
use crate::clusters::param;
use crate::{ApiError, ApiState, state};

/// The name of the key that signs the provenance of the builds.
const BUILDS: &str = "builds";

#[derive(Debug, Serialize)]
struct VulnerabilityView {
    #[serde(flatten)]
    found: Found,
    since: DateTime<Utc>,
    /// Why the application lives with it, and until when.
    waived: Option<WaiverView>,
}

#[derive(Debug, Clone, Serialize)]
struct WaiverView {
    advisory: String,
    reason: String,
    until: DateTime<Utc>,
    created_by: Option<UserId>,
}

impl From<&VulnerabilityWaiver> for WaiverView {
    fn from(waiver: &VulnerabilityWaiver) -> Self {
        Self {
            advisory: waiver.advisory.clone(),
            reason: waiver.reason.clone(),
            until: waiver.until,
            created_by: waiver.created_by,
        }
    }
}

#[derive(Debug, Serialize)]
struct EnvironmentView {
    environment: String,
    build: BuildId,
    /// How many libraries it is made of; null: it was built before they were
    /// read.
    parts: Option<usize>,
    /// The lock files they were read in.
    files: Vec<String>,
    /// When they were last looked up; null: never.
    looked_at: Option<DateTime<Utc>>,
    vulnerabilities: Vec<VulnerabilityView>,
}

#[derive(Debug, Serialize)]
struct AppVulnerabilities {
    /// Who is asked; null: nobody (`[security] vulnerabilities`).
    source: Option<String>,
    environments: Vec<EnvironmentView>,
    /// What it lives with, those over included.
    waivers: Vec<WaiverView>,
}

#[derive(Debug, Serialize)]
struct AppCount {
    app: AppId,
    name: String,
    looked_at: Option<DateTime<Utc>>,
    /// How many of each rating, those it lives with left out.
    counts: BTreeMap<&'static str, usize>,
    /// How many it lives with.
    waived: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WaiverBody {
    reason: String,
    days: i64,
}

fn watch(state: &ApiState) -> Watch {
    let nobody = || {
        Watch::new(
            state.stores.clone(),
            None,
            state.events.clone(),
            Rating::High,
        )
    };
    state.watch.clone().unwrap_or_else(nobody)
}

fn environment(
    standing: Standing,
    waivers: &[VulnerabilityWaiver],
    now: DateTime<Utc>,
) -> EnvironmentView {
    EnvironmentView {
        environment: standing.environment,
        build: standing.build,
        parts: standing.parts.as_ref().map(|parts| parts.parts.len()),
        files: standing.parts.map(|parts| parts.files).unwrap_or_default(),
        looked_at: standing.looked_at,
        vulnerabilities: standing
            .known
            .into_iter()
            .map(|known| VulnerabilityView {
                waived: waived(waivers, &known.found, now).map(Into::into),
                since: known.since,
                found: known.found,
            })
            .collect(),
    }
}

async fn of_app(state: &ApiState, app: AppId) -> Result<AppVulnerabilities, ApiError> {
    let watch = watch(state);
    let waivers = state.stores.security().waivers(app).await?;
    let now = state.stores.clock().now();
    let standing = watch.standing(app).await?.into_iter();
    Ok(AppVulnerabilities {
        source: watch.source().map(str::to_owned),
        environments: standing
            .map(|one| environment(one, &waivers, now))
            .collect(),
        waivers: waivers.iter().map(Into::into).collect(),
    })
}

async fn everything(req: Request) -> Result<Json<Vec<AppCount>>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let state = state(&req);
    let mut out = Vec::new();
    for app in state.stores.apps().list().await? {
        if !crate::incidents::shown(&caller.access, Some(app.id)) {
            continue;
        }
        let all = of_app(state, app.id).await?;
        let mut counts = BTreeMap::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut waived = 0;
        for one in all.environments.iter().flat_map(|e| &e.vulnerabilities) {
            // The same library in two environments is one.
            if !seen.insert((&one.found.part, &one.found.advisory.id)) {
                continue;
            }
            match one.waived {
                Some(_) => waived += 1,
                None => *counts.entry(one.found.advisory.rating.name()).or_default() += 1,
            }
        }
        out.push(AppCount {
            app: app.id,
            name: app.name,
            looked_at: all.environments.iter().filter_map(|e| e.looked_at).min(),
            counts,
            waived,
        });
    }
    Ok(Json(out))
}

async fn one(req: Request) -> Result<Json<AppVulnerabilities>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    Ok(Json(of_app(state(&req), app.id).await?))
}

async fn look(req: Request) -> Result<Json<AppVulnerabilities>, ApiError> {
    let (who, app) = on_app(&req, Permission::Deploy).await?;
    let state = state(&req);
    watch(state).look(&[app.id]).await?;
    audit(
        &req,
        who.user.id,
        "app.vulnerabilities.look",
        &app,
        json!({}),
    )
    .await;
    Ok(Json(of_app(state, app.id).await?))
}

async fn waive(req: Request) -> Result<Json<WaiverView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let wanted: WaiverBody = body(&req).await?;
    let advisory = param(&req, "advisory");
    let by = Some(who.user.id);
    let watch = watch(state(&req));
    let waiver = watch
        .waive(app.id, &advisory, &wanted.reason, wanted.days, by)
        .await?;
    let details = json!({
        "advisory": waiver.advisory, "reason": waiver.reason, "until": waiver.until,
    });
    audit(
        &req,
        who.user.id,
        "app.vulnerabilities.waive",
        &app,
        details,
    )
    .await;
    Ok(Json((&waiver).into()))
}

async fn unwaive(req: Request) -> Result<Json<Value>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let advisory = param(&req, "advisory");
    let store = &state(&req).stores;
    if !store.security().unwaive(app.id, &advisory).await? {
        return Err(HostrixError::not_found("waiver", &advisory).into());
    }
    let details = json!({ "advisory": advisory });
    audit(
        &req,
        who.user.id,
        "app.vulnerabilities.unwaive",
        &app,
        details,
    )
    .await;
    Ok(Json(json!({ "removed": advisory })))
}

/// The build of the path, of the application of the path.
async fn build_of(req: &Request) -> Result<(AppModel, Build), ApiError> {
    let (_, app) = on_app(req, Permission::ViewApps).await?;
    let stores = &state(req).stores;
    let asked = param(req, "build");
    let missing = || ApiError(HostrixError::not_found("build", &asked));
    let id = if asked == "current" {
        let production = stores.environments().production(app.id).await?;
        let release = production.current_release.ok_or_else(missing)?;
        stores.releases().get(release).await?.build
    } else {
        asked.parse::<BuildId>().map_err(|_| missing())?
    };
    let build = stores.builds().get(id).await?;
    if build.app != app.id {
        return Err(missing());
    }
    Ok((app, build))
}

async fn made(req: &Request) -> Result<(Built, Parts), ApiError> {
    let (app, build) = build_of(req).await?;
    let state = state(req);
    let unread = || HostrixError::not_found("list of the libraries of the build", build.id);
    let parts = parts_of(&state.stores, build.id)
        .await?
        .ok_or_else(unread)?;
    let sha256 = build.artifact_sha256.clone().ok_or_else(unread)?;
    let text = |at: DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let builder = state.public_url.clone();
    let built = Built {
        source: app
            .repository
            .map(|name| format!("https://github.com/{name}")),
        app: app.name,
        build: build.id.to_string(),
        commit: build.commit,
        sha256,
        started: text(build.started_at.unwrap_or(build.created_at)),
        finished: build.finished_at.map(text),
        builder: builder.unwrap_or_else(|| "urn:hostrix".into()),
    };
    Ok((built, parts))
}

async fn sbom(req: Request) -> Result<Json<Value>, ApiError> {
    let (built, parts) = made(&req).await?;
    Ok(Json(bill::sbom(&built, &parts)))
}

async fn signer(state: &ApiState) -> HostrixResult<Signer> {
    let none = "this server keeps no secrets (no keyring)";
    let vault = state.secrets.as_ref();
    let vault = vault.ok_or_else(|| HostrixError::Unavailable(none.into()))?;
    Signer::new(vault.data_key(BUILDS).await?.expose())
}

async fn provenance(req: Request) -> Result<Json<Value>, ApiError> {
    let (built, parts) = made(&req).await?;
    let signer = signer(state(&req)).await?;
    Ok(Json(signer.sign(&bill::statement(&built, &parts))))
}

async fn provenance_key(req: Request) -> Result<Json<Value>, ApiError> {
    require_somewhere(&req, Permission::ViewApps).await?;
    let signer = signer(state(&req)).await?;
    Ok(Json(
        json!({ "id": signer.id(), "pem": signer.public_pem() }),
    ))
}

async fn compliance(req: Request) -> Result<Json<Vec<Rule>>, ApiError> {
    require(&req, Permission::ViewAudit).await?;
    Ok(Json(match &state(&req).compliance {
        Some(compliance) => compliance.check().await?,
        None => Vec::new(),
    }))
}

async fn look_at_compliance(req: Request) -> Result<Json<Vec<Rule>>, ApiError> {
    let who = require(&req, Permission::ViewAudit).await?;
    let rules = match &state(&req).compliance {
        Some(compliance) => compliance.look().await?,
        None => Vec::new(),
    };
    let actor = hostrix_database::audit::Actor::User(who.user.id);
    let entry = hostrix_database::audit::NewEntry::new(actor, "compliance.look");
    crate::record(&req, entry).await;
    Ok(Json(rules))
}

/// Something unusual, for the API.
#[derive(Debug, Serialize)]
struct AnomalyView {
    id: i64,
    kind: String,
    level: String,
    message: String,
    user: Option<UserId>,
    ip: Option<String>,
    entries: Value,
    at: DateTime<Utc>,
    state: String,
    decided_by: Option<UserId>,
    decided_at: Option<DateTime<Utc>>,
}

impl From<AnomalyRecord> for AnomalyView {
    fn from(seen: AnomalyRecord) -> Self {
        Self {
            entries: serde_json::from_str(&seen.entries).unwrap_or_default(),
            id: seen.id,
            kind: seen.kind,
            level: seen.level,
            message: seen.message,
            user: seen.user,
            ip: seen.ip,
            at: seen.at,
            state: seen.state,
            decided_by: seen.decided_by,
            decided_at: seen.decided_at,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AnomalyQuery {
    open: bool,
    limit: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct AnomalyAnswer {
    expected: bool,
}

async fn anomalies(req: Request) -> Result<Json<Vec<AnomalyView>>, ApiError> {
    require(&req, Permission::ViewAudit).await?;
    let query: AnomalyQuery = req.query_as().unwrap_or_default();
    let limit = query.limit.unwrap_or(50).clamp(1, 500);
    let store = state(&req).stores.security();
    let seen = store.anomalies(query.open, limit).await?;
    Ok(Json(seen.into_iter().map(Into::into).collect()))
}

async fn answer_anomaly(req: Request) -> Result<Json<AnomalyView>, ApiError> {
    let who = require(&req, Permission::ManageUsers).await?;
    let id = param(&req, "id");
    let id: i64 = id
        .parse()
        .map_err(|_| HostrixError::not_found("anomaly", &id))?;
    let answer: AnomalyAnswer = body(&req).await?;
    let store = state(&req).stores.security();
    let seen = store
        .answer_anomaly(id, answer.expected, who.user.id)
        .await?;
    let actor = hostrix_database::audit::Actor::User(who.user.id);
    let entry = hostrix_database::audit::NewEntry::new(actor, "anomaly.answer");
    let entry = entry
        .target(seen.about.clone())
        .details(json!({ "id": id, "kind": seen.kind, "expected": answer.expected }));
    crate::record(&req, entry).await;
    Ok(Json(seen.into()))
}

/// Adds the routes.
pub(crate) fn routes(app: &mut App) {
    use crate::openapi::operation;
    const ALL: &str = "/v1/vulnerabilities";
    const ONE: &str = "/v1/apps/:id/vulnerabilities";
    const LOOK: &str = "/v1/apps/:id/vulnerabilities/look";
    const WAIVER: &str = "/v1/apps/:id/vulnerabilities/waivers/:advisory";
    const SBOM: &str = "/v1/apps/:id/builds/:build/sbom";
    const PROVENANCE: &str = "/v1/apps/:id/builds/:build/provenance";
    const UNUSUAL: &str = "/v1/anomalies";
    const ONE_UNUSUAL: &str = "/v1/anomalies/:id";
    const RULES: &str = "/v1/compliance";
    const RULES_LOOK: &str = "/v1/compliance/look";
    const KEY: &str = "/v1/provenance-key";
    app.get(ALL, everything).doc(operation("GET", ALL));
    app.get(ONE, one).doc(operation("GET", ONE));
    app.post(LOOK, look).doc(operation("POST", LOOK));
    app.put(WAIVER, waive).doc(operation("PUT", WAIVER));
    app.delete(WAIVER, unwaive).doc(operation("DELETE", WAIVER));
    app.get(SBOM, sbom).doc(operation("GET", SBOM));
    app.get(PROVENANCE, provenance)
        .doc(operation("GET", PROVENANCE));
    app.get(UNUSUAL, anomalies).doc(operation("GET", UNUSUAL));
    app.put(ONE_UNUSUAL, answer_anomaly)
        .doc(operation("PUT", ONE_UNUSUAL));
    app.get(RULES, compliance).doc(operation("GET", RULES));
    app.post(RULES_LOOK, look_at_compliance)
        .doc(operation("POST", RULES_LOOK));
    app.get(KEY, provenance_key).doc(operation("GET", KEY));
}
