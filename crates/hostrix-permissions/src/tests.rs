use super::*;

#[test]
fn the_matrix_of_the_documentation() {
    use Permission::*;
    // Guest, Viewer, Billing, Developer, Operator, Security, Admin, Owner.
    let table = [
        (ViewApps, [false, true, true, true, true, true, true, true]),
        (ViewLogs, [false, true, false, true, true, true, true, true]),
        (
            ViewMetrics,
            [false, true, true, true, true, true, true, true],
        ),
        (
            ManageApps,
            [false, false, false, true, false, false, true, true],
        ),
        (Deploy, [false, false, false, true, true, false, true, true]),
        (
            ManageDomains,
            [false, false, false, true, true, false, true, true],
        ),
        (
            ManageSecrets,
            [false, false, false, true, false, true, true, true],
        ),
        (
            ManageOwnTokens,
            [false, false, false, true, true, true, true, true],
        ),
        (
            DeleteApps,
            [false, false, false, false, false, false, true, true],
        ),
        (
            ManageAccess,
            [false, false, false, false, false, false, true, true],
        ),
        (
            ViewUsers,
            [false, false, false, false, false, true, true, true],
        ),
        (
            ManageUsers,
            [false, false, false, false, false, false, true, true],
        ),
        (
            LockUsers,
            [false, false, false, false, false, true, true, true],
        ),
        (
            ViewAudit,
            [false, false, false, false, false, true, true, true],
        ),
        (
            ManageSettings,
            [false, false, false, false, true, false, true, true],
        ),
        (
            ManagePlugins,
            [false, false, false, false, false, false, true, true],
        ),
        (
            ManageOrganizations,
            [false, false, false, false, false, false, true, true],
        ),
        (
            ManageOwners,
            [false, false, false, false, false, false, false, true],
        ),
    ];
    assert_eq!(table.len(), Permission::ALL.len());
    for (permission, expected) in table {
        for (role, allowed) in ROLES.into_iter().zip(expected) {
            assert_eq!(allows(role, permission), allowed, "{role:?} {permission:?}");
        }
    }
}

#[test]
fn every_permission_is_an_action_on_a_resource() {
    let mut seen = std::collections::HashSet::new();
    for permission in Permission::ALL {
        assert!(
            seen.insert((permission.resource(), permission.action())),
            "{permission:?} repeats another"
        );
        assert!(!permission.roles().is_empty(), "{permission:?}");
        // The name is the one the API writes.
        let written = serde_json::to_value(permission).unwrap();
        assert_eq!(written, permission.name());
    }
    assert_eq!(Permission::Deploy.resource(), Resource::Deployments);
    assert_eq!(Permission::Deploy.action(), Action::Run);
    for role in ROLES {
        assert_eq!(serde_json::to_value(role).unwrap(), role_name(role));
    }
    // An owner may do everything, a guest nothing.
    assert_eq!(permissions_of(Role::Owner), Permission::ALL);
    assert!(permissions_of(Role::Guest).is_empty());
}

#[test]
fn an_operator_stops_a_plugin_but_does_not_let_one_run() {
    // Stopping one is a setting of the server; letting one run is not.
    assert!(check(Role::Operator, Permission::ManageSettings).is_ok());
    let refused = check(Role::Operator, Permission::ManagePlugins).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
    let said = refused.to_string();
    assert!(said.contains("manage_plugins"), "{said}");
    assert!(said.contains("(these do: admin, owner)"), "{said}");
    let plugins = Permission::ManagePlugins;
    assert_eq!(
        (plugins.resource(), plugins.action(), plugins.reach()),
        (Resource::Plugins, Action::Manage, Reach::Installation)
    );
    assert_eq!(serde_json::to_value(Resource::Plugins).unwrap(), "plugins");
    // An admin of one application is no admin of the server.
    let shop = AppId::new();
    let ana = Access::new(Role::Operator, vec![grant(Role::Admin, Scope::App(shop))]);
    for place in [Place::app(shop), Place::INSTALLATION] {
        assert!(ana.check(plugins, &place).is_err(), "{place:?}");
    }
    assert!(!ana.permissions_at(&Place::app(shop)).contains(&plugins));
}

#[test]
fn refusals_say_which_roles_may() {
    let err = check(Role::Viewer, Permission::Deploy).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    assert!(
        err.to_string().contains(
            "the viewer role does not have (these do: developer, operator, admin, owner)"
        ),
        "{err}"
    );
}

