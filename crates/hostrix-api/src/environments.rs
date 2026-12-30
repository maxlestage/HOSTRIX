//! The environments of the applications: `production`, and as many others
//! as wanted (`development`, `staging`, `preview-42`…), each with its
//! settings, its secrets (`NAME@environment`), its domains, its releases
//! and its deployments.
//!
//! - `GET /v1/apps/:id/environments`: each one, its release and its
//!   settings (viewers and above);
//! - `POST /v1/apps/:id/environments` `{name, from?, branch?, auto_deploy?,
//!   instances?, memory_mib?, cpu_millis?, env?}`: adds one, like `from`
//!   where nothing is said (developers and above);
//! - `PUT /v1/apps/:id/environments/:env` `{branch?, …}`: replaces its
//!   settings, from its next deployment;
//! - `DELETE /v1/apps/:id/environments/:env`: deletes one but production,
//!   its domains and settings; its instances stop (admins and owners);
//! - `POST /v1/apps/:id/environments/:env/deploy` `{commit?, rebuild?}`:
//!   deploys it, the tip of its branch when no commit is given, built again
//!   even when nothing changed with `rebuild` (developers and above);
//! - `PUT /v1/apps/:id/environments/:env/hook`: gives the address another
//!   service calls to have it built and deployed again (`crate::hooks`);
//!   `DELETE`: takes it back (developers and above);
//! - `POST /v1/apps/:id/environments/:env/scale` `{instances?, memory_mib?,
//!   cpu_millis?}`: scales it by hand, within its bounds: the release
//!   running is made again with these, nothing rebuilt, and the next
//!   deployments keep them (developers and above);
//! - `PUT /v1/apps/:id/environments/:env/bounds` `{min_instances,
//!   max_instances}`: the fewest and the most instances it may run
//!   (developers and above);
//! - `PUT /v1/apps/:id/environments/:env/closed` `{message?}`: closes its
//!   site for works, its visitors reading the message and its people still
//!   coming in; `DELETE`: opens it again (developers and above);
//! - `PUT /v1/apps/:id/environments/:env/password` `{password}`: asks its
//!   visitors for this password; `DELETE`: for none any more (developers and
//!   above);
//! - `GET /v1/apps/:id/autoscaling`, `PUT` `{enabled, cpu_high_percent,
//!   cpu_low_percent, out_after_secs, in_after_secs, cooldown_secs}`: how
//!   production scales by itself, within its bounds (viewers; developers
//!   and above to change it). On one server it is never high availability,
//!   and the answer says so;
//! - `GET /v1/apps/:id/previews`: the previews of its pull requests, each
//!   with its address, its commit, its health and when it goes.
//!
//! Every change is audited.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use hostrix_contracts::events::{Event, EventKind};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::models::{
    AutoscalePolicy, ClosedSite, Environment, EnvironmentSettings, ScaleBounds,
};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app, on_environment, on_production, seen_app};
use crate::auth::body;
use crate::{ApiError, state};

/// What an environment changes, as read and written.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    auto_deploy: bool,
    #[serde(default)]
    instances: Option<i64>,
    #[serde(default)]
    memory_mib: Option<i64>,
    #[serde(default)]
    cpu_millis: Option<i64>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

impl Settings {
    fn of(record: &EnvironmentSettings) -> Self {
        Settings {
            branch: record.branch.clone(),
            auto_deploy: record.auto_deploy,
            instances: record.instances,
            memory_mib: record.memory_mib,
            cpu_millis: record.cpu_millis,
            env: serde_json::from_str(&record.env).unwrap_or_default(),
        }
    }

    fn into_record(self, mut record: EnvironmentSettings) -> HostrixResult<EnvironmentSettings> {
        record.branch = self.branch;
        record.auto_deploy = self.auto_deploy;
        record.instances = self.instances;
        record.memory_mib = self.memory_mib;
        record.cpu_millis = self.cpu_millis;
        record.env =
            serde_json::to_string(&self.env).map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(record)
    }
}

#[derive(Serialize)]
struct EnvironmentView {
    id: EnvironmentId,
    name: String,
    current_release: Option<ReleaseId>,
    created_at: DateTime<Utc>,
    settings: Settings,
    bounds: Bounds,
    /// Why it is closed for works; none: it is open.
    closed: Option<Closed>,
    /// Since when it asks its visitors for a password; none: it does not.
    locked_since: Option<DateTime<Utc>>,
    /// The address that deploys it; none: it has none.
    hook: Option<crate::hooks::HookView>,
}

