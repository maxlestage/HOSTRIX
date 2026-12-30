//! The artifacts of the builds and the files sent for the applications: too large for the log of the quorum, the
//! servers that wait copy them from the one that leads, a few seconds after
//! they are made. Each is checked against its digest before it is kept.
//!
//! The next leader so starts the applications of the nodes again without
//! building them. One made in the very last seconds of a server that is lost
//! is lost with it: that application is to be deployed again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_artifacts::peer::ArtifactPeer;
use hostrix_artifacts::{ArtifactStore, StoredArtifact};
use hostrix_contracts::prelude::*;
use hostrix_core::id::{AppId, BuildId};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};

use crate::channel::{Channel, Reply, Request};
use crate::kinds::{Bytes, Peer};

/// How much goes in one message.
const PIECE: u64 = 4 * 1024 * 1024;

/// Between two looks at what the leader has.
pub(crate) const EVERY: Duration = Duration::from_secs(2);

/// Past this without a piece, the leader is not waited for. The first piece
/// comes once the whole is checked and packed.
const PATIENCE: Duration = Duration::from_secs(300);

/// What the leader does not have any more is removed here, unless it may
/// just not have received it: a newer one of the application tells, or time.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 3600);

/// The artifacts of this server, given to the others.
#[derive(Debug, Clone)]
pub(crate) struct Shelf {
    store: ArtifactStore,
}

impl Shelf {
    pub fn new(store: ArtifactStore) -> Self {
        // Those of a server that stopped in the middle.
        let _ = std::fs::remove_dir_all(store.root().join(".outgoing"));
        Self { store }
    }

    pub async fn list(&self) -> HostrixResult<Vec<StoredArtifact>> {
        self.store.every().await
    }

    /// The bytes from `at` of the artifact packed for the member `to`, and
    /// whether they are the last. The first call packs it.
    pub async fn piece(
        &self,
        to: u64,
        app: AppId,
        build: BuildId,
        at: u64,
    ) -> HostrixResult<(Bytes, bool)> {
        let folder = self.store.root().join(".outgoing");
        let packed: PathBuf = folder.join(format!("{to}-{build}.bundle"));
        if at == 0 {
            tokio::fs::create_dir_all(&folder).await?;
            self.store.bundle(app, build, &packed).await?;
        }
        let mut file = tokio::fs::File::open(&packed).await?;
        let length = file.metadata().await?.len();
        file.seek(std::io::SeekFrom::Start(at)).await?;
        let mut piece = Vec::new();
        file.take(PIECE).read_to_end(&mut piece).await?;
        let last = at + piece.len() as u64 >= length;
        if last {
            tokio::fs::remove_file(&packed).await?;
        }
        Ok((Bytes(piece), last))
    }
}

/// What is copied from the server that leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    /// The artifacts of the builds.
    Artifacts,
    /// The files sent for the applications without a repository.
    Sent,
}

impl What {
    fn list(self) -> Request {
        match self {
            What::Artifacts => Request::Artifacts,
            What::Sent => Request::Sent,
        }
    }

    fn piece(self, app: AppId, build: BuildId, at: u64) -> Request {
        match self {
            What::Artifacts => Request::Bundle { app, build, at },
            What::Sent => Request::SentBundle { app, build, at },
        }
    }
}

/// The server that leads, as where the artifacts come from.
struct Leader {
    what: What,
    channel: Arc<dyn Channel>,
    id: u64,
    peer: Peer,
}

impl std::fmt::Debug for Leader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Leader").field(&self.peer.name).finish()
    }
}

impl Leader {
    async fn ask(&self, request: Request) -> HostrixResult<Reply> {
        let asked = self.channel.ask(self.id, &self.peer, request);
        match tokio::time::timeout(PATIENCE, asked).await {
            Ok(Ok(Reply::Failed(said))) => Err(HostrixError::Unavailable(said)),
            Ok(reply) => reply,
            Err(_) => Err(HostrixError::Timeout(format!(
                "{} does not answer",
                self.peer.name
            ))),
        }
    }

    fn astray(&self) -> HostrixError {
        HostrixError::Unavailable(format!("{} answered something else", self.peer.name))
    }

    async fn list(&self) -> HostrixResult<Vec<StoredArtifact>> {
        match self.ask(self.what.list()).await? {
            Reply::Artifacts(artifacts) => Ok(artifacts),
            _ => Err(self.astray()),
        }
    }
}

#[async_trait]
impl ArtifactPeer for Leader {
    fn name(&self) -> String {
        self.peer.name.clone()
    }

    async fn describe(&self, app: AppId, build: BuildId) -> HostrixResult<Option<StoredArtifact>> {
        let all = self.list().await?.into_iter();
        Ok(all.into_iter().find(|a| a.app == app && a.build == build))
    }

    async fn download(&self, app: AppId, build: BuildId, dest: &Path) -> HostrixResult<()> {
        let mut file = tokio::fs::File::create(dest).await?;
        let mut at = 0;
        loop {
            let request = self.what.piece(app, build, at);
            let Reply::Bundle { piece, last } = self.ask(request).await? else {
                return Err(self.astray());
            };
            file.write_all(&piece.0).await?;
            at += piece.0.len() as u64;
            if last {
                file.sync_all().await?;
                return Ok(());
            }
        }
    }
}

/// Gives `store` what (`what`) the server `id` (`peer`), that leads, has: how many
/// artifacts came.
pub(crate) async fn follow(
    (what, store): (What, &ArtifactStore),
    channel: Arc<dyn Channel>,
    id: u64,
    peer: Peer,
) -> HostrixResult<usize> {
    let leader = Arc::new(Leader {
        what,
        channel,
        id,
        peer,
    });
    let there = leader.list().await?;
    let here = store.every().await?;
    let mut came = 0;
    for artifact in &there {
        let same = |a: &StoredArtifact| a.build == artifact.build && a.sha256 == artifact.sha256;
        if here.iter().any(same) {
            continue;
        }
        let from: [Arc<dyn ArtifactPeer>; 1] = [Arc::clone(&leader) as _];
        store
            .obtain(artifact.app, artifact.build, Some(&artifact.sha256), &from)
            .await?;
        came += 1;
    }
    let builds: HashSet<BuildId> = there.iter().map(|a| a.build).collect();
    for artifact in here.iter().filter(|a| !builds.contains(&a.build)) {
        let newer = |a: &StoredArtifact| a.app == artifact.app && a.version > artifact.version;
        if there.iter().any(newer) || store.age(artifact) > KEPT_FOR {
            store.remove(artifact.app, artifact.build).await?;
        }
    }
    Ok(came)
}
