//! An application that is an image already built (`ghost:5`), without a
//! repository.
//!
//! - `PUT /v1/apps/:id/image` `{image, port?, folders?}`: deploys it from this
//!   image from now on, looked for in its registry first; what it is then is
//!   looked for again at each deployment that names no commit.
//!
//! `POST /v1/apps` takes the same.

use hostrix_contracts::prelude::*;
use hostrix_database::models::{App as AppModel, AppImage};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::apps::{AppView, audit, caller_and_app};
use crate::auth::{Caller, body};
use crate::{ApiError, state};

/// The most folders kept by hand.
const FOLDERS: usize = 16;

/// The image of an application, as it is said and shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImageView {
    image: String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    folders: Vec<String>,
}

impl From<AppImage> for ImageView {
    fn from(its: AppImage) -> Self {
        Self {
            image: its.image,
            port: its.port.and_then(|port| u16::try_from(port).ok()),
            folders: serde_json::from_str(&its.folders).unwrap_or_default(),
        }
    }
}

impl ImageView {
    /// The same, tidy, once its registry said it is there: whether the account
    /// kept for it may read it.
    pub(crate) async fn checked(
        mut self,
        req: &Request,
        caller: &Caller,
    ) -> Result<(Self, bool), ApiError> {
        self.image = self.image.trim().to_owned();
        if self.port == Some(0) {
            return Err(HostrixError::invalid("a port is from 1 to 65535").into());
        }
        self.folders = self.folders.iter().map(|f| f.trim().to_owned()).collect();
        self.folders.retain(|folder| !folder.is_empty());
        let absolute = |folder: &String| {
            folder.starts_with('/')
                && folder.len() > 1
                && folder.len() <= 200
                && !folder.contains(['\n', '\r', '\0', ':', ','])
                && !folder.split('/').any(|part| part == ".." || part == ".")
        };
        if self.folders.len() > FOLDERS || !self.folders.iter().all(absolute) {
            return Err(HostrixError::invalid(format!(
                "folders: {FOLDERS} at most, each as the image names it, like /var/lib/ghost"
            ))
            .into());
        }
        // As a private repository: by who manages every application.
        let everything = &Place::INSTALLATION;
        let given = caller.access.check(Permission::ManageApps, everything);
        let given = given.is_ok();
        let none = || HostrixError::Unavailable("no container engine on this server".into());
        let registries = state(req).registries.as_ref().ok_or_else(none)?;
        registries.look(&self.image, given).await?;
        Ok((self, given))
    }

    /// Deploys `app` from it.
    pub(crate) async fn set(&self, req: &Request, app: AppId, given: bool) -> Result<(), ApiError> {
        let stores = &state(req).stores;
        let image = AppImage {
            app,
            image: self.image.clone(),
            port: self.port.map(i64::from),
            folders: serde_json::to_string(&self.folders)
                .map_err(|e| HostrixError::other(e.to_string()))?,
            given,
            updated_at: stores.now(),
        };
        stores.installations().set_image(image).await?;
        Ok(())
    }
}

/// That of `app`, when it is deployed from one.
pub(crate) async fn of(req: &Request, app: &AppModel) -> Result<Option<ImageView>, ApiError> {
    if app.repository.is_some() {
        return Ok(None);
    }
    let its = state(req).stores.installations().image_of(app.id).await?;
    Ok(its.map(ImageView::from))
}

async fn choose(req: Request) -> Result<Json<AppView>, ApiError> {
    let (caller, mut app) = caller_and_app(&req, Permission::ManageApps).await?;
    caller
        .access
        .check(Permission::ManageApps, &Place::app(app.id))?;
    let input: ImageView = body(&req).await?;
    let stores = &state(&req).stores;
    if stores.installations().of_app(app.id).await?.is_some() {
        return Err(HostrixError::Conflict(format!(
            "{} is a service of the catalogue: it is updated from there",
            app.name
        ))
        .into());
    }
    let (chosen, given) = input.checked(&req, &caller).await?;
    chosen.set(&req, app.id, given).await?;
    let before = app.repository.take();
    if before.is_some() {
        app = stores.apps().update(app).await?;
    }
    audit(
        &req,
        caller.who.user.id,
        "app.image",
        &app,
        serde_json::json!({
            "image": chosen.image,
            "port": chosen.port,
            "folders": chosen.folders,
            "repository_before": before,
        }),
    )
    .await;
    Ok(Json(AppView::from(&app)))
}

/// Adds the route of the images.
pub fn routes(app: &mut App) {
    app.put("/v1/apps/:id/image", choose)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/image"));
}
