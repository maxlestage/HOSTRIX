//! The databases of the applications (`hostrix_databases`): PostgreSQL,
//! MariaDB, MySQL, Valkey and Redis, looked after.
//!
//! - `GET /v1/database-engines`: what there is, at which versions;
//! - `GET`, `POST /v1/organizations/:org/databases`: those of an
//!   organisation, and one more;
//! - `GET`, `PUT`, `DELETE /v1/organizations/:org/databases/:database`: one,
//!   its size, its end (with its data);
//! - `POST …/:database/start`, `stop`, `restart`, `retry`;
//! - `PUT`, `DELETE …/:database/apps/:app`: the applications it is given to,
//!   each reading its address in a secret;
//! - `POST …/:database/password`: another password;
//! - `POST …/:database/address`: its address, for a person;
//! - `GET …/:database/usage`: what it takes, now and since a day;
//! - `GET`, `POST …/:database/backups`: what it can be put back from, and one
//!   more now;
//! - `POST …/:database/restore`: as it was at the end of a second;
//! - `POST …/:database/import`: what another one, hosted elsewhere, holds;
//! - `POST …/:database/export`: all it holds in one file, to be taken away;
//!   `POST …/export/link` gives the address of that file, for an hour, and
//!   `GET /v1/downloads/:key` is that address;
//! - `POST …/:database/update`: a later version;
//! - `PUT …/:database/standbys`: on how many other servers a copy follows it;
//! - `POST …/:database/switch`: one of them takes its place.
//!
//! What is asked is written, answered, then done: `state`, `ready` and
//! `note` say how far it is. A `POST` may carry `Idempotency-Key`. Without
//! `[databases] enabled`, `503`. Audited.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_auth::{new_token, token_hash};
use hostrix_contracts::cloud::{
    Capacity, DatabaseBackups, DatabaseImported, DatabaseRestored, DatabaseSpec, DatabaseSwitched,
    DatabaseUpdated, DatabaseUse, Engine, Power, Resource, ResourceId, ResourceState,
};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::Organization;
use hostrix_databases::{Applied, Ask, Databases, Export, NewDatabase, catalog, engines};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Body, Bytes, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body, caller};
use crate::openapi::operation;
use crate::organizations::on_org;
use crate::regions::key;
use crate::{ApiError, record, state};

/// Whether this server runs databases, or why not.
pub(crate) fn running(req: &Request) -> Result<(), ApiError> {
    databases(req).map(drop)
}

fn databases(req: &Request) -> Result<Databases, ApiError> {
    let databases = state(req).databases.clone();
    Ok(databases.ok_or_else(|| {
        HostrixError::Unavailable(
            "this server runs no databases: [databases] enabled is off".into(),
        )
    })?)
}

#[derive(Serialize)]
struct SeriesView {
    name: &'static str,
    newest: &'static str,
}

#[derive(Serialize)]
struct EngineView {
    engine: Engine,
    title: &'static str,
    /// The first is the one advised.
    series: Vec<SeriesView>,
    /// The secret an application reads its address in, unless said
    /// otherwise.
    secret: &'static str,
    min_memory_mib: u64,
    min_disk_mib: u64,
}

async fn list_engines(req: Request) -> Result<Json<Vec<EngineView>>, ApiError> {
    caller(&req).await?;
    databases(&req)?;
    let view = |engine: Engine| {
        let its = catalog::SERIES.iter().filter(|one| one.engine == engine);
        let (min_memory_mib, min_disk_mib) = engines::least(engine);
        EngineView {
            engine,
            title: engine.title(),
            series: its
                .map(|one| SeriesView {
                    name: one.name,
                    newest: one.newest,
                })
                .collect(),
            secret: engine.variable(),
            min_memory_mib,
            min_disk_mib,
        }
    };
    Ok(Json(Engine::ALL.into_iter().map(view).collect()))
}

#[derive(Serialize)]
struct GivenView {
    app: AppId,
    /// Its name; null once it is deleted.
    name: Option<String>,
    /// The secret it reads the address in.
    secret: String,
    /// Whether it is there: its instances have it from their next start.
    given: bool,
}

