//! A run of a plugin, from what is checked before it starts to how it ends.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use hostrix_config::GivenSettings;
use hostrix_core::error::ErrorKind;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_plugin_protocol::{
    Answer, Ask, Broker, Call, MAX_ERRORS, MAX_PACKAGE, Manifest, Package, SLOT_WAIT, Told, clean,
    talk,
};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::watch;

use super::{Inner, MAX_SAID, Marked, blocking, locked};
use crate::broker::Grants;
use crate::files;
use crate::sandbox::{Ended, Launch};
use crate::state::{Id, State};

/// How long a plugin that ended its output has to end itself: its exit code
/// says why.
const GRACE: Duration = Duration::from_millis(500);

/// What a run is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    /// Trying a package a person is approving: it is not installed yet.
    Trial,
    Notify,
}

impl Purpose {
    /// Why the package `id` may not run for this, when it may not.
    pub(super) fn refused(self, state: &State, id: &Id) -> Option<String> {
        match self {
            Purpose::Trial => state.revoked(id),
            Purpose::Notify => state.refuses(id),
        }
    }
}

/// Why a run did not go well, in words that go after the name of the plugin.
pub(super) struct Fault {
    pub(super) whose: Whose,
    pub(super) text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Whose {
    /// The sandbox did not start.
    Server,
    /// A person, who stopped it.
    Person,
    /// The plugin, which asked for what it was not granted.
    Outside,
    /// The plugin.
    Plugin,
    /// The plugin, which took too long.
    Late,
}

impl Fault {
    pub(super) fn error(self, name: &str) -> HostrixError {
        let text = format!("the plugin {name} {}", self.text);
        match self.whose {
            Whose::Outside => HostrixError::Permission(text),
            Whose::Late => HostrixError::Timeout(text),
            Whose::Server | Whose::Person | Whose::Plugin => HostrixError::Unavailable(text),
        }
    }
}

/// The requests of one run.
pub(super) struct Requests<'a> {
    pub(super) inner: &'a Inner,
    pub(super) id: &'a Id,
    pub(super) grants: &'a Grants,
    pub(super) purpose: Purpose,
    pub(super) state: watch::Receiver<Arc<State>>,
    pub(super) sent: BTreeMap<String, u64>,
}

#[async_trait]
impl Broker for Requests<'_> {
    async fn https(&mut self, ask: Ask) -> HostrixResult<Answer> {
        // Again, at each one: what was allowed when it started may not be.
        let refused = self.purpose.refused(&self.state.borrow(), self.id);
        if let Some(why) = refused {
            return Err(HostrixError::Permission(format!("was stopped: {why}")));
        }
        let request = self.grants.prepare(&ask)?;
        if self.purpose == Purpose::Trial {
            return Err(HostrixError::Unavailable(
                "no request is made while a plugin is tried".into(),
            ));
        }
        let host = request.url.host_str().unwrap_or_default().to_owned();
        tracing::debug!(plugin = self.id.name, method = %request.method, host, "request of a plugin");
        *self.sent.entry(host).or_default() += 1;
        match self.inner.web.send(request).await {
            Ok(answer) => Ok(self.grants.answer(&answer)),
            // It goes to the plugin: only what it may read.
            Err(error) => {
                let text = match error.root() {
                    HostrixError::Unavailable(text) | HostrixError::Timeout(text) => text.clone(),
                    other => other.to_string(),
                };
                let text = clean(&self.grants.mask(&text), MAX_SAID);
                Err(match error.kind() {
                    ErrorKind::Timeout => HostrixError::Timeout(text),
                    _ => HostrixError::Unavailable(text),
                })
            }
        }
    }
}

/// The output of a plugin, that remembers whether its end was reached.
struct Output {
    from: Box<dyn AsyncRead + Send + Unpin>,
    ended: bool,
}

impl AsyncRead for Output {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let read = Pin::new(&mut self.from).poll_read(cx, buf);
        if matches!(read, Poll::Ready(Ok(()))) && buf.filled().len() == before {
            self.ended = true;
        }
        read
    }
}

