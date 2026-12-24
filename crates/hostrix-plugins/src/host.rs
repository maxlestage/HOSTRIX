//! The external plugins of this server: approved, run, stopped.

mod run;
mod view;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_config::{GivenSettings, PluginsSettings};
use hostrix_contracts::prelude::UserId;
use hostrix_core::prelude::{HostrixError, HostrixResult, ResultExt as _};
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::stores::Stores;
use hostrix_plugin_protocol::{
    Call, EXTENSION, MAX_PACKAGE, Package, SLOT_WAIT, Told, clean, version_numbers,
};
use hostrix_update::Keys;
use serde_json::json;
use tokio::sync::watch;

use self::run::{Purpose, Requests, Whose, settings};
pub use self::view::{PackageView, PluginView, PluginsView, Status};
use self::view::{is_behind, lacks};
use crate::broker::{Grants, Web};
use crate::files;
use crate::sandbox::Sandbox;
use crate::state::{Highest, Id, Installed, Revocation, State, Store, is_hex, revocable};

/// The packages looked at in `incoming/`.
pub const MAX_WAITING: usize = 50;
/// How long a stopped plugin has to be gone, before the rest goes on.
const GONE: Duration = Duration::from_secs(5);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// What a person reads of an error of a plugin.
const MAX_SAID: usize = 300;

/// Runs `work`, that blocks, where it holds nothing back.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> HostrixResult<T> + Send + 'static,
) -> HostrixResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| HostrixError::other(format!("a task ended badly: {e}")))?
}

/// Runs `work` to its end, even when who asked is gone: a request given up
/// must leave neither a plugin running nor a decision half kept.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = HostrixResult<T>> + Send + 'static,
) -> HostrixResult<T> {
    tokio::spawn(work)
        .await
        .map_err(|e| HostrixError::other(format!("a task ended badly: {e}")))?
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

const OFF: &str = "the external plugins are off (plugins.enabled in the configuration)";

/// The external plugins of this server.
#[derive(Debug, Clone)]
pub struct Plugins(Arc<Inner>);

struct Inner {
    dir: PathBuf,
    settings: PluginsSettings,
    /// Those of every publisher.
    keys: Keys,
    sandbox: Arc<dyn Sandbox>,
    web: Arc<dyn Web>,
    stores: Stores,
    store: Store,
    /// Why no plugin can run here, when the sandbox was last tried.
    not_ready: Mutex<Option<String>>,
    turns: Mutex<HashMap<String, Arc<Turn>>>,
    seen: Mutex<BTreeMap<String, Seen>>,
    /// The refusals told to the audit log: which package, and what kind.
    /// Once each until hostrixd restarts: a plugin that insists would fill
    /// a log that nothing empties.
    told: Mutex<HashSet<(String, &'static str)>>,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugins")
            .field("dir", &self.dir)
            .field("sandbox", &self.sandbox)
            .finish_non_exhaustive()
    }
}

/// The turn of a plugin: one run at a time.
#[derive(Debug, Default)]
struct Turn {
    taken: tokio::sync::Mutex<()>,
    /// What runs now, or is about to.
    running: Mutex<Option<(Id, Purpose)>>,
}

/// What runs, until it is dropped. Said before it is asked whether it may:
/// who stops it looks here after having said so, and one of the two always
/// sees the other.
struct Marked<'a>(&'a Turn);

impl<'a> Marked<'a> {
    fn new(turn: &'a Turn, id: &Id, purpose: Purpose) -> Self {
        *locked(&turn.running) = Some((id.clone(), purpose));
        Marked(turn)
    }
}

impl Drop for Marked<'_> {
    fn drop(&mut self) {
        *locked(&self.0.running) = None;
    }
}

/// What a plugin did since hostrixd started.
#[derive(Debug, Default)]
struct Seen {
    last_run_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    /// The package that did not open, and why.
    damaged: Option<(String, String)>,
    since: Activity,
}

/// What a plugin did since the last summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Activity {
    runs: u64,
    failures: u64,
    requests: BTreeMap<String, u64>,
}

impl Inner {
    fn given(&self, name: &str) -> GivenSettings {
        self.settings.given.get(name).cloned().unwrap_or_default()
    }

    fn package(&self, digest: &str) -> PathBuf {
        self.dir
            .join("installed")
            .join(format!("{digest}.{EXTENSION}"))
    }

    fn turn(&self, name: &str) -> Arc<Turn> {
        locked(&self.turns)
            .entry(name.to_owned())
            .or_default()
            .clone()
    }

