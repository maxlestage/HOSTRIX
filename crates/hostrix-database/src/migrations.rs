//! The versioned migrations of the database.
//!
//! Each migration has a number that never changes once released; they run in
//! order, each in its own transaction, and are recorded in the database. A
//! migration already applied is never run again.
//!
//! **Expand, then contract**, so that going back to the previous HOSTRIX
//! stays possible (an update put back by `hostrix-agent`):
//!
//! - an *expand* change ([`Change::expand`]) only adds: tables, columns. An
//!   older HOSTRIX still runs on the database, ignoring what it does not know;
//! - a *contract* change ([`Change::contract`]) removes what an earlier expand
//!   replaced, once no HOSTRIX in use needs it any more. It names the expand it
//!   completes. Only a contract keeps an older HOSTRIX from starting: a database
//!   migrated by a newer one that removed something is refused instead of
//!   being misread.
//!
//! The kind is written in the name of the migration (`expand:…`,
//! `contract:…`), so that a HOSTRIX that does not know a migration can still
//! tell whether it may run beside it. The first six migrations, from before
//! this rule, are known to every HOSTRIX.

use std::collections::BTreeSet;

use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;
use memoire_orm::{Migration, Migrator, TableSchema};

use crate::audit::AuditEntry;
use crate::models::{
    AccessRuleRecord, AddressToProve, AnomalyRecord, ApiToken, App, AppBackup, AppEdition,
    AppFiles, AppImage, AppLink, AppProject, AppRepository, AppUsage, AuditCursor, AutoscalePolicy,
    BackupCheck, BackupPolicy, BillingSettings, BudgetRecord, Build, BuildFingerprint, BuildParts,
    ClosedSite, ClusterEvent, ClusterOrder, ClusterRecord, CollectedAudit, CollectedEntry,
    ComplianceRecord, ContainmentRecord, CreditRecord, DataKey, DeployHook, Deployment, Device,
    DiscountRecord, Domain, Environment, EnvironmentSettings, Execution, ForwardedDomain,
    GoneOrganization, GrantRecord, IncidentNote, IncidentRecord, Installation, InstancePeak,
    Invitation, InvoiceRecord, NeedDecision, NodeChoice, NodeMachine, NodeRecord, NodeSettings,
    ObjectKey, OperationRecord, Organization, PartList, PlanRecord, Preview, Project,
    ProjectVariables, ProposalRecord, ProvedDomain, PushDevice, Quarantine, RecommendationRecord,
    RecoveryCode, RecoveryObjective, RecoveryPoint, Release, RepairRecord, ResourceRecord, Role,
    ScaleBounds, SecretEvent, SecretGiven, SecretRecord, SecretUse, SecurityIncident,
    ServiceAccount, ServiceTrust, Session, SessionDevice, SitePassword, StatusPage, StoredObject,
    StrategyChoice, SubscriptionRecord, TariffRecord, TokenLimit, UsageDay, User, UserIdentity,
    VolumeHome, VolumeRestore, VulnerabilitiesTold, VulnerabilityWaiver, WebhookDelivery,
};
use crate::{Database, db_error};

/// The name of an expand migration starts with this.
pub const EXPAND: &str = "expand:";

/// The name of a contract migration starts with this.
pub const CONTRACT: &str = "contract:";

/// The migration that says the tables of the two before it are filled.
const FILLED: i64 = 51;

/// Words an expand change must not use: they remove or rename.
const REMOVING: &[&str] = &["drop ", "delete ", "truncate ", "rename "];

/// A change of the schema, of its kind.
#[derive(Debug)]
pub struct Change {
    migration: Migration,
    kind: Kind,
    sql: Vec<String>,
    tables: Vec<&'static TableSchema>,
}

/// What a change does to the versions around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Adds only: an older HOSTRIX still runs on the database.
    Expand,
    /// Removes what the expand of version `.0` replaced.
    Contract(i64),
}

impl Change {
    /// One of the six from before the rule: it only adds.
    fn first(version: i64, name: &str) -> Self {
        Change {
            migration: Migration::new(version, name),
            ..Self::expand(version, name)
        }
    }