/// The settings of the configuration `manifest` knows: the others would be
/// told to a plugin that never said it would read them.
pub(super) fn settings(manifest: &Manifest, given: &GivenSettings) -> BTreeMap<String, String> {
    given
        .settings
        .iter()
        .filter(|(name, _)| manifest.settings.iter().any(|s| s.name == **name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// The last line a plugin wrote on its standard error.
fn last_line(ended: &Ended) -> Option<String> {
    let line = ended.said.lines().rev().find(|l| !l.trim().is_empty())?;
    Some(clean(line, MAX_SAID)).filter(|line| !line.is_empty())
}

impl Inner {
    /// Runs `package`, and stops it as soon as it may no longer run.
    /// `requests` was made before anything was checked: what changed since
    /// is seen here.
    pub(super) async fn run(
        &self,
        package: Package,
        call: &Call,
        requests: &mut Requests<'_>,
    ) -> Result<(), Fault> {
        let fault = |whose, text: String| Err(Fault { whose, text });
        let (id, purpose) = (requests.id, requests.purpose);
        let launch = Launch {
            name: id.name.clone(),
            run: package.manifest.run,
            system: package.manifest.permissions.system,
            files: package.files,
            memory_mib: self.settings.memory_mib,
        };
        let mut running = match self.sandbox.start(launch).await {
            Ok(running) => running,
            Err(error) => return fault(Whose::Server, format!("does not start: {error}")),
        };
        let Some(pipes) = running.pipes() else {
            running.end(Duration::ZERO).await;
            return fault(Whose::Server, "does not start: it has no pipe".to_owned());
        };
        let mut input = pipes.input;
        let mut output = Output {
            from: pipes.output,
            ended: false,
        };
        let mut state = requests.state.clone();
        let wait = Duration::from_secs(self.settings.timeout_secs);
        let stopped = async {
            // Looks at what is now first, then at each change.
            let _ = state
                .wait_for(|state| purpose.refused(state, id).is_some())
                .await;
        };
        let grants = requests.grants;
        let watched = requests.state.clone();
        let outcome = tokio::select! {
            biased;
            () = stopped => Err(Fault { whose: Whose::Person, text: "was stopped".to_owned() }),
            talked = tokio::time::timeout(
                wait,
                talk(&mut *input, &mut output, call, requests),
            ) => match talked {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => {
                    let whose = match error.root() {
                        HostrixError::Permission(_) => Whose::Outside,
                        _ => Whose::Plugin,
                    };
                    let text = match error.root() {
                        HostrixError::Permission(text) | HostrixError::Unavailable(text) => {
                            text.clone()
                        }
                        _ => format!("does not answer: {error}"),
                    };
                    Err(Fault { whose, text })
                }
                Err(_) => Err(Fault {
                    whose: Whose::Late,
                    text: format!("did not answer within {} s", wait.as_secs()),
                }),
            },
        };
        let ended = running
            .end(if output.ended { GRACE } else { Duration::ZERO })
            .await;
        let Err(mut found) = outcome else {
            return Ok(());
        };
        // The request a stopped plugin was refused is not one it should not
        // have asked for.
        if let Some(why) = purpose.refused(&watched.borrow(), id) {
            return fault(Whose::Person, format!("was stopped: {why}"));
        }
        if matches!(found.whose, Whose::Plugin | Whose::Late) {
            if ended.out_of_memory {
                found.text = format!(
                    "used more than {} MiB of memory (plugins.memory_mib)",
                    self.settings.memory_mib
                );
            } else if ended.too_many_errors {
                found.text = format!(
                    "wrote more than {} MiB on its standard error",
                    MAX_ERRORS / (1024 * 1024)
                );
            } else {
                if found.text.starts_with("stopped before")
                    && let Some(code) = ended.code
                {
                    found.text = format!("{} (exit code {code})", found.text);
                }
                if let Some(line) = last_line(&ended) {
                    found.text = format!("{}; its last error: {line}", found.text);
                }
            }
        }
        // The plugin never had the secrets, but a host may have sent one
        // back in a form that was not known.
        found.text = clean(&grants.mask(&found.text), 2 * MAX_SAID);
        Err(found)
    }

    pub(super) async fn notify(self: Arc<Self>, name: String, told: Told) -> HostrixResult<()> {
        let unavailable =
            |why: &str| HostrixError::Unavailable(format!("the plugin {name} does not run: {why}"));
        self.is_on().map_err(|e| match e {
            HostrixError::Unavailable(why) => unavailable(&why),
            other => other,
        })?;
        let turn = self.turn(&name);
        let Ok(_taken) = tokio::time::timeout(SLOT_WAIT, turn.taken.lock()).await else {
            return Err(HostrixError::Unavailable(format!(
                "the plugin {name} is busy"
            )));
        };
        // Before anything is looked at: from here on, no change goes unseen.
        let watched = self.store.watch();
        let installed = watched.borrow().installed.get(&name).cloned();
        let installed = installed.ok_or_else(|| unavailable("it is not installed"))?;
        let id = installed.id(&name);
        let _marked = Marked::new(&turn, &id, Purpose::Notify);
        let refused = watched.borrow().refuses(&id);
        if let Some(why) = refused {
            return Err(unavailable(&why));
        }
        // It may have been put right since it was last tried.
        if locked(&self.not_ready).is_some() {
            self.probe()
                .await
                .map_err(|e| unavailable(&e.to_string()))?;
        }
        // The bytes checked here are those that run, whatever becomes of
        // the file.
        let (path, keys) = (self.package(&installed.digest), self.keys_of(&installed)?);
        let opened =
            blocking(move || Package::open(&files::read(&path, MAX_PACKAGE)?, &keys)).await;
        let opened = opened.and_then(|package| {
            Self::same(
                &name,
                &installed,
                &package.manifest,
                &package.digest,
                &package.key,
            )?;
            Ok(package)
        });
        let damage = opened.as_ref().err().map(Self::damage);
        locked(&self.seen).entry(name.clone()).or_default().damaged =
            damage.clone().map(|why| (id.digest.clone(), why));
        let package = match opened {
            Ok(package) => package,
            Err(_) => {
                let why = damage.unwrap_or_default();
                self.audit_refusal(&name, &id.digest, "damaged", &why).await;
                return Err(unavailable(&why));
            }
        };
        let (_, problem) = self.judge(&watched.borrow(), &name, &installed, Ok(&package.manifest));
        if let Some(problem) = problem {
            return Err(unavailable(&problem));
        }
        let given = self.given(&name);
        let grants = Grants::new(&package.manifest, &given)?;
        let call = Call::Notify {
            settings: settings(&package.manifest, &given),
            notification: told,
        };
        let at = Utc::now();
        let mut requests = Requests {
            inner: &self,
            id: &id,
            grants: &grants,
            purpose: Purpose::Notify,
            state: watched,
            sent: BTreeMap::new(),
        };
        let ran = self.run(package, &call, &mut requests).await;
        let sent = requests.sent;
        let refused = match &ran {
            Err(fault) if fault.whose == Whose::Outside => Some(fault.text.clone()),
            _ => None,
        };
        let ran = ran.map_err(|fault| fault.error(&name));
        {
            let mut seen = locked(&self.seen);
            let seen = seen.entry(name.clone()).or_default();
            seen.last_run_at = Some(at);
            seen.last_error = ran.as_ref().err().map(|error| match error {
                HostrixError::Unavailable(text)
                | HostrixError::Timeout(text)
                | HostrixError::Permission(text) => text.clone(),
                other => other.to_string(),
            });
            seen.since.runs += 1;
            seen.since.failures += u64::from(ran.is_err());
            for (host, count) in &sent {
                *seen.since.requests.entry(host.clone()).or_default() += count;
            }
        }
        match &ran {
            Ok(()) => tracing::info!(plugin = name, requests = ?sent, "a plugin ran"),
            Err(error) => {
                tracing::warn!(plugin = name, requests = ?sent, %error, "a plugin failed")
            }
        }
        if let Some(why) = refused {
            self.audit_refusal(&name, &id.digest, "request", &why).await;
        }
        ran
    }
}
