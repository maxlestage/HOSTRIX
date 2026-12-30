//! What is done to what is installed, one step at a time.

use std::collections::BTreeMap;
use std::time::Duration;

use hostrix_contracts::cloud::{DatabaseSpec, ResourceState};
use hostrix_contracts::events::EventKind;
use hostrix_contracts::installation::{BeforeUpdate, InstallationState};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{Installation, RunStatus};
use hostrix_database::stores::installations::commit_of;
use hostrix_databases::Ask;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::{Marketplace, before_of, databases_of, json, lock};

/// How often what is under way is looked at.
const STEP: Duration = Duration::from_secs(2);
/// How often the others are: something may have gone behind their back.
const REST: Duration = Duration::from_secs(60);
/// A deployment asked for and not seen after this is asked for again.
const UNSEEN: chrono::Duration = chrono::Duration::seconds(120);

/// What came of a deployment.
enum Deployed {
    /// Nothing yet.
    NotYet,
    Yes,
    No(String),
}

impl Marketplace {
    /// Does what is asked, until `stop` turns true.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        let mut doing = JoinSet::new();
        let reading = self.clone();
        doing.spawn(async move {
            // Read again when it is an hour old: the later versions are seen.
            loop {
                if let Err(error) = reading.catalogue(false).await {
                    tracing::warn!(%error, "the catalogue does not read");
                }
                tokio::time::sleep(REST * 10).await;
            }
        });
        while !*stop.borrow() {
            let wait = match self.round(&mut doing).await {
                Ok(true) => STEP,
                Ok(false) => REST,
                Err(error) => {
                    tracing::warn!(%error, "what is installed is not looked after for now");
                    REST
                }
            };
            while doing.try_join_next().is_some() {}
            tokio::select! {
                () = self.0.asked.notified() => {}
                () = tokio::time::sleep(wait) => {}
                changed = stop.changed() => if changed.is_err() { break },
            }
        }
    }

    /// One step of everything under way, until they are done.
    pub async fn settle(&self) -> HostrixResult<()> {
        let mut doing = JoinSet::new();
        self.round(&mut doing).await?;
        while doing.join_next().await.is_some() {}
        Ok(())
    }

    /// Begins one step of each; whether there is something under way.
    async fn round(&self, doing: &mut JoinSet<()>) -> HostrixResult<bool> {
        let mut some = false;
        for one in self.stores().installations().list(None).await? {
            if !one.state.is_under_way() {
                // Its application was deleted by itself.
                if let Err(gone) = self.stores().apps().get(one.app).await
                    && gone.kind() == ErrorKind::NotFound
                {
                    self.stores().installations().forget(one.id).await?;
                }
                continue;
            }
            some = true;
            if !lock(&self.0.busy).insert(one.id) {
                continue;
            }
            let this = self.clone();
            doing.spawn(async move {
                let id = one.id;
                let name = one.name.clone();
                if let Err(error) = this.step(one).await {
                    tracing::warn!(%name, %error, "its installation waits");
                }
                lock(&this.0.busy).remove(&id);
            });
        }
        Ok(some)
    }

    /// One step. An error is one that may pass: it is tried again.
    async fn step(&self, mut one: Installation) -> HostrixResult<()> {
        if one.state != InstallationState::Removing
            && let Err(gone) = self.stores().apps().get(one.app).await
            && gone.kind() == ErrorKind::NotFound
        {
            return self.stores().installations().forget(one.id).await;
        }
        match one.state {
            InstallationState::Running | InstallationState::Failed => Ok(()),
            InstallationState::Preparing => match self.furnished(&one).await {
                Ok(true) => self
                    .moved(one, InstallationState::Deploying)
                    .await
                    .map(drop),
                Ok(false) => Ok(()),
                Err(error) => self.ended(one, Some(error.to_string())).await,
            },
            InstallationState::Deploying => match self.deployed(&one).await? {
                Deployed::NotYet => Ok(()),
                Deployed::Yes => self.ended(one, None).await,
                Deployed::No(why) => self.ended(one, Some(why)).await,
            },
            InstallationState::Saving => self.save(one).await,
            InstallationState::Updating => match self.deployed(&one).await? {
                Deployed::NotYet => Ok(()),
                Deployed::Yes => self.ended(one, None).await,
                Deployed::No(why) => {
                    let tried = one.version.clone();
                    if let Some(before) = before_of(&one)? {
                        one.digest = before.digest;
                        one.version = before.version;
                    }
                    let why = format!("{tried} did not start: {why}");
                    self.ended(one, Some(why)).await
                }
            },
            InstallationState::Restoring => self.bring_back(one).await,
            InstallationState::GoingBack => match self.deployed(&one).await? {
                Deployed::NotYet => Ok(()),
                Deployed::Yes => {
                    one.before = None;
                    self.ended(one, None).await
                }
                Deployed::No(why) => self.ended(one, Some(why)).await,
            },
            InstallationState::Removing => self.clear(one).await,
        }
    }

    /// It is done, or `error` says why not: what runs of it goes on.
    async fn ended(&self, mut one: Installation, error: Option<String>) -> HostrixResult<()> {
        let production = self.stores().environments().production(one.app).await?;
        let to = match production.current_release {
            Some(_) => InstallationState::Running,
            None => InstallationState::Failed,
        };
        // Asked again, its databases go back again.
        if let Some(mut before) = before_of(&one)?
            && !before.restores.is_empty()
        {
            before.restores.clear();
            one.before = Some(json(&before)?);
        }
        if let Some(error) = &error {
            tracing::warn!(name = %one.name, %error, "not done as asked");
        }
        one.next = None;
        // The rest, such as what a build wrote, is with the deployment.
        one.error = error.map(|error| error.lines().next().unwrap_or_default().to_owned());
        self.moved(one, to).await.map(drop)
    }

    /// Whether its databases are there and it was given their address; an
    /// error when one will not be.
    async fn furnished(&self, one: &Installation) -> HostrixResult<bool> {
        let needs = databases_of(one)?;
        if needs.is_empty() {
            return Ok(true);
        }
        let all = match self.databases()?.list(None).await {
            Ok(all) => all,
            // Not the fault of what is installed.
            Err(_) => return Ok(false),
        };
        for need in needs {
            let database = all
                .iter()
                .find(|database| database.id == need.id)
                .ok_or_else(|| HostrixError::not_found("database", &need.name))?;
            let spec: DatabaseSpec = database.spec()?;
            if database.state == ResourceState::Failed {
                let why = spec.seen.note.unwrap_or_else(|| "it was not made".into());
                return Err(HostrixError::Unavailable(format!("{}: {why}", need.name)));
            }
            if !spec.seen.ready || spec.seen.given.get(&one.app) != Some(&need.secret) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// What came of the deployment of its edition, asked for when it was
    /// not yet.
    async fn deployed(&self, one: &Installation) -> HostrixResult<Deployed> {
        let commit = commit_of(&one.digest);
        let recent = self.stores().deployments().recent(one.app, 10).await?;
        let its = recent
            .into_iter()
            .find(|d| d.commit == commit && d.created_at >= one.since);
        if let Some(deployment) = its {
            return Ok(match deployment.status {
                RunStatus::Succeeded => Deployed::Yes,
                RunStatus::Failed | RunStatus::Cancelled => Deployed::No(
                    deployment
                        .error
                        .unwrap_or_else(|| "its deployment was stopped".into()),
                ),
                _ => Deployed::NotYet,
            });
        }
        let now = self.stores().now();
        let known = lock(&self.0.deploying).get(&one.id).copied();
        if known.is_none_or(|at| now - at > UNSEEN) {
            lock(&self.0.deploying).insert(one.id, now);
            self.publish(
                one.app,
                EventKind::DeployRequested {
                    environment: "production".into(),
                    commit: Some(commit.to_owned()),
                    rebuild: false,
                    hook: false,
                },
            );
        }
        Ok(Deployed::NotYet)
    }

    /// Copies its data, then goes to its next edition.
    async fn save(&self, mut one: Installation) -> HostrixResult<()> {
        let Some(next) = one.next.clone() else {
            return self.ended(one, None).await;
        };
        for need in databases_of(&one)? {
            let kept = async {
                let all = self.databases()?.list(None).await?;
                let database = all.into_iter().find(|d| d.id == need.id);
                let database =
                    database.ok_or_else(|| HostrixError::not_found("database", &need.name))?;
                self.databases()?.backups(&database).await
            }
            .await;
            let why = match kept {
                Ok(kept) if !kept.spans.is_empty() => continue,
                Ok(_) => "it has no backup yet, try again later".to_owned(),
                Err(error) => error.to_string(),
            };
            let why = format!(
                "not updated, its data could not come back: {}: {why}",
                need.name
            );
            return self.ended(one, Some(why)).await;
        }
        let backup = match self.0.parts.platform.back_up(one.app).await {
            Ok(backup) => backup,
            Err(error) => {
                let why = format!("not updated, its data was not copied: {error}");
                return self.ended(one, Some(why)).await;
            }
        };
        let edition = self
            .stores()
            .installations()
            .edition(one.app, &next)
            .await?;
        let edition =
            edition.ok_or_else(|| HostrixError::not_found("edition", commit_of(&next)))?;
        let edition = hostrix_templates::service::Edition::parse(&edition.content)?;
        let before = BeforeUpdate {
            digest: std::mem::replace(&mut one.digest, next),
            version: std::mem::replace(&mut one.version, edition.service()?.version.clone()),
            backup,
            at: self.stores().now(),
            restores: BTreeMap::new(),
        };
        one.before = Some(json(&before)?);
        one.next = None;
        self.moved(one, InstallationState::Updating).await.map(drop)
    }

    /// Brings its data back as it was before its last update, then deploys
    /// the version it had.
    async fn bring_back(&self, mut one: Installation) -> HostrixResult<()> {
        let Some(mut before) = before_of(&one)? else {
            return self.ended(one, None).await;
        };
        // Its databases first: they say no before anything is lost.
        let mut waits = false;
        for need in databases_of(&one)? {
            if !before.restores.contains_key(&need.id) {
                let key = format!("{} back to {}", one.id, one.since);
                let ask = Ask::Restore(Some(before.at));
                match self.ask(&need, &key, one.created_by, ask).await {
                    Ok(asked) => {
                        let spec: DatabaseSpec = asked.spec()?;
                        before.restores.insert(need.id, spec.restores);
                        one.before = Some(json(&before)?);
                        self.stores().installations().save(&one).await?;
                    }
                    Err(error) => {
                        let why = format!("{} did not go back: {error}", need.name);
                        return self.ended(one, Some(why)).await;
                    }
                }
            }
            let all = self.databases()?.list(None).await?;
            let database = all.into_iter().find(|d| d.id == need.id);
            let database =
                database.ok_or_else(|| HostrixError::not_found("database", &need.name))?;
            let spec: DatabaseSpec = database.spec()?;
            let asked = before.restores.get(&need.id).copied().unwrap_or_default();
            if spec.seen.restores < asked {
                waits = true;
                continue;
            }
            if let Some(why) = spec.seen.restored.and_then(|restored| restored.error) {
                let why = format!("{} did not go back: {why}", need.name);
                return self.ended(one, Some(why)).await;
            }
        }
        if waits {
            return Ok(());
        }
        if let Some(backup) = &before.backup
            && let Err(error) = self.0.parts.platform.restore(one.app, backup).await
        {
            let why = format!("its volumes did not go back: {error}");
            return self.ended(one, Some(why)).await;
        }
        one.digest = before.digest;
        one.version = before.version;
        self.moved(one, InstallationState::GoingBack)
            .await
            .map(drop)
    }

    /// Its volumes stay, set aside until somebody deletes them, when its
    /// data is left.
    pub(crate) async fn leaves_volumes(&self, one: &Installation) -> HostrixResult<()> {
        let Some(storage) = self.0.parts.storage.clone().filter(|_| one.keeps_data) else {
            return Ok(());
        };
        let (app, name, now) = (one.app, one.name.clone(), self.stores().clock().now());
        let aside = tokio::task::spawn_blocking(move || {
            storage.set_aside(app, &name, now, None)?;
            // By who saw it go before.
            storage.keep_aside(app)
        });
        aside
            .await
            .map_err(|e| HostrixError::other(e.to_string()))?
    }

    /// Takes away what is left of it, once nothing of it runs.
    async fn clear(&self, one: Installation) -> HostrixResult<()> {
        let app = one.app;
        match self.stores().apps().get(app).await {
            // HOSTRIX stopped between the two.
            Ok(_) => {
                self.stores().apps().delete(app).await?;
                self.leaves_volumes(&one).await?;
                self.publish(app, EventKind::AppDeleted);
                return Ok(());
            }
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            Err(_) => {}
        }
        if self.0.parts.platform.running(app) > 0 {
            return Ok(());
        }
        let databases = databases_of(&one)?;
        if one.keeps_data {
            self.leaves_volumes(&one).await?;
            for database in &databases {
                let back = Ask::TakeBack(app);
                let key = format!("{app} leaves");
                let taken = self.ask(database, &key, one.created_by, back).await;
                match taken {
                    Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        } else {
            self.drop_databases(app, &databases, one.created_by).await?;
            if let Some(storage) = self.0.parts.storage.clone() {
                tokio::task::spawn_blocking(move || storage.remove_app(app))
                    .await
                    .map_err(|e| HostrixError::other(e.to_string()))??;
            }
        }
        if let Err(error) = self.0.parts.platform.forget(app).await {
            tracing::warn!(name = %one.name, %error, "something of it stays");
        }
        self.stores().installations().forget(one.id).await?;
        tracing::info!(name = %one.name, kept = one.keeps_data, "uninstalled");
        Ok(())
    }
}
