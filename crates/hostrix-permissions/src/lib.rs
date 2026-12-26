//! # HOSTRIX permissions
//!
//! A [`Permission`] is an action on a kind of resource (`deploy` is *run* on
//! *deployments*). A [`Role`] is a set of permissions; the roles are not one
//! above the other:
//!
//! | Role | May |
//! |---|---|
//! | **Guest** | nothing by itself: only what roles given on applications allow |
//! | **Viewer** | see the applications, their deployments, logs and metrics |
//! | **Billing** | see the applications and what they use, not their logs |
//! | **Developer** | what a viewer does, and create, change and deploy applications, manage domains and secrets, make API tokens |
//! | **Operator** | what a viewer does, and deploy, restart and roll back, manage domains, the nodes, the alerts and the repairs, stop a plugin; neither secrets nor settings of applications, nor letting a plugin run |
//! | **Security** | what a viewer does, and read the audit log, see the users and lock one out, replace secrets |
//! | **Admin** | everything but naming owners |
//! | **Owner** | everything: the installation is theirs |
//!
//! A user has one role on the whole installation, and may be given another
//! on one thing only ([`Scope`]): an organisation, a project, an application
//! or one environment. What is asked is asked somewhere ([`Place`]): it is
//! allowed when the role of the installation has the permission, or a role
//! given on something that holds the place does ([`Access`]).
//!
//! ```
//! use hostrix_contracts::prelude::*;
//! use hostrix_permissions::{Access, Grant, Permission, Place, Role, Scope};
//!
//! let (shop, blog) = (AppId::new(), AppId::new());
//! let ana = Access::new(
//!     Role::Guest,
//!     vec![Grant { role: Role::Developer, scope: Scope::App(shop) }],
//! );
//! assert!(ana.allows(Permission::Deploy, &Place::app(shop)));
//! assert!(!ana.allows(Permission::Deploy, &Place::app(blog)));
//! assert!(!ana.sees(&Place::app(blog)));
//! ```
//!
//! One request may be allowed less than whoever makes it: its API token is
//! limited, or a rule of access asks for more than it brings. That is a
//! [`Barrier`], and nothing adds up over it.

use hostrix_contracts::prelude::*;
pub use hostrix_database::models::Role;
use std::collections::HashMap;

use hostrix_database::models::{AppProject, GrantRecord, Project, scope};
use serde::{Deserialize, Serialize};

/// A kind of thing a permission is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    /// The applications, their environments and settings.
    Apps,
    /// What the applications write.
    Logs,
    /// What the server and the applications use.
    Metrics,
    /// Deployments, restarts, rollbacks, scaling.
    Deployments,
    /// The domains of the applications.
    Domains,
    /// The secrets of the applications.
    Secrets,
    /// One's own API tokens.
    Tokens,
    /// Who was given a role on what.
    Access,
    /// The users.
    Users,
    /// The owners.
    Owners,
    /// The audit log.
    Audit,
    /// The server itself: its nodes, its alerts, its repairs.
    Server,
    /// The plugins: which code of others runs here, and what it may do.
    Plugins,
    /// The organisations: which exist, and what each may have.
    Organizations,
}

/// What is done to a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Reading.
    View,
    /// Creating and changing.
    Manage,
    /// Starting something that runs.
    Run,
    /// Deleting.
    Delete,
    /// Shutting out.
    Lock,
}

/// Where a permission can be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// Only through the role of the installation.
    Installation,
    /// Through a role given on one thing too, for that thing.
    Scoped,
    /// Through any role held, wherever: it is about oneself.
    Personal,
}

/// Something a user may be allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// See the applications, their deployments, environments and domains.
    ViewApps,
    /// Read the logs of the applications.
    ViewLogs,
    /// See what the server and the applications use.
    ViewMetrics,
    /// Create and change applications.
    ManageApps,
    /// Deploy, restart, scale and roll back.
    Deploy,
    /// Add and remove domains.
    ManageDomains,
    /// Set and remove the secrets of applications (never read them back).
    ManageSecrets,
    /// Make and revoke one's own API tokens.
    ManageOwnTokens,
    /// Delete applications, environments and volumes.
    DeleteApps,
    /// Give and take back roles on an application or an environment.
    ManageAccess,
    /// See the users.
    ViewUsers,
    /// Create, change and disable users who are not owners.
    ManageUsers,
    /// Lock a user who is not an owner out, ending their sessions.
    LockUsers,
    /// Read the audit log.
    ViewAudit,
    /// Run the server: its nodes, its alerts, the repairs that delete.
    /// Stopping a plugin takes no more than this.
    ManageSettings,
    /// Let the code of others run on the server: install, enable, remove and
    /// revoke plugins. Apart from [`ManageSettings`](Self::ManageSettings):
    /// whoever keeps the server running may stop a plugin, not start one.
    ManagePlugins,
    /// Make and remove organisations, and set what each may have.
    ManageOrganizations,
    /// Name, change and remove owners.
    ManageOwners,
}

