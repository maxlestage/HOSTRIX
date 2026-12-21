//! The whole life of the database of HOSTRIX, on NUAGE, in one journey:
//!
//! 1. a database is made, encrypted, its tables migrated;
//! 2. rows are written, each in its own transaction, and a transaction that
//!    fails leaves nothing;
//! 3. a backup (snapshot and log) is taken in the middle;
//! 4. the process dies at once, as in a power cut (`abort`, nothing closed),
//!    while it writes;
//! 5. it starts again: every write it acknowledged is there, nothing of the
//!    transaction that failed, and the pages check;
//! 6. the backup is restored on a new server (an empty folder, the same key):
//!    what was acknowledged before it was taken is there, and the pages check.
//!
//! The writing process is this same test binary, started again by the test
//! with `NUAGE_JOURNEY_CHILD` set.

#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use hostrix_core::secret::Secret;
use hostrix_database::{BackupSettings, Database, DatabaseOptions, migrations};
use memoire_orm::prelude::*;

/// The key of a database thrown away with the test.
const KEY: &str = "4e75616765206a6f75726e6579206b65792c207468726f776e2061776179202e";

#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "journey")]
struct Row {
    #[memoire(primary_key, auto_increment)]
    id: i64,
    text: String,
}

fn options(dir: &Path, data: &str) -> DatabaseOptions {
    DatabaseOptions::new(dir.join(data), dir.join("unused.key"))
        .key(Secret::new(KEY.to_owned()))
        .backup(BackupSettings::new(dir.join("backup")))
}

/// The process that writes, then dies: run by the test, not on its own.
#[tokio::test]
async fn child_writes_then_dies() {
    let Some(dir) = std::env::var_os("NUAGE_JOURNEY_CHILD") else {
        return;
    };
    let dir = Path::new(&dir);
    let db = Database::open(options(dir, "db")).unwrap();
    migrations::migrate(&db).await.unwrap();
    db.db().create_table_if_not_exists::<Row>().await.unwrap();
    // A transaction that fails: none of it stays.
    let failed: memoire_orm::Result<()> = db
        .transaction(|tx| {
            Box::pin(async move {
                Row {
                    id: 0,
                    text: "undone".into(),
                }
                .insert(tx)
                .await?;
                Err(memoire_orm::Error::Conflict("on purpose".into()))
            })
        })
        .await;
    assert!(failed.is_err());
    for n in 0.. {
        let text = format!("row {n}");
        let written = text.clone();
        db.transaction(move |tx| {
            let text = written.clone();
            Box::pin(async move {
                Row { id: 0, text }.insert(tx).await?;
                Ok(())
            })
        })
        .await
        .unwrap();
        // Acknowledged: committed and durable from here.
        println!("acknowledged {text}");
        if n == 20 {
            db.backup_now().await.unwrap();
            println!("backed up");
        }
        if n == 60 {
            // The power cut: nothing closed, nothing flushed by us.
            std::process::abort();
        }
    }
}

#[tokio::test]
async fn a_database_lives_through_a_power_cut_and_a_new_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "child_writes_then_dies",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NUAGE_JOURNEY_CHILD", dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut acknowledged = Vec::new();
    let mut before_backup = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        // The test harness may start the line (`test child_writes_then_dies ... `).
        if let Some(at) = line.find("acknowledged ") {
            acknowledged.push(line[at + "acknowledged ".len()..].to_owned());
        } else if line.ends_with("backed up") {
            before_backup = Some(acknowledged.len());
        }
    }
    let status = child.wait().unwrap();
    assert!(
        !status.success(),
        "the child died, as in a power cut: {status}"
    );
    assert_eq!(acknowledged.len(), 61, "{acknowledged:?}");
    let before_backup = before_backup.expect("the backup was taken");

    // It starts again: everything acknowledged, nothing undone, pages sound.
    {
        let db = Database::open(options(dir.path(), "db")).unwrap();
        assert!(migrations::migrate(&db).await.unwrap().is_empty());
        let rows: Vec<String> = Row::query()
            .all(db.db())
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.text)
            .collect();
        for text in &acknowledged {
            assert!(rows.contains(text), "{text} lost: {rows:?}");
        }
        assert!(!rows.iter().any(|r| r == "undone"));
        assert_eq!(db.check_integrity().unwrap(), Ok(()));
        db.close().unwrap();
    }

    // The backup, on a new server: what came before it, sound.
    Database::restore(
        &dir.path().join("backup"),
        options(dir.path(), "new-server"),
    )
    .unwrap();
    let db = Database::open(options(dir.path(), "new-server")).unwrap();
    let rows: Vec<String> = Row::query()
        .all(db.db())
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.text)
        .collect();
    for text in &acknowledged[..before_backup] {
        assert!(rows.contains(text), "{text} not in the backup: {rows:?}");
    }
    assert!(!rows.iter().any(|r| r == "undone"));
    assert_eq!(db.check_integrity().unwrap(), Ok(()));
    // It is the database of HOSTRIX, migrated.
    let status = migrations::status(&db).await.unwrap();
    assert!(status.pending.is_empty(), "{status:?}");
    db.close().unwrap();
}