    /// Whose the plugin `name` signed with `key` is: `Err` when nobody the
    /// configuration trusts signs it with this key.
    fn trusted(&self, name: &str, key: &str) -> Result<&str, String> {
        match self.settings.publisher_of(name) {
            Some(publisher) if publisher.holds(key) => Ok(&publisher.name),
            Some(publisher) => Err(format!(
                "it is signed with a key that is not one of `{}`, who signs `{name}` \
                 (plugins.publishers)",
                publisher.name
            )),
            None => Err(format!(
                "nobody is trusted to sign `{name}` (plugins.publishers)"
            )),
        }
    }

    /// The keys that may have signed `installed`: with the one it was
    /// approved with, even when it is no longer trusted. That it is, is
    /// another question ([`Inner::trusted`]).
    fn keys_of(&self, installed: &Installed) -> HostrixResult<Keys> {
        let mut texts = self.keys.texts();
        texts.push(installed.key.clone());
        Keys::parse(&texts)
    }

    /// `Unavailable` when no external plugin runs here, whatever is asked.
    fn is_on(&self) -> HostrixResult<()> {
        if !self.settings.enabled {
            return Err(HostrixError::Unavailable(OFF.to_owned()));
        }
        self.store.readable()
    }

    /// Tries the sandbox, and remembers what it says.
    async fn probe(&self) -> HostrixResult<()> {
        let ready = self.sandbox.ready().await;
        *locked(&self.not_ready) = ready.as_ref().err().map(|error| match error.root() {
            HostrixError::Unavailable(why) => why.clone(),
            other => other.to_string(),
        });
        ready
    }

    async fn audit(&self, entry: NewEntry) -> HostrixResult<()> {
        self.stores.audit().record(entry).await?;
        Ok(())
    }

    /// Writes in the audit log what a person did, once it is done.
    async fn audit_done(
        &self,
        action: &str,
        by: UserId,
        target: &str,
        details: serde_json::Value,
    ) -> HostrixResult<()> {
        let entry = NewEntry::new(Actor::User(by), action)
            .target(target)
            .details(details);
        self.audit(entry)
            .await
            .context("done, but not written in the audit log")
    }

    /// Writes in the audit log that the package `digest` was refused
    /// something, once for each `kind`.
    async fn audit_refusal(&self, name: &str, digest: &str, kind: &'static str, why: &str) {
        let once = (digest.to_owned(), kind);
        if !locked(&self.told).insert(once.clone()) {
            return;
        }
        tracing::warn!(plugin = name, kind, why, "a plugin was refused");
        let entry = NewEntry::new(Actor::System(format!("plugin {name}")), "plugin.refuse")
            .target(name)
            .details(json!({ "digest": digest, "refused": kind, "why": why }));
        if let Err(error) = self.audit(entry).await {
            tracing::error!(plugin = name, %error, "a refusal is not in the audit log");
            locked(&self.told).remove(&once);
        }
    }

    /// The package `digest`, waiting or installed, and its bytes: read once,
    /// those checked are those kept.
    async fn find(self: &Arc<Self>, digest: String) -> HostrixResult<(Package, Vec<u8>)> {
        let this = Arc::clone(self);
        blocking(move || {
            let unknown = || {
                HostrixError::invalid(format!(
                    "no package waiting in {} has this digest (the first {MAX_WAITING} files \
                     named *.{EXTENSION} are looked at)",
                    this.dir.join("incoming").display()
                ))
            };
            let waiting = this.incoming().into_iter().find(|found| {
                found
                    .head
                    .as_ref()
                    .is_ok_and(|(_, found, _)| *found == digest)
            });
            let path = match waiting {
                Some(found) => found.path,
                None => Some(this.package(&digest))
                    .filter(|path| path.exists())
                    .ok_or_else(unknown)?,
            };
            let bytes = files::read(&path, MAX_PACKAGE)?;
            let package = Package::open(&bytes, &this.keys)?;
            // Another file may have taken its place since.
            if package.digest == digest {
                Ok((package, bytes))
            } else {
                Err(unknown())
            }
        })
        .await
    }