#[derive(Serialize)]
struct DatabaseView {
    id: ResourceId,
    name: String,
    engine: Engine,
    /// The one asked for.
    engine_version: String,
    /// The one that runs.
    running_version: Option<String>,
    state: ResourceState,
    version: u64,
    capacity: Capacity,
    /// Whether it is to run.
    power: Power,
    /// Whether it answers.
    ready: bool,
    host: Option<String>,
    /// Where it answers, on the server.
    port: Option<u16>,
    /// What it waits for, or why it is not as it should be.
    note: Option<String>,
    apps: Vec<GivenView>,
    /// Why its last backup was not made.
    unsaved: Option<String>,
    /// The last time it was put back, or was to be.
    restored: Option<DatabaseRestored>,
    /// Where the one is whose data is arriving.
    importing: Option<String>,
    /// The last time it took what another one holds, or was to.
    imported: Option<DatabaseImported>,
    /// All it held, in one file to be taken away.
    exported: Option<ExportView>,
    /// The later versions this server knows, the nearest first.
    newer: Vec<String>,
    /// The last time it went to another version, or was to.
    updated: Option<DatabaseUpdated>,
    /// On how many other servers a copy is to follow it.
    standbys: u32,
    /// The copies that follow it.
    following: Vec<Following>,
    /// The last time one took its place, or was to.
    switched: Option<DatabaseSwitched>,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// What was taken out of a database.
#[derive(Serialize)]
struct ExportView {
    at: chrono::DateTime<chrono::Utc>,
    /// Its size, once it is there.
    bytes: Option<u64>,
    /// Why it is not.
    error: Option<String>,
    /// Until when it is kept.
    until: chrono::DateTime<chrono::Utc>,
}

impl From<Export> for ExportView {
    fn from(export: Export) -> Self {
        let (bytes, error) = match export.done {
            None => (None, None),
            Some(Ok(bytes)) => (Some(bytes), None),
            Some(Err(why)) => (None, Some(why)),
        };
        ExportView {
            at: export.at,
            bytes,
            error,
            until: export.at + Export::KEPT,
        }
    }
}

async fn names(req: &Request) -> HostrixResult<BTreeMap<AppId, String>> {
    let all = state(req).stores.apps().list().await?.into_iter();
    Ok(all.map(|app| (app.id, app.name)).collect())
}

/// A copy that follows it, on another server.
#[derive(Serialize)]
struct Following {
    server: String,
    /// Whether it has all of it, and could take its place.
    whole: bool,
    /// How far behind it is; none: it does not follow for now.
    behind_secs: Option<u64>,
    /// When that was seen.
    at: Option<chrono::DateTime<chrono::Utc>>,
    note: Option<String>,
}

fn view(
    names: &BTreeMap<AppId, String>,
    databases: &Databases,
    database: Resource,
) -> HostrixResult<DatabaseView> {
    let exported = databases.export_of(database.id).map(ExportView::from);
    let spec: DatabaseSpec = database.spec()?;
    let seen = spec.seen;
    let importing = spec.import_from.filter(|_| spec.imports > seen.imports);
    let apps = spec.apps.into_iter().map(|(app, secret)| GivenView {
        name: names.get(&app).cloned(),
        given: seen.given.get(&app) == Some(&secret),
        app,
        secret,
    });
    Ok(DatabaseView {
        apps: apps.collect(),
        id: database.id,
        name: database.name,
        engine: spec.engine,
        newer: catalog::newer(spec.engine, &spec.version),
        engine_version: spec.version,
        running_version: seen.version,
        state: database.state,
        version: database.version,
        capacity: database.capacity,
        power: spec.power,
        ready: seen.ready,
        host: seen.host,
        port: seen.port,
        note: seen.note,
        unsaved: seen.unsaved,
        restored: seen.restored,
        importing,
        imported: seen.imported,
        exported,
        updated: seen.updated,
        standbys: spec.standbys,
        following: seen
            .standbys
            .into_iter()
            .map(|(server, copy)| Following {
                server,
                whole: copy.follows.whole,
                behind_secs: copy.follows.behind_secs,
                at: copy.at,
                note: copy.note,
            })
            .collect(),
        switched: seen.switched,
        created_at: database.audit.created_at,
    })
}

/// Who asks, their organisation, and the database of the path.
async fn database_of(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization, Databases, Resource), ApiError> {
    let (caller, organization) = on_org(req, permission).await?;
    let databases = databases(req)?;
    let wanted = req.param("database").unwrap_or_default();
    let mut all = databases.list(Some(organization.id)).await?.into_iter();
    let database = all
        .find(|one| one.name == wanted || one.id.to_string() == wanted)
        .ok_or_else(|| HostrixError::not_found("database", wanted))?;
    Ok((caller, organization, databases, database))
}

async fn note(
    req: &Request,
    by: UserId,
    action: &'static str,
    of: (&Organization, &str),
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(by), action)
        .target(format!("{}/{}", of.0.name, of.1))
        .details(details);
    record(req, entry).await;
}