/// An environment closed for works.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Closed {
    /// What its visitors read; empty: what HOSTRIX says by itself.
    message: String,
    since: DateTime<Utc>,
}

impl From<ClosedSite> for Closed {
    fn from(site: ClosedSite) -> Self {
        Closed {
            message: site.message,
            since: site.since,
        }
    }
}

/// The fewest and the most instances of an environment.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bounds {
    min_instances: i64,
    max_instances: i64,
}

impl Bounds {
    fn of(record: &ScaleBounds) -> Self {
        Bounds {
            min_instances: record.min_instances,
            max_instances: record.max_instances,
        }
    }
}

async fn view(req: &Request, environment: &Environment) -> HostrixResult<EnvironmentView> {
    let settings = state(req)
        .stores
        .environments()
        .settings(environment.id)
        .await?;
    let bounds = state(req)
        .stores
        .environments()
        .bounds(environment.id)
        .await?;
    Ok(EnvironmentView {
        id: environment.id,
        name: environment.name.clone(),
        current_release: environment.current_release,
        created_at: environment.created_at,
        settings: Settings::of(&settings),
        bounds: Bounds::of(&bounds),
        closed: state(req)
            .stores
            .environments()
            .closed(environment.id)
            .await?
            .map(Closed::from),
        locked_since: state(req)
            .stores
            .environments()
            .asked(environment.id)
            .await?
            .map(|asked| asked.since),
        hook: state(req)
            .stores
            .environments()
            .hook(environment.id)
            .await?
            .map(Into::into),
    })
}

async fn list_environments(req: Request) -> Result<Json<Vec<EnvironmentView>>, ApiError> {
    let (caller, app) = seen_app(&req).await?;
    let mut views = Vec::new();
    for environment in state(&req).stores.environments().of_app(app.id).await? {
        // Whoever was given one environment is shown that one only.
        let place = Place::environment(app.id, environment.id);
        if caller.access.allows(Permission::ViewApps, &place) {
            views.push(view(&req, &environment).await?);
        }
    }
    Ok(Json(views))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewEnvironment {
    name: String,
    /// Another one, whose settings it takes where they are not said.
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    auto_deploy: bool,
    #[serde(default)]
    instances: Option<i64>,
    #[serde(default)]
    memory_mib: Option<i64>,
    #[serde(default)]
    cpu_millis: Option<i64>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

async fn create_environment(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let input: NewEnvironment = body(&req).await?;
    let stores = &state(&req).stores;
    let like = match &input.from {
        Some(other) => {
            let other = stores.environments().named(app.id, other).await?;
            Settings::of(&stores.environments().settings(other.id).await?)
        }
        None => Settings::default(),
    };
    let environment = stores.environments().create(app.id, &input.name).await?;
    let mut env = like.env;
    env.extend(input.env);
    let settings = Settings {
        branch: input.branch.or(like.branch),
        auto_deploy: input.auto_deploy,
        instances: input.instances.or(like.instances),
        memory_mib: input.memory_mib.or(like.memory_mib),
        cpu_millis: input.cpu_millis.or(like.cpu_millis),
        env,
    };
    let record = settings.into_record(stores.environments().settings(environment.id).await?)?;
    if let Err(error) = stores.environments().set_settings(record).await {
        // Nothing half made.
        let _ = stores.environments().delete(environment.id).await;
        return Err(error.into());
    }
    // Its sub-domain under the base domain, routed from its first release.
    if let Some(domains) = &state(&req).domains
        && let Err(error) = domains.add_automatic_to(app.id, &environment.name).await
    {
        tracing::warn!(app = %app.name, environment = %environment.name, %error, "no automatic sub-domain");
    }
    audit(
        &req,
        who.user.id,
        "environment.create",
        &app,
        serde_json::json!({ "environment": environment.name }),
    )
    .await;
    Ok((201, Json(view(&req, &environment).await?)).into_response())
}

async fn update_environment(req: Request) -> Result<Json<EnvironmentView>, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::ManageApps).await?;
    let input: Settings = body(&req).await?;
    let stores = &state(&req).stores;
    let record = input.into_record(stores.environments().settings(environment.id).await?)?;
    stores.environments().set_settings(record).await?;
    audit(
        &req,
        who.user.id,
        "environment.update",
        &app,
        serde_json::json!({ "environment": environment.name }),
    )
    .await;
    Ok(Json(view(&req, &environment).await?))
}