#[test]
fn users_are_changed_within_ones_reach() {
    use Role::*;
    assert!(check_user_change(Admin, Viewer, Developer).is_ok());
    assert!(check_user_change(Admin, Developer, Admin).is_ok());
    assert!(check_user_change(Admin, Admin, Viewer).is_ok());
    assert!(check_user_change(Admin, Guest, Security).is_ok());
    assert!(
        check_user_change(Admin, Viewer, Owner).is_err(),
        "an admin never makes an owner"
    );
    assert!(
        check_user_change(Admin, Owner, Admin).is_err(),
        "nor changes one"
    );
    assert!(check_user_change(Developer, Viewer, Viewer).is_err());
    assert!(
        check_user_change(Security, Viewer, Viewer).is_err(),
        "seeing the users is not changing them"
    );
    assert!(check_user_change(Owner, Owner, Admin).is_ok());
    assert!(check_user_change(Owner, Viewer, Owner).is_ok());

    // Locking out: security and above, an owner only by an owner.
    assert!(check_lock(Security, Admin).is_ok());
    assert!(check_lock(Admin, Developer).is_ok());
    assert!(check_lock(Security, Owner).is_err());
    assert!(check_lock(Owner, Owner).is_ok());
    assert!(check_lock(Operator, Viewer).is_err());
}

fn grant(role: Role, scope: Scope) -> Grant {
    Grant { role, scope }
}

#[test]
fn a_role_given_on_an_application_counts_there_only() {
    let (shop, blog) = (AppId::new(), AppId::new());
    let (production, staging) = (EnvironmentId::new(), EnvironmentId::new());
    let ana = Access::new(Role::Guest, vec![grant(Role::Developer, Scope::App(shop))]);
    for place in [
        Place::app(shop),
        Place::environment(shop, production),
        Place::environment(shop, staging),
    ] {
        assert!(ana.allows(Permission::Deploy, &place));
        assert!(ana.sees(&place));
        assert!(!ana.allows(Permission::DeleteApps, &place));
    }
    for place in [Place::app(blog), Place::INSTALLATION] {
        assert!(!ana.allows(Permission::Deploy, &place), "{place:?}");
        assert!(!ana.allows(Permission::ViewApps, &place));
        assert!(!ana.sees(&place));
    }
    assert!(ana.somewhere(Permission::ViewApps));
    // What is about oneself is held through any role.
    assert!(ana.allows(Permission::ManageOwnTokens, &Place::INSTALLATION));
    assert!(ana.check(Permission::Deploy, &Place::app(shop)).is_ok());
    let refused = ana
        .check(Permission::Deploy, &Place::app(blog))
        .unwrap_err();
    assert!(
        refused.to_string().contains("on this application"),
        "{refused}"
    );
}

#[test]
fn a_role_given_on_an_environment_stays_in_it() {
    let shop = AppId::new();
    let (production, staging) = (EnvironmentId::new(), EnvironmentId::new());
    let on_staging = Scope::Environment {
        app: shop,
        environment: staging,
    };
    let ana = Access::new(Role::Guest, vec![grant(Role::Developer, on_staging)]);
    assert!(ana.allows(Permission::Deploy, &Place::environment(shop, staging)));
    assert!(!ana.allows(Permission::Deploy, &Place::environment(shop, production)));
    // Not on the application as a whole: its settings, its secrets.
    assert!(!ana.allows(Permission::ManageSecrets, &Place::app(shop)));
    assert!(!ana.allows(Permission::ViewLogs, &Place::app(shop)));
    // But the application is shown, as what holds the environment.
    assert!(ana.sees(&Place::app(shop)));
    assert!(ana.within(Permission::Deploy, &Place::app(shop)));
    assert!(!ana.within(Permission::DeleteApps, &Place::app(shop)));
    assert!(!ana.within(Permission::Deploy, &Place::app(AppId::new())));
    assert!(!ana.within(Permission::Deploy, &Place::INSTALLATION));
    assert!(!ana.sees(&Place::environment(shop, production)));
    assert!(!ana.sees(&Place::app(AppId::new())));
    assert_eq!(on_staging.place(), Place::environment(shop, staging));
}

#[test]
fn the_role_of_the_installation_counts_everywhere_and_roles_add_up() {
    let shop = AppId::new();
    let ana = Access::new(Role::Viewer, vec![grant(Role::Operator, Scope::App(shop))]);
    let elsewhere = Place::app(AppId::new());
    assert!(ana.allows(Permission::ViewLogs, &elsewhere));
    assert!(!ana.allows(Permission::Deploy, &elsewhere));
    assert_eq!(
        ana.permissions_at(&Place::app(shop)),
        [
            Permission::ViewApps,
            Permission::ViewLogs,
            Permission::ViewMetrics,
            Permission::Deploy,
            Permission::ManageDomains,
            Permission::ManageOwnTokens,
        ],
        "running the server is not given on one application"
    );
}