async fn list_databases(req: Request) -> Result<Json<Vec<DatabaseView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    let databases = databases(&req)?;
    let all = databases.list(Some(organization.id)).await?;
    let names = names(&req).await?;
    let views = all.into_iter().map(|one| view(&names, &databases, one));
    Ok(Json(views.collect::<HostrixResult<_>>()?))
}

async fn show_database(req: Request) -> Result<Json<DatabaseView>, ApiError> {
    let (_, _, databases, database) = database_of(&req, Permission::ViewApps).await?;
    Ok(Json(view(&names(&req).await?, &databases, database)?))
}

/// What a database is given.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    cpu_millis: u64,
    memory_mib: u64,
    disk_mib: u64,
}

impl From<Size> for Capacity {
    fn from(size: Size) -> Self {
        Capacity {
            cpu_millis: size.cpu_millis,
            memory_mib: size.memory_mib,
            disk_mib: size.disk_mib,
            gpus: 0,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    name: String,
    engine: Engine,
    /// Its version or its series; none: the one advised.
    #[serde(default)]
    engine_version: Option<String>,
    size: Size,
}

async fn create_database(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let input: Wanted = body(&req).await?;
    let databases = databases(&req)?;
    let who = &caller.who;
    let new = NewDatabase {
        organization: organization.id,
        name: input.name,
        engine: input.engine,
        version: input.engine_version,
        capacity: input.size.into(),
    };
    let made = databases
        .create(key(&req, who)?, Some(who.user.id), new)
        .await?;
    answer(&req, &caller, "database.create", &organization, made).await
}

/// Makes a database of `engine` for `app`, that reads its address in
/// `variable`. Nothing is left of it when it cannot be given.
pub(crate) async fn make_for(
    req: &Request,
    caller: &Caller,
    organization: OrganizationId,
    app: &hostrix_database::models::App,
    engine: Engine,
    variable: &str,
) -> Result<(), ApiError> {
    let databases = databases(req)?;
    let stores = &state(req).stores;
    let organization = stores.organizations().get(organization).await?;
    let by = Some(caller.who.user.id);
    let taken = databases.list(Some(organization.id)).await?;
    let name = free_name(&app.name, engine, |name| {
        taken.iter().any(|one| one.name == name)
    });
    let new = NewDatabase {
        organization: organization.id,
        name,
        engine,
        version: None,
        capacity: engine.modest(),
    };
    let made = databases
        .create(key(req, &caller.who)?, by, new)
        .await?
        .resource;
    let mut tries = 0;
    let given = loop {
        tries += 1;
        let now = databases.list(Some(organization.id)).await?.into_iter();
        let now = now.into_iter().find(|one| one.id == made.id);
        let now = now.ok_or_else(|| HostrixError::not_found("database", &made.name))?;
        let once = format!("{} is given {}", app.id, made.id);
        let ask = Ask::Give(app.id, variable.to_owned());
        match databases.ask(once, by, &now, None, ask).await {
            // It changed between the reading and the writing.
            Err(error)
                if error.kind() == ErrorKind::Conflict
                    && tries < 5
                    && databases
                        .list(None)
                        .await?
                        .iter()
                        .any(|one| one.id == now.id && one.version != now.version) =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(error) => {
                // Nobody else knows of it yet.
                let once = format!("{} never had {}", app.id, made.id);
                let _ = databases.ask(once, by, &now, None, Ask::Remove).await;
                return Err(error.into());
            }
            Ok(done) => break done,
        }
    };
    answer(req, caller, "database.create", &organization, given).await?;
    Ok(())
}

/// The name of the database of `app`: `shop-db`, `shop-cache`, then with a
/// number while it is `taken`.
fn free_name(app: &str, engine: Engine, taken: impl Fn(&str) -> bool) -> String {
    let what = match engine {
        Engine::Valkey | Engine::Redis => "cache",
        _ => "db",
    };
    let app: String = app.chars().take(31).collect();
    let app = app.trim_end_matches('-');
    let first = format!("{app}-{what}");
    let others = (2..1000).map(|n| format!("{app}-{what}-{n}"));
    std::iter::once(first.clone())
        .chain(others)
        .find(|name| !taken(name))
        .unwrap_or(first)
}

/// Audits what was asked, and answers the database as it is now.
async fn answer(
    req: &Request,
    caller: &Caller,
    action: &'static str,
    organization: &Organization,
    done: Applied,
) -> Result<Response, ApiError> {
    let spec: DatabaseSpec = done.resource.spec()?;
    let mut details = serde_json::json!({
        "engine": spec.engine,
        "engine_version": spec.version,
        "capacity": done.resource.capacity,
        "apps": spec.apps,
    });
    if done.again {
        details["again"] = true.into();
    }
    let of = (organization, done.resource.name.as_str());
    note(req, caller.who.user.id, action, of, details).await;
    let view = view(&names(req).await?, &databases(req)?, done.resource)?;
    Ok((202, Json(view)).into_response())
}

/// Asks something of the database of the path.
async fn asked(
    req: Request,
    permission: Permission,
    action: &'static str,
    expect: Option<u64>,
    ask: Ask,
) -> Result<Response, ApiError> {
    let (caller, organization, databases, database) = database_of(&req, permission).await?;
    let who = &caller.who;
    let done = databases
        .ask(key(&req, who)?, Some(who.user.id), &database, expect, ask)
        .await?;
    answer(&req, &caller, action, &organization, done).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resized {
    size: Size,
    version: Option<u64>,
}

async fn resize_database(req: Request) -> Result<Response, ApiError> {
    // Refused before the request is read.
    database_of(&req, Permission::ManageApps).await?;
    let input: Resized = body(&req).await?;
    let ask = Ask::Resize(input.size.into());
    let permission = Permission::ManageApps;
    asked(req, permission, "database.resize", input.version, ask).await
}

async fn delete_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::DeleteApps;
    asked(req, permission, "database.delete", None, Ask::Remove).await
}

async fn start_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    asked(req, permission, "database.start", None, Ask::Start).await
}

async fn stop_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    asked(req, permission, "database.stop", None, Ask::Stop).await
}

