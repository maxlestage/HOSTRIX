//! Looking at the branches the applications follow, for what nobody told of:
//! a server that is not GitHub, a GitHub without its App, or a push made
//! while this HOSTRIX was away.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_core::repository;
use hostrix_database::models::App;
use hostrix_events::{EventBus, Filter};

use crate::Deployer;

/// How many of the last deployments of an application are looked through.
const RECENT: u64 = 50;

/// Where a branch was the last time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tip {
    commit: String,
    /// When it was first seen elsewhere than before.
    at: DateTime<Utc>,
    /// GitHub may still tell of it: said at the next look.
    waiting: bool,
}

/// What was seen, from a look to the next.
#[derive(Debug, Clone, Default)]
pub struct Tips(HashMap<(AppId, String), Tip>);

/// An application, and the branches it follows.
struct Following {
    app: App,
    branches: BTreeSet<String>,
}

impl Deployer {
    /// Looks at each branch an application follows, and tells of the new
    /// commits as a push does; how many. A branch whose commit was deployed is
    /// not told of again, whatever runs since: going back stays; nor one that
    /// `bus` heard of.
    pub async fn look_at_branches(&self, bus: &EventBus, known: &mut Tips) -> HostrixResult<usize> {
        // The same repository is asked once, with the same rights.
        let mut asked: BTreeMap<(String, bool), Vec<Following>> = BTreeMap::new();
        for app in self.stores.apps().list().await? {
            let Some(name) = app.repository.clone() else {
                continue;
            };
            let branches = self.followed(&app).await?;
            // Never deployed: who made it says when it begins.
            if branches.is_empty() || self.last(app.id, 1).await?.is_empty() {
                continue;
            }
            let given = self.stores.apps().repository_given(&app).await?;
            let all = asked.entry((name, given)).or_default();
            all.push(Following { app, branches });
        }
        let mut followed = BTreeSet::new();
        let mut told = 0;
        for ((name, given), apps) in asked {
            for one in &apps {
                followed.extend(one.branches.iter().map(|b| (one.app.id, b.clone())));
            }
            let cache = if given {
                self.repositories.clone()
            } else {
                self.repositories.as_anybody()
            };
            let seen = match cache.look(&name, &(self.url_of)(&name)).await {
                Ok(seen) => seen,
                Err(error) => {
                    tracing::debug!(repository = %name, %error, "not looked at: the next time will");
                    continue;
                }
            };
            for one in apps {
                for branch in one.branches {
                    if let Some(commit) = seen.branches.get(&branch)
                        && self
                            .is_new((bus, &mut *known), &one.app, &branch, commit)
                            .await?
                    {
                        self.tell(&one.app, branch, commit);
                        told += 1;
                    }
                }
            }
        }
        known.0.retain(|key, _| followed.contains(key));
        Ok(told)
    }

    /// The branches `app` is deployed from by itself, in each environment.
    async fn followed(&self, app: &App) -> HostrixResult<BTreeSet<String>> {
        let mut branches = BTreeSet::new();
        if app.auto_deploy {
            branches.insert(app.branch.clone());
        }
        for environment in self.stores.environments().of_app(app.id).await? {
            if environment.name == "production" {
                continue;
            }
            let settings = self.stores.environments().settings(environment.id).await?;
            if let (true, Some(branch)) = (settings.auto_deploy, settings.branch) {
                branches.insert(branch);
            }
        }
        Ok(branches)
    }

    async fn last(
        &self,
        app: AppId,
        most: u64,
    ) -> HostrixResult<Vec<hostrix_database::models::Deployment>> {
        self.stores.deployments().recent(app, most).await
    }

    /// Whether `commit`, where `branch` is now, is to be told of.
    async fn is_new(
        &self,
        (bus, known): (&EventBus, &mut Tips),
        app: &App,
        branch: &str,
        commit: &str,
    ) -> HostrixResult<bool> {
        let key = (app.id, branch.to_owned());
        let before = known.0.get(&key).cloned();
        let same = before.as_ref().is_some_and(|tip| tip.commit == commit);
        if same && before.as_ref().is_some_and(|tip| !tip.waiting) {
            return Ok(false);
        }
        // A branch may go back to a commit that was deployed long ago: that is
        // new too, unless it was deployed since the last look.
        let since = before.as_ref().map(|tip| tip.at);
        let recent = self.last(app.id, RECENT).await?;
        let told = bus.history(&Filter::all().app(app.id).kind("git_pushed"));
        // Told of already, it may still wait for its turn to be deployed, or
        // have been left aside.
        let heard = told.iter().filter(|event| {
            matches!(&event.kind, EventKind::GitPushed { branch: Some(on), commit: to, .. }
                if on == branch && to == commit)
        });
        let deployed = recent.iter().filter(|one| one.commit == commit);
        let known_of = deployed
            .map(|one| one.created_at)
            .chain(heard.map(|event| event.at))
            .any(|at| since.is_none_or(|since| at >= since));
        let github = repository::host(app.repository.as_deref().unwrap_or_default()).is_none();
        let waiting = !known_of && github && !same;
        let now = self.clock.now();
        let tip = Tip {
            commit: commit.to_owned(),
            // While it waits, what is deployed since the last look counts.
            at: if waiting { since.unwrap_or(now) } else { now },
            waiting,
        };
        known.0.insert(key, tip);
        Ok(!known_of && !waiting)
    }

    fn tell(&self, app: &App, branch: String, commit: &str) {
        tracing::info!(app = %app.name, branch, commit, "a new commit, seen by looking");
        let kind = EventKind::GitPushed {
            repository: app.repository.clone().unwrap_or_default(),
            deploy: app.auto_deploy && branch == app.branch,
            branch: Some(branch),
            tag: None,
            commit: commit.to_owned(),
            pusher: String::new(),
            message: None,
        };
        let told = Event::new(self.clock.as_ref(), Some(app.id), kind);
        self.events.publish(told);
    }
}