#[test]
fn what_is_of_the_installation_is_never_given_on_one_thing() {
    let shop = AppId::new();
    for role in [Role::Admin, Role::Security, Role::Operator, Role::Owner] {
        let ana = Access::new(Role::Guest, vec![grant(role, Scope::App(shop))]);
        for permission in Permission::ALL {
            if permission.reach() == Reach::Installation {
                for place in [Place::app(shop), Place::INSTALLATION] {
                    assert!(!ana.allows(permission, &place), "{role:?} {permission:?}");
                }
                assert!(!ana.somewhere(permission));
                assert!(ana.check_somewhere(permission).is_err());
            }
        }
    }
}

#[test]
fn organisations_and_projects_hold_their_applications() {
    let (acme, web) = (OrganizationId::new(), ProjectId::new());
    let shop = Place::app(AppId::new()).within(Some(acme), Some(web));
    let other = Place::app(AppId::new()).within(Some(OrganizationId::new()), None);
    let of_org = Access::new(
        Role::Guest,
        vec![grant(Role::Viewer, Scope::Organization(acme))],
    );
    let of_project = Access::new(
        Role::Guest,
        vec![grant(Role::Developer, Scope::Project(web))],
    );
    assert!(of_org.allows(Permission::ViewLogs, &shop));
    assert!(!of_org.allows(Permission::Deploy, &shop));
    assert!(of_project.allows(Permission::Deploy, &shop));
    for access in [&of_org, &of_project] {
        assert!(!access.allows(Permission::ViewApps, &other));
        assert!(!access.allows(Permission::ViewApps, &Place::INSTALLATION));
    }
}

#[test]
fn knowing_where_things_are_a_role_above_counts_below() {
    let (acme, other) = (OrganizationId::new(), OrganizationId::new());
    let (web, api, theirs) = (ProjectId::new(), ProjectId::new(), ProjectId::new());
    let (shop, docs, blog, alone) = (AppId::new(), AppId::new(), AppId::new(), AppId::new());
    let staging = EnvironmentId::new();
    let homes = Homes::default()
        .project(web, acme)
        .project(api, acme)
        .project(theirs, other)
        .app(shop, web)
        .app(docs, api)
        .app(blog, theirs);
    let located = homes.locate(&Place::environment(shop, staging));
    assert_eq!(
        (located.organization, located.project),
        (Some(acme), Some(web))
    );
    assert_eq!(homes.locate(&Place::app(alone)), Place::app(alone));

    let with =
        |role, scope| Access::new(Role::Guest, vec![grant(role, scope)]).knowing(homes.clone());
    // On the organisation: all of its applications, none of another's.
    let of_org = with(Role::Developer, Scope::Organization(acme));
    for place in [
        Place::app(shop),
        Place::app(docs),
        Place::environment(shop, staging),
        Place::project(acme, api),
        Place::organization(acme),
    ] {
        assert!(of_org.allows(Permission::Deploy, &place), "{place:?}");
    }
    for place in [
        Place::app(blog),
        Place::app(alone),
        Place::organization(other),
        Place::INSTALLATION,
    ] {
        assert!(!of_org.allows(Permission::ViewApps, &place), "{place:?}");
        assert!(!of_org.sees(&place), "{place:?}");
    }
    // Without knowing where things are, it counts on nothing below.
    let blind = Access::new(
        Role::Guest,
        vec![grant(Role::Developer, Scope::Organization(acme))],
    );
    assert!(!blind.allows(Permission::Deploy, &Place::app(shop)));

    // On a project: its applications, and the organisation is shown.
    let of_web = with(Role::Viewer, Scope::Project(web));
    assert!(of_web.allows(Permission::ViewLogs, &Place::app(shop)));
    assert!(!of_web.allows(Permission::ViewApps, &Place::app(docs)));
    assert!(!of_web.allows(Permission::ViewApps, &Place::organization(acme)));
    assert!(of_web.sees(&Place::organization(acme)));
    assert!(!of_web.sees(&Place::project(acme, api)));
    assert!(!of_web.sees(&Place::organization(other)));

    // On one application, or one environment: what holds it is shown.
    for scope in [
        Scope::App(shop),
        Scope::Environment {
            app: shop,
            environment: staging,
        },
    ] {
        let of_shop = with(Role::Viewer, scope);
        assert!(of_shop.sees(&Place::project(acme, web)), "{scope:?}");
        assert!(of_shop.sees(&Place::organization(acme)), "{scope:?}");
        assert!(!of_shop.sees(&Place::project(acme, api)), "{scope:?}");
        assert!(!of_shop.allows(Permission::ViewApps, &Place::project(acme, web)));
    }
    // An admin of the organisation gives roles in it, not elsewhere.
    let chief = with(Role::Admin, Scope::Organization(acme));
    assert!(chief.check_give(Role::Developer, &Place::app(docs)).is_ok());
    assert!(
        chief
            .check_give(Role::Admin, &Place::project(acme, web))
            .is_ok()
    );
    assert!(chief.check_give(Role::Viewer, &Place::app(blog)).is_err());
    assert!(!chief.allows(Permission::ManageOrganizations, &Place::organization(acme)));
}