impl Permission {
    /// Every permission.
    pub const ALL: [Permission; 18] = [
        Permission::ViewApps,
        Permission::ViewLogs,
        Permission::ViewMetrics,
        Permission::ManageApps,
        Permission::Deploy,
        Permission::ManageDomains,
        Permission::ManageSecrets,
        Permission::ManageOwnTokens,
        Permission::DeleteApps,
        Permission::ManageAccess,
        Permission::ViewUsers,
        Permission::ManageUsers,
        Permission::LockUsers,
        Permission::ViewAudit,
        Permission::ManageSettings,
        Permission::ManagePlugins,
        Permission::ManageOrganizations,
        Permission::ManageOwners,
    ];

    /// Its name, as the API writes it.
    pub const fn name(self) -> &'static str {
        match self {
            Permission::ViewApps => "view_apps",
            Permission::ViewLogs => "view_logs",
            Permission::ViewMetrics => "view_metrics",
            Permission::ManageApps => "manage_apps",
            Permission::Deploy => "deploy",
            Permission::ManageDomains => "manage_domains",
            Permission::ManageSecrets => "manage_secrets",
            Permission::ManageOwnTokens => "manage_own_tokens",
            Permission::DeleteApps => "delete_apps",
            Permission::ManageAccess => "manage_access",
            Permission::ViewUsers => "view_users",
            Permission::ManageUsers => "manage_users",
            Permission::LockUsers => "lock_users",
            Permission::ViewAudit => "view_audit",
            Permission::ManageSettings => "manage_settings",
            Permission::ManagePlugins => "manage_plugins",
            Permission::ManageOrganizations => "manage_organizations",
            Permission::ManageOwners => "manage_owners",
        }
    }

    /// What it is about.
    pub const fn resource(self) -> Resource {
        match self {
            Permission::ViewApps | Permission::ManageApps | Permission::DeleteApps => {
                Resource::Apps
            }
            Permission::ViewLogs => Resource::Logs,
            Permission::ViewMetrics => Resource::Metrics,
            Permission::Deploy => Resource::Deployments,
            Permission::ManageDomains => Resource::Domains,
            Permission::ManageSecrets => Resource::Secrets,
            Permission::ManageOwnTokens => Resource::Tokens,
            Permission::ManageAccess => Resource::Access,
            Permission::ViewUsers | Permission::ManageUsers | Permission::LockUsers => {
                Resource::Users
            }
            Permission::ViewAudit => Resource::Audit,
            Permission::ManageSettings => Resource::Server,
            Permission::ManagePlugins => Resource::Plugins,
            Permission::ManageOrganizations => Resource::Organizations,
            Permission::ManageOwners => Resource::Owners,
        }
    }

    /// What it does to it.
    pub const fn action(self) -> Action {
        match self {
            Permission::ViewApps
            | Permission::ViewLogs
            | Permission::ViewMetrics
            | Permission::ViewUsers
            | Permission::ViewAudit => Action::View,
            Permission::ManageApps
            | Permission::ManageDomains
            | Permission::ManageSecrets
            | Permission::ManageOwnTokens
            | Permission::ManageAccess
            | Permission::ManageUsers
            | Permission::ManageSettings
            | Permission::ManagePlugins
            | Permission::ManageOrganizations
            | Permission::ManageOwners => Action::Manage,
            Permission::Deploy => Action::Run,
            Permission::DeleteApps => Action::Delete,
            Permission::LockUsers => Action::Lock,
        }
    }

    /// Where it can be held.
    pub const fn reach(self) -> Reach {
        match self {
            Permission::ViewApps
            | Permission::ViewLogs
            | Permission::ViewMetrics
            | Permission::ManageApps
            | Permission::Deploy
            | Permission::ManageDomains
            | Permission::ManageSecrets
            | Permission::DeleteApps
            | Permission::ManageAccess
            | Permission::ViewAudit => Reach::Scoped,
            Permission::ManageOwnTokens => Reach::Personal,
            Permission::ViewUsers
            | Permission::ManageUsers
            | Permission::LockUsers
            | Permission::ManageSettings
            | Permission::ManagePlugins
            | Permission::ManageOrganizations
            | Permission::ManageOwners => Reach::Installation,
        }
    }

    /// The roles that have it.
    pub fn roles(self) -> Vec<Role> {
        ROLES.into_iter().filter(|r| allows(*r, self)).collect()
    }
}

