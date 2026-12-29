//! Any repository: on GitHub, on another server, public or not.
//!
//! - `GET /v1/repositories/look?address=`: what is at an address, typed or
//!   pasted: its name for HOSTRIX, its branches, the one it shows first.
//! - `PUT /v1/repositories/token` `{address, token}`: keeps the token that
//!   reads the private repositories of the server of this one, once it did.
//! - `GET /v1/repositories/servers`: the servers a token is kept for.
//! - `DELETE /v1/repositories/servers/:server`: forgets it.
//!
//! GitHub has its App instead.

use std::sync::Arc;

use hostrix_contracts::prelude::*;
use hostrix_core::repository;
use hostrix_core::secret::Secret;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_permissions::{Permission, Place};
use hostrix_repository::RepositoryCache;
use hostrix_repository::servers::Readers;
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body, require, require_somewhere};
use crate::{ApiError, record, state};

/// At most this many branches are told.
const TOLD: usize = 200;

/// The repositories as this HOSTRIX reaches them.
#[derive(Clone)]
pub struct Repositories {
    /// Where they are fetched.
    pub cache: RepositoryCache,
    /// Where git fetches each from.
    pub url_of: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// The address of the GitHub of this HOSTRIX.
    pub github: String,
    /// What reads the private ones.
    pub readers: Arc<Readers>,
}

impl std::fmt::Debug for Repositories {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repositories")
            .field("cache", &self.cache)
            .finish_non_exhaustive()
    }
}

/// `text`, typed or pasted by a person, as HOSTRIX keeps it.
pub(crate) fn tidy(req: &Request, text: &str) -> HostrixResult<String> {
    let github = state(req).repositories.as_ref();
    let github = github.map_or("https://github.com", |known| known.github.as_str());
    repository::tidy(text, github)
}

/// What `name` has, for `caller`: read with what HOSTRIX was given only by
/// who manages the whole installation. `None`: this HOSTRIX fetches nothing.
pub(crate) async fn seen(
    req: &Request,
    caller: &Caller,
    name: &str,
) -> HostrixResult<Option<hostrix_git::Seen>> {
    let Some(known) = &state(req).repositories else {
        return Ok(None);
    };
    let all = caller
        .access
        .check(Permission::ManageApps, &Place::INSTALLATION);
    let cache = match all {
        Ok(()) => known.cache.clone(),
        Err(_) => known.cache.as_anybody(),
    };
    let seen = cache.look(name, &(known.url_of)(name)).await;
    seen.map(Some).map_err(|error| match error.kind() {
        ErrorKind::NotFound => {
            HostrixError::invalid(format!("nobody reads {name}: it is private, or not there"))
        }
        _ => error,
    })
}

#[derive(Debug, Serialize)]
struct SeenView {
    repository: String,
    /// The branch it shows first; none when it is empty.
    default_branch: Option<String>,
    branches: Vec<String>,
}

async fn look(req: Request) -> Result<Json<SeenView>, ApiError> {
    let caller = require_somewhere(&req, Permission::ManageApps).await?;
    let typed = req.query("address").unwrap_or_default().into_owned();
    let repository = tidy(&req, &typed)?;
    known(&req)?;
    let seen = seen(&req, &caller, &repository).await?;
    let seen = seen.unwrap_or_else(|| hostrix_git::Seen {
        default_branch: None,
        branches: Default::default(),
    });
    Ok(Json(SeenView {
        repository,
        branches: seen.branches.into_keys().take(TOLD).collect(),
        default_branch: seen.default_branch,
    }))
}

fn known(req: &Request) -> HostrixResult<&'static Repositories> {
    let none = || HostrixError::Unavailable("this HOSTRIX does not fetch repositories".into());
    state(req).repositories.as_ref().ok_or_else(none)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenBody {
    address: String,
    token: Secret<String>,
}

#[derive(Debug, Serialize)]
struct ServerView {
    server: String,
    /// The applications deployed from it.
    apps: Vec<String>,
}

/// The servers a token is kept for.
async fn views(req: &Request) -> Result<Vec<ServerView>, ApiError> {
    let apps = state(req).stores.apps().list().await?;
    let of = |server: &str| {
        let its = apps.iter().filter(|app| {
            let from = app.repository.as_deref().and_then(repository::host);
            from == Some(server)
        });
        its.map(|app| app.name.clone()).collect()
    };
    let servers = known(req)?.readers.servers().into_iter();
    Ok(servers
        .map(|server| ServerView {
            apps: of(&server),
            server,
        })
        .collect())
}

async fn servers(req: Request) -> Result<Json<Vec<ServerView>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    Ok(Json(views(&req).await?))
}

async fn keep_token(req: Request) -> Result<Json<Vec<ServerView>>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: TokenBody = body(&req).await?;
    let known = known(&req)?;
    let name = tidy(&req, &input.address)?;
    let Some(server) = repository::host(&name) else {
        return Err(HostrixError::Conflict(
            "on GitHub, the GitHub App reads the private repositories: connect it".into(),
        )
        .into());
    };
    let token = Secret::new(input.token.expose().trim().to_owned());
    Readers::check(&token)?;
    let trying = Arc::new(hostrix_repository::servers::Trying(token.clone()));
    let trying = known.cache.clone().with_credentials(trying);
    let seen = trying.look(&name, &(known.url_of)(&name)).await;
    seen.map_err(|error| match error.kind() {
        ErrorKind::NotFound => HostrixError::invalid(format!(
            "this token does not read {name}: it may have expired, or lack the right to read \
             the repositories"
        )),
        _ => error,
    })?;
    let replaced = known.readers.keep(server, Some(&token))?;
    let entry = NewEntry::new(Actor::User(who.user.id), "repository.token")
        .target(server.to_owned())
        .details(serde_json::json!({ "repository": name, "replaced": replaced }));
    record(&req, entry).await;
    Ok(Json(views(&req).await?))
}

async fn forget_token(req: Request) -> Result<Json<Vec<ServerView>>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let server = req.param("server").unwrap_or_default().to_owned();
    if !known(&req)?.readers.keep(&server, None)? {
        return Err(HostrixError::not_found("token for", &server).into());
    }
    let entry = NewEntry::new(Actor::User(who.user.id), "repository.token.forget").target(server);
    record(&req, entry).await;
    Ok(Json(views(&req).await?))
}

/// Adds the routes of the repositories.
pub fn routes(app: &mut App) {
    app.get("/v1/repositories/look", look)
        .doc(crate::openapi::operation("GET", "/v1/repositories/look"));
    app.put("/v1/repositories/token", keep_token)
        .doc(crate::openapi::operation("PUT", "/v1/repositories/token"));
    app.get("/v1/repositories/servers", servers)
        .doc(crate::openapi::operation("GET", "/v1/repositories/servers"));
    app.delete("/v1/repositories/servers/:server", forget_token)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/repositories/servers/:server",
        ));
}
