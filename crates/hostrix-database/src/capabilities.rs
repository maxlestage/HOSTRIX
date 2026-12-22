//! The adapters of NUAGE (the engine) and MEMOIRE (the models) as HOSTRIX
//! uses them, and what it relies on them for, checked at startup on a
//! database of its own, beside the real one, before the real one is opened:
//!
//! - encryption: the pages are encrypted, and a wrong key is refused;
//! - durability: what was committed is there after a restart;
//! - transactions: a transaction commits all of its writes, or none;
//! - integrity: the check of the pages runs;
//! - snapshots: a backup is made, encrypted, and can be read back.
//!
//! A version of NUAGE or MEMOIRE that lacks one of them is refused at once,
//! with what is missing, rather than failing in the middle of a deployment.

use std::path::Path;

use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use memoire_orm::prelude::*;

use crate::{BackupSettings, Database, DatabaseOptions};

/// A capability HOSTRIX relies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// Encrypted pages, a wrong key refused.
    Encryption,
    /// Committed writes kept across a restart.
    Durability,
    /// All the writes of a transaction, or none.
    Transactions,
    /// The check of the pages.
    Integrity,
    /// Encrypted backups, read back.
    Snapshots,
}

impl Capability {
    /// Its name, in the journal.
    pub fn name(self) -> &'static str {
        match self {
            Capability::Encryption => "encryption",
            Capability::Durability => "durability",
            Capability::Transactions => "transactions",
            Capability::Integrity => "integrity",
            Capability::Snapshots => "snapshots",
        }
    }
}

/// What was checked, with which versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// The version of NUAGE.
    pub nuage: &'static str,
    /// The version of MEMOIRE.
    pub memoire: &'static str,
    /// What holds.
    pub checked: Vec<Capability>,
}

impl std::fmt::Display for Capabilities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.checked.iter().map(|c| c.name()).collect();
        write!(
            f,
            "nuage {}, memoire {}: {}",
            self.nuage,
            self.memoire,
            names.join(", ")
        )
    }
}

#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "capabilities")]
struct Probe {
    #[memoire(primary_key, auto_increment)]
    id: i64,
    text: String,
}

/// 64 hexadecimal digits for a database thrown away at once.
fn throwaway_key() -> String {
    use std::hash::{BuildHasher, Hasher};
    (0..4)
        .map(|i| {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u64(i);
            format!("{:016x}", hasher.finish())
        })
        .collect()
}

/// The versions of NUAGE and of MEMOIRE this program is built with.
pub fn versions() -> (&'static str, &'static str) {
    (nuage::VERSION, memoire_orm::VERSION)
}

fn missing(capability: Capability, why: impl std::fmt::Display) -> HostrixError {
    HostrixError::Unavailable(format!(
        "the database engine lacks {} (nuage {}, memoire {}): {why}; HOSTRIX needs it",
        capability.name(),
        nuage::VERSION,
        memoire_orm::VERSION
    ))
}

/// Checks the capabilities in `dir` (made, then removed), on a database of
/// its own with a key of its own: the real one is never touched.
pub async fn check(dir: &Path) -> HostrixResult<Capabilities> {
    let _ = std::fs::remove_dir_all(dir);
    let outcome = probe(dir, Secret::new(throwaway_key())).await;
    let _ = std::fs::remove_dir_all(dir);
    outcome
}

async fn probe(dir: &Path, key: Secret<String>) -> HostrixResult<Capabilities> {
    let options = || {
        DatabaseOptions::new(dir.join("db"), dir.join("db.key"))
            .key(key.clone())
            .backup(BackupSettings::new(dir.join("backup")))
    };
    let mut checked = Vec::new();
    {
        let db = Database::open(options())?;
        db.db()
            .create_table_if_not_exists::<Probe>()
            .await
            .map_err(|e| missing(Capability::Transactions, e))?;
        // All the writes of a transaction, or none.
        db.transaction(|tx| {
            Box::pin(async move {
                for text in ["kept", "kept too"] {
                    Probe {
                        id: 0,
                        text: text.into(),
                    }
                    .insert(tx)
                    .await?;
                }
                Ok(())
            })
        })
        .await
        .map_err(|e| missing(Capability::Transactions, e))?;
        let refused: memoire_orm::Result<()> = db
            .transaction(|tx| {
                Box::pin(async move {
                    Probe {
                        id: 0,
                        text: "rolled back".into(),
                    }
                    .insert(tx)
                    .await?;
                    Err(memoire_orm::Error::Conflict("on purpose".into()))
                })
            })
            .await;
        let rows = Probe::query()
            .all(db.db())
            .await
            .map_err(|e| missing(Capability::Transactions, e))?;
        if refused.is_ok() || rows.len() != 2 || rows.iter().any(|r| r.text == "rolled back") {
            return Err(missing(
                Capability::Transactions,
                format!(
                    "{} rows after one transaction of two and one undone",
                    rows.len()
                ),
            ));
        }
        checked.push(Capability::Transactions);
        // The pages checked.
        match db.check_integrity()? {
            Ok(()) => checked.push(Capability::Integrity),
            Err(reason) => return Err(missing(Capability::Integrity, reason)),
        }
        // A backup made.
        db.backup_now()
            .await
            .map_err(|e| missing(Capability::Snapshots, e))?;
        db.close()?;
    }
    // Committed, then there after a restart.
    {
        let db = Database::open(options())?;
        let rows = Probe::query()
            .all(db.db())
            .await
            .map_err(|e| missing(Capability::Durability, e))?;
        if rows.len() != 2 {
            return Err(missing(
                Capability::Durability,
                format!("{} rows of 2 after a restart", rows.len()),
            ));
        }
        db.close()?;
        checked.push(Capability::Durability);
    }
    // Another key: refused.
    let other = DatabaseOptions::new(dir.join("db"), dir.join("other.key"))
        .key(Secret::new("0".repeat(64)));
    match Database::open(other) {
        Err(_) => checked.push(Capability::Encryption),
        Ok(db) => {
            let _ = db.close();
            return Err(missing(
                Capability::Encryption,
                "the database opened with another key",
            ));
        }
    }
    // The backup there, encrypted.
    match Database::inspect_backup(&dir.join("backup"))? {
        Some(backup) if backup.encrypted => checked.push(Capability::Snapshots),
        Some(_) => {
            return Err(missing(
                Capability::Snapshots,
                "the backup is not encrypted",
            ));
        }
        None => return Err(missing(Capability::Snapshots, "no backup was written")),
    }
    Ok(Capabilities {
        nuage: nuage::VERSION,
        memoire: memoire_orm::VERSION,
        checked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_engine_in_use_has_what_hostrix_needs() {
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().join("check");
        let found = check(&place).await.unwrap();
        assert_eq!(
            found.checked,
            [
                Capability::Transactions,
                Capability::Integrity,
                Capability::Durability,
                Capability::Encryption,
                Capability::Snapshots,
            ]
        );
        assert!(
            found
                .to_string()
                .starts_with(&format!("nuage {}", nuage::VERSION))
        );
        assert!(!place.exists(), "its database is removed");
    }
}