async fn delete_environment(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::DeleteApps).await?;
    let stores = &state(&req).stores;
    stores.environments().delete(environment.id).await?;
    state(&req).events.publish(Event::new(
        stores.clock().as_ref(),
        Some(app.id),
        EventKind::EnvironmentDeleted {
            environment: environment.id,
            name: environment.name.clone(),
        },
    ));
    audit(
        &req,
        who.user.id,
        "environment.delete",
        &app,
        serde_json::json!({ "environment": environment.name }),
    )
    .await;
    Ok(Response::new().status(204))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deploy {
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    rebuild: bool,
}

/// A deployment asked for.
#[derive(Serialize)]
pub(crate) struct DeployAsked {
    pub(crate) environment: String,
    pub(crate) commit: Option<String>,
    pub(crate) rebuild: bool,
}

async fn deploy_environment(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let input: Deploy = body(&req).await?;
    if let Some(commit) = &input.commit
        && !(commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(HostrixError::invalid(format!(
            "{commit:?} is not a commit hash (40 hexadecimal digits)"
        ))
        .into());
    }
    let stores = &state(&req).stores;
    stores.installations().deployable(&app).await?;
    state(&req).events.publish(Event::new(
        stores.clock().as_ref(),
        Some(app.id),
        EventKind::DeployRequested {
            environment: environment.name.clone(),
            commit: input.commit.clone(),
            rebuild: input.rebuild,
            hook: false,
        },
    ));
    audit(
        &req,
        who.user.id,
        "environment.deploy",
        &app,
        serde_json::json!({
            "environment": environment.name,
            "commit": input.commit,
            "rebuild": input.rebuild,
        }),
    )
    .await;
    Ok((
        202,
        Json(DeployAsked {
            environment: environment.name,
            commit: input.commit,
            rebuild: input.rebuild,
        }),
    )
        .into_response())
}

/// A scale asked by hand.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScaleBody {
    #[serde(default)]
    instances: Option<u16>,
    #[serde(default)]
    memory_mib: Option<u32>,
    #[serde(default)]
    cpu_millis: Option<u32>,
}

async fn scale_environment(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let input: ScaleBody = body(&req).await?;
    if input.instances.is_none() && input.memory_mib.is_none() && input.cpu_millis.is_none() {
        return Err(HostrixError::invalid("say instances, memory_mib or cpu_millis").into());
    }
    let stores = &state(&req).stores;
    // Checked now, as the deployer will: a clear answer before anything.
    let bounds = stores.environments().bounds(environment.id).await?;
    if let Some(instances) = input.instances
        && !(bounds.min_instances..=bounds.max_instances).contains(&i64::from(instances))
    {
        return Err(HostrixError::invalid(format!(
            "{instances} instances: {} keeps from {} to {}",
            environment.name, bounds.min_instances, bounds.max_instances
        ))
        .into());
    }
    if input
        .memory_mib
        .is_some_and(|m| !(16..=1024 * 1024).contains(&m))
    {
        return Err(HostrixError::invalid("memory_mib: from 16 to 1048576").into());
    }
    if input
        .cpu_millis
        .is_some_and(|c| !(10..=1024 * 1000).contains(&c))
    {
        return Err(HostrixError::invalid("cpu_millis: from 10 to 1024000").into());
    }
    state(&req).events.publish(Event::new(
        stores.clock().as_ref(),
        Some(app.id),
        EventKind::ScaleRequested {
            environment: environment.name.clone(),
            instances: input.instances,
            memory_mib: input.memory_mib,
            cpu_millis: input.cpu_millis,
        },
    ));
    audit(
        &req,
        who.user.id,
        "environment.scale",
        &app,
        serde_json::json!({ "environment": environment.name, "scale": input }),
    )
    .await;
    Ok((202, Json(input)).into_response())
}

async fn set_bounds(req: Request) -> Result<Json<Bounds>, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let input: Bounds = body(&req).await?;
    let stores = &state(&req).stores;
    let mut record = stores.environments().bounds(environment.id).await?;
    record.min_instances = input.min_instances;
    record.max_instances = input.max_instances;
    let saved = stores.environments().set_bounds(record).await?;
    audit(
        &req,
        who.user.id,
        "environment.bounds",
        &app,
        serde_json::json!({ "environment": environment.name, "min": saved.min_instances, "max": saved.max_instances }),
    )
    .await;
    Ok(Json(Bounds::of(&saved)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Close {
    /// What the visitors read.
    #[serde(default)]
    message: String,
}

async fn close_site(req: Request) -> Result<Json<Closed>, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let input: Close = body(&req).await?;
    let environments = state(&req).stores.environments();
    let site = environments.close(environment.id, &input.message).await?;
    let details = serde_json::json!({ "environment": environment.name, "message": site.message });
    audit(&req, who.user.id, "environment.close", &app, details).await;
    site_changed(&req, &app, &environment, true);
    Ok(Json(site.into()))
}

async fn open_site(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let environments = state(&req).stores.environments();
    let changed = environments.open(environment.id).await?;
    let details = serde_json::json!({ "environment": environment.name });
    audit(&req, who.user.id, "environment.open", &app, details).await;
    if changed {
        site_changed(&req, &app, &environment, false);
    }
    Ok(Response::new().status(204))
}

/// The shortest password of a site: only its page tries them, a few at a
/// time.
const SITE_PASSWORD: usize = 6;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    /// What its visitors type.
    password: Secret<String>,
}