async fn restart_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    asked(req, permission, "database.restart", None, Ask::Restart).await
}

async fn retry_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    asked(req, permission, "database.retry", None, Ask::Retry).await
}

async fn change_password(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageSecrets;
    asked(req, permission, "database.password", None, Ask::NewPassword).await
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct GivenInput {
    /// The secret it reads the address in; none: that of the engine.
    secret: Option<String>,
}

async fn give_database(req: Request) -> Result<Response, ApiError> {
    let (_, organization, _, database) = database_of(&req, Permission::ManageSecrets).await?;
    let empty = req.bytes().await.map_or(true, |bytes| bytes.is_empty());
    let input: GivenInput = if empty {
        GivenInput::default()
    } else {
        body(&req).await?
    };
    let stores = &state(&req).stores;
    let wanted = req.param("app").unwrap_or_default();
    let mut apps = stores.apps().list().await?.into_iter();
    let app = apps.find(|app| app.name == wanted || app.id.to_string() == wanted);
    let missing = || HostrixError::not_found("application of this organisation", wanted);
    let app = app.ok_or_else(missing)?;
    let homes = stores.organizations().apps_of(organization.id).await?;
    if !homes.iter().any(|home| home.app == app.id) {
        return Err(missing().into());
    }
    let spec: DatabaseSpec = database.spec()?;
    let secret = input.secret;
    let secret = secret.unwrap_or_else(|| spec.engine.variable().to_owned());
    let permission = Permission::ManageSecrets;
    let ask = Ask::Give(app.id, secret);
    asked(req, permission, "database.give", None, ask).await
}

async fn take_database_back(req: Request) -> Result<Response, ApiError> {
    let (_, _, _, database) = database_of(&req, Permission::ManageSecrets).await?;
    let wanted = req.param("app").unwrap_or_default();
    let spec: DatabaseSpec = database.spec()?;
    let names = names(&req).await?;
    // One that is deleted has its identifier only.
    let mut given = spec.apps.into_keys();
    let app = given
        .find(|app| app.to_string() == wanted || names.get(app).is_some_and(|name| name == wanted))
        .ok_or_else(|| HostrixError::not_found("application given it", wanted))?;
    let permission = Permission::ManageSecrets;
    let ask = Ask::TakeBack(app);
    asked(req, permission, "database.take_back", None, ask).await
}

#[derive(Serialize)]
struct AddressView {
    /// With its password: it opens everything.
    address: String,
}

async fn show_address(req: Request) -> Result<Json<AddressView>, ApiError> {
    let (caller, organization, databases, database) =
        database_of(&req, Permission::ManageSecrets).await?;
    let address = databases.address(&database, "127.0.0.1").await?;
    let of = (&organization, database.name.as_str());
    let details = serde_json::json!({});
    note(&req, caller.who.user.id, "database.address", of, details).await;
    Ok(Json(AddressView {
        address: address.expose().clone(),
    }))
}

#[derive(Serialize)]
struct UsageView {
    now: DatabaseUse,
    /// Each minute of the last day, the oldest first.
    history: Vec<DatabaseUse>,
}

async fn database_usage(req: Request) -> Result<Json<UsageView>, ApiError> {
    let (_, _, databases, database) = database_of(&req, Permission::ViewApps).await?;
    Ok(Json(UsageView {
        now: databases.used(&database).await?,
        history: databases.history(database.id),
    }))
}

async fn list_backups(req: Request) -> Result<Json<DatabaseBackups>, ApiError> {
    let (_, _, databases, database) = database_of(&req, Permission::ViewApps).await?;
    Ok(Json(databases.backups(&database).await?))
}

async fn back_up_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    asked(req, permission, "database.back_up", None, Ask::BackUp).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Back {
    /// The second it goes back to; none: the last one kept.
    #[serde(default)]
    at: Option<chrono::DateTime<chrono::Utc>>,
    /// Its name.
    confirm: String,
}

async fn restore_database(req: Request) -> Result<Response, ApiError> {
    // What it holds now is no longer there, as when it is removed.
    let permission = Permission::DeleteApps;
    let (_, _, _, database) = database_of(&req, permission).await?;
    let back: Back = body(&req).await?;
    if back.confirm != database.name {
        return Err(HostrixError::invalid(format!(
            "it replaces what `{}` holds: `confirm` is to be its name",
            database.name
        ))
        .into());
    }
    let ask = Ask::Restore(back.at);
    asked(req, permission, "database.restore", None, ask).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Elsewhere {
    /// Its address, with its user and its password.
    from: String,
}

async fn import_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    database_of(&req, permission).await?;
    let elsewhere: Elsewhere = body(&req).await?;
    let ask = Ask::Import(Secret::new(elsewhere.from));
    asked(req, permission, "database.import", None, ask).await
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Newer {
    /// The version, or its series; none: the newest of its own.
    engine_version: Option<String>,
}

async fn update_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    database_of(&req, permission).await?;
    let empty = req.bytes().await.map_or(true, |bytes| bytes.is_empty());
    let to: Newer = if empty {
        Newer::default()
    } else {
        body(&req).await?
    };
    let ask = Ask::Update(to.engine_version);
    asked(req, permission, "database.update", None, ask).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Standbys {
    count: u32,
}

async fn follow_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    database_of(&req, permission).await?;
    let wanted: Standbys = body(&req).await?;
    let ask = Ask::Standbys(wanted.count);
    asked(req, permission, "database.standbys", None, ask).await
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Switch {
    /// The server it goes to; none: the one whose copy is the least behind.
    to: Option<String>,
}

async fn switch_database(req: Request) -> Result<Response, ApiError> {
    let permission = Permission::ManageApps;
    database_of(&req, permission).await?;
    let empty = req.bytes().await.map_or(true, |bytes| bytes.is_empty());
    let wanted: Switch = if empty {
        Switch::default()
    } else {
        body(&req).await?
    };
    let ask = Ask::Switch(wanted.to);
    asked(req, permission, "database.switch", None, ask).await
}

/// An application goes away from its organisation, or altogether: the
/// databases it was given are taken back.
pub(crate) async fn left(req: &Request, by: UserId, app: AppId) {
    let Some(databases) = &state(req).databases else {
        return;
    };
    let taken = async {
        for database in databases.list(None).await? {
            let spec: DatabaseSpec = database.spec()?;
            if spec.apps.contains_key(&app) {
                let once = format!("{app} left {}@{}", database.id, database.version);
                let ask = Ask::TakeBack(app);
                databases.ask(once, Some(by), &database, None, ask).await?;
            }
        }
        HostrixResult::Ok(())
    };
    if let Err(error) = taken.await {
        tracing::warn!(%app, %error, "a database is still given to it: take it back");
    }
}

async fn export_database(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, databases, database) =
        database_of(&req, Permission::ManageSecrets).await?;
    databases.export(&database)?;
    let of = (&organization, database.name.as_str());
    let details = serde_json::json!({});
    note(&req, caller.who.user.id, "database.export", of, details).await;
    let view = view(&names(&req).await?, &databases, database)?;
    Ok((202, Json(view)).into_response())
}

/// How the secret of an address that gives a file starts.
const FILE_PREFIX: &str = "hxf_";
/// How long it gives it: a browser asks more than once.
const FILE_KEPT: chrono::Duration = chrono::Duration::hours(1);

/// The files that may be taken now, by the hash of what is secret in their
/// address, and until when.
#[derive(Debug, Clone, Default)]
pub struct Downloads(Arc<Mutex<HashMap<String, (Resource, Timestamp)>>>);

impl Downloads {
    fn give(&self, of: Resource, now: Timestamp) -> HostrixResult<(String, Timestamp)> {
        let key = new_token(FILE_PREFIX)?;
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, (_, until)| *until > now);
        if all.len() >= 1000 {
            return Err(HostrixError::LimitExceeded(
                "too many files are being taken: try again later".into(),
            ));
        }
        let until = now + FILE_KEPT;
        all.insert(token_hash(&key), (of, until));
        Ok((key, until))
    }

    fn of(&self, key: &str, now: Timestamp) -> Option<Resource> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (of, until) = all.get(&token_hash(key))?;
        (*until > now).then(|| of.clone())
    }
}

