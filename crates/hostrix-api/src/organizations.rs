//! Organisations: people and projects together, with their own limits.
//!
//! - `GET /v1/organizations`, `POST /v1/organizations` `{name, title?}`,
//!   `GET`, `PATCH` `{title}` and `DELETE /v1/organizations/:org?confirm=`;
//! - `PUT /v1/organizations/:org/quotas`: the most applications, projects
//!   and members it may have, and the most instances one of its
//!   environments may run;
//! - `/v1/organizations/:org/members`: who has a role on it; taking
//!   someone out takes back everything they were given in it;
//! - `/v1/organizations/:org/invitations`: who is asked to join, and
//!   `POST /v1/invitations/look` and `/accept` for who holds a token;
//! - `/v1/organizations/:org/projects`, and `…/projects/:project/access`
//!   for the roles on one project;
//! - `PUT` and `DELETE /v1/apps/:id/project`: where an application is.
//!
//! `:org` and `:project` are an id or a name. A role on an organisation
//! counts on all its applications, a role on a project on those of the
//! project. An organisation is made and removed, and its quotas are set, by
//! who manages the organisations of the installation; the rest is done by
//! its own admins. Who may not see an organisation is answered 403 whether
//! it exists or not.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{AppProject, GrantRecord, Invitation, Organization, Project, Role};
use hostrix_database::stores::Usage;
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::access::user_of;
use crate::apps::caller_and_app;
use crate::auth::{Caller, UserView, body, caller, principal, require, require_somewhere};
use crate::{ApiError, record, state};

#[derive(Debug, Serialize)]
struct Quotas {
    max_apps: Option<i64>,
    max_projects: Option<i64>,
    max_members: Option<i64>,
    max_instances: Option<i64>,
}

#[derive(Debug, Serialize)]
struct OrganizationView {
    id: OrganizationId,
    name: String,
    title: String,
    quotas: Quotas,
    created_at: DateTime<Utc>,
}

