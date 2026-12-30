//! Organisations: groups of people and of projects, with their own limits.
//!
//! An organisation has **projects**, a project has applications. Its
//! **members** are the people with a role on it, or on one of its projects
//! (the roles themselves are kept with the others, see
//! [`GrantStore`](super::GrantStore)). People join by **invitation**. Its
//! **quotas** bound its applications, projects and members, and the
//! instances one environment may run.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::{Filter, ResourceKind, ResourceStore as _};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::{Stores, check_name, missing, normalize_email};
use crate::db_error;
use crate::models::*;

/// The organisations.
#[derive(Debug, Clone, Copy)]
pub struct OrganizationStore<'a>(pub(super) &'a Stores);

/// What an organisation uses of what it may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    /// Its applications.
    pub apps: i64,
    /// Its projects.
    pub projects: i64,
    /// The people with a role in it.
    pub members: i64,
}

/// Someone to invite.
#[derive(Debug, Clone)]
pub struct NewInvitation {
    /// Where.
    pub organization: OrganizationId,
    /// Who.
    pub email: String,
    /// With which role.
    pub role: Role,
    /// The SHA-256 of the token they will show.
    pub token_hash: String,
    /// Until when.
    pub expires_at: DateTime<Utc>,
    /// Who invites.
    pub by: Option<UserId>,
}

fn full(what: &str, most: i64) -> HostrixError {
    HostrixError::Conflict(format!(
        "this organisation may have {most} {what} at most: its quota is reached"
    ))
}

