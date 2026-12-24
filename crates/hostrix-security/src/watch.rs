//! What runs, watched: the libraries of the builds in use are looked up
//! again each night, since a vulnerability is mostly found long after the
//! build. What is new and bad enough is told, once.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{PartList, VulnerabilityWaiver};
use hostrix_database::stores::Stores;
use serde::{Deserialize, Serialize};

use crate::advisories::{Advisories, Found, Rating};
use crate::parts::Parts;

/// The longest an application lives with a vulnerability before it is asked
/// again, in days.
pub const MAX_WAIVED_DAYS: i64 = 365;

/// The longest reason.
const MAX_REASON: usize = 500;

/// A vulnerability of a list, and since when it is known here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    /// The vulnerability.
    #[serde(flatten)]
    pub found: Found,
    /// When it was first seen in these libraries.
    pub since: DateTime<Utc>,
}

/// An environment, by what its build is made of.
#[derive(Debug, Clone)]
pub struct Standing {
    /// The environment.
    pub environment: String,
    /// The build it runs.
    pub build: BuildId,
    /// What it is made of; `None`: built before this was read.
    pub parts: Option<Parts>,
    /// When its vulnerabilities were last looked up; `None`: never.
    pub looked_at: Option<DateTime<Utc>>,
    /// Those known then.
    pub known: Vec<Known>,
}

/// What the vulnerabilities of the applications are.
#[derive(Clone)]
pub struct Watch {
    stores: Stores,
    advisories: Option<Arc<dyn Advisories>>,
    events: Arc<dyn EventSink>,
    alert_from: Rating,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("advisories", &self.advisories)
            .field("alert_from", &self.alert_from)
            .finish_non_exhaustive()
    }
}

fn content<T: serde::de::DeserializeOwned>(text: &str) -> HostrixResult<T> {
    serde_json::from_str(text)
        .map_err(|e| HostrixError::other(format!("reading what a build is made of: {e}")))
}

fn json<T: Serialize>(value: &T) -> HostrixResult<String> {
    serde_json::to_string(value).map_err(|e| HostrixError::other(e.to_string()))
}

/// Keeps what `build`, of `app`, is made of.
pub async fn keep(stores: &Stores, app: AppId, build: BuildId, parts: &Parts) -> HostrixResult<()> {
    let text = json(parts)?;
    let store = stores.security();
    store.made_of(app, build, &parts.digest(), &text).await
}

/// What `build` is made of; `None` when it was not read.
pub async fn parts_of(stores: &Stores, build: BuildId) -> HostrixResult<Option<Parts>> {
    let list = stores.security().of_build(build).await?;
    list.map(|list| content(&list.content)).transpose()
}

/// Whether `waivers` let an application live with `found` at `now`.
pub fn waived<'a>(
    waivers: &'a [VulnerabilityWaiver],
    found: &Found,
    now: DateTime<Utc>,
) -> Option<&'a VulnerabilityWaiver> {
    let about = |waiver: &&VulnerabilityWaiver| {
        let advisory = &found.advisory;
        waiver.until > now
            && (waiver.advisory == advisory.id || advisory.aliases.contains(&waiver.advisory))
    };
    waivers.iter().find(about)
}

impl Watch {
    /// Watches with `advisories` (`None`: nobody is asked), and tells what is
    /// new from `alert_from` up.
    pub fn new(
        stores: Stores,
        advisories: Option<Arc<dyn Advisories>>,
        events: Arc<dyn EventSink>,
        alert_from: Rating,
    ) -> Self {
        Self {
            stores,
            advisories,
            events,
            alert_from,
        }
    }

    /// Who is asked; `None`: nobody.
    pub fn source(&self) -> Option<&str> {
        self.advisories.as_ref().map(|a| a.name())
    }

    async fn running(&self, app: AppId) -> HostrixResult<Vec<(String, BuildId)>> {
        let mut out = Vec::new();
        for environment in self.stores.environments().of_app(app).await? {
            if let Some(release) = environment.current_release {
                let release = self.stores.releases().get(release).await?;
                out.push((environment.name, release.build));
            }
        }
        Ok(out)
    }

    /// The environments of `app` that run something, as last looked up.
    pub async fn standing(&self, app: AppId) -> HostrixResult<Vec<Standing>> {
        let mut out = Vec::new();
        for (environment, build) in self.running(app).await? {
            let list = self.stores.security().of_build(build).await?;
            let known = list.as_ref().and_then(|list| list.found.as_deref());
            out.push(Standing {
                environment,
                build,
                known: known.map(content).transpose()?.unwrap_or_default(),
                looked_at: list.as_ref().and_then(|list| list.looked_at),
                parts: list.map(|list| content(&list.content)).transpose()?,
            });
        }
        Ok(out)
    }

    /// The vulnerabilities of `parts`, asked now; none when nobody is asked.
    pub(crate) async fn known_in(&self, parts: &Parts) -> HostrixResult<Vec<Found>> {
        let parts: Vec<_> = parts.parts.iter().cloned().collect();
        match &self.advisories {
            Some(advisories) if !parts.is_empty() => advisories.known(&parts).await,
            _ => Ok(Vec::new()),
        }
    }

