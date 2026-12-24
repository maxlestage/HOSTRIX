//! What may be installed: the services built in, and those of the
//! publishers the configuration names, read from where they put them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hostrix_contracts::prelude::*;
use hostrix_templates::check::{Report, check};
use hostrix_templates::service::{self, Edition, Infrastructure, Service};
use hostrix_update::listing::{self, Index, Item, Offered};
use hostrix_update::{Keys, Releases};
use serde::Serialize;

/// How long what a publisher offers is not read again.
const FRESH: Duration = Duration::from_secs(3600);
/// The time a publisher has to answer.
const ANSWERS: Duration = Duration::from_secs(20);

/// Someone whose services and plugins may be installed.
#[derive(Debug, Clone)]
pub struct Publisher {
    /// Its name.
    pub name: String,
    /// The keys it signs with.
    pub keys: Keys,
    /// The services it may sign, and no other.
    pub services: Vec<String>,
    /// The plugins it may sign.
    pub plugins: Vec<String>,
    /// Where it puts them.
    pub from: Arc<dyn Releases>,
}

impl Publisher {
    fn may(&self, item: &Item) -> bool {
        let named = match item.kind {
            Offered::Plugin => &self.plugins,
            Offered::Service => &self.services,
        };
        named.contains(&item.name)
    }
}

/// A service that may be installed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Offer {
    /// What it is.
    #[serde(flatten)]
    pub service: Service,
    /// Who signed it; none: it comes with HOSTRIX.
    pub publisher: Option<String>,
    /// The versions there are, the newest first.
    pub versions: Vec<String>,
}

/// One version of a service, read before it is installed.
#[derive(Debug, Clone, PartialEq)]
pub struct Chosen {
    /// Who signed it; none: it comes with HOSTRIX.
    pub publisher: Option<String>,
    /// Its files.
    pub edition: Edition,
    /// What it would do.
    pub report: Report,
}

/// Everything that may be installed.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Catalogue {
    /// The services, by name.
    pub services: Vec<Offer>,
    /// The infrastructures.
    pub infrastructures: Vec<Infrastructure>,
    /// The publishers whose offers could not be read, and why.
    pub troubles: BTreeMap<String, String>,
}

/// A plugin a publisher offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginOffer {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it does.
    pub about: String,
    /// Who signed it.
    pub publisher: String,
}

#[derive(Debug, Default)]
struct Read {
    at: Option<Instant>,
    index: Index,
    trouble: Option<String>,
}