#[derive(Serialize)]
struct Locked {
    locked_since: DateTime<Utc>,
}

async fn lock_site(req: Request) -> Result<Json<Locked>, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let input: Lock = body(&req).await?;
    let password = input.password.expose().trim();
    if password.chars().count() < SITE_PASSWORD || password.contains(char::is_control) {
        return Err(ApiError(HostrixError::invalid(format!(
            "password: {SITE_PASSWORD} characters at the least"
        ))));
    }
    let hash = hostrix_auth::hash_password(password).await?;
    let environments = state(&req).stores.environments();
    let asked = environments.lock(environment.id, hash).await?;
    let details = serde_json::json!({ "environment": environment.name });
    audit(&req, who.user.id, "environment.lock", &app, details).await;
    let closed = environments.closed(environment.id).await?.is_some();
    site_changed(&req, &app, &environment, closed);
    Ok(Json(Locked {
        locked_since: asked.since,
    }))
}

async fn unlock_site(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let environments = state(&req).stores.environments();
    let changed = environments.unlock(environment.id).await?;
    if !changed && environments.asked(environment.id).await?.is_some() {
        return Err(ApiError(HostrixError::Conflict(
            "a preview asks for the password of production: take that one away, or give this one \
             its own"
                .into(),
        )));
    }
    let details = serde_json::json!({ "environment": environment.name });
    audit(&req, who.user.id, "environment.unlock", &app, details).await;
    if changed {
        let closed = environments.closed(environment.id).await?.is_some();
        site_changed(&req, &app, &environment, closed);
    }
    Ok(Response::new().status(204))
}

fn site_changed(
    req: &Request,
    app: &hostrix_database::models::App,
    environment: &Environment,
    closed: bool,
) {
    let state = state(req);
    state.events.publish(Event::new(
        state.stores.clock().as_ref(),
        Some(app.id),
        EventKind::SiteChanged {
            environment: environment.name.clone(),
            closed,
        },
    ));
}

/// What is true of automatic scaling on one server, said with each policy.
pub const ONE_SERVER: &str = "Instances on one server share its CPU and memory: more instances help \
     an application that cannot use several cores by itself; they never make it highly available.";

/// How production scales by itself, as written.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    enabled: bool,
    cpu_high_percent: i64,
    cpu_low_percent: i64,
    out_after_secs: i64,
    in_after_secs: i64,
    cooldown_secs: i64,
}

#[derive(Serialize)]
struct PolicyView {
    #[serde(flatten)]
    policy: Policy,
    bounds: Bounds,
    last_change_at: Option<DateTime<Utc>>,
    note: &'static str,
}

async fn policy_view(req: &Request, record: &AutoscalePolicy) -> HostrixResult<PolicyView> {
    let bounds = state(req)
        .stores
        .environments()
        .bounds(record.environment)
        .await?;
    Ok(PolicyView {
        policy: Policy {
            enabled: record.enabled,
            cpu_high_percent: record.cpu_high_percent,
            cpu_low_percent: record.cpu_low_percent,
            out_after_secs: record.out_after_secs,
            in_after_secs: record.in_after_secs,
            cooldown_secs: record.cooldown_secs,
        },
        bounds: Bounds::of(&bounds),
        last_change_at: record.last_change_at,
        note: ONE_SERVER,
    })
}

async fn get_autoscaling(req: Request) -> Result<Json<PolicyView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let stores = &state(&req).stores;
    let production = stores.environments().production(app.id).await?;
    let record = stores.environments().autoscaling(production.id).await?;
    Ok(Json(policy_view(&req, &record).await?))
}