/// An address that gives a file to who has it.
#[derive(Serialize)]
struct DownloadView {
    /// Its path on this server.
    path: String,
    /// Whole, when this HOSTRIX knows its own.
    url: Option<String>,
    /// The name of the file.
    name: String,
    until: Timestamp,
}

/// The size of what was taken out of a database, once it is there.
fn there(databases: &Databases, database: &Resource) -> HostrixResult<u64> {
    let export = databases.export_of(database.id);
    match export.and_then(|export| export.done) {
        Some(Ok(bytes)) => Ok(bytes),
        _ => Err(HostrixError::Conflict(format!(
            "what `{}` holds is not there to be taken: ask for it first",
            database.name
        ))),
    }
}

async fn give_export(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, databases, database) =
        database_of(&req, Permission::ManageSecrets).await?;
    there(&databases, &database)?;
    let name = Databases::export_name(&database)?;
    let of = (&organization, database.name.as_str());
    let details = serde_json::json!({});
    note(
        &req,
        caller.who.user.id,
        "database.export.take",
        of,
        details,
    )
    .await;
    let state = state(&req);
    let (key, until) = state.downloads.give(database, state.stores.now())?;
    let path = format!("/v1/downloads/{key}");
    let url = state.public_url.as_ref();
    let url = url.map(|at| format!("{}{path}", at.trim_end_matches('/')));
    let view = DownloadView {
        path,
        url,
        name,
        until,
    };
    Ok((201, Json(view)).into_response())
}

