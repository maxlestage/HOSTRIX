//! The stores: the operations HOSTRIX does on its tables, validated, so that
//! the other crates never write a row by hand.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> hostrix_core::HostrixResult<()> {
//! use std::sync::Arc;
//! use hostrix_contracts::prelude::*;
//! use hostrix_database::{Database, DatabaseOptions, migrations, stores::{NewApp, Stores}};
//!
//! let dir = tempfile::tempdir()?;
//! let db = Database::open(DatabaseOptions::new(dir.path().join("db"), dir.path().join("key")))?;
//! migrations::migrate(&db).await?;
//! let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
//! let app = stores.apps().create(NewApp::new("shop").repository("acme/shop")).await?;
//! let production = stores.environments().production(app.id).await?;
//! assert_eq!(production.name, "production");
//! # Ok(()) }
//! ```

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;
use nuage::Embedded;

use crate::models::*;
use crate::{Database, db_error};

/// The stores of a database.
#[derive(Debug, Clone)]
pub struct Stores {
    db: Arc<Database>,
    clock: SharedClock,
}

/// Forgets the secrets kept under `app`, and everything said of them.
async fn forget_secrets(tx: &nuage::EmbeddedTransaction, app: AppId) -> memoire_orm::Result<()> {
    SecretRecord::delete_many()
        .filter(SecretRecord::APP.eq(app))
        .execute(tx)
        .await?;
    SecretEvent::delete_many()
        .filter(SecretEvent::APP.eq(app))
        .execute(tx)
        .await?;
    SecretUse::delete_many()
        .filter(SecretUse::APP.eq(app))
        .execute(tx)
        .await?;
    SecretGiven::delete_many()
        .filter(SecretGiven::APP.eq(app))
        .execute(tx)
        .await?;
    Ok(())
}

impl Stores {
    /// The stores of a migrated database.
    pub fn new(db: Arc<Database>, clock: SharedClock) -> Self {
        Self { db, clock }
    }

    /// The time of the clock of the stores.
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// The clock of the stores.
    pub fn clock(&self) -> &SharedClock {
        &self.clock
    }

    /// The database under the stores.
    pub fn database(&self) -> &Arc<Database> {
        &self.db
    }

    pub(crate) fn db(&self) -> &Embedded {
        self.db.db()
    }

    /// The applications.
    pub fn apps(&self) -> AppStore<'_> {
        AppStore(self)
    }

    /// The environments.
    pub fn environments(&self) -> EnvironmentStore<'_> {
        EnvironmentStore(self)
    }

    /// The builds.
    pub fn builds(&self) -> BuildStore<'_> {
        BuildStore(self)
    }

    /// The releases.
    pub fn releases(&self) -> ReleaseStore<'_> {
        ReleaseStore(self)
    }

    /// The deployments.
    pub fn deployments(&self) -> DeploymentStore<'_> {
        DeploymentStore(self)
    }

    /// The domains.
    pub fn domains(&self) -> DomainStore<'_> {
        DomainStore(self)
    }

    /// The users.
    pub fn users(&self) -> UserStore<'_> {
        UserStore(self)
    }

    /// The roles given on one thing only.
    pub fn grants(&self) -> GrantStore<'_> {
        GrantStore(self)
    }

    /// The organisations, their projects, members and invitations.
    pub fn organizations(&self) -> OrganizationStore<'_> {
        OrganizationStore(self)
    }

    /// The clusters of the regions.
    pub fn clusters(&self) -> clusters::ClusterStore<'_> {
        clusters::ClusterStore(self)
    }

    /// The objects of the buckets, and their keys.
    pub fn objects(&self) -> objects::ObjectStore<'_> {
        objects::ObjectStore(self)
    }

    /// The calls HOSTRIX makes to the applications.
    pub fn executions(&self) -> executions::ExecutionStore<'_> {
        executions::ExecutionStore(self)
    }

    /// What is installed from the catalogue.
    pub fn installations(&self) -> installations::InstallationStore<'_> {
        installations::InstallationStore(self)
    }

    /// The programs that act by themselves, and whom they trust.
    pub fn services(&self) -> services::ServiceStore<'_> {
        services::ServiceStore(self)
    }

    /// The audit logs of the regions, and how far what is sent has gone.
    pub fn collected(&self) -> collected::CollectedStore<'_> {
        collected::CollectedStore(self)
    }

    /// What the builds are made of, and the vulnerabilities known in it.
    pub fn security(&self) -> security::SecurityStore<'_> {
        security::SecurityStore(self)
    }

    /// The rules of access.
    pub fn rules(&self) -> services::RuleStore<'_> {
        services::RuleStore(self)
    }

    /// Which application may reach which on the internal network.
    pub fn links(&self) -> AppLinkStore<'_> {
        AppLinkStore(self)
    }

    /// The prices, the plans, the credits, the budgets and the invoices.
    pub fn billing(&self) -> billing::BillingStore<'_> {
        billing::BillingStore(self)
    }

    /// What each thing used, day by day, kept once it is gone.
    pub fn ledger(&self) -> LedgerStore<'_> {
        LedgerStore(self)
    }

    /// What each application used, hour by hour.
    pub fn usage(&self) -> AppUsageStore<'_> {
        AppUsageStore(self)
    }

    /// What the instances of each environment took, one by one, hour by
    /// hour.
    pub fn peaks(&self) -> InstancePeakStore<'_> {
        InstancePeakStore(self)
    }

    /// How the applications are backed up by themselves, and their backups.
    pub fn backups(&self) -> AppBackupStore<'_> {
        AppBackupStore(self)
    }

    /// The devices people sign in from.
    pub fn devices(&self) -> DeviceStore<'_> {
        DeviceStore(self)
    }

    /// The devices that show notifications.
    pub fn push(&self) -> push::PushStore<'_> {
        push::PushStore(self)
    }

    /// Who the users are at the provider they sign in with.
    pub fn identities(&self) -> IdentityStore<'_> {
        IdentityStore(self)
    }

    /// The sessions.
    pub fn sessions(&self) -> SessionStore<'_> {
        SessionStore(self)
    }

    /// The API tokens.
    pub fn tokens(&self) -> TokenStore<'_> {
        TokenStore(self)
    }

    /// The recovery codes of two-factor authentication.
    pub fn recovery_codes(&self) -> RecoveryCodeStore<'_> {
        RecoveryCodeStore(self)
    }

    /// The webhook deliveries received.
    pub fn deliveries(&self) -> DeliveryStore<'_> {
        DeliveryStore(self)
    }

    /// The sealed secrets.
    pub fn secrets(&self) -> SecretRecordStore<'_> {
        SecretRecordStore(self)
    }

    /// What was proposed for the applications, and what people decided.
    pub fn needs(&self) -> NeedStore<'_> {
        NeedStore(self)
    }

    /// The incidents.
    pub fn incidents(&self) -> IncidentStore<'_> {
        IncidentStore(self)
    }

    /// What is, and was, recommended.
    pub fn recommendations(&self) -> RecommendationStore<'_> {
        RecommendationStore(self)
    }

    /// The repairs, made or asked.
    pub fn repairs(&self) -> RepairStore<'_> {
        RepairStore(self)
    }

    /// The nodes of the cluster.
    pub fn nodes(&self) -> NodeStore<'_> {
        NodeStore(self)
    }

    /// The previews of pull requests.
    pub fn previews(&self) -> PreviewStore<'_> {
        PreviewStore(self)
    }

    /// The audit log.
    pub fn audit(&self) -> crate::audit::AuditLog<'_> {
        crate::audit::AuditLog(self)
    }
}

// ----- validation ---------------------------------------------------------------

/// An application name: 1 to 40 lower-case letters, digits and dashes, not
/// starting or ending with a dash (it becomes a sub-domain).
pub fn check_app_name(name: &str) -> HostrixResult<()> {
    check_name("application", name)
}

/// The name of an application, an organisation or a project, as it goes in
/// addresses: lower case, digits and dashes.
pub fn check_name(what: &str, name: &str) -> HostrixResult<()> {
    let ok = (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "`{name}` is not a valid {what} name: 1 to 40 lower-case letters, digits and dashes, not starting or ending with a dash"
        )))
    }
}

/// A repository: `owner/name` on GitHub, its address elsewhere.
pub fn check_repository(repository: &str) -> HostrixResult<()> {
    hostrix_core::repository::check(repository)
}

/// A host name, returned in lower case (`Shop.Example.com` → `shop.example.com`).
pub fn normalize_hostname(hostname: &str) -> HostrixResult<String> {
    let host = hostname.trim().trim_end_matches('.').to_ascii_lowercase();
    let label_ok = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    if host.len() <= 253 && labels.len() >= 2 && labels.iter().all(|l| label_ok(l)) {
        Ok(host)
    } else {
        Err(HostrixError::invalid(format!(
            "`{hostname}` is not a domain name (like `shop.example.com`)"
        )))
    }
}

/// A commit: 40 hexadecimal digits, returned in lower case.
pub fn normalize_commit(commit: &str) -> HostrixResult<String> {
    if commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(commit.to_ascii_lowercase())
    } else {
        Err(HostrixError::invalid(format!(
            "`{commit}` is not a full commit hash (40 hexadecimal digits)"
        )))
    }
}

/// An e-mail address, returned in lower case.
pub fn normalize_email(email: &str) -> HostrixResult<String> {
    let email = email.trim().to_lowercase();
    match email.split_once('@') {
        Some((local, domain))
            if !local.is_empty()
                && domain.contains('.')
                && !email.contains(char::is_whitespace)
                && email.len() <= 254 =>
        {
            Ok(email)
        }
        _ => Err(HostrixError::invalid(format!(
            "`{email}` is not an e-mail address"
        ))),
    }
}

fn missing(what: &'static str, id: impl std::fmt::Display) -> HostrixError {
    HostrixError::not_found(what, id)
}

// ----- applications ---------------------------------------------------------------

/// What is needed to create an application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApp {
    /// Its name.
    pub name: String,
    /// Its GitHub repository.
    pub repository: Option<String>,
    /// The branch deployed to production (`main`).
    pub branch: String,
    /// Deploy on each push.
    pub auto_deploy: bool,
    /// Who creates it.
    pub created_by: Option<UserId>,
}

impl NewApp {
    /// An application named `name`, on `main`, deployed on each push.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            repository: None,
            branch: "main".into(),
            auto_deploy: true,
            created_by: None,
        }
    }

    /// With a repository.
    pub fn repository(mut self, repository: impl Into<String>) -> Self {
        self.repository = Some(repository.into());
        self
    }

    /// With a branch.
    pub fn branch(mut self, branch: impl Into<String>) -> Self {
        self.branch = branch.into();
        self
    }
}

/// The applications.
#[derive(Debug, Clone, Copy)]
pub struct AppStore<'a>(&'a Stores);