    async fn install(
        self: Arc<Self>,
        digest: String,
        permissions: Vec<String>,
        older: bool,
        by: UserId,
    ) -> HostrixResult<PluginView> {
        self.is_on()?;
        let digest = digest.trim().to_ascii_lowercase();
        // It names a file.
        if !is_hex(&digest) {
            return Err(HostrixError::invalid(
                "the digest of a package is 64 hexadecimal digits",
            ));
        }
        self.probe().await?;
        let (package, bytes) = self.find(digest).await?;
        let name = package.manifest.name.clone();
        let conflict = |why: String| {
            HostrixError::Conflict(format!("the plugin {name} is not installed: {why}"))
        };
        let id = Id {
            name: name.clone(),
            version: package.manifest.version.clone(),
            digest: package.digest.clone(),
            key: package.key.clone(),
        };
        // Until it is installed or refused: no other run of it, and no
        // other installation.
        let turn = self.turn(&name);
        let Ok(_taken) = tokio::time::timeout(SLOT_WAIT, turn.taken.lock()).await else {
            return Err(HostrixError::Unavailable(format!(
                "the plugin {name} is busy"
            )));
        };
        let watched = self.store.watch();
        let _marked = Marked::new(&turn, &id, Purpose::Trial);
        let state = watched.borrow().clone();
        let publisher = self.trusted(&name, &id.key).map_err(&conflict)?.to_owned();
        if let Some(why) = state.revoked(&id) {
            return Err(conflict(why));
        }
        let given = self.given(&name);
        if let Some(why) = lacks(&package.manifest, &given) {
            return Err(conflict(why));
        }
        let asked = package.manifest.permissions(&given.hosts)?;
        let mut approved = permissions;
        approved.sort();
        if approved != asked {
            return Err(conflict(format!(
                "what was approved is not what it asks for ({})",
                asked.join(", ")
            )));
        }
        if !older && let Some(why) = is_behind(&state, &package.manifest, &id.digest) {
            return Err(conflict(format!("{why}: say `older` to go back to it")));
        }
        let before = state.installed.get(&name).cloned();
        drop(state);

        // Written before: from here on, a program from outside runs.
        let trying = NewEntry::new(Actor::User(by), "plugin.try")
            .target(name.clone())
            .details(json!({ "version": id.version, "digest": id.digest, "key": id.key }));
        self.audit(trying).await?;
        let grants = Grants::new(&package.manifest, &given)?;
        let call = Call::Trial {
            settings: settings(&package.manifest, &given),
        };
        let mut requests = Requests {
            inner: &self,
            id: &id,
            grants: &grants,
            purpose: Purpose::Trial,
            state: watched,
            sent: BTreeMap::new(),
        };
        let unknown: Vec<String> = given
            .settings
            .keys()
            .filter(|n| !package.manifest.settings.iter().any(|s| s.name == **n))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            tracing::warn!(
                plugin = name,
                settings = unknown.join(", "),
                "settings of plugins.given that the plugin does not know: it is not told of them"
            );
        }
        if let Err(fault) = self.run(package, &call, &mut requests).await {
            let (whose, text) = (fault.whose, fault.text.clone());
            return Err(match whose {
                Whose::Server => fault.error(&name),
                Whose::Person => conflict(text),
                Whose::Outside | Whose::Plugin | Whose::Late => {
                    self.audit_refusal(&name, &id.digest, "trial", &text).await;
                    HostrixError::invalid(format!(
                        "the plugin {name} is not installed: tried, it {text}"
                    ))
                }
            });
        }