impl From<&Organization> for OrganizationView {
    fn from(o: &Organization) -> Self {
        OrganizationView {
            id: o.id,
            name: o.name.clone(),
            title: o.title.clone(),
            quotas: Quotas {
                max_apps: o.max_apps,
                max_projects: o.max_projects,
                max_members: o.max_members,
                max_instances: o.max_instances,
            },
            created_at: o.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct UsageView {
    apps: i64,
    projects: i64,
    members: i64,
}

impl From<Usage> for UsageView {
    fn from(u: Usage) -> Self {
        UsageView {
            apps: u.apps,
            projects: u.projects,
            members: u.members,
        }
    }
}

#[derive(Debug, Serialize)]
struct ProjectView {
    id: ProjectId,
    name: String,
    organization: String,
    created_at: DateTime<Utc>,
}

impl ProjectView {
    fn of(project: &Project, organization: &Organization) -> Self {
        ProjectView {
            id: project.id,
            name: project.name.clone(),
            organization: organization.name.clone(),
            created_at: project.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct OrganizationDetail {
    #[serde(flatten)]
    organization: OrganizationView,
    /// What it uses of its quotas.
    usage: UsageView,
    /// Its projects, those shown to who asks.
    projects: Vec<ProjectView>,
}

#[derive(Debug, Serialize)]
struct AppRef {
    id: AppId,
    name: String,
}

#[derive(Debug, Serialize)]
struct ProjectDetail {
    #[serde(flatten)]
    project: ProjectView,
    /// Its applications, those shown to who asks.
    apps: Vec<AppRef>,
}

/// Someone with a role on an organisation or a project.
#[derive(Debug, Serialize)]
struct MemberView {
    user: UserId,
    email: String,
    name: String,
    role: Role,
    given_at: DateTime<Utc>,
    given_by: Option<UserId>,
}

async fn member_views(req: &Request, grants: &[GrantRecord]) -> HostrixResult<Vec<MemberView>> {
    let mut views = Vec::new();
    for grant in grants {
        let user = state(req).stores.users().get(grant.user).await?;
        views.push(MemberView {
            user: user.id,
            email: user.email,
            name: user.name,
            role: grant.role,
            given_at: grant.created_at,
            given_by: grant.created_by,
        });
    }
    Ok(views)
}

pub(crate) async fn audit(
    req: &Request,
    actor: UserId,
    action: &str,
    organization: &Organization,
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(actor), action)
        .target(organization.name.clone())
        .details(details);
    record(req, entry).await;
}

fn missing(error: &HostrixError) -> bool {
    error.kind() == ErrorKind::NotFound
}

/// Who signs the request, and the organisation of its path (`:org`), for
/// something that takes `permission`. Whoever holds it nowhere in the
/// organisation is refused here, the same whether it exists or not; where
/// exactly it is needed is for the caller to check.
async fn caller_and_org(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization), ApiError> {
    let caller = caller(req).await?;
    let key = req.param("org").unwrap_or_default();
    match state(req).stores.organizations().find(key).await {
        Ok(organization) => {
            let place = Place::organization(organization.id);
            if !caller.access.within(permission, &place) {
                caller.access.check(permission, &place)?;
            }
            Ok((caller, organization))
        }
        Err(error) if missing(&error) => {
            if !caller.access.allows(permission, &Place::INSTALLATION) {
                let nowhere = Place::organization(OrganizationId::new());
                caller.access.check(permission, &nowhere)?;
            }
            Err(error.into())
        }
        Err(error) => Err(error.into()),
    }
}

/// Who signs the request and the organisation of its path, if they hold
/// `permission` on it.
pub(crate) async fn on_org(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization), ApiError> {
    let (caller, organization) = caller_and_org(req, permission).await?;
    caller
        .access
        .check(permission, &Place::organization(organization.id))?;
    Ok((caller, organization))
}

/// The project `key` of `organization`, if `caller` holds `permission` on
/// it; refused the same whether it exists or not.
async fn project_at(
    req: &Request,
    caller: &Caller,
    organization: &Organization,
    key: &str,
    permission: Permission,
) -> Result<Project, ApiError> {
    let found = state(req)
        .stores
        .organizations()
        .project_of(organization.id, key)
        .await;
    match found {
        Ok(project) => {
            let place = Place::project(organization.id, project.id);
            caller.access.check(permission, &place)?;
            Ok(project)
        }
        Err(error) if missing(&error) => {
            let above = Place::organization(organization.id);
            if !caller.access.allows(permission, &above) {
                let nowhere = Place::project(organization.id, ProjectId::new());
                caller.access.check(permission, &nowhere)?;
            }
            Err(error.into())
        }
        Err(error) => Err(error.into()),
    }
}

/// Who signs the request, the organisation and the project of its path
/// (`:project`), if they hold `permission` on the project.
pub(crate) async fn on_project(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization, Project), ApiError> {
    let (caller, organization) = caller_and_org(req, permission).await?;
    let key = req.param("project").unwrap_or_default().to_string();
    let project = project_at(req, &caller, &organization, &key, permission).await?;
    Ok((caller, organization, project))
}

/// The project `project` of the organisation `organization`, both by name
/// or id, if `caller` holds `permission` on it; refused the same whether
/// they exist or not.
pub(crate) async fn project_named(
    req: &Request,
    caller: &Caller,
    organization: &str,
    project: &str,
    permission: Permission,
) -> Result<(Organization, Project), ApiError> {
    match state(req).stores.organizations().find(organization).await {
        Ok(organization) => {
            let project = project_at(req, caller, &organization, project, permission).await?;
            Ok((organization, project))
        }
        Err(error) if missing(&error) => {
            if !caller.access.allows(permission, &Place::INSTALLATION) {
                let nowhere = Place::project(OrganizationId::new(), ProjectId::new());
                caller.access.check(permission, &nowhere)?;
            }
            Err(error.into())
        }
        Err(error) => Err(error.into()),
    }
}

// ----- organisations ---------------------------------------------------------------

async fn list_organizations(req: Request) -> Result<Json<Vec<OrganizationView>>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let all = state(&req).stores.organizations().list().await?;
    Ok(Json(
        all.iter()
            .filter(|o| caller.access.sees(&Place::organization(o.id)))
            .map(OrganizationView::from)
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewOrganizationBody {
    name: String,
    #[serde(default)]
    title: String,
}

async fn create_organization(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageOrganizations).await?;
    let input: NewOrganizationBody = body(&req).await?;
    let made = state(&req)
        .stores
        .organizations()
        .create(input.name.trim(), &input.title, Some(who.user.id))
        .await?;
    audit(
        &req,
        who.user.id,
        "organization.create",
        &made,
        serde_json::json!({ "title": made.title }),
    )
    .await;
    Ok((201, Json(OrganizationView::from(&made))).into_response())
}

async fn get_organization(req: Request) -> Result<Json<OrganizationDetail>, ApiError> {
    let (caller, organization) = caller_and_org(&req, Permission::ViewApps).await?;
    let organizations = state(&req).stores.organizations();
    let projects = organizations.projects(organization.id).await?;
    Ok(Json(OrganizationDetail {
        usage: organizations.usage(organization.id).await?.into(),
        projects: projects
            .iter()
            .filter(|p| {
                let place = Place::project(organization.id, p.id);
                caller.access.sees(&place)
            })
            .map(|p| ProjectView::of(p, &organization))
            .collect(),
        organization: OrganizationView::from(&organization),
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeOrganizationBody {
    title: String,
}

async fn change_organization(req: Request) -> Result<Json<OrganizationView>, ApiError> {
    let (caller, mut organization) = on_org(&req, Permission::ManageAccess).await?;
    let input: ChangeOrganizationBody = body(&req).await?;
    organization.title = input.title;
    let changed = state(&req)
        .stores
        .organizations()
        .update(organization)
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "organization.update",
        &changed,
        serde_json::json!({ "title": changed.title }),
    )
    .await;
    Ok(Json(OrganizationView::from(&changed)))
}

/// The limits of an organisation: each one a number, or left out (or
/// `null`) for no limit.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuotasBody {
    #[serde(default)]
    max_apps: Option<i64>,
    #[serde(default)]
    max_projects: Option<i64>,
    #[serde(default)]
    max_members: Option<i64>,
    #[serde(default)]
    max_instances: Option<i64>,
}

async fn set_quotas(req: Request) -> Result<Json<OrganizationView>, ApiError> {
    let (caller, mut organization) = on_org(&req, Permission::ManageOrganizations).await?;
    let input: QuotasBody = body(&req).await?;
    organization.max_apps = input.max_apps;
    organization.max_projects = input.max_projects;
    organization.max_members = input.max_members;
    organization.max_instances = input.max_instances;
    let changed = state(&req)
        .stores
        .organizations()
        .update(organization)
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "organization.quotas",
        &changed,
        serde_json::json!({
            "max_apps": changed.max_apps,
            "max_projects": changed.max_projects,
            "max_members": changed.max_members,
            "max_instances": changed.max_instances,
        }),
    )
    .await;
    Ok(Json(OrganizationView::from(&changed)))
}

#[derive(Debug, Default, Deserialize)]
struct DeleteQuery {
    confirm: Option<String>,
}

async fn delete_organization(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageOrganizations).await?;
    let query: DeleteQuery = req.query_as().unwrap_or_default();
    if query.confirm.as_deref() != Some(organization.name.as_str()) {
        return Err(ApiError(HostrixError::invalid(format!(
            "repeat the name of the organisation to delete it: ?confirm={}",
            organization.name
        ))));
    }
    state(&req)
        .stores
        .organizations()
        .delete(organization.id)
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "organization.delete",
        &organization,
        serde_json::json!({}),
    )
    .await;
    Ok(Response::new().status(204))
}

// ----- members ---------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleBody {
    role: Role,
}

async fn list_members(req: Request) -> Result<Json<Vec<MemberView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ManageAccess).await?;
    let members = state(&req)
        .stores
        .organizations()
        .members(organization.id)
        .await?;
    Ok(Json(member_views(&req, &members).await?))
}

async fn give_member(req: Request) -> Result<Json<MemberView>, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageAccess).await?;
    let input: RoleBody = body(&req).await?;
    caller
        .access
        .check_give(input.role, &Place::organization(organization.id))?;
    let user = user_of(&req).await?;
    let grant = state(&req)
        .stores
        .organizations()
        .give(
            organization.id,
            user.id,
            input.role,
            Some(caller.who.user.id),
        )
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "access.give",
        &organization,
        serde_json::json!({ "user": user.email, "role": input.role }),
    )
    .await;
    let mut views = member_views(&req, &[grant]).await?;
    Ok(Json(views.remove(0)))
}

