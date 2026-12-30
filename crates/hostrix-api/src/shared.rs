//! The variables that a project gives to all its applications: written once,
//! found by each of them, those of today and those to come.
//!
//! - `GET /v1/organizations/:org/projects/:project/variables`: all of them,
//!   the plain ones with their value, the secrets without it, and the
//!   applications they are given to;
//! - `PATCH /v1/organizations/:org/projects/:project/variables`: as for an
//!   environment of an application ([`crate::variables`]). With `apply`,
//!   every application of the project that runs is deployed again, the same
//!   commit.
//!
//! What an application has of its own, in its `hostrix.toml` or written in
//! HOSTRIX, is given in their place. One that leaves the project keeps those
//! it runs with, as its own.

use std::collections::{BTreeMap, BTreeSet};

use hostrix_contracts::prelude::*;
use hostrix_core::clock::Timestamp;
use hostrix_core::id::ProjectId;
use hostrix_core::secret::Secret;
use hostrix_database::models::{App as AppModel, Environment, Project};
use hostrix_permissions::{Permission, Place};
use hostrix_release::ReleaseConfig;
use hostrix_secrets::Stage;
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::auth::{Caller, body};
use crate::organizations::{audit, on_project};
use crate::variables::{CHANGING, Change, MAX_VARIABLES, Variable, apply, plain_of, sort};
use crate::{ApiError, ApiState, state};

/// What `project` gives to its applications.
pub(crate) async fn given(state: &ApiState, project: ProjectId) -> HostrixResult<Vec<Variable>> {
    let plain = state.stores.organizations().variables(project).await?;
    let mut found: BTreeMap<String, Variable> = BTreeMap::new();
    let mut add = |name: String, value: Option<String>, revoked: bool| {
        let variable = Variable {
            name: name.clone(),
            secret: value.is_none(),
            value,
            inherited: false,
            shared: true,
            revoked,
        };
        found.insert(name, variable);
    };
    for (name, value) in plain_of(&plain.env)? {
        add(name, Some(value), false);
    }
    if let Some(vault) = &state.secrets {
        for secret in vault.list(project.vault()).await? {
            add(secret.name, None, secret.revoked);
        }
    }
    Ok(found.into_values().collect())
}

/// Whether what `project` gives changed since `since`.
pub(crate) async fn changed(
    state: &ApiState,
    project: ProjectId,
    since: Timestamp,
) -> HostrixResult<bool> {
    let plain = state.stores.organizations().variables(project).await?;
    let secrets = state.stores.secrets();
    Ok(plain.updated_at > since
        || !secrets
            .changed_since(project.vault(), since)
            .await?
            .is_empty())
}

#[derive(Debug, Serialize)]
struct SharedView {
    project: String,
    variables: Vec<Variable>,
    /// The applications they are given to, those shown to who asks.
    apps: Vec<String>,
    /// Something changed since what runs in one of them was made.
    pending: bool,
}

/// What runs of the applications of `project`.
async fn running(
    state: &ApiState,
    project: ProjectId,
) -> HostrixResult<Vec<(AppModel, Vec<Environment>)>> {
    let mut all = Vec::new();
    for home in state
        .stores
        .organizations()
        .apps_of_project(project)
        .await?
    {
        let app = state.stores.apps().get(home.app).await?;
        let mut environments = state.stores.environments().of_app(app.id).await?;
        environments.retain(|environment| environment.current_release.is_some());
        all.push((app, environments));
    }
    Ok(all)
}

async fn view(req: &Request, caller: &Caller, project: &Project) -> HostrixResult<SharedView> {
    let state = state(req);
    let mut pending = false;
    let mut apps = Vec::new();
    for (app, environments) in running(state, project.id).await? {
        if !caller.access.sees(&Place::app(app.id)) {
            continue;
        }
        for release in environments.iter().filter_map(|one| one.current_release) {
            let since = state.stores.releases().get(release).await?.created_at;
            pending = pending || changed(state, project.id, since).await?;
        }
        apps.push(app.name);
    }
    Ok(SharedView {
        project: project.name.clone(),
        variables: given(state, project.id).await?,
        apps,
        pending,
    })
}

async fn list_shared(req: Request) -> Result<Json<SharedView>, ApiError> {
    let (caller, _, project) = on_project(&req, Permission::ViewApps).await?;
    Ok(Json(view(&req, &caller, &project).await?))
}

/// What a change did.
#[derive(Debug, Serialize)]
struct SharedChanged {
    set: Vec<String>,
    unset: Vec<String>,
    /// Given in `dotenv`, and left aside: set by HOSTRIX itself, or a secret
    /// without a value.
    ignored: Vec<String>,
    /// Whether deployments were asked for.
    applied: bool,
    #[serde(flatten)]
    now: SharedView,
}

