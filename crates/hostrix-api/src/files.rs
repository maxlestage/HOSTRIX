//! An application that has no repository: its files are sent, then deployed.
//!
//! - `POST /v1/files/:id`: a form (`multipart/form-data`) with one file, an
//!   archive of the project (`.zip`, `.tar.gz`), or its files one by one. They
//!   are what the application is deployed from after that, and nothing is
//!   deployed yet: `POST /v1/apps/:id/deploy` does, with the `commit` answered
//!   or without.

use hostrix_artifacts::sent::{LARGEST, Sent};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{App as AppModel, AppFiles};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response, StatusCode};
use serde::Serialize;

use crate::apps::{audit, caller_and_app};
use crate::{ApiError, state};

/// How many files come one by one, at most.
const ONE_BY_ONE: usize = 200;

/// The files an application is deployed from.
#[derive(Debug, Serialize)]
pub(crate) struct FilesView {
    /// What was sent: `shop.zip`.
    name: String,
    commit: String,
    files: i64,
    bytes: i64,
    sent_at: Timestamp,
}

impl From<AppFiles> for FilesView {
    fn from(its: AppFiles) -> Self {
        Self {
            name: its.name,
            commit: its.commit,
            files: its.files,
            bytes: its.bytes,
            sent_at: its.updated_at,
        }
    }
}

/// The same, once received.
#[derive(Debug, Serialize)]
struct Received {
    #[serde(flatten)]
    files: FilesView,
    /// What was not kept: `node_modules`, `.env`.
    left_out: Vec<String>,
}

/// Those of `app`, when it is deployed from files that were sent.
pub(crate) async fn of(req: &Request, app: &AppModel) -> Result<Option<FilesView>, ApiError> {
    if app.repository.is_some() {
        return Ok(None);
    }
    let its = state(req).stores.installations().files_of(app.id).await?;
    Ok(its.map(FilesView::from))
}

fn kept(req: &Request) -> HostrixResult<&'static Sent> {
    let none = || HostrixError::Unavailable("this HOSTRIX does not receive files".into());
    state(req).sent.as_ref().ok_or_else(none)
}

/// The name of what was sent, as it is shown.
fn shown(names: &[String]) -> String {
    let first = names.first().map_or("", String::as_str);
    let last = first.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).take(100).collect();
    match (clean.is_empty(), names.len()) {
        (true, _) => "files".to_owned(),
        (false, 1) => clean,
        (false, many) => format!("{clean} +{}", many - 1),
    }
}

async fn receive(mut req: Request) -> Result<Response, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageApps).await?;
    caller
        .access
        .check(Permission::ManageApps, &Place::app(app.id))?;
    let stores = &state(&req).stores;
    let installations = stores.installations();
    if installations.of_app(app.id).await?.is_some() {
        return Err(HostrixError::Conflict(format!(
            "{} is a service of the catalogue: it is updated from there",
            app.name
        ))
        .into());
    }
    // A command typed in the wrong folder does not end its pushes.
    if let Some(repository) = &app.repository {
        return Err(HostrixError::Conflict(format!(
            "{} follows the repository {repository}: take it away first, in its settings",
            app.name
        ))
        .into());
    }
    let sent = kept(&req)?;
    req.set_body_limit(usize::try_from(LARGEST).unwrap_or(usize::MAX));
    let mut form = match req.multipart() {
        Ok(form) => form,
        Err(e) => return Ok(e.into_response()),
    };
    let dir = sent.incoming()?;
    let mut files = Vec::new();
    let received = async {
        while let Some(field) = form.next_field().await? {
            let Some(name) = field.file_name().map(str::to_owned) else {
                continue;
            };
            let at = dir.join(files.len().to_string());
            field.save(&at).await?;
            files.push((name, at));
            if files.len() > ONE_BY_ONE {
                break;
            }
        }
        Ok::<_, paquets::vitesse::Error>(())
    };
    if let Err(error) = received.await {
        let _ = std::fs::remove_dir_all(&dir);
        return Ok(error.into_response());
    }
    if files.len() > ONE_BY_ONE {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(HostrixError::invalid(format!(
            "one by one, {ONE_BY_ONE} files at most: send an archive of them"
        ))
        .into());
    }
    let names: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
    let arrived = sent.keep(app.id, dir, files).await?;
    let now = AppFiles {
        app: app.id,
        sha256: arrived.stored.sha256.clone(),
        commit: String::new(),
        name: shown(&names),
        files: i64::try_from(arrived.files).unwrap_or(i64::MAX),
        bytes: i64::try_from(arrived.stored.bytes).unwrap_or(i64::MAX),
        sent_by: Some(caller.who.user.id),
        updated_at: stores.now(),
    };
    let now = installations.set_files(now).await?;
    let in_use = installations.files_in_use(app.id).await?;
    if let Err(error) = sent.clean(app.id, &in_use).await {
        tracing::warn!(app = %app.name, %error, "the files sent before stay");
    }
    audit(
        &req,
        caller.who.user.id,
        "app.files",
        &app,
        serde_json::json!({
            "name": now.name,
            "commit": now.commit,
            "files": now.files,
            "bytes": now.bytes,
            "left_out": arrived.left_out,
        }),
    )
    .await;
    let answer = Json(Received {
        files: now.into(),
        left_out: arrived.left_out,
    });
    Ok(answer.into_response().status(StatusCode::CREATED))
}

/// Adds the routes of the files.
pub fn routes(app: &mut App) {
    app.post("/v1/files/:id", receive)
        .doc(crate::openapi::operation("POST", "/v1/files/:id"));
}