async fn take_member(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageAccess).await?;
    let user = user_of(&req).await?;
    // Out of the organisation: nothing given in it is left to them.
    let removed = state(&req)
        .stores
        .organizations()
        .remove(organization.id, user.id)
        .await?;
    if removed == 0 {
        return Err(HostrixError::not_found("role given there to", user.email.clone()).into());
    }
    audit(
        &req,
        caller.who.user.id,
        "access.take",
        &organization,
        serde_json::json!({ "user": user.email, "roles": removed }),
    )
    .await;
    Ok(Response::new().status(204))
}

// ----- invitations -----------------------------------------------------------------

#[derive(Debug, Serialize)]
struct InvitationView {
    id: i64,
    email: String,
    role: Role,
    created_at: DateTime<Utc>,
    created_by: Option<UserId>,
    expires_at: DateTime<Utc>,
}

impl From<&Invitation> for InvitationView {
    fn from(i: &Invitation) -> Self {
        InvitationView {
            id: i.id,
            email: i.email.clone(),
            role: i.role,
            created_at: i.created_at,
            created_by: i.created_by,
            expires_at: i.expires_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct InvitationMade {
    #[serde(flatten)]
    invitation: InvitationView,
    /// To pass on to who is invited; shown only now.
    token: String,
}

async fn list_invitations(req: Request) -> Result<Json<Vec<InvitationView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ManageAccess).await?;
    let waiting = state(&req)
        .stores
        .organizations()
        .invitations(organization.id)
        .await?;
    Ok(Json(waiting.iter().map(InvitationView::from).collect()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InviteBody {
    email: String,
    role: Role,
}

async fn invite(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageAccess).await?;
    let input: InviteBody = body(&req).await?;
    caller
        .access
        .check_give(input.role, &Place::organization(organization.id))?;
    let (invitation, token) = state(&req)
        .auth
        .invite(
            organization.id,
            &input.email,
            input.role,
            caller.who.user.id,
        )
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "invitation.create",
        &organization,
        serde_json::json!({ "email": invitation.email, "role": invitation.role }),
    )
    .await;
    let made = InvitationMade {
        invitation: InvitationView::from(&invitation),
        token,
    };
    Ok((201, Json(made)).into_response())
}

async fn withdraw_invitation(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageAccess).await?;
    let given = req.param("invitation").unwrap_or_default();
    let id: i64 = given
        .parse()
        .map_err(|_| HostrixError::not_found("invitation", given))?;
    let withdrawn = state(&req)
        .stores
        .organizations()
        .withdraw(organization.id, id)
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "invitation.withdraw",
        &organization,
        serde_json::json!({ "email": withdrawn.email }),
    )
    .await;
    Ok(Response::new().status(204))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenBody {
    token: String,
}

/// What an invitation is, for who holds its token.
#[derive(Debug, Serialize)]
struct InvitationLook {
    organization: String,
    title: String,
    email: String,
    role: Role,
    expires_at: DateTime<Utc>,
    /// Whether the address has an account: sign in to accept, or make it.
    has_account: bool,
}

async fn look_invitation(req: Request) -> Result<Json<InvitationLook>, ApiError> {
    let input: TokenBody = body(&req).await?;
    let state = state(&req);
    let invitation = state.auth.invitation(&input.token).await?;
    let organization = state
        .stores
        .organizations()
        .get(invitation.organization)
        .await?;
    let has_account = state
        .stores
        .users()
        .by_email(&invitation.email)
        .await
        .is_ok();
    Ok(Json(InvitationLook {
        organization: organization.name,
        title: organization.title,
        email: invitation.email,
        role: invitation.role,
        expires_at: invitation.expires_at,
        has_account,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AcceptBody {
    token: String,
    /// To make the account, for who has none: their name and a password.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

#[derive(Debug, Serialize)]
struct Joined {
    organization: String,
    role: Role,
    user: UserView,
}

async fn accept_invitation(req: Request) -> Result<Response, ApiError> {
    let input: AcceptBody = body(&req).await?;
    let state = state(&req);
    let signed = req.header("authorization").is_some();
    let (status, invitation, user, grant) = if signed {
        let who = principal(&req).await?;
        let (invitation, grant) = state
            .auth
            .accept_invitation(&input.token, &who.user)
            .await?;
        (200, invitation, who.user, grant)
    } else {
        let (Some(name), Some(password)) = (&input.name, &input.password) else {
            return Err(HostrixError::invalid(
                "sign in to accept, or send `name` and `password` to make your account",
            )
            .into());
        };
        let (invitation, user, grant) = state.auth.join(&input.token, name, password).await?;
        (201, invitation, user, grant)
    };
    let organization = state
        .stores
        .organizations()
        .get(invitation.organization)
        .await?;
    audit(
        &req,
        user.id,
        "invitation.accept",
        &organization,
        serde_json::json!({ "role": grant.role, "new_account": status == 201 }),
    )
    .await;
    let joined = Joined {
        organization: organization.name,
        role: grant.role,
        user: UserView::from(&user),
    };
    Ok((status, Json(joined)).into_response())
}

// ----- projects --------------------------------------------------------------------

async fn list_projects(req: Request) -> Result<Json<Vec<ProjectView>>, ApiError> {
    let (caller, organization) = caller_and_org(&req, Permission::ViewApps).await?;
    let projects = state(&req)
        .stores
        .organizations()
        .projects(organization.id)
        .await?;
    Ok(Json(
        projects
            .iter()
            .filter(|p| {
                let place = Place::project(organization.id, p.id);
                caller.access.sees(&place)
            })
            .map(|p| ProjectView::of(p, &organization))
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewProjectBody {
    name: String,
}

async fn create_project(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let input: NewProjectBody = body(&req).await?;
    let made = state(&req)
        .stores
        .organizations()
        .create_project(organization.id, input.name.trim(), Some(caller.who.user.id))
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "project.create",
        &organization,
        serde_json::json!({ "project": made.name }),
    )
    .await;
    Ok((201, Json(ProjectView::of(&made, &organization))).into_response())
}

async fn get_project(req: Request) -> Result<Json<ProjectDetail>, ApiError> {
    let (caller, organization) = caller_and_org(&req, Permission::ViewApps).await?;
    let key = req.param("project").unwrap_or_default().to_string();
    let stores = &state(&req).stores;
    let found = stores
        .organizations()
        .project_of(organization.id, &key)
        .await;
    let project = match found {
        Ok(project)
            if caller
                .access
                .sees(&Place::project(organization.id, project.id)) =>
        {
            project
        }
        // One of the organisation they may not see, and none, alike.
        _ => project_at(&req, &caller, &organization, &key, Permission::ViewApps).await?,
    };
    let mut apps = Vec::new();
    for home in stores.organizations().apps_of_project(project.id).await? {
        if caller.access.sees(&Place::app(home.app)) {
            let app = stores.apps().get(home.app).await?;
            apps.push(AppRef {
                id: app.id,
                name: app.name,
            });
        }
    }
    Ok(Json(ProjectDetail {
        project: ProjectView::of(&project, &organization),
        apps,
    }))
}

async fn delete_project(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, project) = on_project(&req, Permission::DeleteApps).await?;
    state(&req)
        .stores
        .organizations()
        .delete_project(project.id)
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "project.delete",
        &organization,
        serde_json::json!({ "project": project.name }),
    )
    .await;
    Ok(Response::new().status(204))
}

async fn list_project_access(req: Request) -> Result<Json<Vec<MemberView>>, ApiError> {
    let (_, _, project) = on_project(&req, Permission::ManageAccess).await?;
    let given = state(&req)
        .stores
        .organizations()
        .project_members(project.id)
        .await?;
    Ok(Json(member_views(&req, &given).await?))
}

async fn give_project_access(req: Request) -> Result<Json<MemberView>, ApiError> {
    let (caller, organization, project) = on_project(&req, Permission::ManageAccess).await?;
    let input: RoleBody = body(&req).await?;
    let place = Place::project(organization.id, project.id);
    caller.access.check_give(input.role, &place)?;
    let user = user_of(&req).await?;
    let grant = state(&req)
        .stores
        .organizations()
        .give_on_project(project.id, user.id, input.role, Some(caller.who.user.id))
        .await?;
    audit(
        &req,
        caller.who.user.id,
        "access.give",
        &organization,
        serde_json::json!({ "project": project.name, "user": user.email, "role": input.role }),
    )
    .await;
    let mut views = member_views(&req, &[grant]).await?;
    Ok(Json(views.remove(0)))
}

async fn take_project_access(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, project) = on_project(&req, Permission::ManageAccess).await?;
    let user = user_of(&req).await?;
    let taken = state(&req)
        .stores
        .organizations()
        .take_on_project(project.id, user.id)
        .await?
        .ok_or_else(|| HostrixError::not_found("role given there to", user.email.clone()))?;
    audit(
        &req,
        caller.who.user.id,
        "access.take",
        &organization,
        serde_json::json!({ "project": project.name, "user": user.email, "role": taken.role }),
    )
    .await;
    Ok(Response::new().status(204))
}

// ----- where an application is -----------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceBody {
    organization: String,
    project: String,
}

#[derive(Debug, Serialize)]
struct Placed {
    app: AppId,
    organization: String,
    project: String,
}

/// Puts an application in a project. It changes who has access to it, so
/// it takes managing its access, and managing the applications of the
/// project it goes to.
async fn put_app(req: Request) -> Result<Json<Placed>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageAccess).await?;
    caller
        .access
        .check(Permission::ManageAccess, &Place::app(app.id))?;
    let input: PlaceBody = body(&req).await?;
    let (organization, project) = project_named(
        &req,
        &caller,
        &input.organization,
        &input.project,
        Permission::ManageApps,
    )
    .await?;
    let organizations = state(&req).stores.organizations();
    let before = organizations.home_of(app.id).await?;
    if let Some(home) = &before {
        may_leave(&caller, home)?;
    }
    crate::billing::leaves(&req, app.id).await;
    let by = caller.who.user.id;
    let kept = crate::shared::keep(state(&req), app.id, Some(project.id), by).await?;
    organizations.put(app.id, Some(project.id)).await?;
    if before.is_some_and(|home| home.organization != organization.id) {
        crate::databases::left(&req, caller.who.user.id, app.id).await;
    }
    crate::apps::audit(
        &req,
        caller.who.user.id,
        "app.move",
        &app,
        serde_json::json!({
            "organization": organization.name, "project": project.name, "kept": kept,
        }),
    )
    .await;
    Ok(Json(Placed {
        app: app.id,
        organization: organization.name,
        project: project.name,
    }))
}

/// Whether `caller` may take an application out of `home`: who manages the
/// access to it alone does not take it away from its organisation, from its
/// limits and from its people.
fn may_leave(caller: &Caller, home: &AppProject) -> HostrixResult<()> {
    let place = Place::project(home.organization, home.project);
    caller.access.check(Permission::ManageAccess, &place)
}

/// Takes an application out of its project: it is of the installation
/// alone again.
async fn take_app(req: Request) -> Result<Response, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageAccess).await?;
    caller
        .access
        .check(Permission::ManageAccess, &Place::app(app.id))?;
    let organizations = state(&req).stores.organizations();
    let Some(home) = organizations.home_of(app.id).await? else {
        return Err(HostrixError::not_found("project of", app.name.clone()).into());
    };
    may_leave(&caller, &home)?;
    crate::billing::leaves(&req, app.id).await;
    let kept = crate::shared::keep(state(&req), app.id, None, caller.who.user.id).await?;
    organizations.put(app.id, None).await?;
    crate::databases::left(&req, caller.who.user.id, app.id).await;
    crate::apps::audit(
        &req,
        caller.who.user.id,
        "app.move",
        &app,
        serde_json::json!({ "organization": null, "project": null, "kept": kept }),
    )
    .await;
    Ok(Response::new().status(204))
}

