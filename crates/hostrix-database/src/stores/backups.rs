//! How the applications are backed up by themselves, and what their
//! backups are.
//!
//! The destinations hold the truth: what this store says of a backup is
//! corrected each time a destination is listed ([`AppBackupStore::held`]).

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::db_error;
use crate::models::{AppBackup, BackupCheck, BackupPolicy, VolumeRestore, names_in};

/// How long the control restores are remembered.
pub const CHECKS_KEPT_DAYS: i64 = 400;

/// The policies and the backups of the applications.
#[derive(Debug, Clone, Copy)]
pub struct AppBackupStore<'a>(pub(super) &'a Stores);

/// A backup a destination holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// Its name.
    pub name: String,
    /// When it was taken.
    pub taken_at: DateTime<Utc>,
    /// Its bytes.
    pub bytes: u64,
}

impl AppBackupStore<'_> {
    /// How `app` is backed up; off, with the defaults, when nothing was
    /// said.
    pub async fn policy(&self, app: AppId) -> HostrixResult<BackupPolicy> {
        let found = BackupPolicy::query()
            .filter(BackupPolicy::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(found.unwrap_or_else(|| BackupPolicy {
            id: 0,
            app,
            enabled: false,
            every_hours: 24,
            keep_last: 7,
            keep_daily: 7,
            keep_weekly: 4,
            keep_monthly: 3,
            destinations: String::new(),
            updated_at: self.0.now(),
        }))
    }

    /// Replaces how `policy.app` is backed up, once checked.
    pub async fn set_policy(&self, mut policy: BackupPolicy) -> HostrixResult<BackupPolicy> {
        self.0.apps().get(policy.app).await?;
        let checks = [
            (
                (1..=720).contains(&policy.every_hours),
                "every_hours: from 1 to 720",
            ),
            (
                (1..=500).contains(&policy.keep_last),
                "keep_last: from 1 to 500",
            ),
            (
                (0..=366).contains(&policy.keep_daily),
                "keep_daily: from 0 to 366",
            ),
            (
                (0..=260).contains(&policy.keep_weekly),
                "keep_weekly: from 0 to 260",
            ),
            (
                (0..=120).contains(&policy.keep_monthly),
                "keep_monthly: from 0 to 120",
            ),
        ];
        if let Some((_, why)) = checks.iter().find(|(fine, _)| !fine) {
            return Err(HostrixError::invalid(*why));
        }
        let existing = self.policy(policy.app).await?;
        policy.id = existing.id;
        policy.updated_at = self.0.now();
        if policy.id == 0 {
            policy.insert(self.0.db()).await.map_err(db_error)?;
        } else {
            policy.update(self.0.db()).await.map_err(db_error)?;
        }
        Ok(policy)
    }

    /// The policies followed.
    pub async fn followed(&self) -> HostrixResult<Vec<BackupPolicy>> {
        BackupPolicy::query()
            .filter(BackupPolicy::ENABLED.eq(true))
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The backups of `app`, the newest first; among them, at most one
    /// that failed (no name), the last attempt.
    pub async fn of(&self, app: AppId) -> HostrixResult<Vec<AppBackup>> {
        AppBackup::query()
            .filter(AppBackup::APP.eq(app))
            .order_by(AppBackup::TAKEN_AT.desc())
            .order_by(AppBackup::ID.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Notes a backup made, or an attempt that failed (no name). The
    /// attempts that failed before it are forgotten. An application
    /// deleted since is refused (not found): nothing is kept of it.
    pub async fn note(&self, mut backup: AppBackup) -> HostrixResult<AppBackup> {
        self.0.apps().get(backup.app).await?;
        AppBackup::delete_many()
            .filter(AppBackup::APP.eq(backup.app))
            .filter(AppBackup::NAME.eq(String::new()))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        backup.id = 0;
        backup.insert(self.0.db()).await.map_err(db_error)?;
        Ok(backup)
    }

    /// Notes what `destination` holds of `app`: the backups it no longer
    /// has are no longer said to be there, those not known (made before
    /// this database was restored) are added, those held nowhere go.
    pub async fn held(&self, app: AppId, destination: &str, held: &[Held]) -> HostrixResult<()> {
        self.0.apps().get(app).await?;
        let known = self.of(app).await?;
        for mut backup in known.iter().filter(|b| !b.name.is_empty()).cloned() {
            let mut on = names_in(&backup.kept_on);
            let was = on.iter().any(|name| name == destination);
            let is = held.iter().any(|h| h.name == backup.name);
            if was == is {
                continue;
            }
            if is {
                on.push(destination.to_owned());
            } else {
                on.retain(|name| name != destination);
            }
            if on.is_empty() {
                AppBackup::delete_by_key(self.0.db(), backup.id)
                    .await
                    .map_err(db_error)?;
            } else {
                backup.kept_on = on.join(",");
                backup.update(self.0.db()).await.map_err(db_error)?;
            }
        }
        for found in held {
            if known.iter().any(|b| b.name == found.name) {
                continue;
            }
            let mut backup = AppBackup {
                id: 0,
                app,
                name: found.name.clone(),
                taken_at: found.taken_at,
                took_secs: 0,
                bytes: i64::try_from(found.bytes).unwrap_or(i64::MAX),
                kept_on: destination.to_owned(),
                error: None,
            };
            backup.insert(self.0.db()).await.map_err(db_error)?;
        }
        Ok(())
    }

    /// Notes a restore of volumes, done or failed.
    pub async fn note_restore(&self, mut restore: VolumeRestore) -> HostrixResult<VolumeRestore> {
        self.0.apps().get(restore.app).await?;
        restore.id = 0;
        restore.insert(self.0.db()).await.map_err(db_error)?;
        Ok(restore)
    }

    /// The last restores of `app`, the newest first.
    pub async fn restores(&self, app: AppId, limit: u64) -> HostrixResult<Vec<VolumeRestore>> {
        VolumeRestore::query()
            .filter(VolumeRestore::APP.eq(app))
            .order_by(VolumeRestore::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Notes a control restore. What was skipped before of the same, and
    /// what is older than 400 days, is forgotten.
    pub async fn note_check(&self, mut check: BackupCheck) -> HostrixResult<BackupCheck> {
        if let Some(app) = check.app {
            self.0.apps().get(app).await?;
        }
        let forgotten = check.checked_at - chrono::Duration::days(CHECKS_KEPT_DAYS);
        BackupCheck::delete_many()
            .filter(BackupCheck::CHECKED_AT.lt(forgotten))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        for old in self.checks(check.app).await? {
            if old.outcome == "skipped" && old.destination == check.destination {
                BackupCheck::delete_by_key(self.0.db(), old.id)
                    .await
                    .map_err(db_error)?;
            }
        }
        check.id = 0;
        check.insert(self.0.db()).await.map_err(db_error)?;
        Ok(check)
    }

    /// The control restores of the backups of `app` (of the server when
    /// `None`), the newest first.
    pub async fn checks(&self, app: Option<AppId>) -> HostrixResult<Vec<BackupCheck>> {
        let query = match app {
            Some(app) => BackupCheck::query().filter(BackupCheck::APP.eq(app)),
            None => BackupCheck::query().filter(BackupCheck::APP.is_null()),
        };
        query
            .order_by(BackupCheck::ID.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Those of the backups of `destination`, which holds `names`: the
    /// others are noted gone.
    pub async fn checks_on(
        &self,
        destination: &str,
        names: &[String],
    ) -> HostrixResult<Vec<BackupCheck>> {
        let mut checks = BackupCheck::query()
            .filter(BackupCheck::DESTINATION.eq(destination.to_owned()))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        for check in checks.iter_mut().filter(|c| c.held) {
            if !names.contains(&check.backup) {
                check.held = false;
                check.update(self.0.db()).await.map_err(db_error)?;
            }
        }
        Ok(checks)
    }
}
