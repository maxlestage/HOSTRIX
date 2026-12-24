//! The copies of the disks and of the buckets, away from this server
//! (`hostrix_backup::copies`).
//!
//! - `GET /v1/organizations/:org/copies`: what is known of them, those of
//!   what was removed too;
//! - `POST …/copies/:copy`: one more, now;
//! - `POST …/copies/:copy/restore`: puts one back, or into another disk.
//!
//! What is asked is done apart: `doing`, then `same_at`, `restored_at` or
//! an error say what became of it. Without `[copies] to`, `503`. Audited.

use hostrix_backup::{Copies, CopiesOf, CopyAt, Doing, Restore};
use hostrix_contracts::cloud::{ResourceId, ResourceKind};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::Organization;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body};
use crate::machines::compute;
use crate::openapi::operation;
use crate::organizations::on_org;
use crate::{ApiError, record, state};

#[derive(Serialize)]
struct CopyView {
    id: ResourceId,
    /// `machine`, `disk` or `bucket`.
    kind: &'static str,
    name: String,
    /// What it held at its last copy.
    bytes: u64,
    copies: Vec<CopyAt>,
    /// When it was last as its newest copy says.
    same_at: Option<Timestamp>,
    doing: Option<Doing>,
    error: Option<String>,
    proved_at: Option<Timestamp>,
    proof_error: Option<String>,
    restored_at: Option<Timestamp>,
    restore_error: Option<String>,
}

impl From<CopiesOf> for CopyView {
    fn from(of: CopiesOf) -> Self {
        Self {
            kind: match of.id.kind() {
                ResourceKind::Instance => "machine",
                ResourceKind::Volume => "disk",
                ResourceKind::Database => "database",
                _ => "bucket",
            },
            id: of.id,
            name: of.name,
            bytes: of.bytes,
            copies: of.copies,
            same_at: of.same_at,
            doing: of.doing,
            error: of.error,
            proved_at: of.proved_at,
            proof_error: of.proof_error,
            restored_at: of.restored_at,
            restore_error: of.restore_error,
        }
    }
}

fn copies(req: &Request) -> HostrixResult<Copies> {
    state(req).copies.clone().ok_or_else(|| {
        HostrixError::Unavailable("nothing is copied elsewhere: [copies] to says where".into())
    })
}

/// Who asks, their organisation, and what the copies of the path are of.
async fn copy_of(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization, Copies, CopiesOf), ApiError> {
    let (caller, organization) = on_org(req, permission).await?;
    let copies = copies(req)?;
    let wanted = req.param("copy").unwrap_or_default();
    let mut found = copies.list(organization.id);
    found.retain(|of| of.name == wanted || of.id.to_string() == wanted);
    let of = found
        .pop()
        .ok_or_else(|| HostrixError::not_found("copy", wanted))?;
    if !found.is_empty() {
        return Err(HostrixError::Conflict(format!(
            "several things are named `{wanted}`: give the identifier of one"
        ))
        .into());
    }
    Ok((caller, organization, copies, of))
}

/// Audits what was asked, and answers what is known of it now.
async fn asked(
    req: &Request,
    caller: &Caller,
    organization: &Organization,
    (copies, of): (&Copies, &CopiesOf),
    action: &'static str,
    details: serde_json::Value,
) -> Result<Response, ApiError> {
    let entry = NewEntry::new(Actor::User(caller.who.user.id), action)
        .target(format!("{}/{}", organization.name, of.name))
        .details(details);
    record(req, entry).await;
    let view = CopyView::from(copies.one(of.id)?);
    Ok(Json(view).into_response().status(202))
}

async fn list_copies(req: Request) -> Result<Json<Vec<CopyView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    let all = copies(&req)?.list(organization.id).into_iter();
    Ok(Json(all.map(CopyView::from).collect()))
}

async fn copy_now(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, copies, of) = copy_of(&req, Permission::ManageApps).await?;
    copies.ask(of.id)?;
    let details = serde_json::json!({ "id": of.id });
    let of = (&copies, &of);
    asked(&req, &caller, &organization, of, "copy.make", details).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Back {
    /// Which copy; none: the newest.
    #[serde(default)]
    at: Option<Timestamp>,
    /// The disk apart, or for a database the other one, it goes into; none:
    /// back where it comes from.
    #[serde(default)]
    into: Option<String>,
}

async fn restore_copy(req: Request) -> Result<Response, ApiError> {
    // What is there since is lost, as when it is removed.
    let (caller, organization, copies, of) = copy_of(&req, Permission::DeleteApps).await?;
    let back: Back = body(&req).await?;
    let into = match &back.into {
        None => None,
        Some(wanted) => {
            let here = Some(organization.id);
            let (what, all) = match (of.id.kind(), &state(&req).databases) {
                (ResourceKind::Database, Some(databases)) => {
                    ("database", databases.list(here).await?)
                }
                _ => ("disk", compute(&req)?.volumes(here).await?),
            };
            let mut all = all.into_iter();
            let one = all.find(|one| one.name == *wanted || one.id.to_string() == *wanted);
            Some(one.ok_or_else(|| HostrixError::not_found(what, wanted))?.id)
        }
    };
    copies.ask_restore(Restore {
        of: of.id,
        at: back.at,
        into,
    })?;
    let details = serde_json::json!({ "id": of.id, "at": back.at, "into": back.into });
    let of = (&copies, &of);
    asked(&req, &caller, &organization, of, "copy.restore", details).await
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    let all = "/v1/organizations/:org/copies";
    app.get(all, list_copies).doc(operation("GET", all));
    let one = "/v1/organizations/:org/copies/:copy";
    app.post(one, copy_now).doc(operation("POST", one));
    let back = "/v1/organizations/:org/copies/:copy/restore";
    app.post(back, restore_copy).doc(operation("POST", back));
}
