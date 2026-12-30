//! The variables of an application, written in HOSTRIX: what its instances
//! find in their environment, without touching the repository.
//!
//! - `GET /v1/apps/:id/environments/:env/variables`: all of them, the plain
//!   ones with their value, the secrets without it, and whether something
//!   changed since the release that runs (viewers and above);
//! - `PATCH /v1/apps/:id/environments/:env/variables` `{set?, dotenv?,
//!   secret?, plain?, unset?, apply?}`: changes those named, and leaves the
//!   others (developers and above). `dotenv` is the text of a `.env` file.
//!   With `apply`, what runs is deployed again, the same commit.
//!
//! A plain variable is a setting of its environment
//! ([`crate::environments`]); a secret goes to the vault
//! ([`crate::secrets`]), as `NAME` from production (every environment
//! without its own is given it), as `NAME@environment` from another. Which
//! one it is: what `secret` or `plain` says, or what it is already, or what
//! its name (`…_TOKEN`) or its value (a private key) looks like.
//!
//! What the project gives to all its applications ([`crate::shared`]) is there
//! too, unless the application has its own.
//!
//! Everything is checked before anything is written. Every change is
//! audited, with the names, never a value.

use std::collections::{BTreeMap, BTreeSet};

use hostrix_contracts::events::{Event, EventKind};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::models::{App as AppModel, Environment};
use hostrix_manifest::credentials::credential;
use hostrix_manifest::{dotenv, looks_secret};
use hostrix_permissions::{Permission, Place};
use hostrix_secrets::{MAX_VALUE, Vault};
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::apps::{at_environment, audit, caller_and_app, on_environment};
use crate::auth::body;
use crate::{ApiError, shared, state};

/// How many variables an environment may have.
pub(crate) const MAX_VARIABLES: usize = 500;

/// One change at a time: each reads the settings, then writes them.
pub(crate) static CHANGING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A variable.
#[derive(Debug, Serialize)]
pub(crate) struct Variable {
    pub(crate) name: String,
    /// Its value; none for a secret.
    pub(crate) value: Option<String>,
    pub(crate) secret: bool,
    /// A secret of the application, that this environment has not its own of.
    pub(crate) inherited: bool,
    /// Given by its project to all its applications; this one has none of
    /// its own.
    pub(crate) shared: bool,
    /// Its value was revoked: it is given to nothing until it is set again.
    pub(crate) revoked: bool,
}

#[derive(Debug, Serialize)]
struct VariablesView {
    environment: String,
    variables: Vec<Variable>,
    /// Something changed since the release that runs was made.
    pending: bool,
}

/// The name of the secret behind `variable` in `environment`.
fn secret_key(variable: &str, environment: &str) -> String {
    if environment == "production" {
        variable.to_owned()
    } else {
        format!("{variable}@{environment}")
    }
}

async fn view(req: &Request, environment: &Environment) -> Result<VariablesView, ApiError> {
    let state = state(req);
    let settings = state.stores.environments().settings(environment.id).await?;
    let mut found: BTreeMap<String, Variable> = plain_of(&settings.env)?
        .into_iter()
        .map(|(name, value)| {
            let variable = Variable {
                name: name.clone(),
                value: Some(value),
                secret: false,
                inherited: false,
                shared: false,
                revoked: false,
            };
            (name, variable)
        })
        .collect();
    let own = format!("@{}", environment.name);
    if let Some(vault) = &state.secrets {
        // The application's first, then those of this environment over them.
        let mut secrets = vault.list(environment.app).await?;
        secrets.sort_by_key(|secret| secret.name.contains('@'));
        for secret in secrets {
            let (name, inherited) = match secret.name.strip_suffix(&own) {
                Some(name) => (name.to_owned(), false),
                None if secret.name.contains('@') => continue,
                None => (secret.name.clone(), environment.name != "production"),
            };
            let variable = Variable {
                name: name.clone(),
                value: None,
                secret: true,
                inherited,
                shared: false,
                revoked: secret.revoked,
            };
            found.insert(name, variable);
        }
    }
    let home = state
        .stores
        .organizations()
        .home_of(environment.app)
        .await?;
    if let Some(home) = &home {
        for variable in shared::given(state, home.project).await? {
            found.entry(variable.name.clone()).or_insert(variable);
        }
    }
    let pending = match environment.current_release {
        None => false,
        Some(release) => {
            let since = state.stores.releases().get(release).await?.created_at;
            // Without a record, nothing was ever said.
            (settings.id != 0 && settings.updated_at > since)
                || state
                    .stores
                    .secrets()
                    .changed_since(environment.app, since)
                    .await?
                    .iter()
                    .any(|name| name.ends_with(&own) || !name.contains('@'))
                || match &home {
                    Some(home) => shared::changed(state, home.project, since).await?,
                    None => false,
                }
        }
    };
    Ok(VariablesView {
        environment: environment.name.clone(),
        variables: found.into_values().collect(),
        pending,
    })
}