async fn set_autoscaling(req: Request) -> Result<Json<PolicyView>, ApiError> {
    let (who, app) = on_production(&req, Permission::Deploy).await?;
    let input: Policy = body(&req).await?;
    let stores = &state(&req).stores;
    let production = stores.environments().production(app.id).await?;
    let mut record = stores.environments().autoscaling(production.id).await?;
    record.enabled = input.enabled;
    record.cpu_high_percent = input.cpu_high_percent;
    record.cpu_low_percent = input.cpu_low_percent;
    record.out_after_secs = input.out_after_secs;
    record.in_after_secs = input.in_after_secs;
    record.cooldown_secs = input.cooldown_secs;
    let saved = stores.environments().set_autoscaling(record).await?;
    audit(
        &req,
        who.user.id,
        "app.autoscaling",
        &app,
        serde_json::to_value(&input).unwrap_or_default(),
    )
    .await;
    Ok(Json(policy_view(&req, &saved).await?))
}

#[derive(Serialize)]
struct PreviewView {
    number: i64,
    environment: String,
    head_branch: String,
    head_commit: String,
    url: Option<String>,
    /// `live`, `deploying`, `failed` (the previous release, if any, still
    /// runs) or `waiting`.
    health: &'static str,
    error: Option<String>,
    updated_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

async fn list_previews(req: Request) -> Result<Json<Vec<PreviewView>>, ApiError> {
    use hostrix_database::models::RunStatus;
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let stores = &state(&req).stores;
    let recent = stores.deployments().recent(app.id, 200).await?;
    let mut views = Vec::new();
    for preview in stores.previews().of_app(app.id).await? {
        let environment = stores.environments().get(preview.environment).await?;
        let last = recent.iter().find(|d| d.environment == preview.environment);
        let health = match last.map(|d| d.status) {
            Some(RunStatus::Queued | RunStatus::Running) => "deploying",
            Some(RunStatus::Failed | RunStatus::Cancelled) => "failed",
            Some(RunStatus::Succeeded) if environment.current_release.is_some() => "live",
            _ => "waiting",
        };
        views.push(PreviewView {
            number: preview.number,
            environment: environment.name,
            head_branch: preview.head_branch,
            head_commit: preview.head_commit,
            url: preview.url.map(|host| format!("https://{host}")),
            health,
            error: last.and_then(|d| d.error.clone()),
            updated_at: preview.updated_at,
            expires_at: preview.expires_at,
        });
    }
    Ok(Json(views))
}

/// Adds the routes of the environments.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/apps/:id/environments", list_environments)
        .doc(operation("GET", "/v1/apps/:id/environments"));
    app.post("/v1/apps/:id/environments", create_environment)
        .doc(operation("POST", "/v1/apps/:id/environments"));
    app.put("/v1/apps/:id/environments/:env", update_environment)
        .doc(operation("PUT", "/v1/apps/:id/environments/:env"));
    app.delete("/v1/apps/:id/environments/:env", delete_environment)
        .doc(operation("DELETE", "/v1/apps/:id/environments/:env"));
    app.post("/v1/apps/:id/environments/:env/deploy", deploy_environment)
        .doc(operation("POST", "/v1/apps/:id/environments/:env/deploy"));
    app.post("/v1/apps/:id/environments/:env/scale", scale_environment)
        .doc(operation("POST", "/v1/apps/:id/environments/:env/scale"));
    app.put("/v1/apps/:id/environments/:env/bounds", set_bounds)
        .doc(operation("PUT", "/v1/apps/:id/environments/:env/bounds"));
    app.put("/v1/apps/:id/environments/:env/closed", close_site)
        .doc(operation("PUT", "/v1/apps/:id/environments/:env/closed"));
    app.delete("/v1/apps/:id/environments/:env/closed", open_site)
        .doc(operation("DELETE", "/v1/apps/:id/environments/:env/closed"));
    app.put("/v1/apps/:id/environments/:env/password", lock_site)
        .doc(operation("PUT", "/v1/apps/:id/environments/:env/password"));
    app.delete("/v1/apps/:id/environments/:env/password", unlock_site)
        .doc(operation(
            "DELETE",
            "/v1/apps/:id/environments/:env/password",
        ));
    app.get("/v1/apps/:id/autoscaling", get_autoscaling)
        .doc(operation("GET", "/v1/apps/:id/autoscaling"));
    app.put("/v1/apps/:id/autoscaling", set_autoscaling)
        .doc(operation("PUT", "/v1/apps/:id/autoscaling"));
    app.get("/v1/apps/:id/previews", list_previews)
        .doc(operation("GET", "/v1/apps/:id/previews"));
}