/// Every role, from the one that may do the least.
pub const ROLES: [Role; 8] = [
    Role::Guest,
    Role::Viewer,
    Role::Billing,
    Role::Developer,
    Role::Operator,
    Role::Security,
    Role::Admin,
    Role::Owner,
];

/// Every permission of a role.
pub const fn granted(role: Role) -> &'static [Permission] {
    use Permission::*;
    match role {
        Role::Guest => &[],
        Role::Viewer => &[ViewApps, ViewLogs, ViewMetrics],
        Role::Billing => &[ViewApps, ViewMetrics],
        Role::Developer => &[
            ViewApps,
            ViewLogs,
            ViewMetrics,
            ManageApps,
            Deploy,
            ManageDomains,
            ManageSecrets,
            ManageOwnTokens,
        ],
        Role::Operator => &[
            ViewApps,
            ViewLogs,
            ViewMetrics,
            Deploy,
            ManageDomains,
            ManageOwnTokens,
            ManageSettings,
        ],
        Role::Security => &[
            ViewApps,
            ViewLogs,
            ViewMetrics,
            ManageSecrets,
            ManageOwnTokens,
            ViewUsers,
            LockUsers,
            ViewAudit,
        ],
        Role::Admin => &[
            ViewApps,
            ViewLogs,
            ViewMetrics,
            ManageApps,
            Deploy,
            ManageDomains,
            ManageSecrets,
            ManageOwnTokens,
            DeleteApps,
            ManageAccess,
            ViewUsers,
            ManageUsers,
            LockUsers,
            ViewAudit,
            ManageSettings,
            ManagePlugins,
            ManageOrganizations,
        ],
        Role::Owner => &Permission::ALL,
    }
}

/// Whether `role` may do what `permission` covers.
pub fn allows(role: Role, permission: Permission) -> bool {
    granted(role).contains(&permission)
}

/// Every permission of a role.
pub fn permissions_of(role: Role) -> Vec<Permission> {
    granted(role).to_vec()
}

/// The name of a role, as the API writes it.
pub const fn role_name(role: Role) -> &'static str {
    match role {
        Role::Guest => "guest",
        Role::Viewer => "viewer",
        Role::Billing => "billing",
        Role::Developer => "developer",
        Role::Operator => "operator",
        Role::Security => "security",
        Role::Admin => "admin",
        Role::Owner => "owner",
    }
}

/// `developer, operator, admin, owner`.
fn names(roles: &[Role]) -> String {
    let names: Vec<&str> = roles.iter().map(|r| role_name(*r)).collect();
    names.join(", ")
}

/// `Ok` when `role` may do what `permission` covers on the whole
/// installation, otherwise a `PermissionDenied` error that says which roles
/// may.
pub fn check(role: Role, permission: Permission) -> HostrixResult<()> {
    if allows(role, permission) {
        Ok(())
    } else {
        Err(HostrixError::Permission(format!(
            "this needs the {} permission, which the {} role does not have (these do: {})",
            permission.name(),
            role_name(role),
            names(&permission.roles())
        )))
    }
}