pub(crate) fn plain_of(env: &str) -> HostrixResult<BTreeMap<String, String>> {
    serde_json::from_str(env).map_err(|e| HostrixError::other(format!("the variables: {e}")))
}

async fn list_variables(req: Request) -> Result<Json<VariablesView>, ApiError> {
    let (_, _, environment) = on_environment(&req, Permission::ViewApps).await?;
    Ok(Json(view(&req, &environment).await?))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Change {
    pub(crate) set: BTreeMap<String, Secret<String>>,
    dotenv: Option<Secret<String>>,
    secret: BTreeSet<String>,
    plain: BTreeSet<String>,
    pub(crate) unset: BTreeSet<String>,
    pub(crate) apply: bool,
}

impl Change {
    /// Refuses one that changes nothing.
    pub(crate) fn check(&self) -> HostrixResult<()> {
        if self.set.is_empty() && self.dotenv.is_none() && self.unset.is_empty() && !self.apply {
            return Err(HostrixError::invalid(
                "nothing to change: `set`, `dotenv`, `unset` or `apply`",
            ));
        }
        Ok(())
    }
}

/// What a change did.
#[derive(Debug, Serialize)]
struct Changed {
    set: Vec<String>,
    unset: Vec<String>,
    /// Given in `dotenv`, and left aside: set by HOSTRIX itself, or a secret
    /// without a value.
    ignored: Vec<String>,
    /// Whether a deployment was asked for.
    applied: bool,
    #[serde(flatten)]
    now: VariablesView,
}

/// What HOSTRIX itself gives an instance.
fn given_by_hostrix(name: &str) -> bool {
    name == "PORT" || name == "HOST" || name.starts_with("HOSTRIX_")
}

/// What is about to be written.
#[derive(Default)]
pub(crate) struct Plan {
    pub(crate) plain: BTreeMap<String, String>,
    pub(crate) secrets: BTreeMap<String, Secret<String>>,
    pub(crate) ignored: Vec<String>,
}

/// Sorts what `input` sets into plain variables and secrets, knowing the
/// `kept` plain ones, the secrets there `are`, and what the project gives
/// as secrets (`shared`); refuses what cannot be.
pub(crate) fn sort(
    input: &Change,
    kept: &BTreeMap<String, String>,
    are: &BTreeSet<String>,
    shared: &BTreeSet<String>,
) -> HostrixResult<Plan> {
    let mut plan = Plan::default();
    let mut given = BTreeMap::new();
    if let Some(text) = &input.dotenv {
        for (name, value) in dotenv::parse(text.expose())? {
            if given_by_hostrix(&name) {
                plan.ignored.push(name);
            } else {
                given.insert(name, (value, true));
            }
        }
    }
    for (name, value) in &input.set {
        given.insert(name.clone(), (value.expose().clone(), false));
    }
    for name in input.secret.iter().chain(&input.plain) {
        if !given.contains_key(name) {
            return Err(HostrixError::invalid(format!(
                "{name} is said to be secret or plain, and is not set"
            )));
        }
    }
    for (name, (value, from_file)) in given {
        if name.contains('@') {
            return Err(HostrixError::invalid(format!(
                "{name:?}: the environment is said by the address, not by the name"
            )));
        }
        hostrix_database::stores::check_secret_name(&name)?;
        if given_by_hostrix(&name) {
            return Err(HostrixError::invalid(format!(
                "{name} is set by HOSTRIX itself"
            )));
        }
        if input.unset.contains(&name) {
            return Err(HostrixError::invalid(format!("{name} is set and unset")));
        }
        if value.len() > MAX_VALUE || value.contains('\0') {
            return Err(HostrixError::invalid(format!(
                "{name}: at most {} KiB of text",
                MAX_VALUE / 1024
            )));
        }
        let plainly = credential(&value);
        let secret = match (input.secret.contains(&name), input.plain.contains(&name)) {
            (true, true) => {
                return Err(HostrixError::invalid(format!("{name}: secret, or plain?")));
            }
            (true, false) => true,
            (false, true) => {
                if let Some(what) = plainly {
                    return Err(HostrixError::invalid(format!(
                        "{name} holds {what}: it stays a secret"
                    )));
                }
                if are.contains(&name) {
                    return Err(HostrixError::Conflict(format!(
                        "{name} is a secret: unset it first to show its value from now on"
                    )));
                }
                false
            }
            (false, false) => {
                are.contains(&name)
                    || shared.contains(&name)
                    || plainly.is_some()
                    || (!kept.contains_key(&name) && looks_secret(&name.to_ascii_uppercase()))
            }
        };
        if !secret {
            plan.plain.insert(name, value);
        } else if !value.is_empty() {
            plan.secrets.insert(name, Secret::new(value));
        } else if from_file {
            // As in the `.env.example` of a repository.
            plan.ignored.push(name);
        } else {
            return Err(HostrixError::invalid(format!("the secret {name} is empty")));
        }
    }
    Ok(plan)
}

async fn change_variables(req: Request) -> Result<Json<Changed>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageApps).await?;
    let name = req.param("env").unwrap_or_default().to_string();
    let environment = at_environment(&req, &caller, &app, &name, Permission::ManageApps).await?;
    let input: Change = body(&req).await?;
    input.check()?;
    let place = Place::environment(app.id, environment.id);
    if input.apply {
        caller.access.check(Permission::Deploy, &place)?;
        let stores = &state(&req).stores;
        stores.installations().deployable(&app).await?;
    }
    let by = caller.who.user.id;
    let stores = &state(&req).stores;
    let vault = state(&req).secrets.clone();
    let one_at_a_time = CHANGING.lock().await;

    let settings = stores.environments().settings(environment.id).await?;
    let mut plain = plain_of(&settings.env)?;
    let own: BTreeSet<String> = match &vault {
        Some(vault) => vault.list(app.id).await?,
        None => Vec::new(),
    }
    .into_iter()
    .map(|secret| secret.name)
    .collect();
    let suffix = format!("@{}", environment.name);
    let are: BTreeSet<String> = own
        .iter()
        .filter_map(|name| match name.strip_suffix(&suffix) {
            Some(variable) => Some(variable.to_owned()),
            None => (!name.contains('@')).then(|| name.clone()),
        })
        .collect();
    let mut of_project = BTreeMap::new();
    if let Some(home) = stores.organizations().home_of(app.id).await? {
        for variable in shared::given(state(&req), home.project).await? {
            of_project.insert(variable.name, variable.secret);
        }
    }
    let secretly = of_project.iter().filter(|(_, secret)| **secret);
    let secretly = secretly.map(|(name, _)| name.clone()).collect();
    let mut plan = sort(&input, &plain, &are, &secretly)?;

    // What goes away: known, and of this environment.
    let mut forgotten = Vec::new();
    for name in &input.unset {
        let secret = [
            format!("{name}{suffix}"),
            secret_key(name, &environment.name),
        ]
        .into_iter()
        .find(|key| own.contains(key));
        if let Some(key) = secret {
            forgotten.push(key);
        } else if !plain.contains_key(name) {
            return Err(if are.contains(name) {
                HostrixError::Conflict(format!(
                    "{name} comes from the secrets of the application: unset it in production, \
                     or set another value here"
                ))
            } else if of_project.contains_key(name) {
                HostrixError::Conflict(format!(
                    "{name} comes from the project: unset it there, or set another value here"
                ))
            } else {
                HostrixError::not_found("variable", name.clone())
            }
            .into());
        }
    }
    if !plan.secrets.is_empty() || !forgotten.is_empty() {
        // A secret is the application's: more than a setting.
        caller
            .access
            .check(Permission::ManageSecrets, &Place::app(app.id))?;
    }
    let vault = match (vault, plan.secrets.is_empty()) {
        (None, false) => {
            return Err(HostrixError::Unavailable(
                "this server keeps no secrets (no keyring)".into(),
            )
            .into());
        }
        (vault, _) => vault,
    };

    // The plain ones first: refused as a whole when one is.
    let before = plain.clone();
    plain.retain(|name, _| !input.unset.contains(name) && !plan.secrets.contains_key(name));
    plain.append(&mut plan.plain.clone());
    if plain.len() + are.len() + plan.secrets.len() > MAX_VARIABLES {
        return Err(HostrixError::LimitExceeded(format!(
            "at most {MAX_VARIABLES} variables for an environment"
        ))
        .into());
    }
    if plain != before {
        let mut record = settings;
        record.env =
            serde_json::to_string(&plain).map_err(|e| HostrixError::other(e.to_string()))?;
        stores.environments().set_settings(record).await?;
    }
    if let Some(vault) = &vault {
        set_secrets(&req, vault, &app, &environment, &own, &plan.secrets, by).await?;
        for key in &forgotten {
            vault.delete(app.id, key, Some(by)).await?;
            audit(
                &req,
                by,
                "secret.delete",
                &app,
                serde_json::json!({ "name": key }),
            )
            .await;
        }
    }
    drop(one_at_a_time);

    let mut set: Vec<String> = plan
        .plain
        .into_keys()
        .chain(plan.secrets.into_keys())
        .collect();
    set.sort();
    let unset: Vec<String> = input.unset.into_iter().collect();
    plan.ignored.sort();
    audit(
        &req,
        by,
        "environment.variables",
        &app,
        serde_json::json!({
            "environment": environment.name, "set": set, "unset": unset, "apply": input.apply,
        }),
    )
    .await;
    if input.apply {
        apply(&req, &app, &environment).await?;
    }
    Ok(Json(Changed {
        set,
        unset,
        ignored: plan.ignored,
        applied: input.apply,
        now: view(&req, &environment).await?,
    }))
}

