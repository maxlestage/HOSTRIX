//! # Hostrix hostrix-marketplace
//!
//! What is installed in one click: a service of the catalogue
//! ([`hostrix_templates::service`]), or an infrastructure made of several.
//!
//! - [`Marketplace::catalogue`] says what there is: what comes with HOSTRIX,
//!   and what the publishers of the configuration sign;
//! - [`Marketplace::install`] makes the application, its settings, its
//!   secrets and its databases, then deploys it;
//! - [`Marketplace::update`] copies its data first, then deploys the other
//!   version; [`Marketplace::go_back`] deploys the one before, with the data
//!   as it was when asked;
//! - [`Marketplace::remove`] takes everything away, or leaves the data.
//!
//! What is asked is written, then done by [`Marketplace::run`], one step at
//! a time, each written before the next: a restart of HOSTRIX goes on where
//! it was. What is installed is an application like another: its releases,
//! its logs, its domains and its backups are those of any application.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_contracts::cloud::{Capacity, Engine, Resource};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::installation::{BeforeUpdate, InstallationState, InstalledDatabase};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::models::{App, Installation};
use hostrix_database::stores::{NewApp, Stores};
use hostrix_databases::{Ask, Databases, NewDatabase};
use hostrix_secrets::Vault;
use hostrix_templates::service::{Edition, Fill, Infrastructure, Need, Setting, is_slug};
use serde::Serialize;
use tokio::sync::Notify;

mod offers;
mod work;

use offers::Offers;
pub use offers::{Catalogue, Chosen, Offer, PluginOffer, Publisher};

/// The longest name of something installed: its databases are named after
/// it.
pub const MAX_NAME: usize = 28;

/// What the server does for what is installed.
#[async_trait]
pub trait Platform: Send + Sync + std::fmt::Debug {
    /// Copies the volumes of `app` away; none when it has none.
    async fn back_up(&self, app: AppId) -> HostrixResult<Option<String>>;

    /// Puts the volumes of `app` back as they are in `backup`, for the
    /// instances that start next.
    async fn restore(&self, app: AppId, backup: &str) -> HostrixResult<()>;

    /// How many instances of `app` run.
    fn running(&self, app: AppId) -> usize;

    /// Forgets what is left of `app`: its images, and the copies made of its
    /// volumes.
    async fn forget(&self, app: AppId) -> HostrixResult<()>;
}

/// What a marketplace is made of.
#[derive(Clone)]
pub struct Parts {
    /// The data.
    pub stores: Stores,
    /// The secrets.
    pub vault: Vault,
    /// The databases, when the server runs some.
    pub databases: Option<Databases>,
    /// The domains, when the server gives some.
    pub domains: Option<hostrix_domains::Domains>,
    /// The volumes.
    pub storage: Option<hostrix_storage::Storage>,
    /// What the server does.
    pub platform: Arc<dyn Platform>,
    /// Where what happens is said.
    pub events: Arc<dyn EventSink>,
    /// Whose services may be installed, besides those of HOSTRIX.
    pub publishers: Vec<Publisher>,
}

impl std::fmt::Debug for Parts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parts")
            .field("publishers", &self.publishers)
            .finish_non_exhaustive()
    }
}

/// What to install.
#[derive(Debug, Clone, Default)]
pub struct Order {
    /// The service.
    pub service: String,
    /// Its version; none: the newest.
    pub version: Option<String>,
    /// The digest of what was read before; another one is refused. A
    /// service that does not come with HOSTRIX is only installed with it.
    pub digest: Option<String>,
    /// The name it gets.
    pub name: String,
    /// What is set, by variable.
    pub settings: BTreeMap<String, Secret<String>>,
}

/// Where things are installed, and by whom.
#[derive(Debug, Clone, Copy)]
pub struct Home {
    /// The organisation.
    pub organization: OrganizationId,
    /// Its project.
    pub project: ProjectId,
    /// Who asks.
    pub by: UserId,
}

/// A volume that goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Volume {
    /// Its name.
    pub name: String,
    /// What it holds.
    pub bytes: u64,
}

/// What goes away with something installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Removal {
    /// The addresses it answers at.
    pub domains: Vec<String>,
    /// Its volumes.
    pub volumes: Vec<Volume>,
    /// Its databases.
    pub databases: Vec<InstalledDatabase>,
    /// Those of them something else uses too: they stay.
    pub shared: Vec<String>,
}