#[test]
fn access_is_given_by_whoever_manages_it_there() {
    let (shop, blog) = (AppId::new(), AppId::new());
    let staging = EnvironmentId::new();
    let admin_of_shop = Access::new(Role::Viewer, vec![grant(Role::Admin, Scope::App(shop))]);
    assert!(
        admin_of_shop
            .check_give(Role::Developer, &Place::app(shop))
            .is_ok()
    );
    assert!(
        admin_of_shop
            .check_give(Role::Admin, &Place::environment(shop, staging))
            .is_ok()
    );
    let elsewhere = admin_of_shop.check_give(Role::Viewer, &Place::app(blog));
    assert_eq!(elsewhere.unwrap_err().kind(), ErrorKind::PermissionDenied);
    for role in [Role::Owner, Role::Guest] {
        let refused = admin_of_shop.check_give(role, &Place::app(shop));
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    let developer = Access::new(Role::Developer, Vec::new());
    assert!(
        developer
            .check_give(Role::Viewer, &Place::app(shop))
            .is_err()
    );
    assert!(
        Access::new(Role::Admin, Vec::new())
            .check_give(Role::Security, &Place::app(blog))
            .is_ok()
    );
}

#[test]
fn what_the_database_says_is_read_and_what_is_not_understood_gives_nothing() {
    use hostrix_database::models::{GrantRecord, scope};
    let (shop, staging) = (AppId::new(), EnvironmentId::new());
    let record = |role, scope: &str, target: String, app| GrantRecord {
        id: 0,
        user: UserId::new(),
        role,
        scope: scope.to_owned(),
        target,
        app,
        created_at: chrono::DateTime::UNIX_EPOCH,
        created_by: None,
    };
    let records = [
        record(Role::Viewer, scope::APP, shop.to_string(), Some(shop)),
        record(
            Role::Developer,
            scope::ENVIRONMENT,
            staging.to_string(),
            Some(shop),
        ),
        record(Role::Admin, "galaxy", shop.to_string(), Some(shop)),
        record(Role::Admin, scope::APP, "not an id".into(), None),
        record(Role::Admin, scope::ENVIRONMENT, staging.to_string(), None),
    ];
    let access = Access::of(Role::Guest, &records);
    assert_eq!(
        access.grants(),
        [
            grant(Role::Viewer, Scope::App(shop)),
            grant(
                Role::Developer,
                Scope::Environment {
                    app: shop,
                    environment: staging
                }
            ),
        ]
    );
    assert_eq!(access.role(), Role::Guest);
    assert!(!access.allows(Permission::DeleteApps, &Place::app(shop)));
}

#[test]
fn a_barrier_stands_whatever_the_roles_are() {
    let (shop, blog) = (AppId::new(), AppId::new());
    let staging = EnvironmentId::new();
    let beyond = |role: Role| -> Vec<Permission> {
        let held = permissions_of(role);
        let all = Permission::ALL.into_iter();
        all.filter(|p| !held.contains(p)).collect()
    };
    // The token of an owner, kept to what a developer does on the shop.
    let limits = |scope| {
        vec![
            Barrier {
                permissions: beyond(Role::Developer),
                on: Reaches::Everywhere,
                why: "the token is a developer".into(),
            },
            Barrier {
                permissions: Permission::ALL.to_vec(),
                on: Reaches::Beyond(scope),
                why: "the token is of the shop".into(),
            },
        ]
    };
    let owner = Access::new(Role::Owner, Vec::new());
    let token = owner.clone().less(limits(Scope::App(shop)));
    assert!(token.allows(Permission::Deploy, &Place::app(shop)));
    assert!(token.allows(Permission::Deploy, &Place::environment(shop, staging)));
    assert!(!token.allows(Permission::Deploy, &Place::app(blog)));
    assert!(!token.sees(&Place::app(blog)));
    assert!(!token.allows(Permission::Deploy, &Place::INSTALLATION));
    assert!(!token.allows(Permission::DeleteApps, &Place::app(shop)));
    assert!(token.somewhere(Permission::Deploy));
    assert!(!token.somewhere(Permission::DeleteApps));
    // It makes no other token, and touches nobody.
    assert!(!token.somewhere(Permission::ManageOwnTokens));
    for (target, to) in [
        (Role::Owner, Role::Owner),
        (Role::Viewer, Role::Admin),
        (Role::Viewer, Role::Viewer),
    ] {
        assert!(token.check_user_change(target, to).is_err());
        assert!(owner.check_user_change(target, to).is_ok());
    }
    assert!(token.check_lock(Role::Viewer).is_err());
    let why = token.check(Permission::Deploy, &Place::app(blog));
    assert!(why.unwrap_err().to_string().contains("of the shop"));
    let why = token.check_somewhere(Permission::DeleteApps);
    assert!(why.unwrap_err().to_string().contains("is a developer"));

    // Kept to one environment, the application that holds it is shown.
    let token = owner.clone().less(limits(Scope::Environment {
        app: shop,
        environment: staging,
    }));
    assert!(token.sees(&Place::app(shop)));
    assert!(!token.allows(Permission::ViewApps, &Place::app(shop)));
    assert!(!token.sees(&Place::app(blog)));

    // Kept to an organisation, what is in it counts.
    let (org, project) = (OrganizationId::new(), ProjectId::new());
    let homes = Homes::default().project(project, org).app(shop, project);
    let token = owner.knowing(homes).less(limits(Scope::Organization(org)));
    assert!(token.allows(Permission::Deploy, &Place::app(shop)));
    assert!(!token.allows(Permission::Deploy, &Place::app(blog)));
}

#[test]
fn a_barrier_on_one_thing_leaves_the_others() {
    let (shop, blog) = (AppId::new(), AppId::new());
    let admin = Access::new(Role::Admin, Vec::new()).less(vec![Barrier {
        permissions: vec![Permission::Deploy, Permission::ManageUsers],
        on: Reaches::Within(Scope::App(shop)),
        why: "not from here".into(),
    }]);
    assert!(!admin.allows(Permission::Deploy, &Place::app(shop)));
    assert!(admin.allows(Permission::Deploy, &Place::app(blog)));
    assert!(admin.somewhere(Permission::Deploy));
    // Of the installation: not of the shop, even asked there.
    assert!(admin.allows(Permission::ManageUsers, &Place::app(shop)));
    // Refused by the roles first: the rule is not told.
    let viewer = Access::new(Role::Viewer, Vec::new()).less(admin.barriers.clone());
    let why = viewer.check(Permission::Deploy, &Place::app(shop));
    assert!(!why.unwrap_err().to_string().contains("not from here"));
    let total = Barrier {
        permissions: Permission::ALL.to_vec(),
        on: Reaches::Everywhere,
        why: String::new(),
    };
    assert!(total.is_total() && !admin.barriers[0].is_total());
}

#[test]
fn a_barrier_inside_leaves_nothing_whole() {
    let (shop, blog) = (AppId::new(), AppId::new());
    let (acme, web, other) = (
        OrganizationId::new(),
        ProjectId::new(),
        OrganizationId::new(),
    );
    let homes = Homes::default().project(web, acme).app(shop, web);
    let whole = |on, permission| {
        let access = Access::new(Role::Admin, Vec::new()).knowing(homes.clone());
        let access = access.less(vec![Barrier {
            permissions: vec![Permission::ViewMetrics],
            on,
            why: String::new(),
        }]);
        [acme, other].map(|of| access.whole(permission, &Scope::Organization(of).place()))
    };
    let seen = |on| whole(on, Permission::ViewMetrics);
    assert_eq!(seen(Reaches::Within(Scope::App(shop))), [false, true]);
    assert_eq!(seen(Reaches::Within(Scope::Project(web))), [false, true]);
    assert_eq!(
        seen(Reaches::Within(Scope::Organization(acme))),
        [false, true]
    );
    assert_eq!(seen(Reaches::Within(Scope::App(blog))), [true, true]);
    assert_eq!(seen(Reaches::Beyond(Scope::Project(web))), [false, false]);
    assert_eq!(
        seen(Reaches::Beyond(Scope::Organization(acme))),
        [true, false]
    );
    assert_eq!(seen(Reaches::Everywhere), [false, false]);
    let apps = whole(Reaches::Everywhere, Permission::ViewApps);
    assert_eq!(apps, [true, true], "of something else");
}