impl AppStore<'_> {
    /// Creates an application and its `production` environment.
    pub async fn create(&self, new: NewApp) -> HostrixResult<App> {
        check_app_name(&new.name)?;
        if let Some(repository) = &new.repository {
            check_repository(repository)?;
        }
        if new.branch.trim().is_empty() {
            return Err(HostrixError::invalid("the branch is empty"));
        }
        let now = self.0.now();
        let app = App {
            id: AppId::new(),
            name: new.name,
            repository: new.repository,
            branch: new.branch,
            stack: None,
            mode: None,
            auto_deploy: new.auto_deploy,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        let env = Environment {
            id: EnvironmentId::new(),
            app: app.id,
            name: "production".into(),
            current_release: None,
            created_at: now,
        };
        let result = self
            .0
            .database()
            .transaction(|tx| {
                let (mut app, mut env) = (app.clone(), env.clone());
                Box::pin(async move {
                    app.insert(tx).await?;
                    env.insert(tx).await?;
                    Ok(())
                })
            })
            .await;
        match result {
            Ok(()) => Ok(app),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "an application named `{}` already exists",
                app.name
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// An application.
    pub async fn get(&self, id: AppId) -> HostrixResult<App> {
        App::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("application", id))
    }

    /// An application, by its name.
    pub async fn by_name(&self, name: &str) -> HostrixResult<App> {
        App::query()
            .filter(App::NAME.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("application", name))
    }

    /// Every application, by name.
    pub async fn list(&self) -> HostrixResult<Vec<App>> {
        App::query()
            .order_by(App::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The applications deployed from a repository on push (for the webhooks).
    pub async fn by_repository(&self, repository: &str) -> HostrixResult<Vec<App>> {
        App::query()
            .filter(App::REPOSITORY.eq(repository))
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Saves the changes of an application (its name stays valid and unique).
    pub async fn update(&self, mut app: App) -> HostrixResult<App> {
        check_app_name(&app.name)?;
        if let Some(repository) = &app.repository {
            check_repository(repository)?;
        }
        app.updated_at = self.0.now();
        match app.update(self.0.db()).await {
            Ok(()) => Ok(app),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "an application named `{}` already exists",
                app.name
            ))),
            Err(e) if e.is_not_found() => Err(missing("application", app.id)),
            Err(e) => Err(db_error(e)),
        }
    }

    /// The quarantine of `app`, if it is in one.
    pub async fn quarantined(&self, app: AppId) -> HostrixResult<Option<Quarantine>> {
        Quarantine::query()
            .filter(Quarantine::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Puts `app` in quarantine, for `reason`; already in one, it stays as
    /// it is.
    pub async fn quarantine(&self, app: AppId, reason: &str) -> HostrixResult<Quarantine> {
        self.get(app).await?;
        if let Some(already) = self.quarantined(app).await? {
            return Ok(already);
        }
        let mut quarantine = Quarantine {
            id: 0,
            app,
            reason: reason.to_owned(),
            since: self.0.now(),
        };
        quarantine.insert(self.0.db()).await.map_err(db_error)?;
        Ok(quarantine)
    }

    /// Ends the quarantine of `app`; whether it was in one.
    pub async fn end_quarantine(&self, app: AppId) -> HostrixResult<bool> {
        let removed = Quarantine::delete_many()
            .filter(Quarantine::APP.eq(app))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(removed > 0)
    }

    /// The strategy people chose for `app`; `None`: as its `hostrix.toml`
    /// says.
    pub async fn strategy(
        &self,
        app: AppId,
    ) -> HostrixResult<Option<hostrix_contracts::model::Strategy>> {
        let found = StrategyChoice::query()
            .filter(StrategyChoice::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.and_then(|c| serde_json::from_value(serde_json::Value::String(c.strategy)).ok()))
    }

    /// Whether people chose that `app` goes on the nodes; `None`: as its
    /// `hostrix.toml` says.
    pub async fn on_nodes(&self, app: AppId) -> HostrixResult<Option<bool>> {
        let found = NodeChoice::query()
            .filter(NodeChoice::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.map(|choice| choice.nodes))
    }

    /// Chooses whether `app` goes on the nodes (`None`: as its
    /// `hostrix.toml` says).
    pub async fn set_on_nodes(&self, app: AppId, nodes: Option<bool>) -> HostrixResult<()> {
        self.get(app).await?;
        let now = self.0.now();
        self.0
            .database()
            .transaction(|tx| {
                Box::pin(async move {
                    NodeChoice::delete_many()
                        .filter(NodeChoice::APP.eq(app))
                        .execute(tx)
                        .await?;
                    if let Some(nodes) = nodes {
                        let mut choice = NodeChoice {
                            id: 0,
                            app,
                            nodes,
                            updated_at: now,
                        };
                        choice.insert(tx).await?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// Whether `app` may be fetched from its repository with the rights of the
    /// GitHub App.
    pub async fn repository_given(&self, app: &App) -> HostrixResult<bool> {
        let Some(repository) = &app.repository else {
            return Ok(false);
        };
        let given = AppRepository::query()
            .filter(AppRepository::APP.eq(app.id))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(given.is_some_and(|given| given.repository.eq_ignore_ascii_case(repository)))
    }

    /// Whether another application of `organization` was given `repository`.
    pub async fn repository_known_in(
        &self,
        organization: OrganizationId,
        repository: &str,
    ) -> HostrixResult<bool> {
        for home in self.0.organizations().apps_of(organization).await? {
            let app = self.get(home.app).await?;
            let same = app.repository.as_deref();
            if same.is_some_and(|same| same.eq_ignore_ascii_case(repository))
                && self.repository_given(&app).await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Lets `app` be fetched from the repository it has now with the rights of
    /// the GitHub App.
    pub async fn give_repository(&self, app: &App) -> HostrixResult<()> {
        let Some(repository) = &app.repository else {
            return Ok(());
        };
        let given = AppRepository {
            id: 0,
            app: app.id,
            repository: repository.clone(),
            given_at: self.0.now(),
        };
        self.0
            .database()
            .transaction(|tx| {
                let mut given = given.clone();
                Box::pin(async move {
                    AppRepository::delete_many()
                        .filter(AppRepository::APP.eq(given.app))
                        .execute(tx)
                        .await?;
                    given.insert(tx).await?;
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// Chooses the strategy of `app` (`None`: as its `hostrix.toml` says).
    pub async fn set_strategy(
        &self,
        app: AppId,
        strategy: Option<hostrix_contracts::model::Strategy>,
    ) -> HostrixResult<()> {
        self.get(app).await?;
        let existing = StrategyChoice::query()
            .filter(StrategyChoice::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        match (existing, strategy) {
            (Some(found), None) => {
                StrategyChoice::delete_by_key(self.0.db(), found.id)
                    .await
                    .map_err(db_error)?;
            }
            (None, None) => {}
            (found, Some(strategy)) => {
                let mut choice = StrategyChoice {
                    id: found.as_ref().map_or(0, |f| f.id),
                    app,
                    strategy: strategy.name().to_owned(),
                    updated_at: self.0.now(),
                };
                if found.is_some() {
                    choice.update(self.0.db()).await.map_err(db_error)?;
                } else {
                    choice.insert(self.0.db()).await.map_err(db_error)?;
                }
            }
        }
        Ok(())
    }

    /// Deletes an application with its environments, domains, secrets,
    /// proposal and decisions. Its builds,
    /// releases and deployments are kept for the audit.
    pub async fn delete(&self, id: AppId) -> HostrixResult<()> {
        self.get(id).await?;
        let environments: Vec<EnvironmentId> = self
            .0
            .environments()
            .of_app(id)
            .await?
            .into_iter()
            .map(|e| e.id)
            .collect();
        let incidents: Vec<i64> = IncidentRecord::query()
            .filter(IncidentRecord::APP.eq(id))
            .all(self.0.db())
            .await
            .map_err(db_error)?
            .into_iter()
            .map(|incident| incident.id)
            .collect();
        self.0
            .database()
            .transaction(|tx| {
                let environments = environments.clone();
                let incidents = incidents.clone();
                Box::pin(async move {
                    for environment in environments {
                        EnvironmentSettings::delete_many()
                            .filter(EnvironmentSettings::ENVIRONMENT.eq(environment))
                            .execute(tx)
                            .await?;
                        ScaleBounds::delete_many()
                            .filter(ScaleBounds::ENVIRONMENT.eq(environment))
                            .execute(tx)
                            .await?;
                        ClosedSite::delete_many()
                            .filter(ClosedSite::ENVIRONMENT.eq(environment))
                            .execute(tx)
                            .await?;
                        SitePassword::delete_many()
                            .filter(SitePassword::ENVIRONMENT.eq(environment))
                            .execute(tx)
                            .await?;
                        DeployHook::delete_many()
                            .filter(DeployHook::ENVIRONMENT.eq(environment))
                            .execute(tx)
                            .await?;
                        AutoscalePolicy::delete_many()
                            .filter(AutoscalePolicy::ENVIRONMENT.eq(environment))
                            .execute(tx)
                            .await?;
                    }
                    AppRepository::delete_many()
                        .filter(AppRepository::APP.eq(id))
                        .execute(tx)
                        .await?;
                    ForwardedDomain::delete_many()
                        .filter(ForwardedDomain::APP.eq(id))
                        .execute(tx)
                        .await?;
                    StrategyChoice::delete_many()
                        .filter(StrategyChoice::APP.eq(id))
                        .execute(tx)
                        .await?;
                    NodeChoice::delete_many()
                        .filter(NodeChoice::APP.eq(id))
                        .execute(tx)
                        .await?;
                    // They hold what it said: they go with it.
                    IncidentNote::delete_many()
                        .filter(IncidentNote::INCIDENT.is_in(incidents))
                        .execute(tx)
                        .await?;
                    IncidentRecord::delete_many()
                        .filter(IncidentRecord::APP.eq(id))
                        .execute(tx)
                        .await?;
                    RepairRecord::delete_many()
                        .filter(RepairRecord::APP.eq(id))
                        .execute(tx)
                        .await?;
                    RecommendationRecord::delete_many()
                        .filter(RecommendationRecord::APP.eq(id))
                        .execute(tx)
                        .await?;
                    Execution::delete_many()
                        .filter(Execution::APP.eq(id))
                        .execute(tx)
                        .await?;
                    AppImage::delete_by_key(tx, id).await?;
                    AppFiles::delete_by_key(tx, id).await?;
                    AppEdition::delete_many()
                        .filter(AppEdition::APP.eq(id))
                        .execute(tx)
                        .await?;
                    Quarantine::delete_many()
                        .filter(Quarantine::APP.eq(id))
                        .execute(tx)
                        .await?;
                    GrantRecord::delete_many()
                        .filter(GrantRecord::APP.eq(id))
                        .execute(tx)
                        .await?;
                    AppProject::delete_many()
                        .filter(AppProject::APP.eq(id))
                        .execute(tx)
                        .await?;
                    forget_secrets(tx, id).await?;
                    AppLink::delete_many()
                        .filter(AppLink::FROM_APP.eq(id))
                        .execute(tx)
                        .await?;
                    AppLink::delete_many()
                        .filter(AppLink::TO_APP.eq(id))
                        .execute(tx)
                        .await?;
                    BuildParts::delete_many()
                        .filter(BuildParts::APP.eq(id))
                        .execute(tx)
                        .await?;
                    VulnerabilitiesTold::delete_many()
                        .filter(VulnerabilitiesTold::APP.eq(id))
                        .execute(tx)
                        .await?;
                    VulnerabilityWaiver::delete_many()
                        .filter(VulnerabilityWaiver::APP.eq(id))
                        .execute(tx)
                        .await?;
                    AppUsage::delete_many()
                        .filter(AppUsage::APP.eq(id))
                        .execute(tx)
                        .await?;
                    InstancePeak::delete_many()
                        .filter(InstancePeak::APP.eq(id))
                        .execute(tx)
                        .await?;
                    BackupPolicy::delete_many()
                        .filter(BackupPolicy::APP.eq(id))
                        .execute(tx)
                        .await?;
                    AppBackup::delete_many()
                        .filter(AppBackup::APP.eq(id))
                        .execute(tx)
                        .await?;
                    RecoveryPoint::delete_many()
                        .filter(RecoveryPoint::APP.eq(id))
                        .execute(tx)
                        .await?;
                    RecoveryObjective::delete_many()
                        .filter(RecoveryObjective::APP.eq(id))
                        .execute(tx)
                        .await?;
                    BackupCheck::delete_many()
                        .filter(BackupCheck::APP.eq(id))
                        .execute(tx)
                        .await?;
                    VolumeRestore::delete_many()
                        .filter(VolumeRestore::APP.eq(id))
                        .execute(tx)
                        .await?;
                    Preview::delete_many()
                        .filter(Preview::APP.eq(id))
                        .execute(tx)
                        .await?;
                    ProvedDomain::delete_many()
                        .filter(ProvedDomain::APP.eq(id))
                        .execute(tx)
                        .await?;
                    Domain::delete_many()
                        .filter(Domain::APP.eq(id))
                        .execute(tx)
                        .await?;
                    Environment::delete_many()
                        .filter(Environment::APP.eq(id))
                        .execute(tx)
                        .await?;
                    ProposalRecord::delete_many()
                        .filter(ProposalRecord::APP.eq(id))
                        .execute(tx)
                        .await?;
                    NeedDecision::delete_many()
                        .filter(NeedDecision::APP.eq(id))
                        .execute(tx)
                        .await?;
                    App::delete_by_key(tx, id).await?;
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }
}

// ----- nodes ----------------------------------------------------------------------

/// The states of a node.
pub const NODE_STATES: [&str; 4] = ["registered", "online", "lost", "revoked"];

/// The incidents.
#[derive(Debug, Clone, Copy)]
pub struct IncidentStore<'a>(&'a Stores);

impl IncidentStore<'_> {
    /// Keeps a new incident.
    pub async fn create(&self, mut incident: IncidentRecord) -> HostrixResult<IncidentRecord> {
        incident.id = 0;
        incident.insert(self.0.db()).await.map_err(db_error)?;
        Ok(incident)
    }

    /// The incident `id`.
    pub async fn get(&self, id: i64) -> HostrixResult<IncidentRecord> {
        IncidentRecord::query()
            .filter(IncidentRecord::ID.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| HostrixError::not_found("incident", id))
    }

    /// Records how an incident goes.
    pub async fn save(&self, incident: &IncidentRecord) -> HostrixResult<()> {
        incident.update(self.0.db()).await.map_err(db_error)?;
        Ok(())
    }

    /// Those not over, the oldest first.
    pub async fn open(&self) -> HostrixResult<Vec<IncidentRecord>> {
        IncidentRecord::query()
            .filter(IncidentRecord::ENDED_AT.is_null())
            .order_by(IncidentRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The last one about `subject`.
    pub async fn last_of(&self, subject: &str) -> HostrixResult<Option<IncidentRecord>> {
        IncidentRecord::query()
            .filter(IncidentRecord::SUBJECT.eq(subject))
            .order_by(IncidentRecord::ID.desc())
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The last ones, the newest first: of `app` when one is given, and only
    /// those not over when `open`.
    pub async fn recent(
        &self,
        app: Option<AppId>,
        open: bool,
        limit: u64,
    ) -> HostrixResult<Vec<IncidentRecord>> {
        let mut query = IncidentRecord::query();
        if let Some(app) = app {
            query = query.filter(IncidentRecord::APP.eq(app));
        }
        if open {
            query = query.filter(IncidentRecord::ENDED_AT.is_null());
        }
        query
            .order_by(IncidentRecord::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Those that were going on at some time from `since` to `until`: begun
    /// before `until`, and not over before `since`; the oldest first.
    pub async fn between(
        &self,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> HostrixResult<Vec<IncidentRecord>> {
        let begun = IncidentRecord::query()
            .filter(IncidentRecord::STARTED_AT.lt(until))
            .order_by(IncidentRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(begun
            .into_iter()
            .filter(|incident| incident.ended_at.is_none_or(|ended| ended >= since))
            .collect())
    }

    /// Those of `apps` that were going on at some time since `since`, the
    /// oldest first.
    pub async fn of_apps(
        &self,
        apps: &[AppId],
        since: DateTime<Utc>,
    ) -> HostrixResult<Vec<IncidentRecord>> {
        if apps.is_empty() {
            return Ok(Vec::new());
        }
        let going_on = IncidentRecord::ENDED_AT.is_null();
        IncidentRecord::query()
            .filter(IncidentRecord::APP.is_in(apps.to_vec()))
            .filter(going_on.or(IncidentRecord::ENDED_AT.ge(since)))
            .order_by(IncidentRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What was done and said of these `incidents`, the oldest first.
    pub async fn notes(&self, incidents: &[i64]) -> HostrixResult<Vec<IncidentNote>> {
        if incidents.is_empty() {
            return Ok(Vec::new());
        }
        IncidentNote::query()
            .filter(IncidentNote::INCIDENT.is_in(incidents.to_vec()))
            .order_by(IncidentNote::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Keeps what a person did, or said, of an incident.
    pub async fn note(&self, mut note: IncidentNote) -> HostrixResult<IncidentNote> {
        note.id = 0;
        note.insert(self.0.db()).await.map_err(db_error)?;
        Ok(note)
    }

    /// Forgets those over before `before`, what was said of them, and the
    /// repairs of that time.
    pub async fn purge(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        let over: Vec<i64> = IncidentRecord::query()
            .filter(IncidentRecord::ENDED_AT.lt(before))
            .all(self.0.db())
            .await
            .map_err(db_error)?
            .into_iter()
            .map(|incident| incident.id)
            .collect();
        if !over.is_empty() {
            IncidentNote::delete_many()
                .filter(IncidentNote::INCIDENT.is_in(over))
                .execute(self.0.db())
                .await
                .map_err(db_error)?;
        }
        RepairRecord::delete_many()
            .filter(RepairRecord::ENDED_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        IncidentRecord::delete_many()
            .filter(IncidentRecord::ENDED_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }
}

/// The repairs, made or asked.
#[derive(Debug, Clone, Copy)]
pub struct RepairStore<'a>(&'a Stores);

impl RepairStore<'_> {
    /// Keeps a new repair.
    pub async fn create(&self, mut repair: RepairRecord) -> HostrixResult<RepairRecord> {
        repair.id = 0;
        repair.insert(self.0.db()).await.map_err(db_error)?;
        Ok(repair)
    }

    /// The repair `id`.
    pub async fn get(&self, id: i64) -> HostrixResult<RepairRecord> {
        RepairRecord::query()
            .filter(RepairRecord::ID.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| HostrixError::not_found("repair", id))
    }

    /// Records what became of a repair.
    pub async fn save(&self, repair: &RepairRecord) -> HostrixResult<()> {
        repair.update(self.0.db()).await.map_err(db_error)?;
        Ok(())
    }

    /// The last repairs, the newest first.
    pub async fn recent(&self, limit: u64) -> HostrixResult<Vec<RepairRecord>> {
        RepairRecord::query()
            .order_by(RepairRecord::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Those something is still expected of: asked, or being made.
    pub async fn open(&self) -> HostrixResult<Vec<RepairRecord>> {
        RepairRecord::query()
            .filter(RepairRecord::STATE.is_in(["asked".to_owned(), "running".to_owned()]))
            .order_by(RepairRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Those of `subject` since `since`.
    pub async fn of_subject(
        &self,
        subject: &str,
        since: DateTime<Utc>,
    ) -> HostrixResult<Vec<RepairRecord>> {
        RepairRecord::query()
            .filter(RepairRecord::SUBJECT.eq(subject))
            .filter(RepairRecord::CREATED_AT.ge(since))
            .order_by(RepairRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// How many HOSTRIX started by itself since `since`.
    pub async fn started_alone_since(&self, since: DateTime<Utc>) -> HostrixResult<u32> {
        let found = RepairRecord::query()
            .filter(RepairRecord::CREATED_AT.ge(since))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        let alone = found
            .iter()
            .filter(|r| r.started_at.is_some() && r.decided_by.is_none())
            .count();
        Ok(u32::try_from(alone).unwrap_or(u32::MAX))
    }
}

/// The nodes of the cluster.
#[derive(Debug, Clone, Copy)]
pub struct NodeStore<'a>(&'a Stores);

impl NodeStore<'_> {
    /// Whether the node `name` can be registered: no node has this name, or
    /// one had it until it was revoked, and keeps no volume.
    pub async fn free(&self, name: &str) -> HostrixResult<Option<NodeRecord>> {
        let found = NodeRecord::query()
            .filter(NodeRecord::NAME.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        let Some(before) = found else {
            return Ok(None);
        };
        if before.state != REVOKED {
            return Err(HostrixError::Conflict(format!(
                "the node {name} is already registered: revoke it first"
            )));
        }
        // The volumes are on the machine before: found empty on another one,
        // their applications would start as new.
        let kept = VolumeHome::query()
            .filter(VolumeHome::NODE.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        match kept {
            None => Ok(Some(before)),
            Some(home) => Err(HostrixError::Conflict(format!(
                "the node {name}, revoked, keeps the volume {} of an application: give this machine another name",
                home.volume
            ))),
        }
    }

    /// Registers the node `name`, never heard from yet. Nothing of one
    /// revoked, that had this name, is its own.
    pub async fn register(&self, name: &str, by: Option<UserId>) -> HostrixResult<NodeRecord> {
        let mut node = NodeRecord {
            id: 0,
            name: name.to_owned(),
            state: "registered".to_owned(),
            capacity: "{}".to_owned(),
            instances: 0,
            software: None,
            protocol: None,
            registered_at: self.0.now(),
            last_seen_at: None,
            registered_by: by,
        };
        if let Some(before) = self.free(name).await? {
            node.id = before.id;
            node.update(self.0.db()).await.map_err(db_error)?;
            let mut settings = self.settings(name).await?;
            if settings.id != 0 {
                settings.labels = "{}".to_owned();
                settings.held = false;
                settings.reason = None;
                self.set_settings(settings).await?;
            }
            NodeMachine::delete_many()
                .filter(NodeMachine::NODE.eq(name))
                .execute(self.0.db())
                .await
                .map_err(db_error)?;
            return Ok(node);
        }
        match node.insert(self.0.db()).await {
            Ok(()) => Ok(node),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "the node {name} is already registered"
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// The node `name`.
    pub async fn get(&self, name: &str) -> HostrixResult<NodeRecord> {
        NodeRecord::query()
            .filter(NodeRecord::NAME.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("node", name))
    }

    /// Every node, by name.
    pub async fn list(&self) -> HostrixResult<Vec<NodeRecord>> {
        NodeRecord::query()
            .order_by(NodeRecord::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Keeps what the node `name` is made of, in JSON.
    pub async fn set_machine(&self, name: &str, machine: String) -> HostrixResult<()> {
        let found = NodeMachine::query()
            .filter(NodeMachine::NODE.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        let mut record = NodeMachine {
            id: found.as_ref().map_or(0, |m| m.id),
            node: name.to_owned(),
            machine,
            said_at: self.0.now(),
        };
        if found.is_some() {
            record.update(self.0.db()).await.map_err(db_error)?;
        } else {
            record.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(())
    }

    /// What the nodes are made of, those that said it.
    pub async fn machines(&self) -> HostrixResult<Vec<NodeMachine>> {
        NodeMachine::query()
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What people decided about the node `name`; the defaults when
    /// nothing was.
    pub async fn settings(&self, name: &str) -> HostrixResult<NodeSettings> {
        let found = NodeSettings::query()
            .filter(NodeSettings::NODE.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.unwrap_or_else(|| NodeSettings {
            id: 0,
            node: name.to_owned(),
            labels: "{}".to_owned(),
            held: false,
            reason: None,
            updated_at: self.0.now(),
        }))
    }

    /// Replaces what people decided about `settings.node`.
    pub async fn set_settings(&self, mut settings: NodeSettings) -> HostrixResult<NodeSettings> {
        self.get(&settings.node).await?;
        let labels: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&settings.labels)
                .map_err(|_| HostrixError::invalid("labels: an object of names and text values"))?;
        for (name, value) in &labels {
            let fine = |t: &str| {
                (1..=63).contains(&t.len())
                    && t.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            };
            if !fine(name) || !fine(value) {
                return Err(HostrixError::invalid(format!(
                    "the label {name}={value}: letters, digits, `-`, `_` and `.`, at most 63"
                )));
            }
        }
        settings.updated_at = self.0.now();
        let existing = NodeSettings::query()
            .filter(NodeSettings::NODE.eq(settings.node.as_str()))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        match existing {
            Some(found) => {
                settings.id = found.id;
                settings.update(self.0.db()).await.map_err(db_error)?;
            }
            None => {
                settings.id = 0;
                settings.insert(self.0.db()).await.map_err(db_error)?;
            }
        }
        Ok(settings)
    }

    /// The nodes that keep the volumes of `app`.
    pub async fn volume_homes(&self, app: AppId) -> HostrixResult<Vec<VolumeHome>> {
        VolumeHome::query()
            .filter(VolumeHome::APP.eq(app))
            .order_by(VolumeHome::VOLUME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Records that `node` keeps the volume `volume` of `app`; a volume
    /// already kept elsewhere is refused.
    pub async fn bind_volume(&self, app: AppId, volume: &str, node: &str) -> HostrixResult<()> {
        if let Some(home) = self
            .volume_homes(app)
            .await?
            .into_iter()
            .find(|h| h.volume == volume)
        {
            return if home.node == node {
                Ok(())
            } else {
                Err(HostrixError::Conflict(format!(
                    "the volume {volume} is kept by {}, not {node}",
                    home.node
                )))
            };
        }
        let mut home = VolumeHome {
            id: 0,
            app,
            volume: volume.to_owned(),
            node: node.to_owned(),
            created_at: self.0.now(),
        };
        home.insert(self.0.db()).await.map_err(db_error)
    }

    /// Saves `node` as it is now; one revoked meanwhile stays so.
    pub async fn save(&self, node: &NodeRecord) -> HostrixResult<()> {
        if !NODE_STATES.contains(&node.state.as_str()) {
            return Err(HostrixError::invalid(format!(
                "{:?} is not the state of a node",
                node.state
            )));
        }
        let revoked = self
            .0
            .database()
            .transaction(|tx| {
                let node = node.clone();
                Box::pin(async move {
                    let now = NodeRecord::query()
                        .filter(NodeRecord::NAME.eq(node.name.as_str()))
                        .first(tx)
                        .await?;
                    if node.state != REVOKED && now.is_some_and(|now| now.state == REVOKED) {
                        return Ok(true);
                    }
                    node.update(tx).await?;
                    Ok(false)
                })
            })
            .await
            .map_err(db_error)?;
        if revoked {
            return Err(HostrixError::Conflict(format!("{} is revoked", node.name)));
        }
        Ok(())
    }
}

/// The state of a node that is refused for ever.
const REVOKED: &str = "revoked";

// ----- previews -------------------------------------------------------------------

/// The previews of pull requests.
#[derive(Debug, Clone, Copy)]
pub struct PreviewStore<'a>(&'a Stores);

impl PreviewStore<'_> {
    /// Records that `environment` previews the pull request `number` of
    /// `app`, at `head_commit` of `head_branch`, until `expires_at`.
    #[allow(clippy::too_many_arguments)]
    pub async fn record(
        &self,
        app: AppId,
        environment: EnvironmentId,
        number: i64,
        head_branch: &str,
        head_commit: &str,
        url: Option<&str>,
        expires_at: DateTime<Utc>,
    ) -> HostrixResult<Preview> {
        let now = self.0.now();
        let mut preview = match self.of_environment(environment).await? {
            Some(preview) => preview,
            None => Preview {
                id: 0,
                environment,
                app,
                number,
                head_branch: String::new(),
                head_commit: String::new(),
                url: None,
                expires_at,
                updated_at: now,
            },
        };
        preview.head_branch = head_branch.to_owned();
        preview.head_commit = head_commit.to_owned();
        preview.url = url.map(str::to_owned);
        preview.expires_at = expires_at;
        preview.updated_at = now;
        if preview.id == 0 {
            preview.insert(self.0.db()).await.map_err(db_error)?;
        } else {
            preview.update(self.0.db()).await.map_err(db_error)?;
        }
        Ok(preview)
    }

    /// The preview `environment` is, if it is one.
    pub async fn of_environment(
        &self,
        environment: EnvironmentId,
    ) -> HostrixResult<Option<Preview>> {
        Preview::query()
            .filter(Preview::ENVIRONMENT.eq(environment))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The previews of `app`, by number.
    pub async fn of_app(&self, app: AppId) -> HostrixResult<Vec<Preview>> {
        Preview::query()
            .filter(Preview::APP.eq(app))
            .order_by(Preview::NUMBER.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The previews past their time at `now`.
    pub async fn expired(&self, now: DateTime<Utc>) -> HostrixResult<Vec<Preview>> {
        Preview::query()
            .filter(Preview::EXPIRES_AT.lt(now))
            .all(self.0.db())
            .await
            .map_err(db_error)
    }
}

// ----- needs ----------------------------------------------------------------------

/// The choices about an item of a proposal.
pub const CHOICES: [&str; 3] = ["accepted", "modified", "refused"];

/// What was proposed for the applications, and what people decided.
#[derive(Debug, Clone, Copy)]
pub struct NeedStore<'a>(&'a Stores);

impl NeedStore<'_> {
    /// Keeps `body`, read from `commit`, as the latest proposal for `app`.
    pub async fn propose(&self, app: AppId, commit: &str, body: &str) -> HostrixResult<()> {
        let now = self.0.now();
        match self.proposal(app).await? {
            Some(mut record) => {
                record.commit = commit.to_owned();
                record.body = body.to_owned();
                record.created_at = now;
                record.update(self.0.db()).await.map_err(db_error)
            }
            None => {
                let mut record = ProposalRecord {
                    id: 0,
                    app,
                    commit: commit.to_owned(),
                    body: body.to_owned(),
                    created_at: now,
                };
                record.insert(self.0.db()).await.map_err(db_error)
            }
        }
    }

    /// The latest proposal for `app`.
    pub async fn proposal(&self, app: AppId) -> HostrixResult<Option<ProposalRecord>> {
        ProposalRecord::query()
            .filter(ProposalRecord::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Records the decision about `key` for `app`, replacing an earlier one.
    pub async fn decide(
        &self,
        app: AppId,
        key: &str,
        choice: &str,
        value: Option<&str>,
        decided_by: Option<UserId>,
    ) -> HostrixResult<NeedDecision> {
        if !CHOICES.contains(&choice) {
            return Err(HostrixError::invalid(format!(
                "{choice:?} is not a decision: accepted, modified or refused"
            )));
        }
        if (choice == "modified") != value.is_some() {
            return Err(HostrixError::invalid(
                "a value goes with a modification, and only with one",
            ));
        }
        self.0.apps().get(app).await?;
        let now = self.0.now();
        let mut decision = match self.decision(app, key).await? {
            Some(decision) => decision,
            None => NeedDecision {
                id: 0,
                app,
                key: key.to_owned(),
                choice: String::new(),
                value: None,
                decided_by: None,
                decided_at: now,
            },
        };
        decision.choice = choice.to_owned();
        decision.value = value.map(str::to_owned);
        decision.decided_by = decided_by;
        decision.decided_at = now;
        if decision.id == 0 {
            decision.insert(self.0.db()).await.map_err(db_error)?;
        } else {
            decision.update(self.0.db()).await.map_err(db_error)?;
        }
        Ok(decision)
    }

    /// The decision about `key` for `app`.
    pub async fn decision(&self, app: AppId, key: &str) -> HostrixResult<Option<NeedDecision>> {
        NeedDecision::query()
            .filter(NeedDecision::APP.eq(app))
            .filter(NeedDecision::KEY.eq(key))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Every decision for `app`, by key.
    pub async fn decisions(&self, app: AppId) -> HostrixResult<Vec<NeedDecision>> {
        NeedDecision::query()
            .filter(NeedDecision::APP.eq(app))
            .order_by(NeedDecision::KEY.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Forgets the decision about `key`: it is proposed again. Whether there
    /// was one.
    pub async fn forget(&self, app: AppId, key: &str) -> HostrixResult<bool> {
        let deleted = NeedDecision::delete_many()
            .filter(NeedDecision::APP.eq(app))
            .filter(NeedDecision::KEY.eq(key))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(deleted > 0)
    }
}

// ----- environments ---------------------------------------------------------------

/// The environments.
#[derive(Debug, Clone, Copy)]
pub struct EnvironmentStore<'a>(&'a Stores);

impl EnvironmentStore<'_> {
    /// An environment.
    pub async fn get(&self, id: EnvironmentId) -> HostrixResult<Environment> {
        Environment::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("environment", id))
    }

    /// The environments of an application, by name.
    pub async fn of_app(&self, app: AppId) -> HostrixResult<Vec<Environment>> {
        Environment::query()
            .filter(Environment::APP.eq(app))
            .order_by(Environment::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The `production` environment of an application.
    pub async fn production(&self, app: AppId) -> HostrixResult<Environment> {
        self.named(app, "production").await
    }

    /// An environment of an application, by name.
    pub async fn named(&self, app: AppId, name: &str) -> HostrixResult<Environment> {
        Environment::query()
            .filter(Environment::APP.eq(app))
            .filter(Environment::NAME.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("environment", format!("{app}/{name}")))
    }

    /// Adds an environment (`staging`, `preview-42`…).
    pub async fn create(&self, app: AppId, name: &str) -> HostrixResult<Environment> {
        check_environment_name(name)?;
        self.0.apps().get(app).await?;
        let mut env = Environment {
            id: EnvironmentId::new(),
            app,
            name: name.into(),
            current_release: None,
            created_at: self.0.now(),
        };
        match env.insert(self.0.db()).await {
            Ok(()) => Ok(env),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "the environment `{name}` already exists"
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// What `id` changes for its deployments; the defaults when nothing
    /// was said.
    pub async fn settings(&self, id: EnvironmentId) -> HostrixResult<EnvironmentSettings> {
        let found = EnvironmentSettings::query()
            .filter(EnvironmentSettings::ENVIRONMENT.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.unwrap_or_else(|| EnvironmentSettings {
            id: 0,
            environment: id,
            branch: None,
            auto_deploy: false,
            instances: None,
            memory_mib: None,
            cpu_millis: None,
            env: "{}".to_owned(),
            updated_at: self.0.now(),
        }))
    }

    /// Replaces what `settings.environment` changes, once checked.
    pub async fn set_settings(
        &self,
        mut settings: EnvironmentSettings,
    ) -> HostrixResult<EnvironmentSettings> {
        self.get(settings.environment).await?;
        check_settings(&settings)?;
        let existing = EnvironmentSettings::query()
            .filter(EnvironmentSettings::ENVIRONMENT.eq(settings.environment))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        settings.updated_at = self.0.now();
        match existing {
            Some(found) => {
                settings.id = found.id;
                settings.update(self.0.db()).await.map_err(db_error)?;
            }
            None => {
                settings.id = 0;
                settings.insert(self.0.db()).await.map_err(db_error)?;
            }
        }
        Ok(settings)
    }

    /// Why `id` is closed for works, and since when; `None`: it is open.
    pub async fn closed(&self, id: EnvironmentId) -> HostrixResult<Option<ClosedSite>> {
        ClosedSite::query()
            .filter(ClosedSite::ENVIRONMENT.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Closes `id` for works: its visitors read `message` (300 characters at
    /// the most). Closed already, only the message changes.
    pub async fn close(&self, id: EnvironmentId, message: &str) -> HostrixResult<ClosedSite> {
        let message = message.trim();
        let strange = |c: char| c.is_control() && c != '\n';
        if message.chars().count() > MOST_SAID || message.contains(strange) {
            return Err(HostrixError::invalid(format!(
                "message: a text of {MOST_SAID} characters at the most"
            )));
        }
        self.get(id).await?;
        if let Some(mut closed) = self.closed(id).await? {
            message.clone_into(&mut closed.message);
            closed.update(self.0.db()).await.map_err(db_error)?;
            return Ok(closed);
        }
        let mut closed = ClosedSite {
            id: 0,
            environment: id,
            message: message.to_owned(),
            since: self.0.now(),
        };
        closed.insert(self.0.db()).await.map_err(db_error)?;
        Ok(closed)
    }

    /// Opens `id` again; `false`: it was open.
    pub async fn open(&self, id: EnvironmentId) -> HostrixResult<bool> {
        let gone = ClosedSite::delete_many()
            .filter(ClosedSite::ENVIRONMENT.eq(id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(gone > 0)
    }

    /// The password `id` asks its visitors for; `None`: it asks for none.
    pub async fn password(&self, id: EnvironmentId) -> HostrixResult<Option<SitePassword>> {
        SitePassword::query()
            .filter(SitePassword::ENVIRONMENT.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The password the visitors of `id` are asked for: its own, or, for
    /// the preview of a pull request, that of production. What is not to be
    /// seen yet is not to be seen there either.
    pub async fn asked(&self, id: EnvironmentId) -> HostrixResult<Option<SitePassword>> {
        if let Some(own) = self.password(id).await? {
            return Ok(Some(own));
        }
        let previews = PreviewStore(self.0);
        let Some(preview) = previews.of_environment(id).await? else {
            return Ok(None);
        };
        match self.production(preview.app).await {
            Ok(production) => self.password(production.id).await,
            Err(HostrixError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `id` asks its visitors for the password of this `hash`, instead of the
    /// one before.
    pub async fn lock(&self, id: EnvironmentId, hash: String) -> HostrixResult<SitePassword> {
        self.get(id).await?;
        let mut asked = SitePassword {
            id: 0,
            environment: id,
            hash,
            since: self.0.now(),
        };
        if let Some(before) = self.password(id).await? {
            asked.id = before.id;
            asked.update(self.0.db()).await.map_err(db_error)?;
        } else {
            asked.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(asked)
    }

    /// `id` asks for none any more; `false`: it did not.
    pub async fn unlock(&self, id: EnvironmentId) -> HostrixResult<bool> {
        let gone = SitePassword::delete_many()
            .filter(SitePassword::ENVIRONMENT.eq(id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(gone > 0)
    }

    /// The address that deploys `id`; `None`: it has none.
    pub async fn hook(&self, id: EnvironmentId) -> HostrixResult<Option<DeployHook>> {
        DeployHook::query()
            .filter(DeployHook::ENVIRONMENT.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// `id` is deployed by the address whose secret has this `hash`; the one
    /// before leads nowhere any more.
    pub async fn hang(&self, id: EnvironmentId, hash: String) -> HostrixResult<DeployHook> {
        self.get(id).await?;
        let mut hook = DeployHook {
            id: 0,
            environment: id,
            hash,
            since: self.0.now(),
            used_at: None,
        };
        if let Some(before) = self.hook(id).await? {
            hook.id = before.id;
            hook.update(self.0.db()).await.map_err(db_error)?;
        } else {
            hook.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(hook)
    }

    /// No address deploys `id` any more; `false`: none did.
    pub async fn unhang(&self, id: EnvironmentId) -> HostrixResult<bool> {
        let gone = DeployHook::delete_many()
            .filter(DeployHook::ENVIRONMENT.eq(id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(gone > 0)
    }

    /// The environment that the address whose secret has this `hash` deploys;
    /// it was called now.
    pub async fn called(&self, hash: &str) -> HostrixResult<Option<Environment>> {
        let hook = DeployHook::query()
            .filter(DeployHook::HASH.eq(hash))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        let Some(mut hook) = hook else {
            return Ok(None);
        };
        hook.used_at = Some(self.0.now());
        hook.update(self.0.db()).await.map_err(db_error)?;
        self.get(hook.environment).await.map(Some)
    }

    /// The fewest and the most instances of `id`; 1 and
    /// [`MAX_SCALE`] when nothing was said.
    pub async fn bounds(&self, id: EnvironmentId) -> HostrixResult<ScaleBounds> {
        let found = ScaleBounds::query()
            .filter(ScaleBounds::ENVIRONMENT.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        let mut bounds = found.unwrap_or_else(|| ScaleBounds {
            id: 0,
            environment: id,
            min_instances: 1,
            max_instances: MAX_SCALE,
            updated_at: self.0.now(),
        });
        // Never above what its organisation lets one environment run,
        // whatever was said before that limit.
        if let Some(most) = self.most_instances(id).await? {
            bounds.max_instances = bounds.max_instances.min(most);
            bounds.min_instances = bounds.min_instances.min(most);
        }
        Ok(bounds)
    }

    /// The most instances the organisation of `id` lets one environment
    /// run; `None` without an organisation, or without such a limit.
    pub async fn most_instances(&self, id: EnvironmentId) -> HostrixResult<Option<i64>> {
        let Some(environment) = Environment::find(self.0.db(), id).await.map_err(db_error)? else {
            return Ok(None);
        };
        let organizations = self.0.organizations();
        let Some(home) = organizations.home_of(environment.app).await? else {
            return Ok(None);
        };
        let organization = organizations.get(home.organization).await?;
        Ok(organization
            .max_instances
            .map(|most| most.clamp(1, MAX_SCALE)))
    }

    /// Replaces the bounds of `bounds.environment`, once checked: from 1 to
    /// [`MAX_SCALE`], the fewest at most the most.
    pub async fn set_bounds(&self, mut bounds: ScaleBounds) -> HostrixResult<ScaleBounds> {
        self.get(bounds.environment).await?;
        if !(1..=MAX_SCALE).contains(&bounds.min_instances)
            || !(1..=MAX_SCALE).contains(&bounds.max_instances)
            || bounds.min_instances > bounds.max_instances
        {
            return Err(HostrixError::invalid(format!(
                "min_instances ({}) and max_instances ({}): from 1 to {MAX_SCALE}, the fewest \
                 at most the most",
                bounds.min_instances, bounds.max_instances
            )));
        }
        if let Some(most) = self.most_instances(bounds.environment).await?
            && bounds.max_instances > most
        {
            return Err(HostrixError::Conflict(format!(
                "max_instances ({}): its organisation lets an environment run {most} at most",
                bounds.max_instances
            )));
        }
        let existing = ScaleBounds::query()
            .filter(ScaleBounds::ENVIRONMENT.eq(bounds.environment))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        bounds.updated_at = self.0.now();
        match existing {
            Some(found) => {
                bounds.id = found.id;
                bounds.update(self.0.db()).await.map_err(db_error)?;
            }
            None => {
                bounds.id = 0;
                bounds.insert(self.0.db()).await.map_err(db_error)?;
            }
        }
        Ok(bounds)
    }

    /// How `id` scales by itself; off, with the defaults, when nothing was
    /// said.
    pub async fn autoscaling(&self, id: EnvironmentId) -> HostrixResult<AutoscalePolicy> {
        let found = AutoscalePolicy::query()
            .filter(AutoscalePolicy::ENVIRONMENT.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.unwrap_or_else(|| AutoscalePolicy {
            id: 0,
            environment: id,
            enabled: false,
            cpu_high_percent: 70,
            cpu_low_percent: 20,
            out_after_secs: 120,
            in_after_secs: 600,
            cooldown_secs: 300,
            last_change_at: None,
            updated_at: self.0.now(),
        }))
    }

    /// Replaces how `policy.environment` scales by itself, once checked.
    pub async fn set_autoscaling(
        &self,
        mut policy: AutoscalePolicy,
    ) -> HostrixResult<AutoscalePolicy> {
        self.get(policy.environment).await?;
        let checks = [
            (
                (10..=100).contains(&policy.cpu_high_percent),
                "cpu_high_percent: from 10 to 100",
            ),
            (
                (0..policy.cpu_high_percent).contains(&policy.cpu_low_percent),
                "cpu_low_percent: from 0, below cpu_high_percent",
            ),
            (
                (30..=3600).contains(&policy.out_after_secs),
                "out_after_secs: from 30 to 3600",
            ),
            (
                (60..=86_400).contains(&policy.in_after_secs),
                "in_after_secs: from 60 to 86400",
            ),
            (
                (30..=86_400).contains(&policy.cooldown_secs),
                "cooldown_secs: from 30 to 86400",
            ),
        ];
        if let Some((_, why)) = checks.iter().find(|(fine, _)| !fine) {
            return Err(HostrixError::invalid(*why));
        }
        let existing = AutoscalePolicy::query()
            .filter(AutoscalePolicy::ENVIRONMENT.eq(policy.environment))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        policy.updated_at = self.0.now();
        match existing {
            Some(found) => {
                policy.id = found.id;
                policy.update(self.0.db()).await.map_err(db_error)?;
            }
            None => {
                policy.id = 0;
                policy.insert(self.0.db()).await.map_err(db_error)?;
            }
        }
        Ok(policy)
    }

    /// The policies followed.
    pub async fn autoscaled(&self) -> HostrixResult<Vec<AutoscalePolicy>> {
        AutoscalePolicy::query()
            .filter(AutoscalePolicy::ENABLED.eq(true))
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Notes that `id` scaled by itself now.
    pub async fn autoscaled_now(&self, id: EnvironmentId) -> HostrixResult<()> {
        let mut policy = self.autoscaling(id).await?;
        policy.last_change_at = Some(self.0.now());
        if policy.id != 0 {
            policy.update(self.0.db()).await.map_err(db_error)?;
        }
        Ok(())
    }

    /// Deletes an environment with its domains, settings and preview; its releases
    /// and deployments are kept for the audit. `production` stays.
    pub async fn delete(&self, id: EnvironmentId) -> HostrixResult<()> {
        let environment = self.get(id).await?;
        if environment.name == "production" {
            return Err(HostrixError::Conflict(
                "production is the environment of the application: delete the application instead"
                    .into(),
            ));
        }
        self.0
            .database()
            .transaction(|tx| {
                Box::pin(async move {
                    let its = Domain::query()
                        .filter(Domain::ENVIRONMENT.eq(id))
                        .all(tx)
                        .await?;
                    ForwardedDomain::delete_many()
                        .filter(ForwardedDomain::DOMAIN.is_in(its.iter().map(|d| d.id)))
                        .execute(tx)
                        .await?;
                    Domain::delete_many()
                        .filter(Domain::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    EnvironmentSettings::delete_many()
                        .filter(EnvironmentSettings::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    ScaleBounds::delete_many()
                        .filter(ScaleBounds::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    ClosedSite::delete_many()
                        .filter(ClosedSite::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    SitePassword::delete_many()
                        .filter(SitePassword::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    DeployHook::delete_many()
                        .filter(DeployHook::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    AutoscalePolicy::delete_many()
                        .filter(AutoscalePolicy::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    GrantRecord::delete_many()
                        .filter(GrantRecord::SCOPE.eq(scope::ENVIRONMENT.to_owned()))
                        .filter(GrantRecord::TARGET.eq(id.to_string()))
                        .execute(tx)
                        .await?;
                    Preview::delete_many()
                        .filter(Preview::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    InstancePeak::delete_many()
                        .filter(InstancePeak::ENVIRONMENT.eq(id))
                        .execute(tx)
                        .await?;
                    Environment::delete_by_key(tx, id).await?;
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// Records the release now running in an environment.
    pub async fn set_current_release(
        &self,
        id: EnvironmentId,
        release: ReleaseId,
    ) -> HostrixResult<Environment> {
        let mut env = self.get(id).await?;
        env.current_release = Some(release);
        env.update(self.0.db()).await.map_err(db_error)?;
        Ok(env)
    }
}

// ----- builds ---------------------------------------------------------------

/// The builds.
#[derive(Debug, Clone, Copy)]
pub struct BuildStore<'a>(&'a Stores);

impl BuildStore<'_> {
    /// Records a build to do.
    pub async fn create(&self, app: AppId, commit: &str) -> HostrixResult<Build> {
        let commit = normalize_commit(commit)?;
        self.0.apps().get(app).await?;
        let mut build = Build {
            id: BuildId::new(),
            app,
            commit,
            status: RunStatus::Queued,
            artifact: None,
            artifact_sha256: None,
            error: None,
            created_at: self.0.now(),
            started_at: None,
            finished_at: None,
        };
        build.insert(self.0.db()).await.map_err(db_error)?;
        Ok(build)
    }

    /// A build.
    pub async fn get(&self, id: BuildId) -> HostrixResult<Build> {
        Build::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("build", id))
    }

    /// The build started.
    pub async fn start(&self, id: BuildId) -> HostrixResult<Build> {
        let mut build = self.get(id).await?;
        if build.status != RunStatus::Queued {
            return Err(HostrixError::Conflict(format!(
                "the build {id} is {:?}, not queued",
                build.status
            )));
        }
        build.status = RunStatus::Running;
        build.started_at = Some(self.0.now());
        build.update(self.0.db()).await.map_err(db_error)?;
        Ok(build)
    }

    /// The build finished: with its artifact, or with the reason it failed.
    pub async fn finish(
        &self,
        id: BuildId,
        result: Result<&Artifact, &str>,
    ) -> HostrixResult<Build> {
        let mut build = self.get(id).await?;
        if build.status.is_finished() {
            return Err(HostrixError::Conflict(format!(
                "the build {id} is already finished"
            )));
        }
        match result {
            Ok(artifact) => {
                build.status = RunStatus::Succeeded;
                build.artifact = Some(artifact.location.clone());
                build.artifact_sha256 = Some(artifact.sha256.clone());
            }
            Err(reason) => {
                build.status = RunStatus::Failed;
                build.error = Some(reason.to_string());
            }
        }
        build.finished_at = Some(self.0.now());
        build.update(self.0.db()).await.map_err(db_error)?;
        Ok(build)
    }

    /// The builds not finished (to fail them after a restart).
    pub async fn unfinished(&self) -> HostrixResult<Vec<Build>> {
        Build::query()
            .filter(Build::STATUS.is_in([RunStatus::Queued, RunStatus::Running]))
            .order_by(Build::CREATED_AT.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Records what `build` was made from.
    pub async fn fingerprint(&self, build: &Build, fingerprint: &str) -> HostrixResult<()> {
        let mut record = BuildFingerprint {
            id: 0,
            build: build.id,
            app: build.app,
            fingerprint: fingerprint.to_owned(),
            created_at: self.0.now(),
        };
        match record.insert(self.0.db()).await {
            Ok(()) => Ok(()),
            Err(e) if e.is_unique_violation() => Ok(()),
            Err(e) => Err(db_error(e)),
        }
    }

    /// The builds of `app` that succeeded from `fingerprint`, the newest
    /// first.
    pub async fn made_from(&self, app: AppId, fingerprint: &str) -> HostrixResult<Vec<Build>> {
        let records = BuildFingerprint::query()
            .filter(BuildFingerprint::APP.eq(app))
            .filter(BuildFingerprint::FINGERPRINT.eq(fingerprint))
            .order_by(BuildFingerprint::CREATED_AT.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        let mut builds = Vec::new();
        for record in records {
            let build = match self.get(record.build).await {
                Ok(build) => build,
                Err(HostrixError::NotFound { .. }) => continue,
                Err(e) => return Err(e),
            };
            if build.status == RunStatus::Succeeded && build.artifact.is_some() {
                builds.push(build);
            }
        }
        Ok(builds)
    }

    /// The last successful build of a commit, to reuse it.
    pub async fn succeeded_for(&self, app: AppId, commit: &str) -> HostrixResult<Option<Build>> {
        let commit = normalize_commit(commit)?;
        Build::query()
            .filter(Build::APP.eq(app))
            .filter(Build::COMMIT.eq(commit))
            .filter(Build::STATUS.eq(RunStatus::Succeeded))
            .order_by(Build::CREATED_AT.desc())
            .first(self.0.db())
            .await
            .map_err(db_error)
    }
}

// ----- releases ---------------------------------------------------------------

/// The releases.
#[derive(Debug, Clone, Copy)]
pub struct ReleaseStore<'a>(&'a Stores);

impl ReleaseStore<'_> {
    /// Makes the next release of an environment (v1, v2…) from a successful build.
    pub async fn create(
        &self,
        environment: EnvironmentId,
        build: BuildId,
        config: &serde_json::Value,
    ) -> HostrixResult<Release> {
        let env = self.0.environments().get(environment).await?;
        let built = self.0.builds().get(build).await?;
        if built.status != RunStatus::Succeeded {
            return Err(HostrixError::Conflict(format!(
                "the build {build} did not succeed: no release from it"
            )));
        }
        if built.app != env.app {
            return Err(HostrixError::invalid(
                "the build and the environment are of different applications",
            ));
        }
        let config = config.to_string();
        let now = self.0.now();
        let app = env.app;
        // The number is read and used in one transaction; two deployments at
        // once that read the same last number collide on (environment,
        // version), and the second one reads again: v4 and v5, never two v4.
        let mut attempt = 0;
        loop {
            attempt += 1;
            let result = self
                .0
                .database()
                .transaction(|tx| {
                    let config = config.clone();
                    Box::pin(async move {
                        let last = Release::query()
                            .filter(Release::ENVIRONMENT.eq(environment))
                            .order_by(Release::VERSION.desc())
                            .first(tx)
                            .await?;
                        let mut release = Release {
                            id: ReleaseId::new(),
                            app,
                            environment,
                            version: last.map_or(1, |r| r.version + 1),
                            build,
                            config,
                            created_at: now,
                        };
                        release.insert(tx).await?;
                        Ok(release)
                    })
                })
                .await;
            match result {
                Err(e) if e.is_unique_violation() && attempt < 8 => continue,
                result => return result.map_err(db_error),
            }
        }
    }

    /// A release.
    pub async fn get(&self, id: ReleaseId) -> HostrixResult<Release> {
        Release::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("release", id))
    }

    /// The commit of a release: the one it was deployed from, which is not
    /// that of its build when the artifact of the same files was used again.
    pub async fn commit(&self, release: &Release) -> HostrixResult<String> {
        let frozen = serde_json::from_str::<serde_json::Value>(&release.config);
        let frozen = frozen.ok().and_then(|config| {
            let commit = config.get("commit")?.as_str()?;
            (!commit.is_empty()).then(|| commit.to_owned())
        });
        match frozen {
            Some(commit) => Ok(commit),
            None => Ok(self.0.builds().get(release.build).await?.commit),
        }
    }

    /// The releases of an environment, newest first.
    pub async fn of_environment(
        &self,
        environment: EnvironmentId,
        limit: u64,
    ) -> HostrixResult<Vec<Release>> {
        Release::query()
            .filter(Release::ENVIRONMENT.eq(environment))
            .order_by(Release::VERSION.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }
}

// ----- deployments ---------------------------------------------------------------

/// The deployments.
#[derive(Debug, Clone, Copy)]
pub struct DeploymentStore<'a>(&'a Stores);

impl DeploymentStore<'_> {
    /// Records a deployment asked for.
    pub async fn create(
        &self,
        environment: EnvironmentId,
        commit: &str,
        trigger: Trigger,
        started_by: Option<UserId>,
    ) -> HostrixResult<Deployment> {
        let commit = normalize_commit(commit)?;
        let env = self.0.environments().get(environment).await?;
        let mut deployment = Deployment {
            id: DeploymentId::new(),
            app: env.app,
            environment,
            commit,
            trigger,
            status: RunStatus::Queued,
            step: 0,
            build: None,
            release: None,
            error: None,
            started_by,
            created_at: self.0.now(),
            finished_at: None,
        };
        deployment.insert(self.0.db()).await.map_err(db_error)?;
        Ok(deployment)
    }

    /// A deployment.
    pub async fn get(&self, id: DeploymentId) -> HostrixResult<Deployment> {
        Deployment::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("deployment", id))
    }

    /// The deployment reached a step (1 to 19) and is running.
    pub async fn step(&self, id: DeploymentId, step: u8) -> HostrixResult<Deployment> {
        if !(1..=19).contains(&step) {
            return Err(HostrixError::invalid(format!(
                "a deployment has 19 steps, not {step}"
            )));
        }
        let mut d = self.get(id).await?;
        if d.status.is_finished() {
            return Err(HostrixError::Conflict(format!(
                "the deployment {id} is finished"
            )));
        }
        d.status = RunStatus::Running;
        d.step = i32::from(step);
        d.update(self.0.db()).await.map_err(db_error)?;
        Ok(d)
    }

    /// Links the build used.
    pub async fn set_build(&self, id: DeploymentId, build: BuildId) -> HostrixResult<Deployment> {
        let mut d = self.get(id).await?;
        d.build = Some(build);
        d.update(self.0.db()).await.map_err(db_error)?;
        Ok(d)
    }

    /// The deployment finished: live with its release, or failed with a reason, or cancelled.
    pub async fn finish(
        &self,
        id: DeploymentId,
        status: RunStatus,
        release: Option<ReleaseId>,
        error: Option<&str>,
    ) -> HostrixResult<Deployment> {
        if !status.is_finished() {
            return Err(HostrixError::invalid(format!("{status:?} is not an end")));
        }
        let mut d = self.get(id).await?;
        if d.status.is_finished() {
            return Err(HostrixError::Conflict(format!(
                "the deployment {id} is already finished"
            )));
        }
        d.status = status;
        d.release = release.or(d.release);
        d.error = error.map(str::to_string);
        d.finished_at = Some(self.0.now());
        d.update(self.0.db()).await.map_err(db_error)?;
        Ok(d)
    }

    /// The last deployments of an application, newest first.
    pub async fn recent(&self, app: AppId, limit: u64) -> HostrixResult<Vec<Deployment>> {
        Deployment::query()
            .filter(Deployment::APP.eq(app))
            .order_by(Deployment::CREATED_AT.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The deployments not finished (to resume or fail them after a restart).
    pub async fn unfinished(&self) -> HostrixResult<Vec<Deployment>> {
        Deployment::query()
            .filter(Deployment::STATUS.is_in([RunStatus::Queued, RunStatus::Running]))
            .order_by(Deployment::CREATED_AT.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }
}

// ----- domains ---------------------------------------------------------------

/// The domains.
#[derive(Debug, Clone, Copy)]
pub struct DomainStore<'a>(&'a Stores);

impl DomainStore<'_> {
    /// Points a domain to an environment.
    pub async fn add(&self, environment: EnvironmentId, hostname: &str) -> HostrixResult<Domain> {
        let hostname = normalize_hostname(hostname)?;
        let env = self.0.environments().get(environment).await?;
        let mut domain = Domain {
            id: DomainId::new(),
            app: env.app,
            environment,
            hostname,
            verified: false,
            tls: TlsStatus::None,
            tls_expires_at: None,
            created_at: self.0.now(),
        };
        match domain.insert(self.0.db()).await {
            Ok(()) => Ok(domain),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "the domain `{}` is already used",
                domain.hostname
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// A domain, by its host name.
    pub async fn by_hostname(&self, hostname: &str) -> HostrixResult<Domain> {
        let hostname = normalize_hostname(hostname)?;
        Domain::query()
            .filter(Domain::HOSTNAME.eq(hostname.clone()))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("domain", hostname))
    }

    /// The domains of an application.
    pub async fn of_app(&self, app: AppId) -> HostrixResult<Vec<Domain>> {
        Domain::query()
            .filter(Domain::APP.eq(app))
            .order_by(Domain::HOSTNAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Records the DNS check and the certificate of a domain.
    pub async fn set_status(
        &self,
        id: DomainId,
        verified: bool,
        tls: TlsStatus,
        tls_expires_at: Option<DateTime<Utc>>,
    ) -> HostrixResult<Domain> {
        let mut domain = Domain::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("domain", id))?;
        domain.verified = verified;
        domain.tls = tls;
        domain.tls_expires_at = tls_expires_at;
        domain.update(self.0.db()).await.map_err(db_error)?;
        Ok(domain)
    }

    /// The organisation of the application of `domain` proved that it is its
    /// own.
    pub async fn proved(&self, domain: &Domain) -> HostrixResult<()> {
        let mut record = ProvedDomain {
            id: 0,
            domain: domain.id,
            app: domain.app,
            since: self.0.now(),
        };
        match record.insert(self.0.db()).await {
            Err(e) if !e.is_unique_violation() => Err(db_error(e)),
            _ => Ok(()),
        }
    }

    /// The domains of an application that it may serve: those of an
    /// organisation, once proved (one under the base domain is verified at
    /// once); all of them when it is of none.
    pub async fn served(&self, app: AppId) -> HostrixResult<Vec<Domain>> {
        let mut domains = self.of_app(app).await?;
        if domains.iter().all(|domain| domain.verified)
            || self.0.organizations().home_of(app).await?.is_none()
        {
            return Ok(domains);
        }
        let proved = ProvedDomain::query()
            .filter(ProvedDomain::APP.eq(app))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        domains.retain(|domain| {
            domain.verified || proved.iter().any(|proved| proved.domain == domain.id)
        });
        Ok(domains)
    }

    /// Where the domains of `app` send their visitors, for those that do.
    pub async fn forwards(&self, app: AppId) -> HostrixResult<BTreeMap<DomainId, String>> {
        let found = ForwardedDomain::query()
            .filter(ForwardedDomain::APP.eq(app))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.into_iter().map(|f| (f.domain, f.target)).collect())
    }

    /// Has `domain` send its visitors to `target`, another domain of its
    /// environment that shows the site itself; `None`: it shows it again.
    pub async fn forward(&self, domain: &Domain, target: Option<&str>) -> HostrixResult<()> {
        let target = target.map(|name| name.trim().trim_end_matches('.').to_ascii_lowercase());
        if let Some(target) = &target {
            let forwards = self.forwards(domain.app).await?;
            let all = self.of_app(domain.app).await?;
            let there = all.iter().find(|one| one.hostname == *target);
            let Some(there) = there.filter(|one| one.environment == domain.environment) else {
                return Err(HostrixError::invalid(format!(
                    "`{target}` is not a domain of the same environment: add it first"
                )));
            };
            if there.id == domain.id || target.starts_with('*') {
                return Err(HostrixError::invalid(format!(
                    "{} cannot send its visitors to {target}",
                    domain.hostname
                )));
            }
            if forwards.contains_key(&there.id) {
                return Err(HostrixError::Conflict(format!(
                    "{target} sends its own visitors elsewhere"
                )));
            }
            if forwards.values().any(|target| *target == domain.hostname) {
                return Err(HostrixError::Conflict(format!(
                    "another domain sends its visitors to {}",
                    domain.hostname
                )));
            }
        }
        ForwardedDomain::delete_many()
            .filter(ForwardedDomain::DOMAIN.eq(domain.id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        if let Some(target) = target {
            let mut forward = ForwardedDomain {
                id: 0,
                domain: domain.id,
                app: domain.app,
                target,
            };
            forward.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(())
    }

    /// Removes a domain; those that sent their visitors to it show the site
    /// again.
    pub async fn remove(&self, id: DomainId) -> HostrixResult<()> {
        if let Some(domain) = Domain::find(self.0.db(), id).await.map_err(db_error)? {
            ForwardedDomain::delete_many()
                .filter(ForwardedDomain::APP.eq(domain.app))
                .filter(ForwardedDomain::TARGET.eq(domain.hostname))
                .execute(self.0.db())
                .await
                .map_err(db_error)?;
        }
        ForwardedDomain::delete_many()
            .filter(ForwardedDomain::DOMAIN.eq(id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        ProvedDomain::delete_many()
            .filter(ProvedDomain::DOMAIN.eq(id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        if Domain::delete_by_key(self.0.db(), id)
            .await
            .map_err(db_error)?
        {
            Ok(())
        } else {
            Err(missing("domain", id))
        }
    }
}

// ----- users ---------------------------------------------------------------

/// The users.
#[derive(Debug, Clone, Copy)]
pub struct UserStore<'a>(&'a Stores);

impl UserStore<'_> {
    /// The address of `user` is still to prove.
    pub async fn to_prove(&self, user: UserId) -> HostrixResult<()> {
        let mut record = AddressToProve {
            id: 0,
            user,
            since: self.0.now(),
        };
        record.insert(self.0.db()).await.map_err(db_error)
    }

    /// Whether it is.
    pub async fn is_to_prove(&self, user: UserId) -> HostrixResult<bool> {
        let found = AddressToProve::query()
            .filter(AddressToProve::USER.eq(user))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.is_some())
    }

    /// It was.
    pub async fn proved(&self, user: UserId) -> HostrixResult<()> {
        AddressToProve::delete_many()
            .filter(AddressToProve::USER.eq(user))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Creates a user. `password_hash` is already hashed (`hostrix-auth`).
    pub async fn create(
        &self,
        email: &str,
        name: &str,
        role: Role,
        password_hash: String,
    ) -> HostrixResult<User> {
        let email = normalize_email(email)?;
        if name.trim().is_empty() {
            return Err(HostrixError::invalid("the name is empty"));
        }
        if !password_hash.starts_with("$argon2id$") {
            return Err(HostrixError::invalid(
                "the password must be stored as an Argon2id hash",
            ));
        }
        let now = self.0.now();
        let mut user = User {
            id: UserId::new(),
            email,
            name: name.trim().to_string(),
            role,
            password_hash,
            totp_secret: None,
            disabled: false,
            created_at: now,
            updated_at: now,
        };
        match user.insert(self.0.db()).await {
            Ok(()) => Ok(user),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "a user with the e-mail address {} already exists",
                user.email
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// A user.
    pub async fn get(&self, id: UserId) -> HostrixResult<User> {
        User::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("user", id))
    }

    /// A user, by e-mail address (any case).
    pub async fn by_email(&self, email: &str) -> HostrixResult<User> {
        let email = normalize_email(email)?;
        User::query()
            .filter(User::EMAIL.eq(email.clone()))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("user", email))
    }

    /// Every user, by e-mail address.
    pub async fn list(&self) -> HostrixResult<Vec<User>> {
        User::query()
            .order_by(User::EMAIL.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Saves the changes of a user. The last owner cannot lose the role or be disabled.
    pub async fn update(&self, mut user: User) -> HostrixResult<User> {
        user.email = normalize_email(&user.email)?;
        let before = self.get(user.id).await?;
        let stops_being_owner = before.role == Role::Owner
            && !before.disabled
            && (user.role != Role::Owner || user.disabled);
        if stops_being_owner && self.active_owners().await? <= 1 {
            return Err(HostrixError::Conflict(
                "this is the last owner: make someone else owner first".into(),
            ));
        }
        user.updated_at = self.0.now();
        user.update(self.0.db()).await.map_err(db_error)?;
        Ok(user)
    }

    /// How many enabled owners there are.
    pub async fn active_owners(&self) -> HostrixResult<u64> {
        User::query()
            .filter(User::ROLE.eq(Role::Owner))
            .filter(User::DISABLED.eq(false))
            .count(self.0.db())
            .await
            .map_err(db_error)
    }
}

// ----- roles given on one thing ----------------------------------------------

/// The roles given on an application or one of its environments.
#[derive(Debug, Clone, Copy)]
pub struct GrantStore<'a>(&'a Stores);

impl GrantStore<'_> {
    /// What `user` was given, the oldest first.
    pub async fn of_user(&self, user: UserId) -> HostrixResult<Vec<GrantRecord>> {
        GrantRecord::query()
            .filter(GrantRecord::USER.eq(user))
            .order_by(GrantRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What was given on `app` and on its environments, the oldest first.
    pub async fn of_app(&self, app: AppId) -> HostrixResult<Vec<GrantRecord>> {
        GrantRecord::query()
            .filter(GrantRecord::APP.eq(app))
            .order_by(GrantRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What was given on the thing `target` of kind `scope` itself, the
    /// oldest first.
    pub async fn on(&self, scope: &str, target: &str) -> HostrixResult<Vec<GrantRecord>> {
        GrantRecord::query()
            .filter(GrantRecord::SCOPE.eq(scope.to_owned()))
            .filter(GrantRecord::TARGET.eq(target.to_owned()))
            .order_by(GrantRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Gives `user` the `role` on the thing `target` of kind `scope`; it
    /// replaces the role they had there.
    pub(crate) async fn give_on(
        &self,
        user: UserId,
        role: Role,
        scope: &'static str,
        target: String,
        by: Option<UserId>,
    ) -> HostrixResult<GrantRecord> {
        self.0.users().get(user).await?;
        let had = self.at(user, scope, &target).await?;
        let mut grant = GrantRecord {
            id: had.as_ref().map_or(0, |g| g.id),
            user,
            role,
            scope: scope.to_owned(),
            target,
            app: None,
            created_at: self.0.now(),
            created_by: by,
        };
        if had.is_some() {
            grant.update(self.0.db()).await.map_err(db_error)?;
        } else {
            grant.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(grant)
    }

    /// Takes back what `user` was given on the thing `target` of kind
    /// `scope`; what it was, if anything.
    pub(crate) async fn take_on(
        &self,
        user: UserId,
        scope: &str,
        target: &str,
    ) -> HostrixResult<Option<GrantRecord>> {
        let Some(grant) = self.at(user, scope, target).await? else {
            return Ok(None);
        };
        GrantRecord::delete_by_key(self.0.db(), grant.id)
            .await
            .map_err(db_error)?;
        Ok(Some(grant))
    }

    /// Gives `user` the `role` on `app`, or on its `environment` alone; it
    /// replaces the role they had there.
    pub async fn give(
        &self,
        user: UserId,
        role: Role,
        app: AppId,
        environment: Option<EnvironmentId>,
        by: Option<UserId>,
    ) -> HostrixResult<GrantRecord> {
        self.0.users().get(user).await?;
        let (scope, target) = place(app, environment);
        let had = self.at(user, scope, &target).await?;
        let mut grant = GrantRecord {
            id: had.as_ref().map_or(0, |g| g.id),
            user,
            role,
            scope: scope.to_owned(),
            target,
            app: Some(app),
            created_at: self.0.now(),
            created_by: by,
        };
        if had.is_some() {
            grant.update(self.0.db()).await.map_err(db_error)?;
        } else {
            grant.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(grant)
    }

    /// Takes back what `user` was given on `app`, or on its `environment`;
    /// what it was, if anything.
    pub async fn take(
        &self,
        user: UserId,
        app: AppId,
        environment: Option<EnvironmentId>,
    ) -> HostrixResult<Option<GrantRecord>> {
        let (scope, target) = place(app, environment);
        let Some(grant) = self.at(user, scope, &target).await? else {
            return Ok(None);
        };
        GrantRecord::delete_by_key(self.0.db(), grant.id)
            .await
            .map_err(db_error)?;
        Ok(Some(grant))
    }

    async fn at(
        &self,
        user: UserId,
        scope: &str,
        target: &str,
    ) -> HostrixResult<Option<GrantRecord>> {
        GrantRecord::query()
            .filter(GrantRecord::USER.eq(user))
            .filter(GrantRecord::SCOPE.eq(scope.to_owned()))
            .filter(GrantRecord::TARGET.eq(target.to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }
}

/// How a role on `app`, or on its `environment`, is written.
fn place(app: AppId, environment: Option<EnvironmentId>) -> (&'static str, String) {
    match environment {
        Some(environment) => (scope::ENVIRONMENT, environment.to_string()),
        None => (scope::APP, app.to_string()),
    }
}

// ----- sessions ---------------------------------------------------------------

/// The sessions. The tokens themselves are made and checked by `hostrix-auth`.
#[derive(Debug, Clone, Copy)]
pub struct SessionStore<'a>(&'a Stores);

impl SessionStore<'_> {
    /// Records a new session.
    pub async fn create(&self, session: &Session) -> HostrixResult<()> {
        self.0.users().get(session.user).await?;
        let mut session = session.clone();
        session.insert(self.0.db()).await.map_err(db_error)
    }

    /// The session of a token hash, revoked or not.
    pub async fn by_hash(&self, token_hash: &str) -> HostrixResult<Option<Session>> {
        Session::query()
            .filter(Session::TOKEN_HASH.eq(token_hash))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// A session.
    pub async fn get(&self, id: SessionId) -> HostrixResult<Session> {
        Session::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("session", id))
    }

    /// The session was used: it lasts until `expires_at` now.
    pub async fn touch(&self, id: SessionId, expires_at: DateTime<Utc>) -> HostrixResult<Session> {
        let mut session = self.get(id).await?;
        session.last_seen_at = self.0.now();
        session.expires_at = expires_at;
        session.update(self.0.db()).await.map_err(db_error)?;
        Ok(session)
    }

    /// Ends a session, and what its device was told. Ending it twice is not
    /// an error.
    pub async fn revoke(&self, id: SessionId) -> HostrixResult<()> {
        let mut session = self.get(id).await?;
        if session.revoked_at.is_none() {
            session.revoked_at = Some(self.0.now());
            session.update(self.0.db()).await.map_err(db_error)?;
        }
        self.0.push().session_ended(id).await
    }

    /// Ends every open session of a user but `keep`, and what the devices
    /// of the others were told; returns how many.
    pub async fn revoke_all(&self, user: UserId, keep: Option<SessionId>) -> HostrixResult<u64> {
        let now = self.0.now();
        let mut ended = 0;
        for mut session in self.active(user).await? {
            if Some(session.id) != keep {
                session.revoked_at = Some(now);
                session.update(self.0.db()).await.map_err(db_error)?;
                ended += 1;
            }
        }
        self.0.push().sessions_ended(user, keep).await?;
        Ok(ended)
    }

    /// The open sessions of a user, newest first.
    pub async fn active(&self, user: UserId) -> HostrixResult<Vec<Session>> {
        Session::query()
            .filter(Session::USER.eq(user))
            .filter(Session::REVOKED_AT.is_null())
            .filter(Session::EXPIRES_AT.gt(self.0.now()))
            .order_by(Session::CREATED_AT.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Removes the sessions ended or expired before `before`; returns how many.
    pub async fn purge(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        let expired = Session::delete_many()
            .filter(Session::EXPIRES_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        let revoked = Session::delete_many()
            .filter(Session::REVOKED_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        // What they began on is of no use without them.
        for link in SessionDevice::query()
            .all(self.0.db())
            .await
            .map_err(db_error)?
        {
            if Session::find(self.0.db(), link.session)
                .await
                .map_err(db_error)?
                .is_none()
            {
                SessionDevice::delete_by_key(self.0.db(), link.id)
                    .await
                    .map_err(db_error)?;
            }
        }
        Ok(expired + revoked)
    }
}

/// The devices people sign in from.
#[derive(Debug, Clone, Copy)]
pub struct DeviceStore<'a>(&'a Stores);

impl DeviceStore<'_> {
    /// Records a new device.
    pub async fn create(&self, device: &Device) -> HostrixResult<()> {
        let mut device = device.clone();
        device.insert(self.0.db()).await.map_err(db_error)
    }

    /// The device of a token hash, revoked or not.
    pub async fn by_hash(&self, token_hash: &str) -> HostrixResult<Option<Device>> {
        Device::query()
            .filter(Device::TOKEN_HASH.eq(token_hash))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The devices of `user` not revoked, the last used first.
    pub async fn of_user(&self, user: UserId) -> HostrixResult<Vec<Device>> {
        Device::query()
            .filter(Device::USER.eq(user))
            .filter(Device::REVOKED_AT.is_null())
            .order_by(Device::LAST_SEEN_AT.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Records what changed of a device.
    pub async fn save(&self, device: &Device) -> HostrixResult<()> {
        device.update(self.0.db()).await.map_err(db_error)?;
        Ok(())
    }

    /// Forgets the devices nobody signed in from since `before`; how many.
    pub async fn purge(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        Device::delete_many()
            .filter(Device::LAST_SEEN_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }

    /// `session` began on `device`.
    pub async fn link(&self, session: SessionId, device: DeviceId) -> HostrixResult<()> {
        let mut link = SessionDevice {
            id: 0,
            session,
            device,
        };
        link.insert(self.0.db()).await.map_err(db_error)
    }

    /// The device each of `sessions` began on.
    pub async fn of_sessions(
        &self,
        sessions: &[SessionId],
    ) -> HostrixResult<std::collections::HashMap<SessionId, DeviceId>> {
        let links = SessionDevice::query()
            .filter(SessionDevice::SESSION.is_in(sessions.iter().copied()))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(links.into_iter().map(|l| (l.session, l.device)).collect())
    }
}

// ----- identities ---------------------------------------------------------------

/// Who the users are at the provider they sign in with.
#[derive(Debug, Clone, Copy)]
pub struct IdentityStore<'a>(&'a Stores);

impl IdentityStore<'_> {
    /// The one linked to `subject` at `issuer`.
    pub async fn find(&self, issuer: &str, subject: &str) -> HostrixResult<Option<UserIdentity>> {
        UserIdentity::query()
            .filter(UserIdentity::SUBJECT.eq(subject.to_owned()))
            .filter(UserIdentity::ISSUER.eq(issuer.to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// That of `user`.
    pub async fn of_user(&self, user: UserId) -> HostrixResult<Option<UserIdentity>> {
        UserIdentity::query()
            .filter(UserIdentity::USER.eq(user))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// `user` is `subject` at `issuer`. Refused while they are someone else
    /// there; who they were at another provider is replaced.
    pub async fn link(&self, user: UserId, issuer: &str, subject: &str) -> HostrixResult<()> {
        if let Some(had) = self.of_user(user).await? {
            if had.issuer == issuer {
                return Err(HostrixError::Conflict(
                    "this account is linked to someone else at the provider".to_owned(),
                ));
            }
            self.unlink(user).await?;
        }
        let mut link = UserIdentity {
            id: 0,
            user,
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
            created_at: self.0.now(),
        };
        link.insert(self.0.db()).await.map_err(db_error)
    }

    /// Forgets who `user` is at the provider; whether there was someone.
    pub async fn unlink(&self, user: UserId) -> HostrixResult<bool> {
        let gone = UserIdentity::delete_many()
            .filter(UserIdentity::USER.eq(user))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(gone > 0)
    }
}

// ----- API tokens ---------------------------------------------------------------

/// The API tokens. The tokens themselves are made and checked by `hostrix-auth`.
#[derive(Debug, Clone, Copy)]
pub struct TokenStore<'a>(&'a Stores);

impl TokenStore<'_> {
    /// Records a new token; its name is not empty and unique among the user's open tokens.
    pub async fn create(&self, token: &ApiToken) -> HostrixResult<()> {
        let name = token.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(HostrixError::invalid(
                "a token needs a name of 1 to 80 characters",
            ));
        }
        self.0.users().get(token.user).await?;
        if self
            .of_user(token.user)
            .await?
            .iter()
            .any(|t| t.name == name)
        {
            return Err(HostrixError::Conflict(format!(
                "you already have a token named `{name}`"
            )));
        }
        let mut token = token.clone();
        token.name = name.to_string();
        token.insert(self.0.db()).await.map_err(db_error)
    }

    /// Records a new token that does not go beyond `limit`, which is written
    /// first: the token is never there without it.
    pub async fn create_limited(
        &self,
        token: &ApiToken,
        mut limit: TokenLimit,
    ) -> HostrixResult<()> {
        limit.token = token.id;
        limit.insert(self.0.db()).await.map_err(db_error)?;
        let made = self.create(token).await;
        if made.is_err() {
            TokenLimit::delete_by_key(self.0.db(), token.id)
                .await
                .map_err(db_error)?;
        }
        made
    }

    /// What a token does not go beyond.
    pub async fn limit(&self, id: ApiTokenId) -> HostrixResult<Option<TokenLimit>> {
        TokenLimit::find(self.0.db(), id).await.map_err(db_error)
    }

    /// Forgets the tokens that expired, or were revoked, before; returns how
    /// many.
    pub async fn purge(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        let mut forgotten = 0;
        for over in [
            ApiToken::EXPIRES_AT.lt(before),
            ApiToken::REVOKED_AT.lt(before),
        ] {
            let query = ApiToken::query().filter(over);
            for token in query.all(self.0.db()).await.map_err(db_error)? {
                ApiToken::delete_by_key(self.0.db(), token.id)
                    .await
                    .map_err(db_error)?;
                TokenLimit::delete_by_key(self.0.db(), token.id)
                    .await
                    .map_err(db_error)?;
                forgotten += 1;
            }
        }
        Ok(forgotten)
    }

    /// The token of a hash, revoked or not.
    pub async fn by_hash(&self, token_hash: &str) -> HostrixResult<Option<ApiToken>> {
        ApiToken::query()
            .filter(ApiToken::TOKEN_HASH.eq(token_hash))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The tokens of a user not revoked, newest first (expired ones included).
    pub async fn of_user(&self, user: UserId) -> HostrixResult<Vec<ApiToken>> {
        ApiToken::query()
            .filter(ApiToken::USER.eq(user))
            .filter(ApiToken::REVOKED_AT.is_null())
            .order_by(ApiToken::CREATED_AT.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The token was used now.
    pub async fn touch(&self, id: ApiTokenId) -> HostrixResult<()> {
        let mut token = ApiToken::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("API token", id))?;
        token.last_used_at = Some(self.0.now());
        token.update(self.0.db()).await.map_err(db_error)
    }

    /// Revokes a token of `user` (someone else's reads as missing).
    pub async fn revoke(&self, user: UserId, id: ApiTokenId) -> HostrixResult<ApiToken> {
        let mut token = ApiToken::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .filter(|t| t.user == user && t.revoked_at.is_none())
            .ok_or_else(|| missing("API token", id))?;
        token.revoked_at = Some(self.0.now());
        token.update(self.0.db()).await.map_err(db_error)?;
        Ok(token)
    }
}

// ----- recovery codes ---------------------------------------------------------------

/// The recovery codes. The codes themselves are made and checked by `hostrix-auth`.
#[derive(Debug, Clone, Copy)]
pub struct RecoveryCodeStore<'a>(&'a Stores);

impl RecoveryCodeStore<'_> {
    /// Replaces every code of a user by these hashes (none: removes them).
    pub async fn replace(&self, user: UserId, hashes: &[String]) -> HostrixResult<()> {
        let now = self.0.now();
        let hashes = hashes.to_vec();
        self.0
            .database()
            .transaction(|tx| {
                let hashes = hashes.clone();
                Box::pin(async move {
                    RecoveryCode::delete_many()
                        .filter(RecoveryCode::USER.eq(user))
                        .execute(tx)
                        .await?;
                    for code_hash in hashes {
                        RecoveryCode {
                            id: 0,
                            user,
                            code_hash,
                            created_at: now,
                            used_at: None,
                        }
                        .insert(tx)
                        .await?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// Uses the code of this hash, if the user has it unused: `true` when it was.
    pub async fn consume(&self, user: UserId, code_hash: &str) -> HostrixResult<bool> {
        let found = RecoveryCode::query()
            .filter(RecoveryCode::USER.eq(user))
            .filter(RecoveryCode::CODE_HASH.eq(code_hash))
            .filter(RecoveryCode::USED_AT.is_null())
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        let Some(mut code) = found else {
            return Ok(false);
        };
        code.used_at = Some(self.0.now());
        code.update(self.0.db()).await.map_err(db_error)?;
        Ok(true)
    }

    /// How many unused codes a user has left.
    pub async fn remaining(&self, user: UserId) -> HostrixResult<u64> {
        RecoveryCode::query()
            .filter(RecoveryCode::USER.eq(user))
            .filter(RecoveryCode::USED_AT.is_null())
            .count(self.0.db())
            .await
            .map_err(db_error)
    }
}

// ----- webhook deliveries ---------------------------------------------------------

/// The webhook deliveries received, against replays.
#[derive(Debug, Clone, Copy)]
pub struct DeliveryStore<'a>(&'a Stores);

impl DeliveryStore<'_> {
    /// Notes a delivery: `true` the first time, `false` when it was already
    /// received (a replay, or a redelivery of the same one).
    pub async fn record(&self, source: &str, id: &str, event: &str) -> HostrixResult<bool> {
        let mut delivery = WebhookDelivery {
            id: id.to_string(),
            source: source.to_string(),
            event: event.to_string(),
            received_at: self.0.now(),
        };
        match delivery.insert(self.0.db()).await {
            Ok(()) => Ok(true),
            Err(e) if e.is_unique_violation() => Ok(false),
            Err(e) => Err(db_error(e)),
        }
    }

    /// A delivery received, if it was.
    pub async fn get(&self, id: &str) -> HostrixResult<Option<WebhookDelivery>> {
        WebhookDelivery::find(self.0.db(), id.to_string())
            .await
            .map_err(db_error)
    }

    /// Forgets the deliveries received before `before`; how many.
    pub async fn purge(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        WebhookDelivery::delete_many()
            .filter(WebhookDelivery::RECEIVED_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }
}

// ----- secrets -------------------------------------------------------------------

/// A secret sealed by `hostrix-secrets`, ready to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedSecret {
    /// The master key that wraps the data key.
    pub key_id: String,
    /// The data key, wrapped.
    pub wrapped_key: String,
    /// The value, encrypted.
    pub ciphertext: String,
}

/// The sealed secrets of the applications.
#[derive(Debug, Clone, Copy)]
pub struct SecretRecordStore<'a>(&'a Stores);

/// Checks the name of a secret: a variable name, for every environment of
/// the application (`DATABASE_URL`), or followed by `@` and the name of one
/// environment, which it is for alone (`DATABASE_URL@staging`).
pub fn check_secret_name(name: &str) -> HostrixResult<()> {
    let (variable, environment) = match name.split_once('@') {
        Some((variable, environment)) => (variable, Some(environment)),
        None => (name, None),
    };
    let valid = name.len() <= 128
        && variable
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && variable
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && environment.is_none_or(|e| check_environment_name(e).is_ok());
    if valid {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "{name:?} is not a secret name (letters, digits and _, like DATABASE_URL; \
             DATABASE_URL@staging for one environment)"
        )))
    }
}

/// Checks what an environment changes: a branch name, resources within
/// reason, plain variables with valid names.
/// The most instances an environment may run.
pub const MAX_SCALE: i64 = 64;

/// How many characters the visitors of a site closed for works may read.
const MOST_SAID: usize = 300;

fn check_settings(settings: &EnvironmentSettings) -> HostrixResult<()> {
    if let Some(branch) = &settings.branch {
        let valid = !branch.is_empty()
            && branch.len() <= 255
            && !branch.starts_with(['-', '/'])
            && !branch.contains("..")
            && !branch
                .chars()
                .any(|c| c.is_control() || " ~^:?*[\\".contains(c));
        if !valid {
            return Err(HostrixError::invalid(format!(
                "{branch:?} is not a branch name"
            )));
        }
    }
    let within =
        |value: Option<i64>, min: i64, max: i64| value.is_none_or(|v| (min..=max).contains(&v));
    if !within(settings.instances, 1, MAX_SCALE) {
        return Err(HostrixError::invalid("instances: from 1 to 64"));
    }
    if !within(settings.memory_mib, 16, 1024 * 1024) {
        return Err(HostrixError::invalid("memory_mib: from 16 to 1048576"));
    }
    if !within(settings.cpu_millis, 10, 1024 * 1000) {
        return Err(HostrixError::invalid("cpu_millis: from 10 to 1024000"));
    }
    let env: std::collections::BTreeMap<String, String> = serde_json::from_str(&settings.env)
        .map_err(|_| HostrixError::invalid("env: an object of names and text values"))?;
    for name in env.keys() {
        if name.contains('@') || check_secret_name(name).is_err() {
            return Err(HostrixError::invalid(format!(
                "env.{name} is not a variable name (letters, digits and _)"
            )));
        }
        if name == "PORT" || name == "HOST" || name.starts_with("HOSTRIX_") {
            return Err(HostrixError::invalid(format!(
                "env.{name} is set by HOSTRIX itself"
            )));
        }
    }
    Ok(())
}

/// Checks the name of an environment: lower-case letters, digits and dashes,
/// a letter first, at most 32 (`staging`, `preview-42`).
pub fn check_environment_name(name: &str) -> HostrixResult<()> {
    let valid = (1..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if valid {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "`{name}` is not a valid environment name: lower-case letters, digits and dashes, \
             a letter first, at most 32"
        )))
    }
}

/// How many events of the history of a secret are kept.
pub const SECRET_EVENTS_KEPT: usize = 200;

impl SecretRecordStore<'_> {
    /// Adds the next version of `name` for `app`; `seal` encrypts the value
    /// for the version it is given (the version is part of what it signs).
    pub async fn add(
        &self,
        app: AppId,
        name: &str,
        created_by: Option<UserId>,
        seal: impl Fn(i64) -> HostrixResult<SealedSecret>,
    ) -> HostrixResult<SecretRecord> {
        check_secret_name(name)?;
        if let Err(missing) = self.0.apps().get(app).await {
            // Or of the project whose secrets are kept under it.
            let project = ProjectId::from_uuid(*app.as_uuid());
            let there = self.0.organizations().project(project).await;
            there.map_err(|_| missing)?;
        }
        for _ in 0..8 {
            // A number is used once: not again after its version is
            // forgotten, nor after the secret was deleted.
            let kept = self.latest(app, name).await?.map_or(0, |r| r.version);
            let told = self
                .history(app, name)
                .await?
                .iter()
                .filter_map(|e| e.version)
                .max()
                .unwrap_or(0);
            let version = kept.max(told) + 1;
            let sealed = seal(version)?;
            let mut record = SecretRecord {
                id: SecretId::new(),
                app,
                name: name.to_string(),
                version,
                key_id: sealed.key_id,
                wrapped_key: sealed.wrapped_key,
                ciphertext: sealed.ciphertext,
                created_at: self.0.now(),
                created_by,
            };
            match record.insert(self.0.db()).await {
                Ok(()) => return Ok(record),
                // Two values set at once: the second takes the next version.
                Err(e) if e.is_unique_violation() => continue,
                Err(e) => return Err(db_error(e)),
            }
        }
        Err(HostrixError::Conflict(format!(
            "the secret {name} changes too often"
        )))
    }

    /// The newest version of `name`.
    pub async fn latest(&self, app: AppId, name: &str) -> HostrixResult<Option<SecretRecord>> {
        SecretRecord::query()
            .filter(SecretRecord::APP.eq(app))
            .filter(SecretRecord::NAME.eq(name.to_string()))
            .order_by(SecretRecord::VERSION.desc())
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Every version of every secret of `app`, by name then newest first.
    pub async fn of_app(&self, app: AppId) -> HostrixResult<Vec<SecretRecord>> {
        let mut found = SecretRecord::query()
            .filter(SecretRecord::APP.eq(app))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        found.sort_by(|a, b| a.name.cmp(&b.name).then(b.version.cmp(&a.version)));
        Ok(found)
    }

    /// Every record (for a rotation of the master key).
    pub async fn all(&self) -> HostrixResult<Vec<SecretRecord>> {
        SecretRecord::query()
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Writes a record back (a data key wrapped again).
    pub async fn update(&self, record: SecretRecord) -> HostrixResult<SecretRecord> {
        record.update(self.0.db()).await.map_err(db_error)?;
        Ok(record)
    }

    /// Forgets the versions of `name` older than the `keep` newest; how many.
    pub async fn prune(&self, app: AppId, name: &str, keep: usize) -> HostrixResult<u64> {
        let versions: Vec<SecretRecord> = self
            .of_app(app)
            .await?
            .into_iter()
            .filter(|r| r.name == name)
            .collect();
        let mut removed = 0;
        for old in versions.into_iter().skip(keep) {
            old.delete(self.0.db()).await.map_err(db_error)?;
            removed += 1;
        }
        Ok(removed)
    }

    /// Forgets every version of `name`, when it is given and to whom it
    /// was; how many versions there were. Its history stays.
    pub async fn delete(&self, app: AppId, name: &str) -> HostrixResult<u64> {
        SecretUse::delete_many()
            .filter(SecretUse::APP.eq(app))
            .filter(SecretUse::NAME.eq(name.to_string()))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        SecretGiven::delete_many()
            .filter(SecretGiven::APP.eq(app))
            .filter(SecretGiven::NAME.eq(name.to_string()))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        SecretRecord::delete_many()
            .filter(SecretRecord::APP.eq(app))
            .filter(SecretRecord::NAME.eq(name.to_string()))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The versions kept of `name`, newest first.
    pub async fn versions(&self, app: AppId, name: &str) -> HostrixResult<Vec<SecretRecord>> {
        let mut found = SecretRecord::query()
            .filter(SecretRecord::APP.eq(app))
            .filter(SecretRecord::NAME.eq(name.to_string()))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        found.sort_by_key(|r| std::cmp::Reverse(r.version));
        Ok(found)
    }

    /// Revokes a version: its value and its data key are erased for good,
    /// the version stays in the history. Whether it was not revoked yet.
    pub async fn revoke(&self, mut record: SecretRecord) -> HostrixResult<bool> {
        if record.revoked() {
            return Ok(false);
        }
        record.key_id.clear();
        record.wrapped_key.clear();
        record.ciphertext.clear();
        record.update(self.0.db()).await.map_err(db_error)?;
        Ok(true)
    }

    /// Writes down what happened to `name`; the newest
    /// [`SECRET_EVENTS_KEPT`] of a secret are kept.
    pub async fn record(
        &self,
        app: AppId,
        name: &str,
        action: &str,
        version: Option<i64>,
        note: impl Into<String>,
        by: Option<UserId>,
    ) -> HostrixResult<SecretEvent> {
        let mut event = SecretEvent {
            id: 0,
            app,
            name: name.to_string(),
            action: action.to_string(),
            version,
            note: note.into(),
            at: self.0.now(),
            by,
        };
        event.insert(self.0.db()).await.map_err(db_error)?;
        for old in self
            .history(app, name)
            .await?
            .into_iter()
            .skip(SECRET_EVENTS_KEPT)
        {
            old.delete(self.0.db()).await.map_err(db_error)?;
        }
        Ok(event)
    }

    /// What happened to `name`, newest first.
    pub async fn history(&self, app: AppId, name: &str) -> HostrixResult<Vec<SecretEvent>> {
        let mut found = SecretEvent::query()
            .filter(SecretEvent::APP.eq(app))
            .filter(SecretEvent::NAME.eq(name.to_string()))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        found.sort_by_key(|e| std::cmp::Reverse(e.id));
        Ok(found)
    }

    /// The names of the secrets of `app` whose value, or use, is no longer
    /// the one there was `at` that time.
    pub async fn changed_since(&self, app: AppId, at: DateTime<Utc>) -> HostrixResult<Vec<String>> {
        let found = SecretEvent::query()
            .filter(SecretEvent::APP.eq(app))
            .filter(SecretEvent::AT.gt(at))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        // Revoked: said by the secret itself, and nothing to deploy.
        Ok(found
            .into_iter()
            .filter(|event| event.action != "revoke")
            .map(|event| event.name)
            .collect())
    }

    /// When each secret of `app` is given, for those it was decided for.
    pub async fn uses(&self, app: AppId) -> HostrixResult<Vec<SecretUse>> {
        SecretUse::query()
            .filter(SecretUse::APP.eq(app))
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Decides when `name` is given: to the builds, to the instances.
    pub async fn set_use(
        &self,
        app: AppId,
        name: &str,
        build: bool,
        run: bool,
        by: Option<UserId>,
    ) -> HostrixResult<SecretUse> {
        check_secret_name(name)?;
        let known = SecretUse::query()
            .filter(SecretUse::APP.eq(app))
            .filter(SecretUse::NAME.eq(name.to_string()))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        let now = self.0.now();
        match known {
            Some(mut known) => {
                known.build = build;
                known.run = run;
                known.updated_at = now;
                known.updated_by = by;
                known.update(self.0.db()).await.map_err(db_error)?;
                Ok(known)
            }
            None => {
                let mut fresh = SecretUse {
                    id: 0,
                    app,
                    name: name.to_string(),
                    build,
                    run,
                    updated_at: now,
                    updated_by: by,
                };
                fresh.insert(self.0.db()).await.map_err(db_error)?;
                Ok(fresh)
            }
        }
    }

    /// The versions the instances of each environment of `app` were last
    /// started with.
    pub async fn given(&self, app: AppId) -> HostrixResult<Vec<SecretGiven>> {
        SecretGiven::query()
            .filter(SecretGiven::APP.eq(app))
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The instances of `environment` were just started with these
    /// `versions` (name and version), and nothing else.
    pub async fn set_given(
        &self,
        app: AppId,
        environment: &str,
        versions: &[(String, i64)],
    ) -> HostrixResult<()> {
        SecretGiven::delete_many()
            .filter(SecretGiven::APP.eq(app))
            .filter(SecretGiven::ENVIRONMENT.eq(environment.to_string()))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        let at = self.0.now();
        for (name, version) in versions {
            let mut given = SecretGiven {
                id: 0,
                app,
                environment: environment.to_string(),
                name: name.clone(),
                version: *version,
                at,
            };
            given.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(())
    }
}

mod backups;
pub mod billing;
pub mod clusters;
pub mod collected;
pub mod executions;
pub mod installations;
mod ledger;
mod links;
pub mod objects;
mod organizations;
pub mod push;
mod recommendations;
mod resources;
pub mod security;
pub mod services;
mod usage;
pub use backups::{AppBackupStore, Held, note_point};
pub use ledger::LedgerStore;
pub use links::AppLinkStore;
pub use organizations::{NewInvitation, OrganizationStore, Usage};
pub use recommendations::RecommendationStore;
pub use resources::Resources;
pub use usage::{AppUsageStore, InstancePeakStore};

#[cfg(test)]
mod tests;
