//! The routes of the applications.
//!
//! - `GET /v1/apps`: every application, by name (viewers and above).
//! - `POST /v1/apps` `{name, repository?, branch?, auto_deploy?, image?}`: a new
//!   application, with its `production` environment (developers and above).
//! - `GET /v1/apps/:id`: one application, by id or by name, with its
//!   environments and domains.
//! - `GET /v1/apps/:id/mode`: how it runs (native or container), who
//!   decided, and why; the mode chosen in the dashboard, if any;
//! - `GET /v1/apps/:id/releases?limit=`: its releases in production, the
//!   newest first, the current one marked, each with its frozen
//!   configuration and its digest;
//! - `GET /v1/apps/:id/deployments?limit=`: its last deployments (20 by
//!   default), the newest first, with their step and how they ended;
//! - `POST /v1/apps/:id/rollback` `{version?}`: goes back to an earlier
//!   release (the one before the current by default), started again from
//!   its frozen configuration;
//! - `POST /v1/apps/:id/mode` `{mode}`: switches it to `native`,
//!   `container` or back to the choice of HOSTRIX (`null`), and deploys
//!   the running commit again in that mode, keeping its configuration;
//! - `PATCH /v1/apps/:id` `{name?, repository?, branch?, auto_deploy?, mode?}`:
//!   changes it; `null` clears the repository or the mode.
//! - `DELETE /v1/apps/:id?confirm=<name>`: deletes it (admins and owners). The
//!   name must be repeated, so that a wrong id deletes nothing.

use std::collections::BTreeMap;

use hostrix_auth::Principal;
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{App as AppModel, Domain, Environment, TlsStatus};
use hostrix_database::stores::NewApp;
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Deserializer, Serialize};

use crate::auth::{Caller, body, caller, require_somewhere};
use crate::{ApiError, record, state};