/// Whether `actor` may change a user who has the role `target` so that they
/// have the role `to` (the same role for other changes, such as disabling).
/// Owners are changed only by owners; nobody gives, or changes, a role that
/// may do something they may not.
pub fn check_user_change(actor: Role, target: Role, to: Role) -> HostrixResult<()> {
    if target == Role::Owner || to == Role::Owner {
        return check(actor, Permission::ManageOwners);
    }
    check(actor, Permission::ManageUsers)?;
    for role in [target, to] {
        if let Some(beyond) = granted(role).iter().find(|p| !allows(actor, **p)) {
            return Err(HostrixError::Permission(format!(
                "a {} cannot give or change the {} role: it has the {} permission, which they \
                 do not have",
                role_name(actor),
                role_name(role),
                beyond.name()
            )));
        }
    }
    Ok(())
}

/// Whether `actor` may lock out a user who has the role `target`. Owners are
/// locked out only by owners.
pub fn check_lock(actor: Role, target: Role) -> HostrixResult<()> {
    if target == Role::Owner {
        return check(actor, Permission::ManageOwners);
    }
    check(actor, Permission::LockUsers)
}

/// What a role is given on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// An organisation, and everything in it.
    Organization(OrganizationId),
    /// A project, and its applications.
    Project(ProjectId),
    /// An application, and its environments.
    App(AppId),
    /// One environment of an application.
    Environment {
        /// Its application.
        app: AppId,
        /// The environment.
        environment: EnvironmentId,
    },
}

impl Scope {
    /// Whether `place` is this, or in it: a role given here counts there.
    pub fn holds(self, place: &Place) -> bool {
        match self {
            Scope::Organization(organization) => place.organization == Some(organization),
            Scope::Project(project) => place.project == Some(project),
            Scope::App(app) => place.app == Some(app),
            Scope::Environment { environment, .. } => place.environment == Some(environment),
        }
    }

    /// The place it is.
    pub fn place(self) -> Place {
        match self {
            Scope::Organization(organization) => Place {
                organization: Some(organization),
                ..Place::INSTALLATION
            },
            Scope::Project(project) => Place {
                project: Some(project),
                ..Place::INSTALLATION
            },
            Scope::App(app) => Place::app(app),
            Scope::Environment { app, environment } => Place::environment(app, environment),
        }
    }

    /// The scope a record of the database describes; `None` when it is not
    /// understood (nothing is given then).
    pub fn of(record: &GrantRecord) -> Option<Scope> {
        Scope::read(&record.scope, &record.target, record.app)
    }

    /// The scope of this `kind` whose identifier is `target`, in `app` for an
    /// environment.
    pub fn read(kind: &str, target: &str, app: Option<AppId>) -> Option<Scope> {
        match kind {
            scope::ORGANIZATION => target.parse().ok().map(Scope::Organization),
            scope::PROJECT => target.parse().ok().map(Scope::Project),
            scope::APP => target.parse().ok().map(Scope::App),
            scope::ENVIRONMENT => Some(Scope::Environment {
                app: app?,
                environment: target.parse().ok()?,
            }),
            _ => None,
        }
    }

    /// What the database writes of it: its kind, its identifier, and the
    /// application it is or belongs to.
    pub fn written(self) -> (&'static str, String, Option<AppId>) {
        match self {
            Scope::Organization(id) => (scope::ORGANIZATION, id.to_string(), None),
            Scope::Project(id) => (scope::PROJECT, id.to_string(), None),
            Scope::App(id) => (scope::APP, id.to_string(), Some(id)),
            Scope::Environment { app, environment } => {
                (scope::ENVIRONMENT, environment.to_string(), Some(app))
            }
        }
    }
}

/// Where something is asked: the thing concerned, and everything that holds
/// it. All empty, it is the installation itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Place {
    /// Its organisation.
    pub organization: Option<OrganizationId>,
    /// Its project.
    pub project: Option<ProjectId>,
    /// Its application.
    pub app: Option<AppId>,
    /// Its environment.
    pub environment: Option<EnvironmentId>,
}

impl Place {
    /// The whole installation: only its role counts there.
    pub const INSTALLATION: Place = Place {
        organization: None,
        project: None,
        app: None,
        environment: None,
    };

    /// An organisation.
    pub const fn organization(organization: OrganizationId) -> Place {
        Place {
            organization: Some(organization),
            project: None,
            app: None,
            environment: None,
        }
    }

    /// A project of an organisation.
    pub const fn project(organization: OrganizationId, project: ProjectId) -> Place {
        Place {
            organization: Some(organization),
            project: Some(project),
            app: None,
            environment: None,
        }
    }

