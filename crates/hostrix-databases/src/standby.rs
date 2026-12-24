//! A copy of a database that follows it from another server, ready to take
//! its place.
//!
//! Its engine speaks to the other one as the engines do between them: it
//! copies all of it, then does what the other does, as it does it. It
//! reaches it by the bridge of Docker, where this server listens for it
//! alone and carries what they say.
//!
//! What this server had of that database before goes away but for its
//! archive: once it is the one written to again, one can go back to then.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use hostrix_contracts::cloud::{
    DatabaseFollows, DatabaseHost as _, DatabasePlan, DatabaseSource, DatabaseState, Engine,
    ResourceId,
};
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

use crate::server::{About, GRACE_SECS, Server, empty, write};
use crate::{engines, lock};

/// How long one that was sent all of it has to do it, before it takes over.
const CATCH_UP: Duration = Duration::from_secs(300);

/// What one follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Follows {
    /// What its data is of.
    mark: String,
    /// Which it is among those that follow.
    nth: u32,
    /// Whether it had all of it once.
    whole: bool,
}

/// A task that stops with its guard.
#[derive(Debug)]
pub(crate) struct Stops(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for Stops {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What carries the connections of one that follows.
#[derive(Debug)]
pub(crate) struct Relay {
    to: SocketAddr,
    at: SocketAddr,
    _carrying: Stops,
}

/// Carries what comes to `listener` to `to`.
async fn carry(listener: TcpListener, to: SocketAddr) {
    loop {
        let Ok((mut from, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        tokio::spawn(async move {
            if let Ok(mut to) = TcpStream::connect(to).await {
                let _ = from.set_nodelay(true);
                let _ = to.set_nodelay(true);
                let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
            }
        });
    }
}

/// Whether the files of `launch` are those the engine has.
fn told(dir: &Path, launch: &engines::Launch) -> bool {
    launch.files.iter().all(|(name, content)| {
        let has = std::fs::read_to_string(dir.join("conf").join(name));
        has.is_ok_and(|has| has == *content)
    })
}

impl Server {
    pub(crate) fn unrelay(&self, id: ResourceId) {
        lock(&self.relays).remove(&id);
    }

    /// Where one that follows reaches the other, which is at `to` for this
    /// server.
    async fn relay(&self, id: ResourceId, to: SocketAddr, port: u16) -> HostrixResult<SocketAddr> {
        if let Some(relay) = lock(&self.relays).get(&id).filter(|relay| relay.to == to) {
            return Ok(relay.at);
        }
        self.unrelay(id);
        let bridge = self.engine.bridge().await?.ok_or_else(|| {
            HostrixError::Unavailable("Docker has no bridge on this server".into())
        })?;
        let at = SocketAddr::from((bridge, port));
        let listener = TcpListener::bind(at)
            .await
            .map_err(|e| HostrixError::Unavailable(format!("{at} is not free: {e}")))?;
        let _carrying = Stops(tokio::spawn(carry(listener, to)));
        lock(&self.relays).insert(id, Relay { to, at, _carrying });
        Ok(at)
    }

    pub(crate) async fn begin_following(
        &self,
        plan: &DatabasePlan,
        from: &DatabaseSource,
    ) -> HostrixResult<()> {
        let (id, engine) = (plan.id, plan.engine);
        self.prepare(plan).await?;
        let mut about = self.known(id)?;
        let dir = self.folder(id);
        let to = self.relay(id, from.at, about.port).await?;
        let same = about.follows.as_ref();
        let same = same.is_some_and(|it| it.mark == from.mark && it.nth == from.nth)
            && about.version == plan.version;
        if !same {
            self.stop(id, GRACE_SECS).await?;
            if about.follows.is_none() {
                self.leave(id, &about).await?;
            }
            about.follows = Some(Follows {
                mark: from.mark.clone(),
                nth: from.nth,
                whole: false,
            });
            (about.made, about.restoring) = (false, None);
            about.version.clone_from(&plan.version);
            self.keep(id, &about)?;
        }
        let whole = about.follows.as_ref().is_some_and(|it| it.whole);
        let mut launch = engines::launch(plan, about.port, &self.root(&dir)?, about.line);
        engines::following(plan, &mut launch, to, from.nth);
        let sql = matches!(engine, Engine::Mariadb | Engine::Mysql);
        let runs = matches!(
            self.state(id, &mut about).await?,
            DatabaseState::Ready | DatabaseState::Starting
        );
        let sized = about.capacity == plan.capacity;
        if same && runs && sized && told(&dir, &launch) && (whole || !sql) {
            return Ok(());
        }
        if !whole && (sql || !same) {
            self.stop(id, GRACE_SECS).await?;
            empty(&dir.join("data"))?;
            // Of a return to an instant that was not finished.
            let _ = std::fs::remove_dir_all(dir.join("before"));
        }
        about.capacity = plan.capacity;
        self.keep(id, &about)?;
        self.stop(id, GRACE_SECS).await?;
        self.begin(plan, &about, launch, false).await?;
        if sql {
            self.awaited(id, &about).await?;
            for order in engines::follow(plan, to, whole) {
                self.done(id, &order).await?;
            }
            if let Some(follows) = &mut about.follows {
                follows.whole = true;
            }
            about.made = true;
            self.keep(id, &about)?;
        }
        Ok(())
    }

    /// Ends the line of the archive of one that is written to no more.
    async fn leave(&self, id: ResourceId, about: &About) -> HostrixResult<()> {
        if !about.made {
            return Ok(());
        }
        self.link(id, about)?;
        let _archiving = self.archiving.lock().await;
        let (kept, mut archive) = self.archive(id)?;
        archive.line(about.line).until = Some(Utc::now());
        write(&kept.join("about.json"), &archive.text()?)
    }

    /// How one that follows another is; none: it follows none.
    pub(crate) async fn how_follows(
        &self,
        id: ResourceId,
        about: &mut About,
    ) -> HostrixResult<Option<DatabaseFollows>> {
        let Some(follows) = &mut about.follows else {
            return Ok(None);
        };
        let away = DatabaseFollows {
            whole: follows.whole,
            ..DatabaseFollows::default()
        };
        let order = engines::ask_follows(about.engine, about.port);
        let Ok(said) = self.done(id, &order).await else {
            return Ok(Some(away));
        };
        match engines::read_follows(about.engine, &said) {
            Ok((now, _)) => {
                let whole = match about.engine {
                    Engine::Mariadb | Engine::Mysql => follows.whole,
                    _ => follows.whole || now.behind_secs.is_some(),
                };
                if whole != follows.whole {
                    follows.whole = whole;
                    self.keep(id, about)?;
                }
                Ok(Some(DatabaseFollows { whole, ..now }))
            }
            Err(error) => {
                tracing::warn!(%id, %error, "it is copied anew");
                follows.whole = false;
                self.keep(id, about)?;
                Ok(Some(DatabaseFollows::default()))
            }
        }
    }

    /// Has one that follows another be the one written to.
    pub(crate) async fn take_over(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let id = plan.id;
        let mut about = self.known(id)?;
        let Some(follows) = about.follows.clone() else {
            return Ok(());
        };
        if !follows.whole {
            return Err(HostrixError::Conflict(
                "it has not all of the one it follows".into(),
            ));
        }
        let dir = self.folder(id);
        if self.state(id, &mut about).await? != DatabaseState::Ready {
            // Whether the other is there or not.
            let mut launch = engines::launch(plan, about.port, &self.root(&dir)?, about.line);
            let to = SocketAddr::from(([127, 0, 0, 1], about.port));
            engines::following(plan, &mut launch, to, follows.nth);
            self.stop(id, GRACE_SECS).await?;
            self.begin(plan, &about, launch, false).await?;
            tokio::time::timeout(CATCH_UP, self.awaited(id, &about))
                .await
                .map_err(|_| HostrixError::Timeout("it does not answer".into()))??;
        }
        if let Some(order) = engines::cut(about.engine) {
            self.done(id, &order).await?;
            let end = Instant::now() + CATCH_UP;
            loop {
                let asked = engines::ask_follows(about.engine, about.port);
                let said = self.done(id, &asked).await?;
                if engines::read_follows(about.engine, &said)?.1 {
                    break;
                }
                if Instant::now() > end {
                    return Err(HostrixError::Timeout(
                        "it has not done all it was sent".into(),
                    ));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        for order in engines::promote(about.engine) {
            self.done(id, &order).await?;
        }
        // It may have the one of when it was copied.
        self.done(id, &engines::give_password(plan, about.port))
            .await?;
        self.stop(id, GRACE_SECS).await?;
        self.unrelay(id);
        // From its start of now on.
        let _archiving = self.archiving.lock().await;
        let (kept, mut archive) = self.archive(id)?;
        let next = archive.last_number().max(about.line) + 1;
        empty(&kept.join(format!("{next}/logs")))?;
        archive.line(next);
        write(&kept.join("about.json"), &archive.text()?)?;
        (about.line, about.follows, about.made) = (next, None, true);
        self.keep(id, &about)
    }
}