/// Adds the routes of the organisations.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/organizations", list_organizations)
        .doc(operation("GET", "/v1/organizations"));
    app.post("/v1/organizations", create_organization)
        .doc(operation("POST", "/v1/organizations"));
    app.get("/v1/organizations/:org", get_organization)
        .doc(operation("GET", "/v1/organizations/:org"));
    app.patch("/v1/organizations/:org", change_organization)
        .doc(operation("PATCH", "/v1/organizations/:org"));
    app.delete("/v1/organizations/:org", delete_organization)
        .doc(operation("DELETE", "/v1/organizations/:org"));
    app.put("/v1/organizations/:org/quotas", set_quotas)
        .doc(operation("PUT", "/v1/organizations/:org/quotas"));
    app.get("/v1/organizations/:org/members", list_members)
        .doc(operation("GET", "/v1/organizations/:org/members"));
    app.put("/v1/organizations/:org/members/:user", give_member)
        .doc(operation("PUT", "/v1/organizations/:org/members/:user"));
    app.delete("/v1/organizations/:org/members/:user", take_member)
        .doc(operation("DELETE", "/v1/organizations/:org/members/:user"));
    app.get("/v1/organizations/:org/invitations", list_invitations)
        .doc(operation("GET", "/v1/organizations/:org/invitations"));
    app.post("/v1/organizations/:org/invitations", invite)
        .doc(operation("POST", "/v1/organizations/:org/invitations"));
    app.delete(
        "/v1/organizations/:org/invitations/:invitation",
        withdraw_invitation,
    )
    .doc(operation(
        "DELETE",
        "/v1/organizations/:org/invitations/:invitation",
    ));
    app.post("/v1/invitations/look", look_invitation)
        .doc(operation("POST", "/v1/invitations/look"));
    app.post("/v1/invitations/accept", accept_invitation)
        .doc(operation("POST", "/v1/invitations/accept"));
    app.get("/v1/organizations/:org/projects", list_projects)
        .doc(operation("GET", "/v1/organizations/:org/projects"));
    app.post("/v1/organizations/:org/projects", create_project)
        .doc(operation("POST", "/v1/organizations/:org/projects"));
    app.get("/v1/organizations/:org/projects/:project", get_project)
        .doc(operation("GET", "/v1/organizations/:org/projects/:project"));
    app.delete("/v1/organizations/:org/projects/:project", delete_project)
        .doc(operation(
            "DELETE",
            "/v1/organizations/:org/projects/:project",
        ));
    app.get(
        "/v1/organizations/:org/projects/:project/access",
        list_project_access,
    )
    .doc(operation(
        "GET",
        "/v1/organizations/:org/projects/:project/access",
    ));
    app.put(
        "/v1/organizations/:org/projects/:project/access/:user",
        give_project_access,
    )
    .doc(operation(
        "PUT",
        "/v1/organizations/:org/projects/:project/access/:user",
    ));
    app.delete(
        "/v1/organizations/:org/projects/:project/access/:user",
        take_project_access,
    )
    .doc(operation(
        "DELETE",
        "/v1/organizations/:org/projects/:project/access/:user",
    ));
    app.put("/v1/apps/:id/project", put_app)
        .doc(operation("PUT", "/v1/apps/:id/project"));
    app.delete("/v1/apps/:id/project", take_app)
        .doc(operation("DELETE", "/v1/apps/:id/project"));
}