    /// A change that only adds.
    pub fn expand(version: i64, name: &str) -> Self {
        Change {
            migration: Migration::new(version, format!("{EXPAND}{name}")),
            kind: Kind::Expand,
            sql: Vec::new(),
            tables: Vec::new(),
        }
    }

    /// A change that removes what the expand change `after` replaced.
    pub fn contract(version: i64, name: &str, after: i64) -> Self {
        Change {
            migration: Migration::new(version, format!("{CONTRACT}{name}")),
            kind: Kind::Contract(after),
            sql: Vec::new(),
            tables: Vec::new(),
        }
    }

    /// Creates the table of `M`.
    pub fn create_table<M: memoire_orm::Model>(mut self) -> Self {
        self.tables.push(M::SCHEMA);
        self.migration = self.migration.create_table::<M>();
        self
    }

    /// Drops a table: a contract change only ([`check`] refuses it elsewhere).
    pub fn drop_table(mut self, name: &str) -> Self {
        self.sql.push(format!("drop table {name}"));
        self.migration = self.migration.drop_table(name);
        self
    }

    /// Runs `sql`.
    pub fn sql(mut self, sql: &str) -> Self {
        self.sql.push(sql.to_owned());
        self.migration = self.migration.sql(sql);
        self
    }

    /// The tables it creates.
    pub fn tables(&self) -> &[&'static TableSchema] {
        &self.tables
    }

    /// Its kind.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Its migration.
    pub fn into_migration(self) -> Migration {
        self.migration
    }
}