async fn change_shared(req: Request) -> Result<Json<SharedChanged>, ApiError> {
    let (caller, organization, project) = on_project(&req, Permission::ManageApps).await?;
    let input: Change = body(&req).await?;
    input.check()?;
    let place = Place::project(organization.id, project.id);
    if input.apply {
        caller.access.check(Permission::Deploy, &place)?;
    }
    let by = caller.who.user.id;
    let stores = &state(&req).stores;
    let vault = state(&req).secrets.clone();
    let holder = project.id.vault();
    let one_at_a_time = CHANGING.lock().await;

    let mut plain = plain_of(&stores.organizations().variables(project.id).await?.env)?;
    let are: BTreeSet<String> = match &vault {
        Some(vault) => vault.list(holder).await?,
        None => Vec::new(),
    }
    .into_iter()
    .map(|secret| secret.name)
    .collect();
    let mut plan = sort(&input, &plain, &are, &BTreeSet::new())?;
    let known = |name: &&String| are.contains(*name) || plain.contains_key(*name);
    if let Some(name) = input.unset.iter().find(|name| !known(name)) {
        return Err(HostrixError::not_found("variable", name.clone()).into());
    }
    let forgotten: Vec<&String> = input.unset.intersection(&are).collect();
    if !plan.secrets.is_empty() || !forgotten.is_empty() {
        caller.access.check(Permission::ManageSecrets, &place)?;
    }
    if vault.is_none() && !plan.secrets.is_empty() {
        return Err(
            HostrixError::Unavailable("this server keeps no secrets (no keyring)".into()).into(),
        );
    }

    // The plain ones first: refused as a whole when one is.
    let before = plain.clone();
    plain.retain(|name, _| !input.unset.contains(name) && !plan.secrets.contains_key(name));
    plain.append(&mut plan.plain.clone());
    if plain.len() + are.len() + plan.secrets.len() > MAX_VARIABLES {
        return Err(HostrixError::LimitExceeded(format!(
            "at most {MAX_VARIABLES} variables for a project"
        ))
        .into());
    }
    if plain != before {
        let organizations = stores.organizations();
        organizations.set_variables(project.id, &plain).await?;
    }
    if let Some(vault) = &vault {
        for (name, value) in &plan.secrets {
            let same = |now: Secret<String>| now.expose() == value.expose();
            if !(are.contains(name) && vault.get(holder, name).await.is_ok_and(same)) {
                vault.set(holder, name, value, Some(by)).await?;
            }
        }
        for name in forgotten {
            vault.delete(holder, name, Some(by)).await?;
        }
    }
    drop(one_at_a_time);

    let mut set: Vec<String> = plan
        .plain
        .into_keys()
        .chain(plan.secrets.into_keys())
        .collect();
    set.sort();
    plan.ignored.sort();
    let unset: Vec<String> = input.unset.into_iter().collect();
    let said = serde_json::json!({
        "project": project.name, "set": set, "unset": unset, "apply": input.apply,
    });
    audit(&req, by, "project.variables", &organization, said).await;
    if input.apply {
        for (app, environments) in running(state(&req), project.id).await? {
            // Nothing to build it from: it goes on as it is.
            if stores.installations().deployable(&app).await.is_err() {
                continue;
            }
            for environment in environments {
                apply(&req, &app, &environment).await?;
            }
        }
    }
    Ok(Json(SharedChanged {
        set,
        unset,
        ignored: plan.ignored,
        applied: input.apply,
        now: view(&req, &caller, &project).await?,
    }))
}

/// `app` is about to leave its project (for `next`, or for none): what it
/// runs with that came from there becomes its own, unless `next` gives it
/// too. Answers with the names.
pub(crate) async fn keep(
    state: &ApiState,
    app: AppId,
    next: Option<ProjectId>,
    by: UserId,
) -> HostrixResult<BTreeSet<String>> {
    let stores = &state.stores;
    let mut kept = BTreeSet::new();
    let home = stores.organizations().home_of(app).await?;
    let Some(before) = home.map(|home| home.project).filter(|p| Some(*p) != next) else {
        return Ok(kept);
    };
    let _one_at_a_time = CHANGING.lock().await;
    let there: BTreeSet<String> = match next {
        Some(next) => given(state, next).await?,
        None => Vec::new(),
    }
    .into_iter()
    .map(|variable| variable.name)
    .collect();
    let shared = plain_of(&stores.organizations().variables(before).await?.env)?;
    let mut secrets = BTreeMap::new();
    for environment in stores.environments().of_app(app).await? {
        let Some(release) = environment.current_release else {
            continue;
        };
        let Ok(runs) = ReleaseConfig::parse(&stores.releases().get(release).await?.config) else {
            continue;
        };
        let mut settings = stores.environments().settings(environment.id).await?;
        let mut plain = plain_of(&settings.env)?;
        let own = plain.len();
        for (name, value) in &shared {
            if runs.env.get(name) == Some(value)
                && !there.contains(name)
                && !plain.contains_key(name)
            {
                plain.insert(name.clone(), value.clone());
                kept.insert(name.clone());
            }
        }
        if plain.len() > own {
            settings.env =
                serde_json::to_string(&plain).map_err(|e| HostrixError::other(e.to_string()))?;
            stores.environments().set_settings(settings).await?;
        }
        if let Some(vault) = &state.secrets {
            let mut given = vault.give(app, &environment.name, Stage::Run).await?;
            for name in given.names.of_project() {
                if runs.secrets.contains(&name)
                    && !there.contains(&name)
                    && let Some(value) = given.values.remove(&name)
                {
                    secrets.insert(name, Secret::new(value));
                }
            }
        }
    }
    if let Some(vault) = &state.secrets {
        for (name, value) in secrets {
            vault.set(app, &name, &value, Some(by)).await?;
            kept.insert(name);
        }
    }
    Ok(kept)
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    const PATH: &str = "/v1/organizations/:org/projects/:project/variables";
    app.get(PATH, list_shared)
        .doc(crate::openapi::operation("GET", PATH));
    app.patch(PATH, change_shared)
        .doc(crate::openapi::operation("PATCH", PATH));
}
