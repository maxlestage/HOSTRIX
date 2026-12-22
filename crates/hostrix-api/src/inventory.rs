//! What the server is made of, beside what it runs.
//!
//! - `GET /v1/runtimes`: the language runtimes HOSTRIX knows, whether it
//!   installs them itself, the versions ready on this server and the
//!   programs each brings;
//! - `GET /v1/database`: the embedded database (NUAGE, with the models of
//!   MEMOIRE): their versions, what was checked of them at start
//!   (encryption, durability, transactions, integrity, snapshots), how many
//!   tables it holds, its size, and how its backup is. Where the backup
//!   goes is not said: only whether one is configured.
//!
//! Both are for whoever may see the measures of the server (viewers and
//! above).

use hostrix_contracts::prelude::*;
use hostrix_dependency::Runtime;
use hostrix_dependency::provider::tools_of;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::auth::require;
use crate::{ApiError, state};

/// A runtime, as the API shows it.
#[derive(Debug, Serialize)]
struct RuntimeView {
    /// Its name (`node`, `python`…).
    runtime: &'static str,
    /// Whether HOSTRIX installs it itself, version by version.
    installs: bool,
    /// The versions ready, the newest first.
    versions: Vec<String>,
    /// The programs it brings.
    tools: &'static [&'static str],
}

async fn runtimes(req: Request) -> Result<Json<Vec<RuntimeView>>, ApiError> {
    require(&req, Permission::ViewMetrics).await?;
    let installer = state(&req).runtimes.clone().ok_or_else(|| {
        HostrixError::Unavailable("this server does not say what runtimes it holds".into())
    })?;
    // Folders are read: not on the threads that answer.
    let list = tokio::task::spawn_blocking(move || {
        Runtime::ALL
            .iter()
            .map(|runtime| RuntimeView {
                runtime: runtime.name(),
                installs: installer.installs(*runtime),
                versions: installer
                    .installed(*runtime)
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                tools: tools_of(*runtime),
            })
            .collect()
    })
    .await
    .map_err(|e| HostrixError::other(e.to_string()))?;
    Ok(Json(list))
}

#[derive(Debug, Serialize)]
struct BackupView {
    /// Whether a destination is configured.
    configured: bool,
    /// The last time everything reached it.
    last_at: Option<Timestamp>,
    /// Its last snapshot.
    last_snapshot_at: Option<Timestamp>,
    /// Why the last round failed, if it did.
    last_error: Option<String>,
    /// The database was restored from it at this start.
    restored: bool,
}

#[derive(Debug, Serialize)]
struct DatabaseView {
    /// The version of NUAGE, the engine.
    nuage: &'static str,
    /// The version of MEMOIRE, the models.
    memoire: &'static str,
    /// What was checked of them at start; empty when nothing was.
    capabilities: Vec<&'static str>,
    /// Its pages are encrypted: it is never opened otherwise.
    encrypted: bool,
    /// How many tables it holds.
    tables: usize,
    /// What its folder weighs, in MiB.
    size_mib: u64,
    /// Its backup.
    backup: BackupView,
}

/// What the files of `dir` weigh together, folders within included.
fn weight(dir: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => weight(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

async fn database(req: Request) -> Result<Json<DatabaseView>, ApiError> {
    require(&req, Permission::ViewMetrics).await?;
    let state = state(&req);
    let database = state.stores.database();
    let (nuage, memoire) = hostrix_database::capabilities::versions();
    let report = database.backup_report();
    let dir = database.dir().to_owned();
    let bytes = tokio::task::spawn_blocking(move || weight(&dir))
        .await
        .map_err(|e| HostrixError::other(e.to_string()))?;
    Ok(Json(DatabaseView {
        nuage,
        memoire,
        capabilities: state
            .engine
            .as_ref()
            .map(|checked| checked.checked.iter().map(|c| c.name()).collect())
            .unwrap_or_default(),
        encrypted: true,
        tables: database.tables().await?.len(),
        size_mib: bytes / (1024 * 1024),
        backup: BackupView {
            configured: report.target.is_some(),
            last_at: report.last_at,
            last_snapshot_at: report.last_snapshot_at,
            last_error: report.last_error,
            restored: report.restored,
        },
    }))
}

/// Adds the routes of the runtimes and of the database.
pub fn routes(app: &mut App) {
    app.get("/v1/runtimes", runtimes)
        .doc(crate::openapi::operation("GET", "/v1/runtimes"));
    app.get("/v1/database", database)
        .doc(crate::openapi::operation("GET", "/v1/database"));
}