        let installed = Installed {
            version: id.version.clone(),
            digest: id.digest.clone(),
            key: id.key.clone(),
            publisher: publisher.clone(),
            permissions: asked.clone(),
            enabled: true,
            by,
            at: Utc::now(),
        };
        let kept_as = self.package(&id.digest);
        blocking(move || files::write(&kept_as, &bytes))
            .await
            .with_context(|| format!("keeping the package of the plugin {name}"))?;
        let highest = Highest {
            version: id.version.clone(),
            digest: id.digest.clone(),
        };
        self.store
            .grant(
                |state| match state.revoked(&id) {
                    Some(why) => Err(conflict(why)),
                    // Disabled or removed while this one was tried: who
                    // stops has the last word.
                    None if state.installed.get(&name) != before.as_ref() => {
                        Err(conflict("it was stopped meanwhile".to_owned()))
                    }
                    None => Ok(()),
                },
                |state| {
                    let higher = state.highest.get(&name).is_none_or(|before| {
                        version_numbers(&before.version) <= version_numbers(&highest.version)
                    });
                    if higher {
                        state.highest.insert(name.clone(), highest.clone());
                    }
                    state.installed.insert(name.clone(), installed.clone());
                },
            )
            .await
            .with_context(|| format!("the plugin {name} is not installed"))?;
        locked(&self.seen).entry(name.clone()).or_default().damaged = None;
        if let Some(before) = before.as_ref().filter(|b| b.digest != id.digest) {
            self.forget(&before.digest).await;
        }
        let known = before.as_ref().map(|b| b.permissions.clone());
        let new: Vec<&String> = asked
            .iter()
            .filter(|p| known.as_ref().is_none_or(|known| !known.contains(p)))
            .collect();
        self.audit_done(
            "plugin.install",
            by,
            &name,
            json!({
                "version": id.version,
                "digest": id.digest,
                "key": id.key,
                "publisher": publisher,
                "permissions": asked,
                "new_permissions": new,
                "version_before": before.map(|b| b.version),
            }),
        )
        .await?;
        self.view(&name).await
    }

    /// Deletes a package that nothing uses any more.
    async fn forget(&self, digest: &str) {
        let used = |state: &State| state.installed.values().any(|i| i.digest == digest);
        if used(&self.store.now()) {
            return;
        }
        let path = self.package(digest);
        let removed = blocking(move || match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        });
        if let Err(error) = removed.await {
            tracing::warn!(digest, %error, "a package that is not used any more is still there");
        }
    }

    async fn enable(self: Arc<Self>, name: String, by: UserId) -> HostrixResult<PluginView> {
        self.is_on()?;
        let this = Arc::clone(&self);
        let named = name.clone();
        // As it would be, once enabled.
        let approved = blocking(move || {
            let mut state = State::clone(&this.store.now());
            let mut installed = state
                .installed
                .get(&named)
                .cloned()
                .ok_or_else(|| HostrixError::not_found("plugin", &named))?;
            installed.enabled = true;
            state.installed.insert(named.clone(), installed.clone());
            let manifest = this.manifest(&named, &installed);
            let manifest = manifest.as_ref().map_err(String::as_str);
            match this.judge(&state, &named, &installed, manifest).1 {
                Some(why) => Err(HostrixError::Conflict(format!(
                    "the plugin {named} is not enabled: {why}"
                ))),
                None => Ok(installed),
            }
        })
        .await?;
        let id = approved.id(&name);
        self.store
            .grant(
                |state| {
                    let same = state
                        .installed
                        .get(&name)
                        .is_some_and(|i| i.digest == id.digest);
                    match state.revoked(&id) {
                        None if same => Ok(()),
                        why => Err(HostrixError::Conflict(format!(
                            "the plugin {name} is not enabled: {}",
                            why.unwrap_or_else(|| "it changed meanwhile".to_owned())
                        ))),
                    }
                },
                |state| {
                    if let Some(installed) = state.installed.get_mut(&name) {
                        installed.enabled = true;
                    }
                },
            )
            .await
            .with_context(|| format!("the plugin {name} is not enabled"))?;
        self.audit_done("plugin.enable", by, &name, json!({ "digest": id.digest }))
            .await?;
        self.view(&name).await
    }

    /// Stops at once what `change` does not let run any more, waits for it to
    /// be gone, then keeps `change`. The error says that it holds until a
    /// restart only.
    async fn stop(&self, change: &impl Fn(&mut State)) -> HostrixResult<()> {
        self.store.stop(change);
        let state = self.store.now();
        let turns: Vec<Arc<Turn>> = locked(&self.turns)
            .values()
            .filter(|turn| {
                let running = locked(&turn.running);
                running
                    .as_ref()
                    .is_some_and(|(id, purpose)| purpose.refused(&state, id).is_some())
            })
            .cloned()
            .collect();
        let gone = async {
            for turn in &turns {
                drop(turn.taken.lock().await);
            }
        };
        if tokio::time::timeout(GONE, gone).await.is_err() {
            tracing::warn!("a plugin that was stopped is still there after {GONE:?}");
        }
        self.store.keep(change).await.map_err(|error| {
            HostrixError::Unavailable(format!(
                "stopped now, but not kept after a restart: {error}"
            ))
        })
    }

    async fn disable(self: Arc<Self>, name: String, by: UserId) -> HostrixResult<PluginView> {
        self.store.readable()?;
        let change = |state: &mut State| {
            if let Some(installed) = state.installed.get_mut(&name) {
                installed.enabled = false;
            }
        };
        self.known(&name).await?;
        let kept = self.stop(&change).await;
        let audited = self
            .audit_done("plugin.disable", by, &name, json!({ "kept": kept.is_ok() }))
            .await;
        kept?;
        audited?;
        self.view(&name).await
    }

    /// `NotFound` when `name` is not installed. What could not be kept
    /// before, its removal for one, is written now.
    async fn known(&self, name: &str) -> HostrixResult<()> {
        if self.store.now().installed.contains_key(name) {
            return Ok(());
        }
        self.store.catch_up().await?;
        Err(HostrixError::not_found("plugin", name))
    }

    async fn remove(self: Arc<Self>, name: String, by: UserId) -> HostrixResult<()> {
        self.store.readable()?;
        self.known(&name).await?;
        let before = self.store.now().installed.get(&name).cloned();
        let change = |state: &mut State| {
            state.installed.remove(&name);
        };
        let kept = self.stop(&change).await;
        let details = json!({
            "version": before.as_ref().map(|b| &b.version),
            "digest": before.as_ref().map(|b| &b.digest),
            "kept": kept.is_ok(),
        });
        let audited = self.audit_done("plugin.remove", by, &name, details).await;
        kept?;
        if let Some(before) = before {
            self.forget(&before.digest).await;
        }
        if let Some(seen) = locked(&self.seen).get_mut(&name) {
            // What it did is still to be written in the audit log.
            seen.damaged = None;
            seen.last_run_at = None;
            seen.last_error = None;
        }
        audited
    }

    async fn revoke(
        self: Arc<Self>,
        what: String,
        reason: String,
        by: UserId,
    ) -> HostrixResult<Revocation> {
        self.store.readable()?;
        let what = revocable(&what)?;
        let reason = clean(&reason, MAX_SAID);
        if reason.is_empty() {
            return Err(HostrixError::invalid(
                "say why: it is final, and somebody will read it later",
            ));
        }
        let revocation = Revocation {
            what: what.clone(),
            reason,
            by,
            at: Utc::now(),
        };
        let change = |state: &mut State| state.add(&revocation);
        let kept = self.stop(&change).await;
        let audited = self
            .audit_done(
                "plugin.revoke",
                by,
                &what,
                json!({ "what": what, "reason": revocation.reason, "kept": kept.is_ok() }),
            )
            .await;
        kept?;
        audited?;
        // The one held: revoked twice, the first reason stays.
        let held = self.store.now();
        Ok(held
            .revoked
            .iter()
            .find(|r| r.what == what)
            .cloned()
            .unwrap_or(revocation))
    }

    /// Writes in the audit log what each plugin did since the last time.
    async fn summarise(&self) {
        let done: Vec<(String, Activity)> = locked(&self.seen)
            .iter_mut()
            .filter(|(_, seen)| seen.since.runs > 0)
            .map(|(name, seen)| (name.clone(), std::mem::take(&mut seen.since)))
            .collect();
        for (name, did) in done {
            let entry = NewEntry::new(Actor::System(format!("plugin {name}")), "plugin.activity")
                .target(name.clone())
                .details(json!({
                    "runs": did.runs,
                    "failures": did.failures,
                    "requests": did.requests,
                }));
            if let Err(error) = self.audit(entry).await {
                tracing::error!(plugin = name, %error, "what a plugin did is not in the audit log");
                // With the next one.
                let mut seen = locked(&self.seen);
                let since = &mut seen.entry(name).or_default().since;
                since.runs += did.runs;
                since.failures += did.failures;
                for (host, count) in did.requests {
                    *since.requests.entry(host).or_default() += count;
                }
            }
        }
    }

    async fn follow(&self, day: Duration, mut stop: watch::Receiver<bool>) {
        let mut summaries = tokio::time::interval_at(tokio::time::Instant::now() + day, day);
        let mut minutes = tokio::time::interval(Duration::from_secs(60));
        loop {
            let is_day_over = tokio::select! {
                () = async { let _ = stop.wait_for(|stop| *stop).await; } => break,
                _ = summaries.tick() => true,
                _ = minutes.tick() => false,
            };
            if is_day_over {
                self.summarise().await;
            } else if let Err(error) = self.store.catch_up().await {
                // A disk with room again: what was stopped stays stopped.
                tracing::error!(%error, "what was decided about the plugins is still not kept");
            }
        }
        self.summarise().await;
        if let Err(error) = self.store.catch_up().await {
            tracing::error!(%error, "what was decided about the plugins is lost with the restart");
        }
    }
}