#[derive(Debug)]
struct Inner {
    parts: Parts,
    offers: Offers,
    asked: Notify,
    /// One order at a time: each checks what the others wrote.
    ordering: tokio::sync::Mutex<()>,
    /// Those being worked on.
    busy: Mutex<HashSet<InstallationId>>,
    /// The deployments this HOSTRIX asked for, and when.
    deploying: Mutex<BTreeMap<InstallationId, Timestamp>>,
}

/// The marketplace of a server.
#[derive(Debug, Clone)]
pub struct Marketplace(Arc<Inner>);

fn json<T: Serialize>(value: &T) -> HostrixResult<String> {
    serde_json::to_string(value).map_err(|e| HostrixError::other(e.to_string()))
}

/// The databases of `installation`.
pub fn databases_of(installation: &Installation) -> HostrixResult<Vec<InstalledDatabase>> {
    serde_json::from_str(&installation.databases).map_err(|e| HostrixError::other(e.to_string()))
}

/// What `installation` was before its last update, when it can go back.
pub fn before_of(installation: &Installation) -> HostrixResult<Option<BeforeUpdate>> {
    let before = installation.before.as_deref().map(serde_json::from_str);
    before
        .transpose()
        .map_err(|e| HostrixError::other(e.to_string()))
}

/// A secret of `length` letters and digits, each as likely as the others.
fn made(length: u8) -> HostrixResult<Secret<String>> {
    const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut made = String::new();
    let mut bytes = [0u8; 64];
    while made.len() < usize::from(length) {
        getrandom::fill(&mut bytes).map_err(|e| HostrixError::other(e.to_string()))?;
        for byte in bytes {
            // The last ones would make some letters likelier.
            if byte < 248 && made.len() < usize::from(length) {
                made.push(char::from(ALPHABET[usize::from(byte % 62)]));
            }
        }
    }
    Ok(Secret::new(made))
}

/// What a database made for something installed is given: enough to start,
/// and more whenever it is asked.
fn size(engine: Engine) -> Capacity {
    let (memory_mib, disk_mib) = match engine {
        Engine::Postgresql | Engine::Mariadb => (384, 4096),
        Engine::Mysql => (768, 4096),
        Engine::Valkey | Engine::Redis => (128, 512),
    };
    Capacity {
        cpu_millis: 500,
        memory_mib,
        disk_mib,
        gpus: 0,
    }
}

/// What is installed, whatever it is.
struct Thing {
    name: String,
    title: String,
    service: Option<String>,
    version: String,
    publisher: Option<String>,
    infrastructure: Option<String>,
    edition: Edition,
    needs: Vec<Need>,
    settings: Vec<Setting>,
    given: BTreeMap<String, Secret<String>>,
}

impl Marketplace {
    /// That of `parts`.
    pub fn new(parts: Parts) -> HostrixResult<Self> {
        let offers = Offers::new(parts.publishers.clone())?;
        Ok(Marketplace(Arc::new(Inner {
            parts,
            offers,
            asked: Notify::new(),
            ordering: tokio::sync::Mutex::default(),
            busy: Mutex::default(),
            deploying: Mutex::default(),
        })))
    }

    fn stores(&self) -> &Stores {
        &self.0.parts.stores
    }

    /// Everything that may be installed; `again`: the publishers are asked,
    /// even if they were a moment ago.
    pub async fn catalogue(&self, again: bool) -> HostrixResult<Catalogue> {
        self.0.offers.catalogue(again).await
    }

    /// One service, to be read before it is installed: at `version`, or the
    /// newest.
    pub async fn choose(&self, name: &str, version: Option<&str>) -> HostrixResult<Chosen> {
        self.0.offers.choose(name, version).await
    }

    /// The versions of the service `name`, the newest first, as they were
    /// last read.
    pub fn versions(&self, name: &str) -> Vec<String> {
        self.0.offers.versions(name)
    }

    /// The plugins the publishers offer.
    pub async fn plugins(&self, again: bool) -> Vec<PluginOffer> {
        self.0.offers.plugins(again).await
    }