/// The offers, those of the publishers read again now and then.
#[derive(Debug)]
pub(crate) struct Offers {
    built_in: Vec<Edition>,
    publishers: Vec<Publisher>,
    read: Mutex<BTreeMap<String, Read>>,
    /// The packages read, by the SHA-256 of their file: always the same.
    packages: Mutex<BTreeMap<String, Edition>>,
    reading: tokio::sync::Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Offers {
    pub(crate) fn new(publishers: Vec<Publisher>) -> HostrixResult<Self> {
        let built_in = service::services()?;
        let mut publishers = publishers;
        for publisher in &mut publishers {
            // A name means one thing: that of HOSTRIX first.
            publisher.services.retain(|name| {
                let taken = built_in
                    .iter()
                    .any(|edition| edition.service().is_ok_and(|its| its.name == *name));
                if taken {
                    tracing::warn!(publisher = %publisher.name, %name, "this service comes with HOSTRIX: theirs is left out");
                }
                !taken
            });
        }
        Ok(Offers {
            built_in,
            publishers,
            read: Mutex::default(),
            packages: Mutex::default(),
            reading: tokio::sync::Mutex::default(),
        })
    }

    /// Reads what the publishers offer, those read an hour ago or more, or
    /// all of them when `again`.
    async fn refresh(&self, again: bool) {
        let _one = self.reading.lock().await;
        for publisher in &self.publishers {
            let fresh = lock(&self.read)
                .get(&publisher.name)
                .and_then(|read| read.at)
                .is_some_and(|at| at.elapsed() < FRESH);
            if fresh && !again {
                continue;
            }
            let reading = listing::index(publisher.from.as_ref(), &publisher.keys);
            let answer = tokio::time::timeout(ANSWERS, reading).await;
            let answer = answer
                .unwrap_or_else(|_| Err(HostrixError::Unavailable("it does not answer".into())));
            let mut read = lock(&self.read);
            let known = read.entry(publisher.name.clone()).or_default();
            known.at = Some(Instant::now());
            known.trouble = match answer {
                // Who serves it gave an older one: what was known stays.
                Ok(index) if index.number < known.index.number => {
                    Some("what it gives is older than what it gave".into())
                }
                Ok(index) => {
                    known.index = index;
                    None
                }
                Err(error) => Some(error.to_string()),
            };
        }
    }

    /// What `publisher` offers and may, of a kind, the newest first.
    fn items(&self, publisher: &Publisher, kind: Offered) -> Vec<Item> {
        let read = lock(&self.read);
        let index = read.get(&publisher.name).map(|read| &read.index);
        let items = index.into_iter().flat_map(|index| &index.items);
        let mut items: Vec<Item> = items
            .filter(|item| item.kind == kind && publisher.may(item))
            .cloned()
            .collect();
        items.sort_by_cached_key(|item| {
            let version = hostrix_update::numbers(&item.version);
            (item.name.clone(), std::cmp::Reverse(version))
        });
        items
    }

    async fn package(&self, publisher: &Publisher, item: &Item) -> HostrixResult<Edition> {
        if let Some(known) = lock(&self.packages).get(&item.sha256) {
            return Ok(known.clone());
        }
        let reading = listing::package(publisher.from.as_ref(), item);
        let bytes = tokio::time::timeout(ANSWERS, reading).await.map_err(|_| {
            HostrixError::Unavailable(format!("{} does not answer", publisher.name))
        })??;
        let (edition, _) = Edition::unpack(&bytes, &publisher.keys)?;
        let service = edition.service()?;
        if service.name != item.name || service.version != item.version {
            return Err(HostrixError::invalid(format!(
                "{} is {} {}, not what the index says",
                item.file, service.name, service.version
            )));
        }
        lock(&self.packages).insert(item.sha256.clone(), edition.clone());
        Ok(edition)
    }

    pub(crate) async fn catalogue(&self, again: bool) -> HostrixResult<Catalogue> {
        self.refresh(again).await;
        let mut catalogue = Catalogue {
            infrastructures: service::infrastructures()?,
            ..Catalogue::default()
        };
        for edition in &self.built_in {
            let service = edition.service()?.clone();
            catalogue.services.push(Offer {
                versions: vec![service.version.clone()],
                publisher: None,
                service,
            });
        }
        for publisher in &self.publishers {
            let trouble = lock(&self.read)
                .get(&publisher.name)
                .and_then(|read| read.trouble.clone());
            if let Some(trouble) = trouble {
                catalogue.troubles.insert(publisher.name.clone(), trouble);
            }
            let mut items = self
                .items(publisher, Offered::Service)
                .into_iter()
                .peekable();
            while let Some(newest) = items.next() {
                let mut versions = vec![newest.version.clone()];
                while let Some(older) = items.next_if(|item| item.name == newest.name) {
                    versions.push(older.version);
                }
                match self.package(publisher, &newest).await {
                    Ok(edition) => catalogue.services.push(Offer {
                        service: edition.service()?.clone(),
                        publisher: Some(publisher.name.clone()),
                        versions,
                    }),
                    Err(error) => {
                        let said = format!("{}: {error}", newest.name);
                        catalogue.troubles.insert(publisher.name.clone(), said);
                    }
                }
            }
        }
        catalogue
            .services
            .sort_by(|a, b| a.service.name.cmp(&b.service.name));
        Ok(catalogue)
    }

    /// The service `name`, at `version` or the newest there is.
    pub(crate) async fn choose(&self, name: &str, version: Option<&str>) -> HostrixResult<Chosen> {
        let is = |found: &str| version.is_none_or(|wanted| wanted == found);
        let nothing = || match version {
            Some(version) => HostrixError::not_found("service", format!("{name} {version}")),
            None => HostrixError::not_found("service", name),
        };
        for edition in &self.built_in {
            let service = edition.service()?;
            if service.name == name {
                if !is(&service.version) {
                    return Err(nothing());
                }
                return Ok(Chosen {
                    publisher: None,
                    report: check(edition)?,
                    edition: edition.clone(),
                });
            }
        }
        let publisher = self
            .publishers
            .iter()
            .find(|publisher| publisher.services.iter().any(|service| service == name))
            .ok_or_else(nothing)?;
        self.refresh(false).await;
        let mut items = self.items(publisher, Offered::Service).into_iter();
        let item = items
            .find(|item| item.name == name && is(&item.version))
            .ok_or_else(nothing)?;
        let edition = self.package(publisher, &item).await?;
        Ok(Chosen {
            publisher: Some(publisher.name.clone()),
            report: check(&edition)?,
            edition,
        })
    }

    /// The versions of the service `name` there are, the newest first.
    pub(crate) fn versions(&self, name: &str) -> Vec<String> {
        for edition in &self.built_in {
            if let Ok(service) = edition.service()
                && service.name == name
            {
                return vec![service.version.clone()];
            }
        }
        let its = |p: &&Publisher| p.services.iter().any(|service| service == name);
        let publisher = self.publishers.iter().find(its);
        let items = publisher.map(|p| self.items(p, Offered::Service));
        let items = items.unwrap_or_default().into_iter();
        items
            .filter(|item| item.name == name)
            .map(|item| item.version)
            .collect()
    }

    pub(crate) async fn plugins(&self, again: bool) -> Vec<PluginOffer> {
        self.refresh(again).await;
        let mut all = Vec::new();
        for publisher in &self.publishers {
            for item in self.items(publisher, Offered::Plugin) {
                all.push(PluginOffer {
                    name: item.name,
                    version: item.version,
                    about: item.about,
                    publisher: publisher.name.clone(),
                });
            }
        }
        all
    }

    /// The package of the plugin `name`, at `version` or the newest there
    /// is, as it is published: its own signature is not read here.
    pub(crate) async fn plugin(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> HostrixResult<(PluginOffer, Vec<u8>)> {
        self.refresh(false).await;
        for publisher in &self.publishers {
            let mut items = self.items(publisher, Offered::Plugin).into_iter();
            let found =
                items.find(|item| item.name == name && version.is_none_or(|v| v == item.version));
            if let Some(item) = found {
                let bytes = listing::package(publisher.from.as_ref(), &item).await?;
                let offer = PluginOffer {
                    name: item.name,
                    version: item.version,
                    about: item.about,
                    publisher: publisher.name.clone(),
                };
                return Ok((offer, bytes));
            }
        }
        Err(HostrixError::not_found("plugin offered", name))
    }
}
