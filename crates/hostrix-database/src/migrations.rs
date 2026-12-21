//! The versioned migrations of the database.
//!
//! Each migration has a number that never changes once released; they run in
//! order, each in its own transaction, and are recorded in the database. A
//! migration already applied is never run again; a database migrated by a newer
//! HOSTRIX is refused instead of being misread.

use std::collections::BTreeSet;

use hostrix_contracts::prelude::*;
use memoire_orm::{Migration, Migrator};

use crate::audit::AuditEntry;
use crate::models::{
    ApiToken, App, Build, Deployment, Domain, Environment, RecoveryCode, Release, SecretRecord,
    Session, User, WebhookDelivery,
};
use crate::{Database, db_error};

/// Every migration of HOSTRIX, in order. Add new ones at the end, with the next number.
pub fn migrations() -> Vec<Migration> {
    vec![
        Migration::new(1, "create_core_tables")
            .create_table::<User>()
            .create_table::<App>()
            .create_table::<Environment>()
            .create_table::<Build>()
            .create_table::<Release>()
            .create_table::<Deployment>()
            .create_table::<Domain>(),
        Migration::new(2, "create_audit_log").create_table::<AuditEntry>(),
        Migration::new(3, "create_sessions_and_api_tokens")
            .create_table::<Session>()
            .create_table::<ApiToken>(),
        Migration::new(4, "create_recovery_codes").create_table::<RecoveryCode>(),
        Migration::new(5, "create_webhook_deliveries").create_table::<WebhookDelivery>(),
        Migration::new(6, "create_secrets").create_table::<SecretRecord>(),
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
    if let Some(newer) = applied.iter().find(|m| !known.contains(&m.version)) {
        return Err(HostrixError::Conflict(format!(
            "the database was migrated by a newer HOSTRIX (migration {} `{}`): update hostrixd instead of going back",
            newer.version, newer.name
        )));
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
    migrate_with(db, migrations()).await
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
    use memoire_orm::prelude::*;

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
        // The next version of HOSTRIX, with one more migration.
        let db = open(dir.path());
        let mut next = migrations();
        let version = next.len() as i64 + 1;
        next.push(Migration::new(version, "later").create_table::<Later>());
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

        // Going back to the older binary is refused.
        let err = migrate(&db).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert!(
            err.to_string()
                .contains(&format!("newer HOSTRIX (migration {version} `later`)")),
            "{err}"
        );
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