    /// The package of a plugin a publisher offers.
    pub async fn plugin(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> HostrixResult<(PluginOffer, Vec<u8>)> {
        self.0.offers.plugin(name, version).await
    }

    /// What is installed (in `organization`), by name.
    pub async fn list(
        &self,
        organization: Option<OrganizationId>,
    ) -> HostrixResult<Vec<Installation>> {
        self.stores().installations().list(organization).await
    }

    /// Reads a version of a service that is about to be installed: refused
    /// when its check refuses it, or when it is not what was read.
    async fn accept(
        &self,
        service: &str,
        version: Option<&str>,
        digest: Option<&str>,
    ) -> HostrixResult<Chosen> {
        let chosen = self.choose(service, version).await?;
        if !chosen.report.refused.is_empty() {
            return Err(HostrixError::invalid(format!(
                "{service} is not installed: {}",
                chosen.report.refused.join("; ")
            )));
        }
        match digest {
            Some(digest) if digest != chosen.edition.digest() => Err(HostrixError::Conflict(
                format!("{service} is not what you read any more: read it again"),
            )),
            None if chosen.publisher.is_some() => Err(HostrixError::invalid(format!(
                "{service} does not come with HOSTRIX: read what it does, then give its `digest`"
            ))),
            _ => Ok(chosen),
        }
    }

    /// Installs a service: written now, there in a moment.
    pub async fn install(&self, home: Home, order: Order) -> HostrixResult<Made> {
        let Order {
            service,
            version,
            digest,
            name,
            settings,
        } = order;
        let chosen = self
            .accept(&service, version.as_deref(), digest.as_deref())
            .await?;
        let what = chosen.edition.service()?.clone();
        let thing = Thing {
            name,
            title: what.title,
            service: Some(what.name),
            version: what.version,
            publisher: chosen.publisher,
            infrastructure: None,
            edition: chosen.edition,
            needs: what.databases,
            settings: what.settings,
            given: settings,
        };
        let _one = self.0.ordering.lock().await;
        self.room(home, std::slice::from_ref(&thing)).await?;
        let made = self.make(home, thing).await?;
        self.0.asked.notify_one();
        Ok(made)
    }

    /// Installs every part of the infrastructure `what`, each named after
    /// `name`: all of them, or none.
    pub async fn install_all(
        &self,
        home: Home,
        what: &Infrastructure,
        name: &str,
    ) -> HostrixResult<Vec<Made>> {
        let mut things = Vec::new();
        for part in &what.parts {
            let named = format!("{name}-{}", part.name);
            let group = Some(format!("{}/{name}", what.name));
            things.push(match (&part.service, &part.project) {
                (Some(service), None) => {
                    let chosen = self.accept(service, None, None).await?;
                    let what = chosen.edition.service()?.clone();
                    Thing {
                        name: named,
                        title: what.title,
                        service: Some(what.name),
                        version: what.version,
                        publisher: chosen.publisher,
                        infrastructure: group,
                        edition: chosen.edition,
                        needs: what.databases,
                        settings: what.settings,
                        given: BTreeMap::new(),
                    }
                }
                (None, Some(project)) => Thing {
                    name: named,
                    title: hostrix_templates::get(project)?.title.to_owned(),
                    service: None,
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    publisher: None,
                    infrastructure: group,
                    edition: Edition::of_project(project)?,
                    needs: part.databases.clone(),
                    settings: Vec::new(),
                    given: BTreeMap::new(),
                },
                _ => return Err(HostrixError::invalid("a part is a service or a project")),
            });
        }
        let _one = self.0.ordering.lock().await;
        self.room(home, &things).await?;
        let mut made = Vec::new();
        for thing in things {
            match self.make(home, thing).await {
                Ok(one) => made.push(one),
                Err(error) => {
                    // All of them, or none.
                    for one in made {
                        self.take_away(one.installation, false).await?;
                    }
                    self.0.asked.notify_one();
                    return Err(error);
                }
            }
        }
        self.0.asked.notify_one();
        Ok(made)
    }

    /// Checks that `things` can be installed, before anything is made.
    async fn room(&self, home: Home, things: &[Thing]) -> HostrixResult<()> {
        let organizations = self.stores().organizations();
        let organization = organizations.get(home.organization).await?;
        let more = i64::try_from(things.len()).unwrap_or(i64::MAX);
        if let Some(most) = organization.max_apps
            && organizations.usage(home.organization).await?.apps + more > most
        {
            return Err(HostrixError::Conflict(format!(
                "this organisation may have {most} applications at most: its quota is reached"
            )));
        }
        for thing in things {
            if !is_slug(&thing.name) || thing.name.len() > MAX_NAME {
                return Err(HostrixError::invalid(format!(
                    "`{}` is not a name for it: 1 to {MAX_NAME} lowercase letters, digits and dashes",
                    thing.name
                )));
            }
            match self.stores().apps().by_name(&thing.name).await {
                Ok(_) => {
                    return Err(HostrixError::Conflict(format!(
                        "an application named `{}` already exists",
                        thing.name
                    )));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            if self.0.parts.databases.is_none() && !thing.needs.is_empty() {
                return Err(HostrixError::Unavailable(format!(
                    "{} needs a database, and this server runs none: [databases] enabled is off",
                    thing.title
                )));
            }
            values(thing, None)?;
        }
        Ok(())
    }

    /// Makes one thing: its application, what it reads, its databases. What
    /// was made of it goes when the rest fails.
    async fn make(&self, home: Home, thing: Thing) -> HostrixResult<Made> {
        let stores = self.stores();
        let mut new = NewApp::new(&thing.name);
        new.auto_deploy = false;
        new.created_by = Some(home.by);
        let app = stores.apps().create(new).await?;
        let mut databases = Vec::new();
        match self.furnish(home, &app, thing, &mut databases).await {
            Ok(made) => {
                self.publish(app.id, EventKind::AppCreated);
                Ok(made)
            }
            Err(error) => {
                if let Err(left) = self.drop_databases(app.id, &databases, Some(home.by)).await {
                    tracing::warn!(app = %app.name, %left, "a database is left");
                }
                stores.apps().delete(app.id).await?;
                Err(error)
            }
        }
    }

    async fn furnish(
        &self,
        home: Home,
        app: &App,
        thing: Thing,
        databases: &mut Vec<InstalledDatabase>,
    ) -> HostrixResult<Made> {
        let stores = self.stores();
        let organizations = stores.organizations();
        organizations.put(app.id, Some(home.project)).await?;
        let mut url = None;
        if let Some(domains) = &self.0.parts.domains {
            match domains.add_automatic(app.id).await {
                Ok(domain) => url = domain.map(|domain| format!("https://{}", domain.hostname)),
                Err(error) => tracing::warn!(app = %app.name, %error, "no automatic sub-domain"),
            }
        }
        let digest = thing.edition.digest();
        let content = thing.edition.text();
        stores
            .installations()
            .keep(app.id, &digest, &content)
            .await?;
        let Values { plain, secrets } = values(&thing, url.as_deref())?;
        let mut told = BTreeMap::new();
        let production = stores.environments().production(app.id).await?;
        let mut settings = stores.environments().settings(production.id).await?;
        settings.env = json(&plain)?;
        stores.environments().set_settings(settings).await?;
        for (name, value) in secrets {
            let by = Some(home.by);
            self.0.parts.vault.set(app.id, &name, &value, by).await?;
            let made = !thing
                .given
                .get(&name)
                .is_some_and(|v| !v.expose().is_empty());
            if made && thing.settings.iter().any(|s| s.told && s.name == name) {
                told.insert(name, value);
            }
        }
        for need in &thing.needs {
            let one = thing.needs.len() == 1;
            let name = match one {
                true => format!("{}-db", thing.name),
                false => format!("{}-{}", thing.name, need.engine),
            };
            let made = self.database(home, app.id, need, name).await?;
            databases.push(made);
        }
        let now = stores.now();
        let made = Installation {
            id: InstallationId::new(),
            organization: home.organization,
            app: app.id,
            name: app.name.clone(),
            service: thing.service,
            title: thing.title,
            infrastructure: thing.infrastructure,
            publisher: thing.publisher,
            digest,
            version: thing.version,
            next: None,
            databases: json(databases)?,
            before: None,
            state: InstallationState::Preparing,
            since: now,
            keeps_data: false,
            error: None,
            created_by: Some(home.by),
            created_at: now,
        };
        let installation = stores.installations().add(made).await?;
        Ok(Made { installation, told })
    }

    async fn database(
        &self,
        home: Home,
        app: AppId,
        need: &Need,
        name: String,
    ) -> HostrixResult<InstalledDatabase> {
        let databases = self.databases()?;
        let new = NewDatabase {
            organization: home.organization,
            name: name.clone(),
            engine: need.engine,
            version: None,
            capacity: size(need.engine),
        };
        let by = Some(home.by);
        let made = databases
            .create(format!("{app} needs {name}"), by, new)
            .await?;
        let installed = InstalledDatabase {
            engine: need.engine,
            secret: need.secret.clone(),
            id: made.resource.id,
            name,
        };
        let ask = Ask::Give(app, need.secret.clone());
        if let Err(error) = self
            .ask(&installed, &format!("{app} is given"), by, ask)
            .await
        {
            // Nobody else knows of it yet.
            let removing = format!("{app} never had");
            let _ = self.ask(&installed, &removing, by, Ask::Remove).await;
            return Err(error);
        }
        Ok(installed)
    }

    fn databases(&self) -> HostrixResult<&Databases> {
        let databases = self.0.parts.databases.as_ref();
        databases.ok_or_else(|| HostrixError::Unavailable("this server runs no databases".into()))
    }

    /// Asks something of a database, once for the same `key`, whatever was
    /// seen of it meanwhile.
    async fn ask(
        &self,
        of: &InstalledDatabase,
        key: &str,
        by: Option<UserId>,
        ask: Ask,
    ) -> HostrixResult<Resource> {
        let databases = self.databases()?;
        let mut tries = 0;
        loop {
            tries += 1;
            let mut all = databases.list(None).await?.into_iter();
            let database = all
                .find(|one| one.id == of.id)
                .ok_or_else(|| HostrixError::not_found("database", &of.name))?;
            let key = format!("{key} {}", of.id);
            let asked = databases.ask(key, by, &database, None, ask.clone()).await;
            match asked {
                // It changed between the reading and the writing.
                Err(error) if error.kind() == ErrorKind::Conflict && tries < 5 => {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                asked => return asked.map(|done| done.resource),
            }
        }
    }

    /// Takes the databases back from `app` and removes them, but those
    /// something else uses.
    async fn drop_databases(
        &self,
        app: AppId,
        all: &[InstalledDatabase],
        by: Option<UserId>,
    ) -> HostrixResult<()> {
        for database in all {
            let gone = |result: HostrixResult<Resource>| match result {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
            let back = Ask::TakeBack(app);
            gone(self.ask(database, &format!("{app} leaves"), by, back).await)?;
            if self.users(database).await?.is_empty() {
                gone(
                    self.ask(database, &format!("{app} is gone"), by, Ask::Remove)
                        .await,
                )?;
            }
        }
        Ok(())
    }

    /// The applications `database` is given to.
    async fn users(&self, database: &InstalledDatabase) -> HostrixResult<BTreeSet<AppId>> {
        let all = self.databases()?.list(None).await?;
        let Some(found) = all.into_iter().find(|one| one.id == database.id) else {
            return Ok(BTreeSet::new());
        };
        let spec: hostrix_contracts::cloud::DatabaseSpec = found.spec()?;
        Ok(spec.apps.into_keys().collect())
    }

    fn publish(&self, app: AppId, kind: EventKind) {
        let clock = self.stores().clock();
        let event = Event::new(clock.as_ref(), Some(app), kind);
        self.0.parts.events.publish(event);
    }

    /// Refuses what is asked of `installation` while something else is done
    /// to it; what it is now.
    async fn at_rest(&self, id: InstallationId) -> HostrixResult<Installation> {
        let now = self.stores().installations().get(id).await?;
        if now.state.is_under_way() {
            return Err(HostrixError::Conflict(format!(
                "{} is being worked on: wait until it is done",
                now.name
            )));
        }
        Ok(now)
    }

    /// Refuses when the application is deployed from a repository since.
    async fn still_ours(&self, installation: &Installation) -> HostrixResult<()> {
        let app = self.stores().apps().get(installation.app).await?;
        match app.repository {
            Some(repository) => Err(HostrixError::Conflict(format!(
                "{} is deployed from {repository} now",
                app.name
            ))),
            None => Ok(()),
        }
    }

    async fn moved(
        &self,
        mut installation: Installation,
        to: InstallationState,
    ) -> HostrixResult<Installation> {
        installation.state = to;
        installation.since = self.stores().now();
        self.stores().installations().save(&installation).await?;
        lock(&self.0.deploying).remove(&installation.id);
        self.0.asked.notify_one();
        Ok(installation)
    }

    /// Goes to another version of the service, the newest when none is
    /// said: its data is copied first, and the version it had stays when the
    /// other does not start.
    pub async fn update(
        &self,
        id: InstallationId,
        version: Option<&str>,
        digest: Option<&str>,
    ) -> HostrixResult<Installation> {
        let _one = self.0.ordering.lock().await;
        let mut now = self.at_rest(id).await?;
        self.still_ours(&now).await?;
        let Some(service) = now.service.clone() else {
            return Err(HostrixError::Conflict(format!(
                "{} is a project to replace by yours: give it a repository",
                now.name
            )));
        };
        let chosen = self.accept(&service, version, digest).await?;
        if chosen.publisher != now.publisher {
            return Err(HostrixError::Conflict(format!(
                "{service} came from {}, and this from {}: install it apart",
                now.publisher.as_deref().unwrap_or("HOSTRIX"),
                chosen.publisher.as_deref().unwrap_or("HOSTRIX"),
            )));
        }
        let what = chosen.edition.service()?;
        let next = chosen.edition.digest();
        if next == now.digest {
            return Err(HostrixError::Conflict(format!(
                "{} is at {} already",
                now.name, now.version
            )));
        }
        if hostrix_update::is_newer(&now.version, &what.version) {
            // An older program may not read what a newer one wrote.
            return Err(HostrixError::Conflict(format!(
                "{} is at {}: going back to {} is not an update",
                now.name, now.version, what.version
            )));
        }
        // What the new version reads and the old one did not is made now;
        // what a person has to say is asked for.
        self.settle_settings(&now, &chosen.edition).await?;
        let content = chosen.edition.text();
        let installations = self.stores().installations();
        installations.keep(now.app, &next, &content).await?;
        now.next = Some(next);
        now.error = None;
        self.moved(now, InstallationState::Saving).await
    }

    /// Gives the settings of `edition` that `installation` does not have.
    async fn settle_settings(
        &self,
        installation: &Installation,
        edition: &Edition,
    ) -> HostrixResult<()> {
        let app = installation.app;
        let what = edition.service()?;
        let has = databases_of(installation)?;
        if let Some(need) = what
            .databases
            .iter()
            .find(|need| !has.iter().any(|d| d.secret == need.secret))
        {
            return Err(HostrixError::Conflict(format!(
                "this version needs another database ({}): install it apart",
                need.engine.title()
            )));
        }
        let environments = self.stores().environments();
        let production = environments.production(app).await?;
        let mut settings = environments.settings(production.id).await?;
        let mut plain: BTreeMap<String, String> =
            serde_json::from_str(&settings.env).unwrap_or_default();
        let sealed = self.0.parts.vault.list(app).await?;
        for setting in &what.settings {
            let there = plain.contains_key(&setting.name)
                || sealed.iter().any(|secret| secret.name == setting.name);
            if there {
                continue;
            }
            if setting.is_asked() {
                return Err(HostrixError::invalid(format!(
                    "this version reads {}, to be set first ({})",
                    setting.name, setting.about.en
                )));
            }
            if let Some(length) = setting.generate {
                let value = made(length)?;
                let by = installation.created_by;
                self.0
                    .parts
                    .vault
                    .set(app, &setting.name, &value, by)
                    .await?;
            } else if let Some(value) = &setting.default {
                plain.insert(setting.name.clone(), value.clone());
            }
        }
        settings.env = json(&plain)?;
        environments.set_settings(settings).await?;
        Ok(())
    }

    /// Goes back to the version before the last update; `data`: with its
    /// data as it was then, what was written since being lost (its volumes
    /// are copied first).
    pub async fn go_back(&self, id: InstallationId, data: bool) -> HostrixResult<Installation> {
        let _one = self.0.ordering.lock().await;
        let mut now = self.at_rest(id).await?;
        self.still_ours(&now).await?;
        let before = before_of(&now)?.ok_or_else(|| {
            HostrixError::Conflict(format!("{} has no version to go back to", now.name))
        })?;
        if before.digest == now.digest && !data {
            return Err(HostrixError::Conflict(format!(
                "{} is at {} already: only its data can go back",
                now.name, now.version
            )));
        }
        now.error = None;
        let to = match data {
            true => InstallationState::Restoring,
            false => {
                now.digest = before.digest;
                now.version = before.version;
                InstallationState::GoingBack
            }
        };
        self.moved(now, to).await
    }

    /// Tries again what never ran.
    pub async fn retry(&self, id: InstallationId) -> HostrixResult<Installation> {
        let _one = self.0.ordering.lock().await;
        let mut now = self.at_rest(id).await?;
        if now.state != InstallationState::Failed {
            return Err(HostrixError::Conflict(format!("{} did not fail", now.name)));
        }
        now.error = None;
        self.moved(now, InstallationState::Preparing).await
    }

    /// What goes away with `installation`.
    pub async fn removal(&self, installation: &Installation) -> HostrixResult<Removal> {
        let app = installation.app;
        let domains = self.stores().domains().of_app(app).await?;
        let mut volumes = Vec::new();
        if let Some(storage) = self.0.parts.storage.clone() {
            let usage = tokio::task::spawn_blocking(move || storage.usage(app))
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??;
            volumes.extend(usage.into_iter().map(|volume| Volume {
                name: volume.name,
                bytes: volume.bytes,
            }));
        }
        let databases = databases_of(installation)?;
        let mut shared = Vec::new();
        for database in &databases {
            if self.users(database).await?.iter().any(|user| *user != app) {
                shared.push(database.name.clone());
            }
        }
        Ok(Removal {
            domains: domains.into_iter().map(|domain| domain.hostname).collect(),
            volumes,
            databases,
            shared,
        })
    }

    /// Takes `id` away with everything made for it, or leaves its data
    /// (`keeps_data`): whatever is being done to it.
    pub async fn remove(&self, id: InstallationId, keeps_data: bool) -> HostrixResult<()> {
        let _one = self.0.ordering.lock().await;
        let now = self.stores().installations().get(id).await?;
        if now.state == InstallationState::Removing {
            return Err(HostrixError::Conflict(format!(
                "{} is being removed already",
                now.name
            )));
        }
        self.take_away(now, keeps_data).await
    }

    async fn take_away(&self, mut now: Installation, keeps_data: bool) -> HostrixResult<()> {
        now.keeps_data = keeps_data;
        now.error = None;
        let app = now.app;
        // Written first: a restart goes on with it.
        self.moved(now, InstallationState::Removing).await?;
        match self.stores().apps().delete(app).await {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => self.publish(app, EventKind::AppDeleted),
        }
        Ok(())
    }
}

/// What was installed.
#[derive(Debug, Clone)]
pub struct Made {
    /// It.
    pub installation: Installation,
    /// What HOSTRIX made that who installs it has to know, to sign in: said
    /// now, and never again.
    pub told: BTreeMap<String, Secret<String>>,
}

/// What a thing reads, once every setting has its value.
struct Values {
    plain: BTreeMap<String, String>,
    secrets: Vec<(String, Secret<String>)>,
}

/// The value of every setting of `thing`: what was given, or else its own.
fn values(thing: &Thing, url: Option<&str>) -> HostrixResult<Values> {
    let mut values = Values {
        plain: BTreeMap::new(),
        secrets: Vec::new(),
    };
    for name in thing.given.keys() {
        if !thing.settings.iter().any(|setting| setting.name == *name) {
            return Err(HostrixError::invalid(format!(
                "{} has no setting {name}",
                thing.title
            )));
        }
    }
    for setting in &thing.settings {
        let name = setting.name.clone();
        let given = thing.given.get(&name).filter(|v| !v.expose().is_empty());
        if given.is_some_and(|v| v.expose().len() > 4096 || v.expose().contains('\0')) {
            return Err(HostrixError::invalid(format!("{name}: 4096 bytes at most")));
        }
        if setting.is_secret() {
            let value = match (given, setting.generate) {
                (Some(given), _) => given.clone(),
                (None, Some(length)) => made(length)?,
                (None, None) => return Err(asked(setting)),
            };
            values.secrets.push((name, value));
            continue;
        }
        let own = match setting.fill {
            Some(Fill::Url) => url.map(str::to_owned),
            None => match &setting.default {
                Some(default) => Some(default.clone()),
                None if given.is_none() => return Err(asked(setting)),
                None => None,
            },
        };
        if let Some(value) = given.map(|v| v.expose().clone()).or(own) {
            values.plain.insert(name, value);
        }
    }
    Ok(values)
}

fn asked(setting: &Setting) -> HostrixError {
    HostrixError::invalid(format!("say {} ({})", setting.name, setting.about.en))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