    /// An application.
    pub const fn app(app: AppId) -> Place {
        Place {
            organization: None,
            project: None,
            app: Some(app),
            environment: None,
        }
    }

    /// An environment of an application.
    pub const fn environment(app: AppId, environment: EnvironmentId) -> Place {
        Place {
            organization: None,
            project: None,
            app: Some(app),
            environment: Some(environment),
        }
    }

    /// The same place, in this project of this organisation.
    pub const fn within(
        mut self,
        organization: Option<OrganizationId>,
        project: Option<ProjectId>,
    ) -> Place {
        self.organization = organization;
        self.project = project;
        self
    }

    /// What it is, for a refusal.
    const fn what(&self) -> &'static str {
        if self.environment.is_some() {
            "environment"
        } else if self.app.is_some() {
            "application"
        } else if self.project.is_some() {
            "project"
        } else if self.organization.is_some() {
            "organisation"
        } else {
            "installation"
        }
    }
}

/// A role given on one thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    /// The role.
    pub role: Role,
    /// On what.
    pub scope: Scope,
}

/// Where things are: the project of each application that has one, and the
/// organisation of each project. With it, a role given on an organisation
/// or a project counts on their applications.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Homes {
    apps: HashMap<AppId, ProjectId>,
    projects: HashMap<ProjectId, OrganizationId>,
}

impl Homes {
    /// What the database says of where things are.
    pub fn of(apps: &[AppProject], projects: &[Project]) -> Homes {
        Homes {
            apps: apps.iter().map(|home| (home.app, home.project)).collect(),
            projects: projects.iter().map(|p| (p.id, p.organization)).collect(),
        }
    }

    /// With `project` in `organization`.
    #[must_use]
    pub fn project(mut self, project: ProjectId, organization: OrganizationId) -> Homes {
        self.projects.insert(project, organization);
        self
    }

    /// With `app` in `project`.
    #[must_use]
    pub fn app(mut self, app: AppId, project: ProjectId) -> Homes {
        self.apps.insert(app, project);
        self
    }

    /// `place`, with the project and the organisation that hold it.
    pub fn locate(&self, place: &Place) -> Place {
        let mut place = *place;
        if place.project.is_none()
            && let Some(app) = place.app
        {
            place.project = self.apps.get(&app).copied();
        }
        if place.organization.is_none()
            && let Some(project) = place.project
        {
            place.organization = self.projects.get(&project).copied();
        }
        place
    }
}

/// Where a [`Barrier`] stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaches {
    /// Everywhere.
    Everywhere,
    /// On this alone, and what is in it.
    Within(Scope),
    /// On everything but this: the installation too.
    Beyond(Scope),
}

/// What one request may not do, whatever the roles of whoever makes it: the
/// limits of its API token, or a rule of access it does not meet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Barrier {
    /// What it refuses.
    pub permissions: Vec<Permission>,
    /// Where.
    pub on: Reaches,
    /// Why, for whoever is refused.
    pub why: String,
}

impl Barrier {
    /// Whether it refuses everything, everywhere.
    pub fn is_total(&self) -> bool {
        self.on == Reaches::Everywhere
            && Permission::ALL.iter().all(|p| self.permissions.contains(p))
    }

    /// Whether it refuses `permission` at `place`, already located.
    fn refuses(&self, permission: Permission, place: &Place) -> bool {
        self.permissions.contains(&permission)
            && match self.on {
                Reaches::Everywhere => true,
                Reaches::Within(scope) => scope.holds(place),
                Reaches::Beyond(scope) => !scope.holds(place),
            }
    }
}

/// Everything a user may do: their role on the installation, and the roles
/// they were given on one thing; less what stands in the way of the request
/// they make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    role: Role,
    grants: Vec<Grant>,
    homes: Homes,
    barriers: Vec<Barrier>,
}

impl Access {
    /// The access of a user with `role` and these `grants`.
    pub fn new(role: Role, grants: Vec<Grant>) -> Access {
        Access {
            role,
            grants,
            homes: Homes::default(),
            barriers: Vec::new(),
        }
    }

    /// The access of a user with `role` and what the database says they
    /// were given. A record not understood gives nothing.
    pub fn of(role: Role, records: &[GrantRecord]) -> Access {
        let grants = records
            .iter()
            .filter_map(|record| {
                Some(Grant {
                    role: record.role,
                    scope: Scope::of(record)?,
                })
            })
            .collect();
        Access::new(role, grants)
    }