impl OrganizationStore<'_> {
    /// Makes an organisation, with no limit.
    pub async fn create(
        &self,
        name: &str,
        title: &str,
        by: Option<UserId>,
    ) -> HostrixResult<Organization> {
        check_name("organisation", name)?;
        let mut organization = Organization {
            id: OrganizationId::new(),
            name: name.to_owned(),
            title: check_title(title, name)?,
            max_apps: None,
            max_projects: None,
            max_members: None,
            max_instances: None,
            created_at: self.0.now(),
            created_by: by,
        };
        match organization.insert(self.0.db()).await {
            Ok(_) => Ok(organization),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "an organisation named `{name}` already exists"
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// One organisation.
    pub async fn get(&self, id: OrganizationId) -> HostrixResult<Organization> {
        Organization::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("organisation", id))
    }

    /// One organisation, by its id or its name.
    pub async fn find(&self, key: &str) -> HostrixResult<Organization> {
        if let Ok(id) = key.parse::<OrganizationId>() {
            return self.get(id).await;
        }
        Organization::query()
            .filter(Organization::NAME.eq(key.to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("organisation", key))
    }

    /// Every organisation, by name.
    pub async fn list(&self) -> HostrixResult<Vec<Organization>> {
        Organization::query()
            .order_by(Organization::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Changes its name for people and its limits (its name in addresses
    /// stays). A limit is one or more, and may be under what is used
    /// already: nothing is removed, nothing more is added.
    pub async fn update(&self, mut organization: Organization) -> HostrixResult<Organization> {
        let was = self.get(organization.id).await?;
        organization.name = was.name;
        organization.created_at = was.created_at;
        organization.created_by = was.created_by;
        organization.title = check_title(&organization.title, &organization.name)?;
        for (what, limit) in [
            ("max_apps", organization.max_apps),
            ("max_projects", organization.max_projects),
            ("max_members", organization.max_members),
            ("max_instances", organization.max_instances),
        ] {
            if limit.is_some_and(|l| !(1..=1_000_000).contains(&l)) {
                return Err(HostrixError::invalid(format!(
                    "{what}: from 1 to 1000000, or nothing for no limit"
                )));
            }
        }
        if organization
            .max_instances
            .is_some_and(|most| most > super::MAX_SCALE)
        {
            return Err(HostrixError::invalid(format!(
                "max_instances: {} at most, as for any environment",
                super::MAX_SCALE
            )));
        }
        organization.update(self.0.db()).await.map_err(db_error)?;
        Ok(organization)
    }

    /// Deletes an organisation with its projects, the roles given in it and
    /// its invitations. Refused while it has applications: they are moved
    /// or deleted first. Its name stays, for the last month it has to pay;
    /// its plan ends with that month.
    pub async fn delete(&self, id: OrganizationId) -> HostrixResult<()> {
        let gone = self.get(id).await?;
        let apps = self.apps_of(id).await?.len();
        if apps > 0 {
            return Err(HostrixError::Conflict(format!(
                "this organisation still has {apps} application(s): move or delete them first"
            )));
        }
        let theirs = Filter {
            organization: Some(id),
            ..Filter::default()
        };
        let resources = self.0.resources().list(&theirs).await?;
        let mut left = resources.iter();
        if left.any(|r| r.kind() != ResourceKind::ResourceQuota) {
            return Err(HostrixError::Conflict(
                "this organisation still has resources of the cloud: delete them first".into(),
            ));
        }
        let projects = self.projects(id).await?;
        let gone = GoneOrganization {
            id,
            name: gone.name,
            created_at: gone.created_at,
            gone_at: self.0.now(),
        };
        self.0
            .database()
            .transaction(|tx| {
                let projects = projects.clone();
                let mut gone = gone.clone();
                Box::pin(async move {
                    for project in projects {
                        forget_with(tx, project.id).await?;
                    }
                    GrantRecord::delete_many()
                        .filter(GrantRecord::SCOPE.eq(scope::ORGANIZATION.to_owned()))
                        .filter(GrantRecord::TARGET.eq(id.to_string()))
                        .execute(tx)
                        .await?;
                    StatusPage::delete_many()
                        .filter(StatusPage::ORGANIZATION.eq(id))
                        .execute(tx)
                        .await?;
                    RecommendationRecord::delete_many()
                        .filter(RecommendationRecord::ORGANIZATION.eq(id))
                        .execute(tx)
                        .await?;
                    Project::delete_many()
                        .filter(Project::ORGANIZATION.eq(id))
                        .execute(tx)
                        .await?;
                    Invitation::delete_many()
                        .filter(Invitation::ORGANIZATION.eq(id))
                        .execute(tx)
                        .await?;
                    ResourceRecord::delete_many()
                        .filter(ResourceRecord::ORGANIZATION.eq(id))
                        .execute(tx)
                        .await?;
                    super::billing::end(tx, id, gone.gone_at).await?;
                    gone.insert(tx).await?;
                    Organization::delete_by_key(tx, id).await?;
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    // ----- projects -------------------------------------------------------------

    /// The projects of an organisation, by name.
    pub async fn projects(&self, organization: OrganizationId) -> HostrixResult<Vec<Project>> {
        Project::query()
            .filter(Project::ORGANIZATION.eq(organization))
            .order_by(Project::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// One project.
    pub async fn project(&self, id: ProjectId) -> HostrixResult<Project> {
        Project::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("project", id))
    }

    /// One project of an organisation, by its id or its name.
    pub async fn project_of(
        &self,
        organization: OrganizationId,
        key: &str,
    ) -> HostrixResult<Project> {
        let found = match key.parse::<ProjectId>() {
            Ok(id) => Project::find(self.0.db(), id).await.map_err(db_error)?,
            Err(_) => Project::query()
                .filter(Project::ORGANIZATION.eq(organization))
                .filter(Project::NAME.eq(key.to_owned()))
                .first(self.0.db())
                .await
                .map_err(db_error)?,
        };
        found
            .filter(|project| project.organization == organization)
            .ok_or_else(|| missing("project", key))
    }

    /// Makes a project in an organisation, if its quota lets it.
    pub async fn create_project(
        &self,
        organization: OrganizationId,
        name: &str,
        by: Option<UserId>,
    ) -> HostrixResult<Project> {
        check_name("project", name)?;
        let within = self.get(organization).await?;
        if let Some(most) = within.max_projects
            && self.usage(organization).await?.projects >= most
        {
            return Err(full("projects", most));
        }
        let mut project = Project {
            id: ProjectId::new(),
            organization,
            name: name.to_owned(),
            created_at: self.0.now(),
            created_by: by,
        };
        match project.insert(self.0.db()).await {
            Ok(_) => Ok(project),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "`{}` already has a project named `{name}`",
                within.name
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// Deletes a project and the roles given on it. Refused while it has
    /// applications.
    pub async fn delete_project(&self, id: ProjectId) -> HostrixResult<()> {
        self.project(id).await?;
        let apps = self.apps_of_project(id).await?.len();
        if apps > 0 {
            return Err(HostrixError::Conflict(format!(
                "this project still has {apps} application(s): move or delete them first"
            )));
        }
        self.0
            .database()
            .transaction(|tx| {
                Box::pin(async move {
                    forget_with(tx, id).await?;
                    Project::delete_by_key(tx, id).await?;
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// The status pages of `organization`, by name.
    pub async fn status_pages(
        &self,
        organization: OrganizationId,
    ) -> HostrixResult<Vec<StatusPage>> {
        StatusPage::query()
            .filter(StatusPage::ORGANIZATION.eq(organization))
            .order_by(StatusPage::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The status page `name`.
    pub async fn status_page(&self, name: &str) -> HostrixResult<Option<StatusPage>> {
        StatusPage::find(self.0.db(), name.to_owned())
            .await
            .map_err(db_error)
    }

    /// Writes a status page, in place of the one its organisation had by this
    /// name; whether there was one. The name of another organisation is taken.
    pub async fn set_status_page(&self, mut page: StatusPage) -> HostrixResult<bool> {
        check_name("page", &page.name)?;
        page.title = check_title(&page.title, &page.name)?;
        page.updated_at = self.0.now();
        let done = match self.status_page(&page.name).await? {
            Some(there) if there.organization != page.organization => {
                return Err(HostrixError::Conflict(format!(
                    "the name {} is taken: choose another",
                    page.name
                )));
            }
            Some(_) => page.update(self.0.db()).await.map(|_| true),
            None => page.insert(self.0.db()).await.map(|_| false),
        };
        done.map_err(db_error)
    }

    /// Forgets the status page `name`.
    pub async fn forget_status_page(&self, name: &str) -> HostrixResult<()> {
        StatusPage::delete_by_key(self.0.db(), name.to_owned())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// The plain variables that `project` gives to all its applications.
    pub async fn variables(&self, project: ProjectId) -> HostrixResult<ProjectVariables> {
        let found = ProjectVariables::find(self.0.db(), project)
            .await
            .map_err(db_error)?;
        Ok(found.unwrap_or_else(|| ProjectVariables {
            project,
            env: "{}".to_owned(),
            updated_at: chrono::DateTime::UNIX_EPOCH,
        }))
    }

    /// Replaces them.
    pub async fn set_variables(
        &self,
        project: ProjectId,
        env: &std::collections::BTreeMap<String, String>,
    ) -> HostrixResult<ProjectVariables> {
        self.project(project).await?;
        let mut variables = ProjectVariables {
            project,
            env: serde_json::to_string(env).map_err(|e| HostrixError::other(e.to_string()))?,
            updated_at: self.0.now(),
        };
        let there = ProjectVariables::find(self.0.db(), project)
            .await
            .map_err(db_error)?;
        if there.is_some() {
            variables.update(self.0.db()).await.map_err(db_error)?;
        } else {
            variables.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(variables)
    }

    /// Every project, of every organisation.
    pub async fn all_projects(&self) -> HostrixResult<Vec<Project>> {
        Project::query().all(self.0.db()).await.map_err(db_error)
    }

    // ----- applications ---------------------------------------------------------

    /// Where `app` is, if it is in a project.
    pub async fn home_of(&self, app: AppId) -> HostrixResult<Option<AppProject>> {
        AppProject::query()
            .filter(AppProject::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Where every application that is in a project is.
    pub async fn homes(&self) -> HostrixResult<Vec<AppProject>> {
        AppProject::query().all(self.0.db()).await.map_err(db_error)
    }

    /// The applications of an organisation, with their projects.
    pub async fn apps_of(&self, organization: OrganizationId) -> HostrixResult<Vec<AppProject>> {
        AppProject::query()
            .filter(AppProject::ORGANIZATION.eq(organization))
            .order_by(AppProject::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The applications of a project.
    pub async fn apps_of_project(&self, project: ProjectId) -> HostrixResult<Vec<AppProject>> {
        AppProject::query()
            .filter(AppProject::PROJECT.eq(project))
            .order_by(AppProject::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Puts `app` in `project`, or, with none, back in the installation
    /// alone. Coming into an organisation counts against its quota; moving
    /// between two of its projects does not.
    pub async fn put(
        &self,
        app: AppId,
        project: Option<ProjectId>,
    ) -> HostrixResult<Option<AppProject>> {
        self.0.apps().get(app).await?;
        let was = self.home_of(app).await?;
        let Some(project) = project else {
            if let Some(was) = was {
                AppProject::delete_by_key(self.0.db(), was.id)
                    .await
                    .map_err(db_error)?;
            }
            return Ok(None);
        };
        let project = self.project(project).await?;
        let arriving = was
            .as_ref()
            .is_none_or(|w| w.organization != project.organization);
        let organization = self.get(project.organization).await?;
        if arriving
            && let Some(most) = organization.max_apps
            && self.usage(organization.id).await?.apps >= most
        {
            return Err(full("applications", most));
        }
        let mut home = AppProject {
            id: was.as_ref().map_or(0, |w| w.id),
            app,
            project: project.id,
            organization: project.organization,
            since: self.0.now(),
        };
        if was.is_some() {
            home.update(self.0.db()).await.map_err(db_error)?;
        } else {
            home.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(Some(home))
    }

    // ----- members --------------------------------------------------------------

    /// The roles given on the organisation itself, the oldest first.
    pub async fn members(&self, organization: OrganizationId) -> HostrixResult<Vec<GrantRecord>> {
        self.0
            .grants()
            .on(scope::ORGANIZATION, &organization.to_string())
            .await
    }

    /// The roles given on a project itself, the oldest first.
    pub async fn project_members(&self, project: ProjectId) -> HostrixResult<Vec<GrantRecord>> {
        self.0
            .grants()
            .on(scope::PROJECT, &project.to_string())
            .await
    }

    /// Everyone with a role on the organisation or on one of its projects.
    pub async fn people(&self, organization: OrganizationId) -> HostrixResult<BTreeSet<UserId>> {
        let mut people: BTreeSet<UserId> = self
            .members(organization)
            .await?
            .into_iter()
            .map(|g| g.user)
            .collect();
        for project in self.projects(organization).await? {
            people.extend(
                self.project_members(project.id)
                    .await?
                    .into_iter()
                    .map(|g| g.user),
            );
        }
        Ok(people)
    }

    /// Refuses when `user` would be one person too many in `organization`.
    async fn room_for(&self, organization: OrganizationId, user: UserId) -> HostrixResult<()> {
        let Some(most) = self.get(organization).await?.max_members else {
            return Ok(());
        };
        let people = self.people(organization).await?;
        if !people.contains(&user) && i64::try_from(people.len()).unwrap_or(i64::MAX) >= most {
            return Err(full("members", most));
        }
        Ok(())
    }

    /// Refuses when one more person would be too many in `organization`.
    pub async fn check_room(&self, organization: OrganizationId) -> HostrixResult<()> {
        let most = self.get(organization).await?.max_members;
        match most {
            Some(most) if self.usage(organization).await?.members >= most => {
                Err(full("members", most))
            }
            _ => Ok(()),
        }
    }

    /// Gives `user` the `role` on the organisation: they are a member. It
    /// replaces the role they had on it.
    pub async fn give(
        &self,
        organization: OrganizationId,
        user: UserId,
        role: Role,
        by: Option<UserId>,
    ) -> HostrixResult<GrantRecord> {
        self.room_for(organization, user).await?;
        self.0
            .grants()
            .give_on(
                user,
                role,
                scope::ORGANIZATION,
                organization.to_string(),
                by,
            )
            .await
    }

    /// Takes back the role of `user` on the organisation; what it was.
    pub async fn take(
        &self,
        organization: OrganizationId,
        user: UserId,
    ) -> HostrixResult<Option<GrantRecord>> {
        self.get(organization).await?;
        self.0
            .grants()
            .take_on(user, scope::ORGANIZATION, &organization.to_string())
            .await
    }

    /// Takes `user` out of the organisation: their role on it, on its
    /// projects, and on its applications and their environments. Returns
    /// how many roles that was.
    pub async fn remove(&self, organization: OrganizationId, user: UserId) -> HostrixResult<u64> {
        self.get(organization).await?;
        let projects: BTreeSet<String> = self
            .projects(organization)
            .await?
            .into_iter()
            .map(|p| p.id.to_string())
            .collect();
        let apps: BTreeSet<AppId> = self
            .apps_of(organization)
            .await?
            .into_iter()
            .map(|home| home.app)
            .collect();
        let mut removed = 0;
        for grant in self.0.grants().of_user(user).await? {
            let theirs = match grant.scope.as_str() {
                scope::ORGANIZATION => grant.target == organization.to_string(),
                scope::PROJECT => projects.contains(&grant.target),
                _ => grant.app.is_some_and(|app| apps.contains(&app)),
            };
            if theirs {
                GrantRecord::delete_by_key(self.0.db(), grant.id)
                    .await
                    .map_err(db_error)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Gives `user` the `role` on a project. It replaces the role they had
    /// on it.
    pub async fn give_on_project(
        &self,
        project: ProjectId,
        user: UserId,
        role: Role,
        by: Option<UserId>,
    ) -> HostrixResult<GrantRecord> {
        let within = self.project(project).await?;
        self.room_for(within.organization, user).await?;
        self.0
            .grants()
            .give_on(user, role, scope::PROJECT, project.to_string(), by)
            .await
    }

    /// Takes back the role of `user` on a project; what it was.
    pub async fn take_on_project(
        &self,
        project: ProjectId,
        user: UserId,
    ) -> HostrixResult<Option<GrantRecord>> {
        self.project(project).await?;
        self.0
            .grants()
            .take_on(user, scope::PROJECT, &project.to_string())
            .await
    }

    /// What the organisation uses of its quotas.
    pub async fn usage(&self, organization: OrganizationId) -> HostrixResult<Usage> {
        let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        Ok(Usage {
            apps: count(self.apps_of(organization).await?.len()),
            projects: count(self.projects(organization).await?.len()),
            members: count(self.people(organization).await?.len()),
        })
    }

    // ----- invitations ----------------------------------------------------------

    /// Invites someone. An invitation of the same address to the same
    /// organisation, not accepted yet, is replaced: its token works no more.
    pub async fn invite(&self, new: NewInvitation) -> HostrixResult<Invitation> {
        self.get(new.organization).await?;
        let email = normalize_email(&new.email)?;
        Invitation::delete_many()
            .filter(Invitation::ORGANIZATION.eq(new.organization))
            .filter(Invitation::EMAIL.eq(email.clone()))
            .filter(Invitation::ACCEPTED_AT.is_null())
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        let mut invitation = Invitation {
            id: 0,
            organization: new.organization,
            email,
            role: new.role,
            token_hash: new.token_hash,
            created_at: self.0.now(),
            created_by: new.by,
            expires_at: new.expires_at,
            accepted_at: None,
            accepted_by: None,
        };
        invitation.insert(self.0.db()).await.map_err(db_error)?;
        Ok(invitation)
    }

    /// The invitations of an organisation still waiting, the oldest first.
    pub async fn invitations(
        &self,
        organization: OrganizationId,
    ) -> HostrixResult<Vec<Invitation>> {
        let now = self.0.now();
        let all = Invitation::query()
            .filter(Invitation::ORGANIZATION.eq(organization))
            .order_by(Invitation::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(all
            .into_iter()
            .filter(|i| i.accepted_at.is_none() && i.expires_at > now)
            .collect())
    }

    /// The invitation made with the token of this hash, if it still waits.
    pub async fn invitation(&self, token_hash: &str) -> HostrixResult<Option<Invitation>> {
        let now = self.0.now();
        let found = Invitation::query()
            .filter(Invitation::TOKEN_HASH.eq(token_hash.to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.filter(|i| i.accepted_at.is_none() && i.expires_at > now))
    }

    /// Withdraws an invitation of `organization` still waiting.
    pub async fn withdraw(
        &self,
        organization: OrganizationId,
        id: i64,
    ) -> HostrixResult<Invitation> {
        let waiting = self.invitations(organization).await?;
        let invitation = waiting
            .into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| missing("invitation", id))?;
        Invitation::delete_by_key(self.0.db(), id)
            .await
            .map_err(db_error)?;
        Ok(invitation)
    }

    /// `user` accepts `invitation`: they get its role on the organisation
    /// (unless they hold one on it already, which is kept), and it is used.
    pub async fn accept(
        &self,
        invitation: &Invitation,
        user: UserId,
    ) -> HostrixResult<GrantRecord> {
        let Some(mut waiting) = self.invitation(&invitation.token_hash).await? else {
            return Err(missing("invitation", invitation.id));
        };
        let had = self
            .members(waiting.organization)
            .await?
            .into_iter()
            .find(|g| g.user == user);
        let grant = match had {
            Some(grant) => grant,
            None => {
                self.give(waiting.organization, user, waiting.role, waiting.created_by)
                    .await?
            }
        };
        waiting.accepted_at = Some(self.0.now());
        waiting.accepted_by = Some(user);
        waiting.update(self.0.db()).await.map_err(db_error)?;
        Ok(grant)
    }

    /// Forgets the invitations expired or accepted before `before`; how many.
    pub async fn purge_invitations(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        let expired = Invitation::delete_many()
            .filter(Invitation::EXPIRES_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        let accepted = Invitation::delete_many()
            .filter(Invitation::ACCEPTED_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(expired + accepted)
    }
}

/// Forgets with `project` the roles given on it, and what it gives to its
/// applications: its variables, its secrets.
async fn forget_with(
    tx: &nuage::EmbeddedTransaction,
    project: ProjectId,
) -> memoire_orm::Result<()> {
    GrantRecord::delete_many()
        .filter(GrantRecord::SCOPE.eq(scope::PROJECT.to_owned()))
        .filter(GrantRecord::TARGET.eq(project.to_string()))
        .execute(tx)
        .await?;
    ProjectVariables::delete_by_key(tx, project).await?;
    super::forget_secrets(tx, project.vault()).await
}

fn check_title(title: &str, name: &str) -> HostrixResult<String> {
    let title = title.trim();
    if title.is_empty() {
        return Ok(name.to_owned());
    }
    if title.chars().count() > 80 || title.chars().any(char::is_control) {
        return Err(HostrixError::invalid(
            "the name of an organisation: 80 characters at most, on one line",
        ));
    }
    Ok(title.to_owned())
}
