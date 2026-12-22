//! The projects ready to deploy (`hostrix-templates`).
//!
//! - `GET /v1/templates`: their names, what they are and their files;
//! - `GET /v1/templates/:name`: one, with the content of its files, to push
//!   to a repository.
//!
//! Anyone signed in may read them.

use hostrix_permissions::Permission;
use hostrix_templates::{TEMPLATES, Template};
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::ApiError;
use crate::auth::require_somewhere;

#[derive(Serialize)]
struct Summary {
    #[serde(flatten)]
    template: Template,
    files: Vec<&'static str>,
}

#[derive(Serialize)]
struct File {
    path: &'static str,
    content: &'static str,
}

#[derive(Serialize)]
struct Whole {
    #[serde(flatten)]
    template: Template,
    files: Vec<File>,
}

async fn list_templates(req: Request) -> Result<Json<Vec<Summary>>, ApiError> {
    require_somewhere(&req, Permission::ViewApps).await?;
    Ok(Json(
        TEMPLATES
            .iter()
            .map(|t| Summary {
                template: *t,
                files: t.paths(),
            })
            .collect(),
    ))
}

async fn get_template(req: Request) -> Result<Json<Whole>, ApiError> {
    require_somewhere(&req, Permission::ViewApps).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    let template = hostrix_templates::get(&name)?;
    Ok(Json(Whole {
        template: *template,
        files: template
            .files
            .iter()
            .map(|(path, content)| File { path, content })
            .collect(),
    }))
}

/// Adds the routes of the templates.
pub fn routes(app: &mut App) {
    app.get("/v1/templates", list_templates)
        .doc(crate::openapi::operation("GET", "/v1/templates"));
    app.get("/v1/templates/:name", get_template)
        .doc(crate::openapi::operation("GET", "/v1/templates/:name"));
}