impl Plugins {
    /// The plugins kept in `dir`: makes its folders `incoming/`, where the
    /// packages to approve are put, and `installed/`. Tries the sandbox when
    /// the plugins are on; that it does not work, or that what was decided
    /// does not read, stops the plugins and nothing else.
    pub async fn open(
        dir: PathBuf,
        settings: PluginsSettings,
        sandbox: Arc<dyn Sandbox>,
        web: Arc<dyn Web>,
        stores: Stores,
    ) -> HostrixResult<Self> {
        let texts: Vec<&String> = settings.publishers.iter().flat_map(|p| &p.keys).collect();
        let keys = Keys::parse(&texts)?;
        let kept = dir.clone();
        let store = blocking(move || {
            for folder in [kept.clone(), kept.join("incoming"), kept.join("installed")] {
                files::folder(&folder)
                    .with_context(|| format!("making the folder {}", folder.display()))?;
            }
            Ok(Store::open(&kept))
        })
        .await?;
        let inner = Inner {
            dir,
            settings,
            keys,
            sandbox,
            web,
            stores,
            store,
            not_ready: Mutex::default(),
            turns: Mutex::default(),
            seen: Mutex::default(),
            told: Mutex::default(),
        };
        if inner.settings.enabled
            && let Err(error) = inner.probe().await
        {
            tracing::warn!(%error, "no external plugin runs");
        }
        Ok(Plugins(Arc::new(inner)))
    }

