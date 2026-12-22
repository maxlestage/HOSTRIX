//! The updates of HOSTRIX itself, as `hostrix-agent` has them prepared.
//!
//! - `GET /v1/updates`: the version that runs, whether releases must be
//!   signed, and the last preparation: the backup made first, each node of
//!   the cluster, why it stopped;
//! - `POST /v1/updates` `{version, unsigned?}`: prepares the update to the
//!   latest release, `version`: checked, the server backed up, the nodes
//!   updated one after the other. The programs of this server are replaced
//!   by `hostrix-agent`, root, once that is done: not from here.
//!
//! Both for who manages the settings of the server, and for the agent of
//! this server: it is known by what `hostrixd` writes at each start in a
//! file only root and itself read ([`Updates::open`]). Audited.

use std::path::Path;
use std::sync::Arc;

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_nodes::rollout::{Preparation, Rollout};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse as _, Json, Request, Response};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::auth::{bearer, body, require};
use crate::{ApiError, record, state};

/// What prepares the updates, and how the agent is known.
#[derive(Debug, Clone)]
pub struct Updates {
    rollout: Rollout,
    agent: Arc<[u8; 32]>,
}

impl Updates {
    /// `rollout`, for the agent that reads the file `token`, written anew.
    pub fn open(rollout: Rollout, token: &Path) -> HostrixResult<Self> {
        use std::io::Write as _;
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret)
            .map_err(|e| HostrixError::other(format!("no randomness for a key: {e}")))?;
        let secret: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        // Next to it, then renamed: never read half written, never opened
        // to others, whatever was there.
        let new = token.with_extension("token.new");
        match std::fs::remove_file(&new) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&new)?;
        writeln!(file, "{secret}")?;
        file.sync_all()?;
        std::fs::rename(&new, token)?;
        Ok(Updates {
            rollout,
            agent: Arc::new(Sha256::digest(secret.as_bytes()).into()),
        })
    }

    /// Whether `token` is that of the agent. The digests are compared: how
    /// long it takes says nothing of the token.
    fn is_agent(&self, token: &str) -> bool {
        let given: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        given == *self.agent
    }
}

/// Who asks: the agent, or who manages the settings.
async fn asking(req: &Request) -> Result<(Updates, Actor), ApiError> {
    let updates = state(req).updates.clone();
    if let Some(updates) = &updates
        && updates.is_agent(bearer(req)?)
    {
        return Ok((updates.clone(), Actor::System("agent".into())));
    }
    let who = require(req, Permission::ManageSettings).await?;
    let updates = updates.ok_or_else(|| {
        HostrixError::Unavailable("this server does not prepare its updates".into())
    })?;
    Ok((updates, Actor::User(who.user.id)))
}

#[derive(Serialize)]
struct UpdatesView {
    /// The version that runs.
    version: String,
    /// Whether a release must be signed by a key known here.
    signed: bool,
    preparation: Option<Preparation>,
}

impl UpdatesView {
    fn of(rollout: &Rollout) -> Self {
        UpdatesView {
            version: rollout.current().to_owned(),
            signed: rollout.signed(),
            preparation: rollout.preparation(),
        }
    }
}

async fn show(req: Request) -> Result<Json<UpdatesView>, ApiError> {
    let (updates, _) = asking(&req).await?;
    Ok(Json(UpdatesView::of(&updates.rollout)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    version: String,
    #[serde(default)]
    unsigned: bool,
}

async fn prepare(req: Request) -> Result<Response, ApiError> {
    let (updates, actor) = asking(&req).await?;
    let wanted: Wanted = body(&req).await?;
    updates.rollout.begin(&wanted.version, wanted.unsigned)?;
    record(
        &req,
        NewEntry::new(actor, "update.prepare").target(wanted.version),
    )
    .await;
    Ok((202, Json(UpdatesView::of(&updates.rollout))).into_response())
}

/// Adds the routes of the updates.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/updates", show)
        .doc(operation("GET", "/v1/updates"));
    app.post("/v1/updates", prepare)
        .doc(operation("POST", "/v1/updates"));
}