/// An application, as the API shows it.
#[derive(Debug, Serialize)]
pub struct AppView {
    id: AppId,
    name: String,
    repository: Option<String>,
    branch: String,
    stack: Option<Stack>,
    mode: Option<ExecutionMode>,
    auto_deploy: bool,
    created_by: Option<UserId>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<&AppModel> for AppView {
    fn from(app: &AppModel) -> Self {
        Self {
            id: app.id,
            name: app.name.clone(),
            repository: app.repository.clone(),
            branch: app.branch.clone(),
            stack: app.stack,
            mode: app.mode,
            auto_deploy: app.auto_deploy,
            created_by: app.created_by,
            created_at: app.created_at,
            updated_at: app.updated_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct EnvironmentView {
    id: EnvironmentId,
    name: String,
    current_release: Option<ReleaseId>,
    closed: Option<crate::environments::Closed>,
    /// Since when it asks its visitors for a password.
    locked_since: Option<Timestamp>,
}

impl EnvironmentView {
    fn new(
        env: &Environment,
        closed: Option<hostrix_database::models::ClosedSite>,
        locked: Option<hostrix_database::models::SitePassword>,
    ) -> Self {
        Self {
            locked_since: locked.map(|asked| asked.since),
            closed: closed.map(Into::into),
            id: env.id,
            name: env.name.clone(),
            current_release: env.current_release,
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct DomainView {
    id: DomainId,
    hostname: String,
    environment: EnvironmentId,
    verified: bool,
    tls: TlsStatus,
    tls_expires_at: Option<Timestamp>,
    /// The domain its visitors are sent to.
    forwards_to: Option<String>,
}

impl DomainView {
    pub(crate) fn new(domain: &Domain, forwards: &BTreeMap<DomainId, String>) -> Self {
        Self {
            forwards_to: forwards.get(&domain.id).cloned(),
            id: domain.id,
            hostname: domain.hostname.clone(),
            environment: domain.environment,
            verified: domain.verified,
            tls: domain.tls,
            tls_expires_at: domain.tls_expires_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct AppDetail {
    #[serde(flatten)]
    app: AppView,
    /// Its organisation, when it is in a project.
    organization: Option<String>,
    /// Its project.
    project: Option<String>,
    /// The image it is, when it has no repository.
    image: Option<crate::images::ImageView>,
    /// The files it is, when they were sent.
    files: Option<crate::files::FilesView>,
    environments: Vec<EnvironmentView>,
    domains: Vec<DomainView>,
}

/// The application named by the `:id` of the path: its id or its name.
pub(crate) async fn find(req: &Request) -> Result<AppModel, ApiError> {
    let key = req.param("id").unwrap_or_default();
    let apps = state(req).stores.apps();
    let app = match key.parse::<AppId>() {
        Ok(id) => apps.get(id).await?,
        Err(_) => apps.by_name(key).await?,
    };
    Ok(app)
}

/// The refusal `caller` gets for `permission` at `place`, whatever is
/// there: an application that does not exist and one they may not see are
/// refused alike, so a refusal tells nothing of what exists.
fn refused(caller: &Caller, permission: Permission, place: &Place, or: HostrixError) -> ApiError {
    match caller.access.check(permission, place) {
        Err(refusal) => ApiError(refusal),
        Ok(()) => ApiError(or),
    }
}

/// Who signs the request, and the application of its path, for something
/// that takes `permission`. Whoever holds it nowhere in the application is
/// refused here, before anything of the request is read; where exactly it
/// is needed (the application, one environment) is for the caller to check.
pub(crate) async fn caller_and_app(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, AppModel), ApiError> {
    let caller = caller(req).await?;
    let app = app_within(req, &caller, permission).await?;
    Ok((caller, app))
}

/// Says whether `app` is fetched from the repository it has now with the
/// rights of the GitHub App. It is when `caller` manages the whole
/// installation, when another application of its organisation is, or when
/// everybody may read it: the App reaches repositories that are not for every
/// person here.
pub(crate) async fn settle_repository(
    req: &Request,
    caller: &Caller,
    app: &AppModel,
) -> Result<bool, ApiError> {
    let given = may_have_repository(req, caller, app).await?;
    if given {
        state(req).stores.apps().give_repository(app).await?;
    }
    Ok(given)
}

/// Whether it may be: nothing is written.
pub(crate) async fn may_have_repository(
    req: &Request,
    caller: &Caller,
    app: &AppModel,
) -> Result<bool, ApiError> {
    let Some(repository) = &app.repository else {
        return Ok(false);
    };
    let state = state(req);
    let apps = state.stores.apps();
    if apps.repository_given(app).await? {
        return Ok(true);
    }
    let all = caller
        .access
        .check(Permission::ManageApps, &Place::INSTALLATION);
    let mut given = all.is_ok();
    if !given && let Some(home) = state.stores.organizations().home_of(app.id).await? {
        given = apps
            .repository_known_in(home.organization, repository)
            .await?;
    }
    if !given && let Some(github) = &state.github {
        let reached = github.reachable(repository).await;
        given = reached.is_ok_and(|reached| !reached.repository.private);
    }
    Ok(given)
}

/// The application of the path, for a `caller` already known (one who
/// signed with a ticket, say) and something that takes `permission`.
pub(crate) async fn app_within(
    req: &Request,
    caller: &Caller,
    permission: Permission,
) -> Result<AppModel, ApiError> {
    match find(req).await {
        Ok(app) => {
            let place = Place::app(app.id);
            if !caller.access.within(permission, &place) {
                caller.access.check(permission, &place)?;
            }
            Ok(app)
        }
        Err(ApiError(missing))
            if missing.kind() == ErrorKind::NotFound
                && !caller.access.allows(permission, &Place::INSTALLATION) =>
        {
            Err(refused(
                caller,
                permission,
                &Place::app(AppId::new()),
                missing,
            ))
        }
        Err(error) => Err(error),
    }
}

/// Who signs the request and the application of its path, if they hold
/// `permission` on it.
pub(crate) async fn on_app(
    req: &Request,
    permission: Permission,
) -> Result<(Principal, AppModel), ApiError> {
    let (caller, app) = caller_and_app(req, permission).await?;
    caller.access.check(permission, &Place::app(app.id))?;
    Ok((caller.who, app))
}

/// Who signs the request and the application of its path, if it is shown
/// to them: they see it, or one of its environments.
pub(crate) async fn seen_app(req: &Request) -> Result<(Caller, AppModel), ApiError> {
    caller_and_app(req, Permission::ViewApps).await
}

/// The environment `name` of `app`, if `caller` holds `permission` on it.
pub(crate) async fn at_environment(
    req: &Request,
    caller: &Caller,
    app: &AppModel,
    name: &str,
    permission: Permission,
) -> Result<Environment, ApiError> {
    match state(req).stores.environments().named(app.id, name).await {
        Ok(environment) => {
            caller
                .access
                .check(permission, &Place::environment(app.id, environment.id))?;
            Ok(environment)
        }
        Err(missing)
            if missing.kind() == ErrorKind::NotFound
                && !caller.access.allows(permission, &Place::app(app.id)) =>
        {
            Err(refused(
                caller,
                permission,
                &Place::environment(app.id, EnvironmentId::new()),
                missing,
            ))
        }
        Err(error) => Err(error.into()),
    }
}

/// Who signs the request, the application and the environment of its path
/// (`:env`), if they hold `permission` on that environment.
pub(crate) async fn on_environment(
    req: &Request,
    permission: Permission,
) -> Result<(Principal, AppModel, Environment), ApiError> {
    let (caller, app) = caller_and_app(req, permission).await?;
    let name = req.param("env").unwrap_or_default().to_string();
    let environment = at_environment(req, &caller, &app, &name, permission).await?;
    Ok((caller.who, app, environment))
}

/// The same, for the environment that `?environment=` names; without it,
/// production.
async fn on_chosen(
    req: &Request,
    permission: Permission,
) -> Result<(Principal, AppModel, Environment), ApiError> {
    let (caller, app) = caller_and_app(req, permission).await?;
    let name = req.query("environment");
    let name = name.as_deref().unwrap_or("production");
    let environment = at_environment(req, &caller, &app, name, permission).await?;
    Ok((caller.who, app, environment))
}

/// Who signs the request and the application of its path, if they hold
/// `permission` on its production.
pub(crate) async fn on_production(
    req: &Request,
    permission: Permission,
) -> Result<(Principal, AppModel), ApiError> {
    let (caller, app) = caller_and_app(req, permission).await?;
    let environment = at_environment(req, &caller, &app, "production", permission).await?;
    debug_assert_eq!(environment.app, app.id);
    Ok((caller.who, app))
}

pub(crate) async fn audit(
    req: &Request,
    actor: UserId,
    action: &str,
    app: &AppModel,
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(actor), action)
        .target(app.name.clone())
        .app(app.id)
        .details(details);
    record(req, entry).await;
}

async fn list_apps(req: Request) -> Result<Json<Vec<AppView>>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let apps = state(&req).stores.apps().list().await?;
    Ok(Json(
        apps.iter()
            .filter(|app| caller.access.sees(&Place::app(app.id)))
            .map(AppView::from)
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewAppBody {
    name: String,
    /// The organisation and its project to make it in; with none, it is
    /// of the installation alone.
    organization: Option<String>,
    project: Option<String>,
    repository: Option<String>,
    branch: Option<String>,
    auto_deploy: Option<bool>,
    /// An image already built, instead of a repository.
    image: Option<crate::images::ImageView>,
}

async fn create_app(req: Request) -> Result<Response, ApiError> {
    // In a project, by whoever manages the applications there; otherwise by
    // who does on the whole installation.
    let caller = require_somewhere(&req, Permission::ManageApps).await?;
    let input: NewAppBody = body(&req).await?;
    let home = match (&input.organization, &input.project) {
        (Some(organization), Some(project)) => Some(
            crate::organizations::project_named(
                &req,
                &caller,
                organization,
                project,
                Permission::ManageApps,
            )
            .await?,
        ),
        (None, None) => {
            caller
                .access
                .check(Permission::ManageApps, &Place::INSTALLATION)?;
            None
        }
        _ => {
            return Err(HostrixError::invalid(
                "say both the organisation and its project, or neither",
            )
            .into());
        }
    };
    let organizations = state(&req).stores.organizations();
    if let Some((organization, _)) = &home
        && let Some(most) = organization.max_apps
        && organizations.usage(organization.id).await?.apps >= most
    {
        return Err(HostrixError::Conflict(format!(
            "this organisation may have {most} applications at most: its quota is reached"
        ))
        .into());
    }
    let who = caller.who.clone();
    let image = match input.image {
        Some(_) if input.repository.is_some() => {
            return Err(HostrixError::invalid("say a repository or an image, not both").into());
        }
        Some(image) => Some(image.checked(&req, &caller).await?),
        None => None,
    };
    let mut new = NewApp::new(input.name.trim());
    new.repository = match input.repository {
        Some(typed) => Some(crate::repositories::tidy(&req, &typed)?),
        None => None,
    };
    if let Some(branch) = input.branch {
        new.branch = branch.trim().to_string();
    } else if let Some(repository) = &new.repository {
        // The one it shows first; one that is not there yet will have `main`.
        let seen = crate::repositories::seen(&req, &caller, repository).await;
        if let Some(branch) = seen.ok().flatten().and_then(|seen| seen.default_branch) {
            new.branch = branch;
        }
    }
    // An image is not that of who deploys it: a new one is put online by itself
    // when it was asked.
    new.auto_deploy = input.auto_deploy.unwrap_or(image.is_none());
    new.created_by = Some(who.user.id);
    let app = state(&req).stores.apps().create(new).await?;
    if let Some((_, project)) = &home
        && let Err(refused) = organizations.put(app.id, Some(project.id)).await
    {
        // No application left outside the project it was asked in.
        state(&req).stores.apps().delete(app.id).await?;
        return Err(refused.into());
    }
    if let Some((image, given)) = &image
        && let Err(refused) = image.set(&req, app.id, *given).await
    {
        state(&req).stores.apps().delete(app.id).await?;
        return Err(refused);
    }
    settle_repository(&req, &caller, &app).await?;
    // Its sub-domain under the base domain, routed from its first release.
    if let Some(domains) = &state(&req).domains
        && let Err(error) = domains.add_automatic(app.id).await
    {
        tracing::warn!(app = %app.name, %error, "no automatic sub-domain");
    }
    let state = state(&req);
    state.events.publish(Event::new(
        state.stores.clock().as_ref(),
        Some(app.id),
        EventKind::AppCreated,
    ));
    audit(
        &req,
        who.user.id,
        "app.create",
        &app,
        serde_json::json!({
            "repository": app.repository,
            "branch": app.branch,
            "image": image.as_ref().map(|(image, _)| image),
            "organization": home.as_ref().map(|(o, _)| &o.name),
            "project": home.as_ref().map(|(_, p)| &p.name),
        }),
    )
    .await;
    let mut res = (201, Json(AppView::from(&app))).into_response();
    if let Ok(location) = format!("/v1/apps/{}", app.id).parse() {
        res.headers_mut().insert("location", location);
    }
    Ok(res)
}

async fn get_app(req: Request) -> Result<Json<AppDetail>, ApiError> {
    let (caller, app) = seen_app(&req).await?;
    let stores = &state(&req).stores;
    // Whoever was given one environment is shown that one only.
    let shown = |environment: EnvironmentId| {
        caller.access.allows(
            Permission::ViewApps,
            &Place::environment(app.id, environment),
        )
    };
    let mut environments = stores.environments().of_app(app.id).await?;
    environments.retain(|e| shown(e.id));
    let mut domains = stores.domains().of_app(app.id).await?;
    domains.retain(|d| shown(d.environment));
    let (organization, project) = match stores.organizations().home_of(app.id).await? {
        Some(home) => {
            let organization = stores.organizations().get(home.organization).await?;
            let project = stores.organizations().project(home.project).await?;
            (Some(organization.name), Some(project.name))
        }
        None => (None, None),
    };
    let forwards = stores.domains().forwards(app.id).await?;
    let mut places = Vec::new();
    for environment in &environments {
        let closed = stores.environments().closed(environment.id).await?;
        let locked = stores.environments().asked(environment.id).await?;
        places.push(EnvironmentView::new(environment, closed, locked));
    }
    Ok(Json(AppDetail {
        app: AppView::from(&app),
        organization,
        project,
        image: crate::images::of(&req, &app).await?,
        files: crate::files::of(&req, &app).await?,
        environments: places,
        domains: domains
            .iter()
            .map(|domain| DomainView::new(domain, &forwards))
            .collect(),
    }))
}

/// A field that can be left out (`None`), cleared (`Some(None)`) or set.
fn nullable<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeAppBody {
    name: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    repository: Option<Option<String>>,
    branch: Option<String>,
    auto_deploy: Option<bool>,
    #[serde(default, deserialize_with = "nullable")]
    mode: Option<Option<ExecutionMode>>,
}

async fn change_app(req: Request) -> Result<Json<AppView>, ApiError> {
    let (caller, mut app) = caller_and_app(&req, Permission::ManageApps).await?;
    caller
        .access
        .check(Permission::ManageApps, &Place::app(app.id))?;
    let who = caller.who.clone();
    let input: ChangeAppBody = body(&req).await?;
    let before = AppView::from(&app);
    if let Some(name) = input.name {
        app.name = name.trim().to_string();
    }
    let input_repository = input.repository.is_some();
    if let Some(repository) = input.repository {
        app.repository = match repository {
            Some(typed) => Some(crate::repositories::tidy(&req, &typed)?),
            None => None,
        };
    }
    if let Some(branch) = input.branch {
        if branch.trim().is_empty() {
            return Err(ApiError(HostrixError::invalid("the branch is empty")));
        }
        app.branch = branch.trim().to_string();
    }
    if let Some(auto_deploy) = input.auto_deploy {
        app.auto_deploy = auto_deploy;
    }
    if let Some(mode) = input.mode {
        app.mode = mode;
    }
    let app = state(&req).stores.apps().update(app).await?;
    // Only by who chose it: another change says nothing of it.
    if input_repository {
        settle_repository(&req, &caller, &app).await?;
    }
    let after = AppView::from(&app);
    let mut changes = serde_json::Map::new();
    let (before, after) = (
        serde_json::to_value(&before).unwrap_or_default(),
        serde_json::to_value(&after).unwrap_or_default(),
    );
    for field in ["name", "repository", "branch", "auto_deploy", "mode"] {
        if before[field] != after[field] {
            changes.insert(
                field.into(),
                serde_json::json!({ "from": before[field], "to": after[field] }),
            );
        }
    }
    audit(&req, who.user.id, "app.update", &app, changes.into()).await;
    Ok(Json(AppView::from(&app)))
}

#[derive(Debug, Default, Deserialize)]
struct DeleteQuery {
    confirm: Option<String>,
}

async fn delete_app(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::DeleteApps).await?;
    let query: DeleteQuery = req.query_as().unwrap_or_default();
    if query.confirm.as_deref() != Some(app.name.as_str()) {
        return Err(ApiError(HostrixError::invalid(format!(
            "repeat the name of the application to delete it: ?confirm={}",
            app.name
        ))));
    }
    let state = state(&req);
    crate::billing::leaves(&req, app.id).await;
    state.stores.apps().delete(app.id).await?;
    if let Some(storage) = &state.storage {
        let now = state.stores.clock().now();
        let until = Some(storage.until(now));
        // Otherwise it is done later, its name forgotten.
        if let Err(error) = storage.set_aside(app.id, &app.name, now, until) {
            tracing::warn!(app = %app.name, %error, "its volumes are not set aside yet");
        }
    }
    crate::databases::left(&req, who.user.id, app.id).await;
    state.events.publish(Event::new(
        state.stores.clock().as_ref(),
        Some(app.id),
        EventKind::AppDeleted,
    ));
    audit(&req, who.user.id, "app.delete", &app, serde_json::json!({})).await;
    Ok(Response::new().status(204))
}

/// How an application runs, and why.
#[derive(Debug, Serialize)]
struct ModeView {
    /// The mode a person chose in the dashboard, when there is one.
    #[serde(rename = "override")]
    chosen: Option<ExecutionMode>,
    /// The mode of the release running in production, and why.
    current: Option<CurrentMode>,
}

#[derive(Debug, Serialize)]
struct CurrentMode {
    release: ReleaseId,
    version: i64,
    mode: Option<String>,
    decided_by: Option<String>,
    reasons: Vec<String>,
}

async fn get_mode(req: Request) -> Result<Json<ModeView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let stores = &state(&req).stores;
    let environment = stores.environments().production(app.id).await?;
    let current = match environment.current_release {
        Some(id) => {
            let release = stores.releases().get(id).await?;
            let config: serde_json::Value =
                serde_json::from_str(&release.config).unwrap_or_default();
            let text = |key: &str| {
                config
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            };
            Some(CurrentMode {
                release: release.id,
                version: release.version,
                mode: text("mode"),
                decided_by: text("mode_decided_by"),
                reasons: config
                    .get("mode_reasons")
                    .and_then(serde_json::Value::as_array)
                    .map(|reasons| {
                        reasons
                            .iter()
                            .filter_map(|r| r.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        }
        None => None,
    };
    Ok(Json(ModeView {
        chosen: app.mode,
        current,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchBody {
    mode: Option<ExecutionMode>,
}

#[derive(Debug, Serialize)]
struct Switched {
    #[serde(rename = "override")]
    chosen: Option<ExecutionMode>,
    redeploying: bool,
    /// What does not follow the change.
    warnings: Vec<String>,
}

async fn switch_mode(req: Request) -> Result<Response, ApiError> {
    let (who, mut app) = on_app(&req, Permission::ManageApps).await?;
    let input: SwitchBody = body(&req).await?;
    let previous = app.mode;
    let state = state(&req);
    // Checked before anything changes; the deployer checks again what only
    // it knows (the engine, the backups) and backs up first.
    let mut warnings = Vec::new();
    let environment = state.stores.environments().production(app.id).await?;
    if let Some(current) = environment.current_release {
        let release = state.stores.releases().get(current).await?;
        if let Ok(config) = hostrix_release::ReleaseConfig::parse(&release.config) {
            let checked = hostrix_release::switch::check(
                &config,
                input.mode,
                hostrix_release::switch::Server::default(),
            );
            if !checked.allowed() {
                return Err(HostrixError::Conflict(format!(
                    "the runtime cannot change: {}",
                    checked.blocking.join("; ")
                ))
                .into());
            }
            warnings = checked.warnings;
        }
    }
    app.mode = input.mode;
    let app = state.stores.apps().update(app).await?;
    let running = state
        .stores
        .environments()
        .production(app.id)
        .await?
        .current_release
        .is_some();
    if running {
        state.events.publish(Event::new(
            state.stores.clock().as_ref(),
            Some(app.id),
            EventKind::ModeSwitchRequested {
                mode: app.mode,
                previous,
            },
        ));
    }
    audit(
        &req,
        who.user.id,
        "app.mode.switch",
        &app,
        serde_json::json!({ "from": previous, "to": app.mode, "redeploying": running }),
    )
    .await;
    Ok((
        202,
        Json(Switched {
            chosen: app.mode,
            redeploying: running,
            warnings,
        }),
    )
        .into_response())
}

/// What to do of a canary.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    /// All the traffic to it.
    Promote,
    /// Back to the release before.
    Back,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CanaryBody {
    decision: Decision,
}

#[derive(Debug, Serialize)]
struct CanaryView {
    /// The canary under way; `None` when there is none.
    canary: Option<hostrix_release::canary::CanaryStatus>,
}

async fn get_canary(req: Request) -> Result<Json<CanaryView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let state = state(&req);
    let production = state.stores.environments().production(app.id).await?;
    Ok(Json(CanaryView {
        canary: state.canaries.status(production.id),
    }))
}

async fn decide_canary(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_production(&req, Permission::Deploy).await?;
    let input: CanaryBody = body(&req).await?;
    let state = state(&req);
    let production = state.stores.environments().production(app.id).await?;
    let canary = state.canaries.status(production.id);
    if !state
        .canaries
        .decide(production.id, matches!(input.decision, Decision::Promote))
    {
        return Err(HostrixError::Conflict(format!(
            "{} has no canary under way: nothing to decide",
            app.name
        ))
        .into());
    }
    audit(
        &req,
        who.user.id,
        "app.canary",
        &app,
        serde_json::json!({ "decision": input.decision, "canary": canary }),
    )
    .await;
    Ok((202, Json(CanaryView { canary })).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StrategyBody {
    strategy: Option<hostrix_contracts::model::Strategy>,
}

#[derive(Debug, Serialize)]
struct StrategyView {
    /// What people chose over `hostrix.toml`; `None`: as it says.
    #[serde(rename = "override")]
    chosen: Option<hostrix_contracts::model::Strategy>,
    /// What the release running in production was deployed with.
    running: Option<hostrix_contracts::model::Strategy>,
}

async fn strategy_view(req: &Request, app: AppId) -> HostrixResult<StrategyView> {
    let stores = &state(req).stores;
    let chosen = stores.apps().strategy(app).await?;
    let production = stores.environments().production(app).await?;
    let running = match production.current_release {
        Some(release) => {
            let release = stores.releases().get(release).await?;
            hostrix_release::ReleaseConfig::parse(&release.config)
                .ok()
                .map(|c| c.strategy)
        }
        None => None,
    };
    Ok(StrategyView { chosen, running })
}

async fn get_strategy(req: Request) -> Result<Json<StrategyView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    Ok(Json(strategy_view(&req, app.id).await?))
}

async fn set_strategy(req: Request) -> Result<Json<StrategyView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let input: StrategyBody = body(&req).await?;
    state(&req)
        .stores
        .apps()
        .set_strategy(app.id, input.strategy)
        .await?;
    audit(
        &req,
        who.user.id,
        "app.strategy",
        &app,
        serde_json::json!({ "strategy": input.strategy }),
    )
    .await;
    Ok(Json(strategy_view(&req, app.id).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OnNodesBody {
    nodes: Option<bool>,
}

#[derive(Debug, Serialize)]
struct OnNodesView {
    /// What people chose over `hostrix.toml`; `None`: as it says.
    #[serde(rename = "override")]
    chosen: Option<bool>,
    /// Whether the release running in production may go there.
    running: Option<bool>,
    /// How it runs: a container stays on this server.
    mode: Option<ExecutionMode>,
    /// The nodes there are now.
    online: usize,
}

async fn on_nodes_view(req: &Request, app: AppId) -> HostrixResult<OnNodesView> {
    let stores = &state(req).stores;
    let production = stores.environments().production(app).await?;
    let running = match production.current_release {
        Some(release) => {
            let release = stores.releases().get(release).await?;
            hostrix_release::ReleaseConfig::parse(&release.config).ok()
        }
        None => None,
    };
    let nodes = stores.nodes().list().await?;
    Ok(OnNodesView {
        chosen: stores.apps().on_nodes(app).await?,
        running: running.as_ref().map(|c| c.placement.nodes),
        mode: running.map(|c| c.mode),
        online: nodes.iter().filter(|node| node.state == "online").count(),
    })
}

async fn get_on_nodes(req: Request) -> Result<Json<OnNodesView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    Ok(Json(on_nodes_view(&req, app.id).await?))
}

async fn set_on_nodes(req: Request) -> Result<Json<OnNodesView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let input: OnNodesBody = body(&req).await?;
    let apps = state(&req).stores.apps();
    apps.set_on_nodes(app.id, input.nodes).await?;
    audit(
        &req,
        who.user.id,
        "app.nodes",
        &app,
        serde_json::json!({ "nodes": input.nodes }),
    )
    .await;
    Ok(Json(on_nodes_view(&req, app.id).await?))
}

async fn list_releases(req: Request) -> Result<Json<Vec<hostrix_release::ReleaseView>>, ApiError> {
    let (_, _, environment) = on_chosen(&req, Permission::ViewApps).await?;
    let stores = &state(&req).stores;
    let limit = req
        .query("limit")
        .and_then(|l| l.parse::<u64>().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    Ok(Json(
        hostrix_release::history(stores, environment.id, limit).await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RollbackBody {
    version: Option<i64>,
    /// Even over a destructive migration.
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Serialize)]
struct RollingBack {
    to_version: i64,
    release: ReleaseId,
    commit: String,
}

#[derive(Debug, Serialize)]
struct Restarting {
    release: ReleaseId,
    version: i64,
}

async fn restart(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_chosen(&req, Permission::Deploy).await?;
    let state = state(&req);
    let current = environment.current_release.ok_or_else(|| {
        HostrixError::Conflict("nothing was deployed yet: nothing to start again".into())
    })?;
    let release = state.stores.releases().get(current).await?;
    state.events.publish(Event::new(
        state.stores.clock().as_ref(),
        Some(app.id),
        EventKind::RestartRequested {
            environment: environment.name.clone(),
        },
    ));
    audit(
        &req,
        who.user.id,
        "app.restart",
        &app,
        serde_json::json!({ "version": release.version, "environment": environment.name }),
    )
    .await;
    Ok((
        202,
        Json(Restarting {
            release: release.id,
            version: release.version,
        }),
    )
        .into_response())
}

async fn rollback(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_chosen(&req, Permission::Deploy).await?;
    let input: RollbackBody = if req.bytes().await.map(|b| b.is_empty()).unwrap_or(true) {
        RollbackBody::default()
    } else {
        body(&req).await?
    };
    let state = state(&req);
    // During a canary, the current release is still the one before: going
    // back is sending the canary back, not going one further.
    if input.version.is_none()
        && let Some(current) = environment.current_release
        && state.canaries.decide(environment.id, false)
    {
        let release = state.stores.releases().get(current).await?;
        let commit = state.stores.releases().commit(&release).await?;
        audit(
            &req,
            who.user.id,
            "app.canary",
            &app,
            serde_json::json!({ "decision": "back" }),
        )
        .await;
        return Ok((
            202,
            Json(RollingBack {
                to_version: release.version,
                release: release.id,
                commit,
            }),
        )
            .into_response());
    }
    // Checked here, so a mistake is answered at once.
    let (release, frozen) =
        hostrix_rollback::target(&state.stores, environment.id, input.version, input.force).await?;
    state.events.publish(Event::new(
        state.stores.clock().as_ref(),
        Some(app.id),
        EventKind::RollbackRequested {
            to_version: Some(release.version),
            force: input.force,
            environment: environment.name.clone(),
        },
    ));
    audit(
        &req,
        who.user.id,
        "app.rollback",
        &app,
        serde_json::json!({ "to_version": release.version, "commit": frozen.commit, "force": input.force, "environment": environment.name }),
    )
    .await;
    Ok((
        202,
        Json(RollingBack {
            to_version: release.version,
            release: release.id,
            commit: frozen.commit,
        }),
    )
        .into_response())
}

/// A deployment, as listed.
#[derive(Debug, Serialize)]
struct DeploymentView {
    id: DeploymentId,
    /// The name of its environment; none: it is no longer there.
    environment: Option<String>,
    commit: String,
    trigger: hostrix_database::models::Trigger,
    status: hostrix_database::models::RunStatus,
    /// The step reached, 1 to 19.
    step: i32,
    release: Option<ReleaseId>,
    error: Option<String>,
    created_at: Timestamp,
    finished_at: Option<Timestamp>,
}

async fn list_deployments(req: Request) -> Result<Json<Vec<DeploymentView>>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let limit = req
        .query("limit")
        .and_then(|l| l.parse::<u64>().ok())
        .unwrap_or(20)
        .clamp(1, 200);
    let found = state(&req)
        .stores
        .deployments()
        .recent(app.id, limit)
        .await?;
    let environments = state(&req).stores.environments().of_app(app.id).await?;
    let name = |id| {
        let one = environments.iter().find(|one| one.id == id);
        one.map(|one| one.name.clone())
    };
    Ok(Json(
        found
            .into_iter()
            .map(|d| DeploymentView {
                id: d.id,
                environment: name(d.environment),
                commit: d.commit,
                trigger: d.trigger,
                status: d.status,
                step: d.step,
                release: d.release,
                error: d.error,
                created_at: d.created_at,
                finished_at: d.finished_at,
            })
            .collect(),
    ))
}

/// Adds the routes of the applications.
pub fn routes(app: &mut App) {
    app.get("/v1/apps", list_apps)
        .doc(crate::openapi::operation("GET", "/v1/apps"));
    app.post("/v1/apps", create_app)
        .doc(crate::openapi::operation("POST", "/v1/apps"));
    app.get("/v1/apps/:id", get_app)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id"));
    app.patch("/v1/apps/:id", change_app)
        .doc(crate::openapi::operation("PATCH", "/v1/apps/:id"));
    app.delete("/v1/apps/:id", delete_app)
        .doc(crate::openapi::operation("DELETE", "/v1/apps/:id"));
    app.get("/v1/apps/:id/mode", get_mode)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/mode"));
    app.get("/v1/apps/:id/releases", list_releases)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/releases"));
    app.get("/v1/apps/:id/deployments", list_deployments)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/deployments"));
    app.post("/v1/apps/:id/restart", restart)
        .doc(crate::openapi::operation("POST", "/v1/apps/:id/restart"));
    app.post("/v1/apps/:id/rollback", rollback)
        .doc(crate::openapi::operation("POST", "/v1/apps/:id/rollback"));
    app.post("/v1/apps/:id/mode", switch_mode)
        .doc(crate::openapi::operation("POST", "/v1/apps/:id/mode"));
    app.get("/v1/apps/:id/canary", get_canary)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/canary"));
    app.post("/v1/apps/:id/canary", decide_canary)
        .doc(crate::openapi::operation("POST", "/v1/apps/:id/canary"));
    app.get("/v1/apps/:id/nodes", get_on_nodes)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/nodes"));
    app.put("/v1/apps/:id/nodes", set_on_nodes)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/nodes"));
    app.get("/v1/apps/:id/strategy", get_strategy)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/strategy"));
    app.put("/v1/apps/:id/strategy", set_strategy)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/strategy"));
}