    /// Knowing where things are: without it, a role given on an
    /// organisation or a project counts on nothing below.
    #[must_use]
    pub fn knowing(mut self, homes: Homes) -> Access {
        self.homes = homes;
        self
    }

    /// Less what these refuse.
    #[must_use]
    pub fn less(mut self, barriers: Vec<Barrier>) -> Access {
        self.barriers.extend(barriers);
        self
    }

    /// What refuses `permission` at `place` though a role may have it.
    pub fn barred(&self, permission: Permission, place: &Place) -> Option<&Barrier> {
        if self.barriers.is_empty() {
            return None;
        }
        let place = match permission.reach() {
            // Never of one thing, wherever it is asked.
            Reach::Installation => Place::INSTALLATION,
            Reach::Scoped | Reach::Personal => self.homes.locate(place),
        };
        self.barriers
            .iter()
            .find(|barrier| barrier.refuses(permission, &place))
    }

    /// The role on the installation.
    pub fn role(&self) -> Role {
        self.role
    }

    /// The roles given on one thing.
    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    /// The roles that count at `place`: given on it, or on what holds it.
    fn given_at(&self, place: &Place) -> impl Iterator<Item = Role> + '_ {
        let place = self.homes.locate(place);
        self.grants
            .iter()
            .filter(move |grant| grant.scope.holds(&place))
            .map(|grant| grant.role)
    }

    /// Whether `scope` is in `place` without being all of it: an
    /// environment of the application asked about, an application of the
    /// project, anything of the organisation. Whoever sees a part is shown
    /// what holds it.
    fn inside(&self, scope: Scope, place: &Place) -> bool {
        let own = self.homes.locate(&scope.place());
        let place = self.homes.locate(place);
        if place.environment.is_some() {
            false
        } else if let Some(app) = place.app {
            own.app == Some(app) && own.environment.is_some()
        } else if let Some(project) = place.project {
            own.project == Some(project) && own.app.is_some()
        } else if let Some(organization) = place.organization {
            own.organization == Some(organization) && (own.project.is_some() || own.app.is_some())
        } else {
            false
        }
    }

    /// Whether `permission` is held at `place`.
    pub fn allows(&self, permission: Permission, place: &Place) -> bool {
        self.barred(permission, place).is_none() && self.held(permission, place)
    }

    /// Whether a role has `permission` at `place`, whatever stands in the
    /// way.
    fn held(&self, permission: Permission, place: &Place) -> bool {
        if allows(self.role, permission) {
            return true;
        }
        match permission.reach() {
            Reach::Installation => false,
            Reach::Scoped => self.given_at(place).any(|role| allows(role, permission)),
            Reach::Personal => self.held_somewhere(permission),
        }
    }

    /// Whether `permission` is held on anything at all: the installation, or
    /// one thing. Never true of a permission of the installation alone
    /// through a role given on one thing.
    pub fn somewhere(&self, permission: Permission) -> bool {
        self.barred_everywhere(permission).is_none() && self.held_somewhere(permission)
    }

    /// What refuses `permission` wherever it is asked.
    fn barred_everywhere(&self, permission: Permission) -> Option<&Barrier> {
        self.barriers.iter().find(|barrier| {
            barrier.permissions.contains(&permission)
                && match (barrier.on, permission.reach()) {
                    (Reaches::Everywhere, _) => true,
                    // One thing at least is left, unless it is not of things.
                    (Reaches::Within(_), _) => false,
                    (Reaches::Beyond(_), reach) => reach != Reach::Scoped,
                }
        })
    }

    fn held_somewhere(&self, permission: Permission) -> bool {
        allows(self.role, permission)
            || (permission.reach() != Reach::Installation
                && self.grants.iter().any(|g| allows(g.role, permission)))
    }

    /// Whether `permission` is held at `place` or in a part of it: for an
    /// application, also through a role given on one of its environments.
    pub fn within(&self, permission: Permission, place: &Place) -> bool {
        if self.allows(permission, place) {
            return true;
        }
        // The things one was given a role on, and those a token is kept to.
        let given = self.grants.iter().map(|grant| grant.scope);
        let kept = self.barriers.iter().filter_map(|barrier| match barrier.on {
            Reaches::Beyond(scope) => Some(scope),
            _ => None,
        });
        permission.reach() == Reach::Scoped
            && given
                .chain(kept)
                .any(|scope| self.inside(scope, place) && self.allows(permission, &scope.place()))
    }

    /// Whether `permission` is held at `place` and everything known to be in
    /// it: nothing of it is kept from them.
    pub fn whole(&self, permission: Permission, place: &Place) -> bool {
        self.allows(permission, place)
            && !self.barriers.iter().any(|barrier| {
                barrier.permissions.contains(&permission)
                    && matches!(barrier.on, Reaches::Within(scope) if self.inside(scope, place))
            })
    }

    /// Whether `place` is shown: it may be seen, or a part of it may.
    pub fn sees(&self, place: &Place) -> bool {
        self.within(Permission::ViewApps, place)
    }

    /// Every permission held at `place`.
    pub fn permissions_at(&self, place: &Place) -> Vec<Permission> {
        Permission::ALL
            .into_iter()
            .filter(|p| self.allows(*p, place))
            .collect()
    }

    /// `Ok` when `permission` is held at `place`, otherwise a
    /// `PermissionDenied` error. It says the same whether the thing exists
    /// or not: a refusal tells nothing of what is there.
    pub fn check(&self, permission: Permission, place: &Place) -> HostrixResult<()> {
        if self.allows(permission, place) {
            return Ok(());
        }
        if self.held(permission, place)
            && let Some(barrier) = self.barred(permission, place)
        {
            return Err(HostrixError::Permission(barrier.why.clone()));
        }
        if *place == Place::INSTALLATION || permission.reach() == Reach::Installation {
            return check(self.role, permission);
        }
        Err(HostrixError::Permission(format!(
            "this needs the {} permission on this {}: neither the {} role nor a role given there \
             has it (these do: {})",
            permission.name(),
            place.what(),
            role_name(self.role),
            names(&permission.roles())
        )))
    }

    /// `Ok` when `permission` is held on anything at all (see
    /// [`somewhere`](Self::somewhere)).
    pub fn check_somewhere(&self, permission: Permission) -> HostrixResult<()> {
        if self.somewhere(permission) {
            Ok(())
        } else if self.held_somewhere(permission)
            && let Some(barrier) = self.barred_everywhere(permission)
        {
            Err(HostrixError::Permission(barrier.why.clone()))
        } else {
            check(self.role, permission)
        }
    }

    /// [`check_user_change`], by a request with this access: naming and
    /// changing owners may stand beyond it though its user is one.
    pub fn check_user_change(&self, target: Role, to: Role) -> HostrixResult<()> {
        for role in [target, to] {
            // One's own tokens are no matter of others.
            let needed = granted(role)
                .iter()
                .filter(|p| p.reach() != Reach::Personal);
            let mut barred = needed.filter_map(|p| self.barred(*p, &Place::INSTALLATION));
            if let Some(barrier) = barred.next() {
                return Err(HostrixError::Permission(barrier.why.clone()));
            }
        }
        check_user_change(self.role, target, to)
    }

    /// [`check_lock`], by a request with this access.
    pub fn check_lock(&self, target: Role) -> HostrixResult<()> {
        let needed = if target == Role::Owner {
            Permission::ManageOwners
        } else {
            Permission::LockUsers
        };
        self.check(needed, &Place::INSTALLATION)
    }

    /// Whether `role` may be given, or taken back, at `place` by this user:
    /// they manage the access there, and the role does nothing there that
    /// they may not do themselves.
    pub fn check_give(&self, role: Role, place: &Place) -> HostrixResult<()> {
        self.check(Permission::ManageAccess, place)?;
        if matches!(role, Role::Guest | Role::Owner) {
            return Err(HostrixError::invalid(format!(
                "the {} role is of the installation: it is not given on one thing",
                role_name(role)
            )));
        }
        let beyond = granted(role)
            .iter()
            .find(|p| p.reach() == Reach::Scoped && !self.allows(**p, place));
        match beyond {
            Some(permission) => Err(HostrixError::Permission(format!(
                "the {} role has the {} permission, which you do not have on this {}: nobody \
                 gives more than they hold",
                role_name(role),
                permission.name(),
                place.what()
            ))),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