async fn download(req: Request) -> Result<Response, ApiError> {
    let key = req.param("key").unwrap_or_default();
    let state = state(&req);
    // Without saying it back.
    let unknown = || HostrixError::not_found("file at", "this address, or no longer");
    let database = state.downloads.of(key, state.stores.now());
    let database = database.ok_or_else(unknown)?;
    let databases = databases(&req)?;
    let bytes = there(&databases, &database).map_err(|_| unknown())?;
    let name = Databases::export_name(&database)?;
    let kind = match name.ends_with(".gz") {
        true => "application/gzip",
        false => "application/octet-stream",
    };
    let parts = futures_util::stream::try_unfold(0u64, move |from| {
        let (databases, database) = (databases.clone(), database.clone());
        async move {
            if from >= bytes {
                return Ok::<_, std::io::Error>(None);
            }
            let part = databases.exported(&database, from).await;
            let part = part.map_err(std::io::Error::other)?;
            if part.is_empty() {
                return Err(std::io::Error::other("the file is shorter than it was"));
            }
            let next = from + part.len() as u64;
            Ok(Some((Bytes::from(part), next)))
        }
    });
    let response = Response::new()
        .header("content-type", kind)
        .header("content-length", bytes.to_string())
        .header(
            "content-disposition",
            format!("attachment; filename=\"{name}\""),
        )
        .header("cache-control", "no-store");
    Ok(response.send(Body::from_stream(parts)))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.get("/v1/database-engines", list_engines)
        .doc(operation("GET", "/v1/database-engines"));
    let all = "/v1/organizations/:org/databases";
    app.get(all, list_databases).doc(operation("GET", all));
    app.post(all, create_database).doc(operation("POST", all));
    let one = "/v1/organizations/:org/databases/:database";
    app.get(one, show_database).doc(operation("GET", one));
    app.put(one, resize_database).doc(operation("PUT", one));
    app.delete(one, delete_database)
        .doc(operation("DELETE", one));
    let start = "/v1/organizations/:org/databases/:database/start";
    app.post(start, start_database)
        .doc(operation("POST", start));
    let stop = "/v1/organizations/:org/databases/:database/stop";
    app.post(stop, stop_database).doc(operation("POST", stop));
    let restart = "/v1/organizations/:org/databases/:database/restart";
    app.post(restart, restart_database)
        .doc(operation("POST", restart));
    let retry = "/v1/organizations/:org/databases/:database/retry";
    app.post(retry, retry_database)
        .doc(operation("POST", retry));
    let given = "/v1/organizations/:org/databases/:database/apps/:app";
    app.put(given, give_database).doc(operation("PUT", given));
    app.delete(given, take_database_back)
        .doc(operation("DELETE", given));
    let password = "/v1/organizations/:org/databases/:database/password";
    app.post(password, change_password)
        .doc(operation("POST", password));
    let address = "/v1/organizations/:org/databases/:database/address";
    app.post(address, show_address)
        .doc(operation("POST", address));
    let usage = "/v1/organizations/:org/databases/:database/usage";
    app.get(usage, database_usage).doc(operation("GET", usage));
    let backups = "/v1/organizations/:org/databases/:database/backups";
    app.get(backups, list_backups)
        .doc(operation("GET", backups));
    app.post(backups, back_up_database)
        .doc(operation("POST", backups));
    let restore = "/v1/organizations/:org/databases/:database/restore";
    app.post(restore, restore_database)
        .doc(operation("POST", restore));
    let export = "/v1/organizations/:org/databases/:database/export";
    app.post(export, export_database)
        .doc(operation("POST", export));
    let take = "/v1/organizations/:org/databases/:database/export/link";
    app.post(take, give_export).doc(operation("POST", take));
    app.get("/v1/downloads/:key", download)
        .doc(operation("GET", "/v1/downloads/:key"));
    let import = "/v1/organizations/:org/databases/:database/import";
    app.post(import, import_database)
        .doc(operation("POST", import));
    let update = "/v1/organizations/:org/databases/:database/update";
    app.post(update, update_database)
        .doc(operation("POST", update));
    let standbys = "/v1/organizations/:org/databases/:database/standbys";
    app.put(standbys, follow_database)
        .doc(operation("PUT", standbys));
    let switch = "/v1/organizations/:org/databases/:database/switch";
    app.post(switch, switch_database)
        .doc(operation("POST", switch));
}