    /// Looks up the libraries of `list` now.
    async fn look_up(&self, advisories: &dyn Advisories, list: &PartList) -> HostrixResult<()> {
        let before: Vec<Known> = match &list.found {
            Some(found) => content(found)?,
            None => Vec::new(),
        };
        let parts: Parts = content(&list.content)?;
        let parts: Vec<_> = parts.parts.into_iter().collect();
        let now = self.stores.clock().now();
        let known = advisories.known(&parts).await?.into_iter().map(|found| {
            let same =
                |k: &&Known| k.found.part == found.part && k.found.advisory.id == found.advisory.id;
            let since = before.iter().find(same).map_or(now, |k| k.since);
            Known { found, since }
        });
        let known: Vec<Known> = known.collect();
        let text = json(&known)?;
        self.stores.security().looked(&list.digest, &text).await
    }

    /// Looks up what `apps` run, and tells what is new.
    pub async fn look(&self, apps: &[AppId]) -> HostrixResult<()> {
        let none = "the vulnerabilities are not looked up here: `[security] vulnerabilities`";
        let advisories = self.advisories.as_ref();
        let advisories = advisories.ok_or_else(|| HostrixError::Unavailable(none.into()))?;
        // The same libraries are asked about once, whoever runs them.
        let mut looked = BTreeSet::new();
        for app in apps {
            for (_, build) in self.running(*app).await? {
                let Some(list) = self.stores.security().of_build(build).await? else {
                    continue;
                };
                if looked.insert(list.digest.clone()) {
                    self.look_up(advisories.as_ref(), &list).await?;
                }
            }
            self.tell(*app).await?;
        }
        Ok(())
    }

    /// Looks up everything that runs, and forgets the lists of no build.
    pub async fn look_everywhere(&self) -> HostrixResult<()> {
        self.stores.security().tidy().await?;
        let apps = self.stores.apps().list().await?;
        let apps: Vec<AppId> = apps.into_iter().map(|app| app.id).collect();
        self.look(&apps).await
    }

    /// Tells what `app` runs that is bad enough and was not told yet: another
    /// version of the same library with the same vulnerability was.
    async fn tell(&self, app: AppId) -> HostrixResult<()> {
        let known = self.standing(app).await?.into_iter().flat_map(|s| s.known);
        let all = crate::advisories::tidy(known.map(|known| known.found).collect());
        let waivers = self.stores.security().waivers(app).await?;
        let now = self.stores.clock().now();
        let bad = |found: &Found| {
            found.advisory.rating >= self.alert_from && waived(&waivers, found, now).is_none()
        };
        let bad: Vec<Found> = all.into_iter().filter(bad).collect();
        let store = self.stores.security();
        let name_of = |found: &Found| (found.part.name.clone(), found.advisory.id.clone());
        let before = store.told(app).await?;
        let before: BTreeSet<(String, String)> = before
            .as_deref()
            .map(content)
            .transpose()?
            .unwrap_or_default();
        let told: BTreeSet<_> = bad.iter().map(name_of).collect();
        if told != before {
            store.tell(app, &json(&told)?).await?;
        }
        let new = bad.into_iter().filter(|f| !before.contains(&name_of(f)));
        let new: Vec<Found> = new.collect();
        let Some(worst) = new.first() else {
            return Ok(());
        };
        let name = self.stores.apps().get(app).await?.name;
        let fixed = match &worst.fixed {
            Some(version) => format!("fixed in {version}"),
            None => "no version fixes it yet".to_owned(),
        };
        let more = match new.len() - 1 {
            0 => String::new(),
            more => format!(", and {more} more"),
        };
        let message = format!(
            "{name} runs {} {}, which has a {} vulnerability: {} ({}; {fixed}){more}",
            worst.part.name,
            worst.part.version,
            worst.advisory.rating.name(),
            worst.advisory.summary,
            worst.advisory.id,
        );
        let severity = match worst.advisory.rating {
            Rating::Critical => Severity::Critical,
            _ => Severity::Warning,
        };
        let alert = EventKind::Alert { severity, message };
        let clock = self.stores.clock();
        self.events
            .publish(Event::new(clock.as_ref(), Some(app), alert));
        Ok(())
    }

    /// Lets `app` live with the vulnerability `advisory` for `days`, saying
    /// why.
    pub async fn waive(
        &self,
        app: AppId,
        advisory: &str,
        reason: &str,
        days: i64,
        by: Option<UserId>,
    ) -> HostrixResult<VulnerabilityWaiver> {
        let fits = |c: char| c.is_ascii_alphanumeric() || "-_.:".contains(c);
        if advisory.is_empty() || advisory.len() > 100 || !advisory.chars().all(fits) {
            return Err(HostrixError::invalid(format!(
                "{advisory:?} is not the name of a vulnerability (`GHSA-…`, `CVE-…`)"
            )));
        }
        let reason = reason.trim();
        if reason.is_empty() || reason.chars().count() > MAX_REASON {
            return Err(HostrixError::invalid(format!(
                "say why, in {MAX_REASON} characters at most"
            )));
        }
        if !(1..=MAX_WAIVED_DAYS).contains(&days) {
            return Err(HostrixError::invalid(format!(
                "for 1 to {MAX_WAIVED_DAYS} days"
            )));
        }
        let now = self.stores.clock().now();
        let waiver = VulnerabilityWaiver {
            id: 0,
            app,
            advisory: advisory.to_owned(),
            reason: reason.to_owned(),
            until: now + chrono::Duration::days(days),
            created_at: now,
            created_by: by,
        };
        self.stores.security().waive(waiver).await
    }
}