    /// Where the packages to approve are put.
    pub fn incoming(&self) -> PathBuf {
        self.0.dir.join("incoming")
    }

    /// Puts a package a publisher offers in `incoming/`, where it waits to be
    /// approved as any other; its digest.
    pub async fn receive(&self, bytes: Vec<u8>) -> HostrixResult<String> {
        let inner = Arc::clone(&self.0);
        blocking(move || {
            let package = Package::open(&bytes, &inner.keys)?;
            let path = inner.dir.join("incoming");
            let name = format!("{}.{EXTENSION}", package.digest);
            files::write(&path.join(name), &bytes)?;
            Ok(package.digest)
        })
        .await
    }

    /// All there is to show. Reads the beginning of each package.
    pub fn list(&self) -> PluginsView {
        self.0.list()
    }

    /// Installs the package `digest`, that waits in `incoming/`, once tried:
    /// `by` approves `permissions`, which must be all it asks for and nothing
    /// else. `older` accepts a version older than one installed before.
    pub async fn install(
        &self,
        digest: &str,
        permissions: &[String],
        older: bool,
        by: UserId,
    ) -> HostrixResult<PluginView> {
        let inner = Arc::clone(&self.0);
        to_the_end(inner.install(digest.to_owned(), permissions.to_vec(), older, by)).await
    }

    /// Lets the plugin `name` run again.
    pub async fn enable(&self, name: &str, by: UserId) -> HostrixResult<PluginView> {
        to_the_end(Arc::clone(&self.0).enable(name.to_owned(), by)).await
    }

    /// Stops the plugin `name`, at once, until it is enabled again.
    pub async fn disable(&self, name: &str, by: UserId) -> HostrixResult<PluginView> {
        to_the_end(Arc::clone(&self.0).disable(name.to_owned(), by)).await
    }

    /// Stops the plugin `name` and deletes its package. The versions that
    /// were installed are remembered.
    pub async fn remove(&self, name: &str, by: UserId) -> HostrixResult<()> {
        to_the_end(Arc::clone(&self.0).remove(name.to_owned(), by)).await
    }

    /// Stops for good, at once, all that is `what`: `key:<64 hexadecimal
    /// digits>`, `plugin:<name>` or `version:<name>@<N.N.N>`.
    pub async fn revoke(&self, what: &str, reason: &str, by: UserId) -> HostrixResult<Revocation> {
        to_the_end(Arc::clone(&self.0).revoke(what.to_owned(), reason.to_owned(), by)).await
    }

    /// Has the plugin `plugin` take `told` where it does. Every error starts
    /// with its name and says whose turn it is to do something.
    pub async fn notify(&self, plugin: &str, told: Told) -> HostrixResult<()> {
        to_the_end(Arc::clone(&self.0).notify(plugin.to_owned(), told)).await
    }

    /// Writes in the audit log, each day and when `stop` turns true, what
    /// the plugins did.
    pub async fn follow(self: Arc<Self>, stop: watch::Receiver<bool>) {
        self.0.follow(DAY, stop).await;
    }

    /// The same, each `day`.
    #[cfg(test)]
    pub(crate) async fn follow_each(&self, day: Duration, stop: watch::Receiver<bool>) {
        self.0.follow(day, stop).await;
    }
}