/// Seals `secrets`, those whose value is another than now.
async fn set_secrets(
    req: &Request,
    vault: &Vault,
    app: &AppModel,
    environment: &Environment,
    own: &BTreeSet<String>,
    secrets: &BTreeMap<String, Secret<String>>,
    by: UserId,
) -> HostrixResult<()> {
    for (name, value) in secrets {
        // One that production has of its own (`NAME@production`) stays there.
        let scoped = format!("{name}@{}", environment.name);
        let key = if own.contains(&scoped) {
            scoped
        } else {
            secret_key(name, &environment.name)
        };
        if own.contains(&key)
            && vault
                .get(app.id, &key)
                .await
                .is_ok_and(|now| now.expose() == value.expose())
        {
            continue;
        }
        let version = vault.set(app.id, &key, value, Some(by)).await?;
        audit(
            req,
            by,
            "secret.set",
            app,
            serde_json::json!({ "name": key, "version": version }),
        )
        .await;
    }
    Ok(())
}

/// Asks for what runs to be deployed again, with the variables of now: the
/// same commit, or the last of its branch when nothing runs yet.
pub(crate) async fn apply(
    req: &Request,
    app: &AppModel,
    environment: &Environment,
) -> HostrixResult<()> {
    let stores = &state(req).stores;
    let commit = match environment.current_release {
        None => None,
        Some(release) => {
            let release = stores.releases().get(release).await?;
            Some(stores.releases().commit(&release).await?)
        }
    };
    state(req).events.publish(Event::new(
        stores.clock().as_ref(),
        Some(app.id),
        EventKind::DeployRequested {
            environment: environment.name.clone(),
            commit,
            rebuild: false,
            hook: false,
        },
    ));
    Ok(())
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    const PATH: &str = "/v1/apps/:id/environments/:env/variables";
    app.get(PATH, list_variables)
        .doc(crate::openapi::operation("GET", PATH));
    app.patch(PATH, change_variables)
        .doc(crate::openapi::operation("PATCH", PATH));
}
