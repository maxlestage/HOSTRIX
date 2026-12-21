//! # HOSTRIX permissions
//!
//! Four roles, each allowed everything the one below it is:
//!
//! | Role | May |
//! |---|---|
//! | **Viewer** | see the applications, deployments, logs, metrics and domains |
//! | **Developer** | and create, change and deploy applications, roll back, manage domains and secrets, make API tokens |
//! | **Admin** | and delete applications, manage users (not owners), read the audit log, change the settings |
//! | **Owner** | and name or remove owners: the installation is theirs |
//!
//! Every route of the API names the [`Permission`] it needs, and is refused
//! (`403`, `permission_denied`) to a role that lacks it.
//!
//! ```
//! use hostrix_database::models::Role;
//! use hostrix_permissions::{Permission, allows, check};
//!
//! assert!(allows(Role::Developer, Permission::Deploy));
//! assert!(!allows(Role::Viewer, Permission::Deploy));
//! assert!(check(Role::Developer, Permission::DeleteApps).is_err());
//! ```

use hostrix_contracts::prelude::*;
pub use hostrix_database::models::Role;
use serde::Serialize;

/// Something a user may be allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// See the applications, their deployments, logs, metrics and domains.
    ViewApps,
    /// Create and change applications.
    ManageApps,
    /// Deploy, restart and roll back.
    Deploy,
    /// Add and remove domains.
    ManageDomains,
    /// Set and remove the secrets of applications (never read them back).
    ManageSecrets,
    /// Make and revoke one's own API tokens.
    ManageOwnTokens,
    /// Delete applications.
    DeleteApps,
    /// See the users.
    ViewUsers,
    /// Create, change and disable users who are not owners.
    ManageUsers,
    /// Read the audit log.
    ViewAudit,
    /// Change the settings of the installation.
    ManageSettings,
    /// Name, change and remove owners.
    ManageOwners,
}

impl Permission {
    /// Every permission.
    pub const ALL: [Permission; 12] = [
        Permission::ViewApps,
        Permission::ManageApps,
        Permission::Deploy,
        Permission::ManageDomains,
        Permission::ManageSecrets,
        Permission::ManageOwnTokens,
        Permission::DeleteApps,
        Permission::ViewUsers,
        Permission::ManageUsers,
        Permission::ViewAudit,
        Permission::ManageSettings,
        Permission::ManageOwners,
    ];

    /// The lowest role that has it.
    pub const fn minimum_role(self) -> Role {
        match self {
            Permission::ViewApps => Role::Viewer,
            Permission::ManageApps
            | Permission::Deploy
            | Permission::ManageDomains
            | Permission::ManageSecrets
            | Permission::ManageOwnTokens => Role::Developer,
            Permission::DeleteApps
            | Permission::ViewUsers
            | Permission::ManageUsers
            | Permission::ViewAudit
            | Permission::ManageSettings => Role::Admin,
            Permission::ManageOwners => Role::Owner,
        }
    }

    /// Its name, as the API writes it.
    pub const fn name(self) -> &'static str {
        match self {
            Permission::ViewApps => "view_apps",
            Permission::ManageApps => "manage_apps",
            Permission::Deploy => "deploy",
            Permission::ManageDomains => "manage_domains",
            Permission::ManageSecrets => "manage_secrets",
            Permission::ManageOwnTokens => "manage_own_tokens",
            Permission::DeleteApps => "delete_apps",
            Permission::ViewUsers => "view_users",
            Permission::ManageUsers => "manage_users",
            Permission::ViewAudit => "view_audit",
            Permission::ManageSettings => "manage_settings",
            Permission::ManageOwners => "manage_owners",
        }
    }
}

/// Whether `role` may do what `permission` covers.
pub fn allows(role: Role, permission: Permission) -> bool {
    role >= permission.minimum_role()
}

/// Every permission of a role.
pub fn permissions_of(role: Role) -> Vec<Permission> {
    Permission::ALL
        .into_iter()
        .filter(|p| allows(role, *p))
        .collect()
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Viewer => "viewer",
        Role::Developer => "developer",
        Role::Admin => "admin",
        Role::Owner => "owner",
    }
}

/// `Ok` when `role` may do what `permission` covers, otherwise a
/// `PermissionDenied` error that says which role it takes.
pub fn check(role: Role, permission: Permission) -> HostrixResult<()> {
    if allows(role, permission) {
        Ok(())
    } else {
        Err(HostrixError::Permission(format!(
            "this needs the {} permission, which the {} role has and the {} role does not",
            permission.name(),
            role_name(permission.minimum_role()),
            role_name(role)
        )))
    }
}

/// Whether `actor` may change a user who has the role `target` so that they
/// have the role `to` (the same role for other changes, such as disabling).
/// Owners are changed only by owners; an admin manages viewers, developers
/// and admins, and never makes an owner; nobody changes a role above their own.
pub fn check_user_change(actor: Role, target: Role, to: Role) -> HostrixResult<()> {
    let touches_owner = target == Role::Owner || to == Role::Owner;
    if touches_owner {
        return check(actor, Permission::ManageOwners);
    }
    check(actor, Permission::ManageUsers)?;
    if to > actor || target > actor {
        return Err(HostrixError::Permission(format!(
            "a {} cannot give or change the {} role",
            role_name(actor),
            role_name(to.max(target))
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLES: [Role; 4] = [Role::Viewer, Role::Developer, Role::Admin, Role::Owner];

    #[test]
    fn each_role_has_what_the_one_below_has() {
        for pair in ROLES.windows(2) {
            let (lower, higher) = (permissions_of(pair[0]), permissions_of(pair[1]));
            assert!(lower.iter().all(|p| higher.contains(p)), "{pair:?}");
            assert!(higher.len() > lower.len(), "{pair:?}");
        }
        assert_eq!(permissions_of(Role::Owner).len(), Permission::ALL.len());
        assert_eq!(permissions_of(Role::Viewer), [Permission::ViewApps]);
    }

    #[test]
    fn the_matrix_of_the_documentation() {
        use Permission::*;
        let table = [
            (Deploy, [false, true, true, true]),
            (ManageSecrets, [false, true, true, true]),
            (DeleteApps, [false, false, true, true]),
            (ViewAudit, [false, false, true, true]),
            (ManageOwners, [false, false, false, true]),
        ];
        for (permission, expected) in table {
            for (role, allowed) in ROLES.into_iter().zip(expected) {
                assert_eq!(allows(role, permission), allowed, "{role:?} {permission:?}");
            }
        }
    }

    #[test]
    fn refusals_say_which_role_it_takes() {
        let err = check(Role::Viewer, Permission::Deploy).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert!(
            err.to_string()
                .contains("the developer role has and the viewer role does not"),
            "{err}"
        );
    }

    #[test]
    fn users_are_changed_within_ones_reach() {
        use Role::*;
        assert!(check_user_change(Admin, Viewer, Developer).is_ok());
        assert!(check_user_change(Admin, Developer, Admin).is_ok());
        assert!(check_user_change(Admin, Admin, Viewer).is_ok());
        assert!(
            check_user_change(Admin, Viewer, Owner).is_err(),
            "an admin never makes an owner"
        );
        assert!(
            check_user_change(Admin, Owner, Admin).is_err(),
            "nor changes one"
        );
        assert!(check_user_change(Developer, Viewer, Viewer).is_err());
        assert!(check_user_change(Owner, Owner, Admin).is_ok());
        assert!(check_user_change(Owner, Viewer, Owner).is_ok());
    }
}