/// Checks that each change keeps to its kind: an expand removes nothing, a
/// contract completes an earlier expand.
pub fn check(changes: &[Change]) -> HostrixResult<()> {
    let expands: BTreeSet<i64> = changes
        .iter()
        .filter(|c| c.kind == Kind::Expand)
        .map(|c| c.migration.version())
        .collect();
    for change in changes {
        let (version, name) = (change.migration.version(), change.migration.name());
        match change.kind {
            Kind::Expand => {
                if let Some(word) = change.sql.iter().find_map(|sql| {
                    let lower = format!("{} ", sql.to_ascii_lowercase());
                    REMOVING.iter().find(|w| lower.contains(*w))
                }) {
                    return Err(HostrixError::invalid(format!(
                        "migration {version} `{name}` is an expand but removes ({}): make it a \
                         contract, after the expand it completes",
                        word.trim()
                    )));
                }
            }
            Kind::Contract(after) => {
                if !(expands.contains(&after) && after < version) {
                    return Err(HostrixError::invalid(format!(
                        "migration {version} `{name}` contracts after {after}, which is not an \
                         earlier expand"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// The changes since the rule of expand and contract, in order. Add new ones
/// at the end, with the next number.
pub fn changes() -> Vec<Change> {
    vec![
        Change::expand(7, "proposals_and_need_decisions")
            .create_table::<ProposalRecord>()
            .create_table::<NeedDecision>(),
        Change::expand(8, "build_fingerprints").create_table::<BuildFingerprint>(),
        Change::expand(9, "environment_settings").create_table::<EnvironmentSettings>(),
        Change::expand(10, "previews").create_table::<Preview>(),
        Change::expand(11, "nodes").create_table::<NodeRecord>(),
        Change::expand(12, "node_settings_and_volume_homes")
            .create_table::<NodeSettings>()
            .create_table::<VolumeHome>(),
        Change::expand(13, "scale_bounds").create_table::<ScaleBounds>(),
        Change::expand(14, "autoscale_policies").create_table::<AutoscalePolicy>(),
        Change::expand(15, "strategy_choices").create_table::<StrategyChoice>(),
        Change::expand(16, "repairs").create_table::<RepairRecord>(),
        Change::expand(17, "quarantines").create_table::<Quarantine>(),
        Change::expand(18, "incidents").create_table::<IncidentRecord>(),
        Change::expand(19, "devices")
            .create_table::<Device>()
            .create_table::<SessionDevice>(),
        Change::expand(20, "grants").create_table::<GrantRecord>(),
        Change::expand(21, "organizations")
            .create_table::<Organization>()
            .create_table::<Project>()
            .create_table::<AppProject>()
            .create_table::<Invitation>(),
        Change::expand(22, "secret_history")
            .create_table::<SecretEvent>()
            .create_table::<SecretUse>()
            .create_table::<SecretGiven>(),
        Change::expand(23, "app_links").create_table::<AppLink>(),
        Change::expand(24, "app_usage").create_table::<AppUsage>(),
        Change::expand(25, "instance_peaks").create_table::<InstancePeak>(),
        Change::expand(26, "app_backups")
            .create_table::<BackupPolicy>()
            .create_table::<AppBackup>(),
        Change::expand(27, "volume_restores").create_table::<VolumeRestore>(),
        Change::expand(28, "backup_checks").create_table::<BackupCheck>(),
        Change::expand(29, "recovery")
            .create_table::<RecoveryPoint>()
            .create_table::<RecoveryObjective>(),
        Change::expand(30, "user_identities").create_table::<UserIdentity>(),
        Change::expand(31, "resources")
            .create_table::<ResourceRecord>()
            .create_table::<OperationRecord>(),
        Change::expand(32, "node_machines").create_table::<NodeMachine>(),
        Change::expand(33, "clusters")
            .create_table::<ClusterRecord>()
            .create_table::<ClusterEvent>()
            .create_table::<ClusterOrder>(),
        Change::expand(34, "objects")
            .create_table::<DataKey>()
            .create_table::<StoredObject>()
            .create_table::<ObjectKey>(),
        Change::expand(35, "executions").create_table::<Execution>(),
        Change::expand(36, "installations")
            .create_table::<Installation>()
            .create_table::<AppEdition>(),
        Change::expand(37, "service_accounts_and_access_rules")
            .create_table::<TokenLimit>()
            .create_table::<ServiceAccount>()
            .create_table::<ServiceTrust>()
            .create_table::<AccessRuleRecord>(),
        Change::expand(38, "parts_and_vulnerabilities")
            .create_table::<PartList>()
            .create_table::<BuildParts>()
            .create_table::<VulnerabilitiesTold>()
            .create_table::<VulnerabilityWaiver>(),
        Change::expand(39, "audit_collected")
            .create_table::<CollectedAudit>()
            .create_table::<CollectedEntry>()
            .create_table::<AuditCursor>(),
        Change::expand(40, "compliance").create_table::<ComplianceRecord>(),
        Change::expand(41, "anomalies").create_table::<AnomalyRecord>(),
        Change::expand(42, "security_incidents")
            .create_table::<SecurityIncident>()
            .create_table::<ContainmentRecord>(),
        Change::expand(43, "usage_days").create_table::<UsageDay>(),
        Change::expand(44, "billing")
            .create_table::<BillingSettings>()
            .create_table::<TariffRecord>()
            .create_table::<PlanRecord>()
            .create_table::<SubscriptionRecord>()
            .create_table::<CreditRecord>()
            .create_table::<DiscountRecord>()
            .create_table::<InvoiceRecord>()
            .create_table::<BudgetRecord>()
            .create_table::<GoneOrganization>(),
        Change::expand(45, "recommendations").create_table::<RecommendationRecord>(),
        Change::expand(46, "incident_notes").create_table::<IncidentNote>(),
        Change::expand(47, "push_devices").create_table::<PushDevice>(),
        Change::expand(48, "app_repositories").create_table::<AppRepository>(),
        Change::expand(49, "addresses_to_prove").create_table::<AddressToProve>(),
        Change::expand(50, "proved_domains").create_table::<ProvedDomain>(),
        // Says that `fill` was done: it creates nothing.
        Change::expand(FILLED, "proofs_filled"),
        Change::expand(52, "node_choices").create_table::<NodeChoice>(),
        Change::expand(53, "closed_sites").create_table::<ClosedSite>(),
        Change::expand(54, "forwarded_domains").create_table::<ForwardedDomain>(),
        Change::expand(55, "site_passwords").create_table::<SitePassword>(),
        Change::expand(56, "deploy_hooks").create_table::<DeployHook>(),
        Change::expand(57, "project_variables").create_table::<ProjectVariables>(),
        Change::expand(58, "app_images").create_table::<AppImage>(),
        Change::expand(59, "status_pages").create_table::<StatusPage>(),
        Change::expand(60, "app_files").create_table::<AppFiles>(),
    ]
}

/// Every migration of HOSTRIX, in order: the six from before the rule, then
/// [`changes`].
pub fn migrations() -> Vec<Migration> {
    let all = first().into_iter().chain(changes());
    all.map(Change::into_migration).collect()
}

/// The six from before the rule.
fn first() -> Vec<Change> {
    vec![
        Change::first(1, "create_core_tables")
            .create_table::<User>()
            .create_table::<App>()
            .create_table::<Environment>()
            .create_table::<Build>()
            .create_table::<Release>()
            .create_table::<Deployment>()
            .create_table::<Domain>(),
        Change::first(2, "create_audit_log").create_table::<AuditEntry>(),
        Change::first(3, "create_sessions_and_api_tokens")
            .create_table::<Session>()
            .create_table::<ApiToken>(),
        Change::first(4, "create_recovery_codes").create_table::<RecoveryCode>(),
        Change::first(5, "create_webhook_deliveries").create_table::<WebhookDelivery>(),
        Change::first(6, "create_secrets").create_table::<SecretRecord>(),
    ]
}

/// The state of the migrations of a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatus {
    /// The versions applied.
    pub applied: Vec<i64>,
    /// The versions this HOSTRIX knows and has not applied yet.
    pub pending: Vec<i64>,
}

/// Applies the pending `migrations` and returns their versions.
pub async fn migrate_with(db: &Database, migrations: Vec<Migration>) -> HostrixResult<Vec<i64>> {
    let known: BTreeSet<i64> = migrations.iter().map(Migration::version).collect();
    let migrator = migrations
        .into_iter()
        .fold(Migrator::new(), |m, migration| m.add(migration));
    let applied = migrator.applied(db.db()).await.map_err(db_error)?;
    let newer: Vec<_> = applied
        .iter()
        .filter(|m| !known.contains(&m.version))
        .collect();
    // What a newer HOSTRIX only added is ignored; what it removed is not.
    if let Some(removed) = newer.iter().find(|m| !m.name.starts_with(EXPAND)) {
        return Err(HostrixError::Conflict(format!(
            "the database was migrated by a newer HOSTRIX that changed what this one needs \
             (migration {} `{}`): update hostrixd instead of going back",
            removed.version, removed.name
        )));
    }
    for added in &newer {
        tracing::warn!(version = added.version, name = %added.name, "a newer HOSTRIX added to the database: this one runs beside it, ignoring what it added");
    }
    let done = migrator
        .run(db.db())
        .await
        .map_err(|e| db_error(e).context("migrating the database"))?;
    if !done.is_empty() {
        tracing::info!(applied = ?done, "database migrated");
    }
    Ok(done)
}

/// Applies the pending migrations of HOSTRIX.
pub async fn migrate(db: &Database) -> HostrixResult<Vec<i64>> {
    if status(db).await?.applied.contains(&FILLED) {
        return migrate_with(db, migrations()).await;
    }
    let before = migrations().into_iter().filter(|m| m.version() < FILLED);
    let mut done = migrate_with(db, before.collect()).await?;
    fill(db).await?;
    done.extend(migrate_with(db, migrations()).await?);
    Ok(done)
}

/// Writes in the tables of migrations 48 to 50 what was so before them. In
/// Rust: the engine of HOSTRIX runs no SQL. Cut short, it is done again.
async fn fill(db: &Database) -> HostrixResult<()> {
    // The repositories used until now stay so.
    for app in App::query().all(db.db()).await.map_err(db_error)? {
        let Some(repository) = app.repository else {
            continue;
        };
        let mut given = AppRepository {
            id: 0,
            app: app.id,
            repository,
            given_at: app.updated_at,
        };
        unless_there(given.insert(db.db()).await)?;
    }
    // The domains served until now stay so.
    for domain in Domain::query().all(db.db()).await.map_err(db_error)? {
        let mut proved = ProvedDomain {
            id: 0,
            domain: domain.id,
            app: domain.app,
            since: domain.created_at,
        };
        unless_there(proved.insert(db.db()).await)?;
    }
    // The accounts made with an invitation until now.
    let known = UserIdentity::query().all(db.db()).await.map_err(db_error)?;
    let known: BTreeSet<UserId> = known.iter().map(|identity| identity.user).collect();
    let guests = User::query().all(db.db()).await.map_err(db_error)?;
    let guests: BTreeSet<UserId> = guests
        .iter()
        .filter(|user| user.role == Role::Guest && !known.contains(&user.id))
        .map(|user| user.id)
        .collect();
    for invitation in Invitation::query().all(db.db()).await.map_err(db_error)? {
        let (Some(user), Some(since)) = (invitation.accepted_by, invitation.accepted_at) else {
            continue;
        };
        if guests.contains(&user) {
            let mut record = AddressToProve { id: 0, user, since };
            unless_there(record.insert(db.db()).await)?;
        }
    }
    Ok(())
}

/// What `inserted` says, unless the record was there already.
fn unless_there(inserted: memoire_orm::Result<()>) -> HostrixResult<()> {
    match inserted {
        Err(e) if !e.is_unique_violation() => Err(db_error(e)),
        _ => Ok(()),
    }
}

/// Which migrations are applied and which are pending.
pub async fn status(db: &Database) -> HostrixResult<MigrationStatus> {
    let migrator = migrations()
        .into_iter()
        .fold(Migrator::new(), |m, migration| m.add(migration));
    let applied = migrator
        .applied(db.db())
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|m| m.version)
        .collect();
    let pending = migrator
        .pending(db.db())
        .await
        .map_err(db_error)?
        .into_iter()
        .map(Migration::version)
        .collect();
    Ok(MigrationStatus { applied, pending })
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::{Database, DatabaseOptions};

    #[derive(Model, Debug, Clone, PartialEq)]
    #[memoire(table = "later_table")]
    struct Later {
        #[memoire(primary_key, auto_increment)]
        id: i64,
        note: String,
    }

    fn open(dir: &std::path::Path) -> Database {
        let mut o = DatabaseOptions::new(dir.join("db"), dir.join("key"));
        o.sync = false;
        Database::open(o).unwrap()
    }

    #[tokio::test]
    async fn an_empty_database_gets_every_table_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path());
        let all: Vec<i64> = migrations().iter().map(Migration::version).collect();
        assert_eq!(status(&db).await.unwrap().pending, all);
        assert_eq!(migrate(&db).await.unwrap(), all);
        assert!(migrate(&db).await.unwrap().is_empty());
        let tables = db.tables().await.unwrap();
        for t in [
            "api_tokens",
            "apps",
            "audit_log",
            "builds",
            "deployments",
            "domains",
            "environments",
            "recovery_codes",
            "releases",
            "sessions",
            "users",
            "webhook_deliveries",
        ] {
            assert!(
                tables.iter().any(|name| name == t),
                "{t} missing in {tables:?}"
            );
        }
        assert_eq!(
            status(&db).await.unwrap(),
            MigrationStatus {
                applied: all,
                pending: vec![]
            }
        );
    }

    #[tokio::test]
    async fn what_was_so_before_the_new_tables_stays_so() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path());
        let first = migrations().into_iter().filter(|m| m.version() < 48);
        migrate_with(&db, first.collect()).await.unwrap();
        let now = chrono::Utc::now();
        let app = |name: &str, repository: Option<&str>| App {
            id: AppId::new(),
            name: name.into(),
            repository: repository.map(str::to_owned),
            branch: "main".into(),
            stack: None,
            mode: None,
            auto_deploy: false,
            created_by: None,
            created_at: now,
            updated_at: now,
        };
        let (mut shop, mut blog) = (app("shop", Some("max/shop")), app("blog", None));
        shop.insert(db.db()).await.unwrap();
        blog.insert(db.db()).await.unwrap();
        let user = async |email: &str, role| {
            let mut user = User {
                id: UserId::new(),
                email: email.into(),
                name: String::new(),
                role,
                password_hash: String::new(),
                totp_secret: None,
                disabled: false,
                created_at: now,
                updated_at: now,
            };
            user.insert(db.db()).await.unwrap();
            user.id
        };
        let mut domain = Domain {
            id: hostrix_core::id::DomainId::new(),
            app: shop.id,
            environment: hostrix_core::id::EnvironmentId::new(),
            hostname: "shop.example.com".into(),
            verified: false,
            tls: crate::models::TlsStatus::None,
            tls_expires_at: None,
            created_at: now,
        };
        domain.insert(db.db()).await.unwrap();
        let guest = user("cy@example.com", Role::Guest).await;
        let admin = user("ana@example.com", Role::Admin).await;
        let known = user("dee@example.com", Role::Guest).await;
        let mut identity = UserIdentity {
            id: 0,
            user: known,
            issuer: "https://idp.example.com".into(),
            subject: "dee".into(),
            created_at: now,
        };
        identity.insert(db.db()).await.unwrap();
        for (n, by) in [Some(guest), Some(guest), Some(admin), Some(known), None]
            .into_iter()
            .enumerate()
        {
            let mut invitation = Invitation {
                id: 0,
                organization: OrganizationId::new(),
                email: "someone@example.com".into(),
                role: Role::Viewer,
                token_hash: format!("hash {n}"),
                created_at: now,
                created_by: None,
                expires_at: now,
                accepted_at: by.map(|_| now),
                accepted_by: by,
            };
            invitation.insert(db.db()).await.unwrap();
        }

        // Cut before it is said done, it is done again.
        let most = migrations().into_iter().filter(|m| m.version() < FILLED);
        migrate_with(&db, most.collect()).await.unwrap();
        fill(&db).await.unwrap();
        let rest = migrations().into_iter().map(|m| m.version());
        let rest: Vec<i64> = rest.filter(|v| *v >= FILLED).collect();
        assert_eq!(migrate(&db).await.unwrap(), rest);
        let given = AppRepository::query().all(db.db()).await.unwrap();
        let given: Vec<_> = given.iter().map(|g| (g.app, &*g.repository)).collect();
        assert_eq!(given, [(shop.id, "max/shop")]);
        let to_prove = AddressToProve::query().all(db.db()).await.unwrap();
        let to_prove: Vec<_> = to_prove.iter().map(|a| a.user).collect();
        assert_eq!(to_prove, [guest]);
        let proved = ProvedDomain::query().all(db.db()).await.unwrap();
        let proved: Vec<_> = proved.iter().map(|p| (p.app, p.domain)).collect();
        assert_eq!(proved, [(shop.id, domain.id)]);
        assert!(migrate(&db).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_existing_database_gets_only_the_new_migrations_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = open(dir.path());
            migrate(&db).await.unwrap();
            crate::models::App {
                id: AppId::new(),
                name: "shop".into(),
                repository: None,
                branch: "main".into(),
                stack: None,
                mode: None,
                auto_deploy: false,
                created_by: None,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            }
            .insert(db.db())
            .await
            .unwrap();
        }
        // The next version of HOSTRIX, with one more migration: an expand.
        let db = open(dir.path());
        let mut next = migrations();
        let version = next.len() as i64 + 1;
        next.push(
            Change::expand(version, "later")
                .create_table::<Later>()
                .into_migration(),
        );
        assert_eq!(migrate_with(&db, next).await.unwrap(), [version]);
        assert_eq!(
            crate::models::App::query()
                .all(db.db())
                .await
                .unwrap()
                .len(),
            1
        );
        Later {
            id: 0,
            note: "x".into(),
        }
        .insert(db.db())
        .await
        .unwrap();

        // Going back to the older binary: it only added, the older one runs
        // beside it, its rows there, the new table ignored.
        assert!(migrate(&db).await.unwrap().is_empty());
        assert_eq!(
            crate::models::App::query()
                .all(db.db())
                .await
                .unwrap()
                .len(),
            1
        );

        // Once a newer one removes something, going back is refused.
        let mut after = migrations();
        after.push(
            Change::expand(version, "later")
                .create_table::<Later>()
                .into_migration(),
        );
        after.push(
            Change::contract(version + 1, "drop_later", version)
                .drop_table("later_table")
                .into_migration(),
        );
        assert_eq!(migrate_with(&db, after).await.unwrap(), [version + 1]);
        let err = migrate(&db).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert!(
            err.to_string().contains(&format!(
                "newer HOSTRIX that changed what this one needs (migration {} `contract:drop_later`)",
                version + 1
            )),
            "{err}"
        );
    }

    #[test]
    fn each_change_keeps_to_its_kind() {
        // The changes of HOSTRIX do.
        check(&changes()).unwrap();
        let fine = [
            Change::expand(7, "add").create_table::<Later>(),
            Change::expand(8, "add_column").sql("alter table later_table add column x text"),
            Change::contract(9, "remove", 7).drop_table("later_table"),
        ];
        check(&fine).unwrap();
        assert_eq!(fine[2].kind(), Kind::Contract(7));

        let removing = [Change::expand(7, "sneaky").drop_table("apps")];
        let said = check(&removing).unwrap_err().to_string();
        assert!(said.contains("is an expand but removes (drop)"), "{said}");
        let deleting = [Change::expand(7, "purge").sql("DELETE FROM sessions")];
        assert!(check(&deleting).is_err());

        let orphan = [Change::contract(7, "remove", 3)];
        assert!(
            check(&orphan)
                .unwrap_err()
                .to_string()
                .contains("not an earlier expand")
        );
        let early = [
            Change::contract(7, "remove", 8),
            Change::expand(8, "add").create_table::<Later>(),
        ];
        assert!(check(&early).is_err());
    }

    /// What each migration makes, as `tables.txt` keeps it: a table that is
    /// there already is not made again on the servers that have it, so what
    /// it holds cannot be changed in its model alone.
    #[test]
    fn a_table_never_changes_without_a_migration() {
        use std::fmt::Write as _;
        let mut now = String::new();
        for change in first().into_iter().chain(changes()) {
            let version = change.migration.version();
            for table in change.tables() {
                for column in table.columns {
                    let _ = write!(now, "{version} {}.{}", table.name, column.name);
                    let _ = write!(now, " {:?}", column.kind);
                    for (is, word) in [
                        (column.primary_key, "key"),
                        (column.auto_increment, "counted"),
                        (column.nullable, "or nothing"),
                        (column.unique, "unique"),
                        (column.indexed, "indexed"),
                    ] {
                        if is {
                            let _ = write!(now, ", {word}");
                        }
                    }
                    if let Some(default) = column.default {
                        let _ = write!(now, ", else {default}");
                    }
                    now.push('\n');
                }
                for index in table.indexes {
                    let unique = if index.unique { "unique " } else { "" };
                    let of = index.label(table);
                    let _ = writeln!(now, "{version} {}: {unique}index of {of}", table.name);
                }
            }
        }
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/src/tables.txt");
        let kept = std::fs::read_to_string(file).unwrap_or_default();
        let there: BTreeSet<&str> = now.lines().collect();
        let gone: Vec<&str> = kept.lines().filter(|l| !there.contains(l)).collect();
        assert!(
            gone.is_empty(),
            "changed without a migration: {gone:#?}\nAdd a table, or a change with `sql`. What no \
             version published has may be taken out of tables.txt."
        );
        let versions = |text: &str| -> Vec<i64> {
            let of = |line: &str| line.split(' ').next()?.parse().ok();
            text.lines().filter_map(of).collect()
        };
        let last = versions(&kept).into_iter().max().unwrap_or(0);
        let known: BTreeSet<&str> = kept.lines().collect();
        let late: Vec<&str> = now
            .lines()
            .filter(|line| !known.contains(line) && versions(line)[0] <= last)
            .collect();
        assert!(late.is_empty(), "added without a migration: {late:#?}");
        if now != kept && std::env::var_os("HOSTRIX_UPDATE_TABLES").is_some() {
            std::fs::write(file, now).unwrap();
            return;
        }
        assert_eq!(now, kept, "HOSTRIX_UPDATE_TABLES=1 writes what is new");
    }

    #[test]
    fn names_say_the_kind() {
        let expand = Change::expand(7, "add").into_migration();
        let contract = Change::contract(8, "remove", 7).into_migration();
        assert_eq!(expand.name(), "expand:add");
        assert_eq!(contract.name(), "contract:remove");
    }

    #[test]
    fn versions_are_unique_and_increasing() {
        let versions: Vec<i64> = migrations().iter().map(Migration::version).collect();
        let mut sorted = versions.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(versions, sorted);
        assert_eq!(versions.first(), Some(&1));
    }
}
