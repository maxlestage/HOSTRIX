//! What NUAGE guarantees to HOSTRIX, and what it does not: the ground the
//! global Control Plane stands on when it runs on several servers.
//!
//! Held:
//!
//! 1. what a transaction writes is seen whole or not at all;
//! 2. transactions are as if they came one after the other (serializable):
//!    one that read a table another wrote since is refused, so two servers
//!    of a pair never both take what only one may have;
//! 3. nothing acknowledged is lost when the process is killed, and nothing
//!    anyone read either: a commit is seen only once it is on the disk;
//! 4. one process has the database;
//! 5. a backup is a moment of the database: a commit is in it with every
//!    commit before it.
//!
//! Not held, and left to who runs several copies:
//!
//! 6. two copies of one database that both go on are not told apart: neither
//!    is refused, and the commits of one of them are lost. Who may write must
//!    be decided elsewhere, before.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hostrix_core::secret::Secret;
use hostrix_database::{BackupSettings, Database, DatabaseOptions};
use memoire_orm::Database as _;
use memoire_orm::prelude::*;

/// The key of databases thrown away with the tests.
const KEY: &str = "4e7561676520677561726e7465657320746573742c207468726f776e20617761";

/// One of a pair: `Left` and `Right` are always written together.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "left_side")]
struct Left {
    #[memoire(primary_key, auto_increment)]
    id: i64,
    n: i64,
}

#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "right_side")]
struct Right {
    #[memoire(primary_key, auto_increment)]
    id: i64,
    n: i64,
}

fn options(dir: &Path, data: &str) -> DatabaseOptions {
    DatabaseOptions::new(dir.join(data), dir.join("unused.key")).key(Secret::new(KEY.to_owned()))
}

async fn open(options: DatabaseOptions) -> Database {
    let db = Database::open(options).unwrap();
    db.db().create_table_if_not_exists::<Left>().await.unwrap();
    db.db().create_table_if_not_exists::<Right>().await.unwrap();
    db
}

/// Writes `n` on both sides, in one transaction.
async fn pair(db: &Database, n: i64) {
    db.transaction(move |tx| {
        Box::pin(async move {
            Left { id: 0, n }.insert(tx).await?;
            Right { id: 0, n }.insert(tx).await?;
            Ok(())
        })
    })
    .await
    .unwrap();
}

/// Both sides, as one transaction sees them.
async fn sides(db: &Database) -> (BTreeSet<i64>, BTreeSet<i64>) {
    let tx = db.db().begin().await.unwrap();
    let left = Left::query().all(&tx).await.unwrap();
    let right = Right::query().all(&tx).await.unwrap();
    tx.rollback().await.unwrap();
    (
        left.into_iter().map(|row| row.n).collect(),
        right.into_iter().map(|row| row.n).collect(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_written_together_is_seen_together() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(open(options(dir.path(), "db")).await);
    let writing = Arc::new(AtomicBool::new(true));
    let readers: Vec<_> = (0..2)
        .map(|_| {
            let (db, writing) = (db.clone(), writing.clone());
            tokio::spawn(async move {
                let mut before = 0;
                while writing.load(Ordering::SeqCst) {
                    let (left, right) = sides(&db).await;
                    assert_eq!(left, right, "one side without the other");
                    assert!(left.len() >= before, "what was seen is gone");
                    before = left.len();
                    tokio::task::yield_now().await;
                }
            })
        })
        .collect();
    let writers = (0..4).map(|writer| {
        let db = db.clone();
        tokio::spawn(async move {
            for n in 0..25 {
                pair(&db, writer * 100 + n).await;
                // Its own commit is seen at once.
                assert!(sides(&db).await.0.contains(&(writer * 100 + n)));
            }
        })
    });
    for writer in writers.collect::<Vec<_>>() {
        writer.await.unwrap();
    }
    writing.store(false, Ordering::SeqCst);
    for reader in readers {
        reader.await.unwrap();
    }
    assert_eq!(sides(&db).await.0.len(), 100);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_decisions_that_contradict_are_never_both_made() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(open(options(dir.path(), "db")).await);

    // Both see the place free, and take it: one does.
    let (one, two) = (db.db().begin().await, db.db().begin().await);
    let (one, two) = (one.unwrap(), two.unwrap());
    assert!(Left::query().all(&one).await.unwrap().is_empty());
    assert!(Left::query().all(&two).await.unwrap().is_empty());
    Left { id: 0, n: 1 }.insert(&one).await.unwrap();
    Left { id: 0, n: 2 }.insert(&two).await.unwrap();
    one.commit().await.unwrap();
    assert!(two.commit().await.unwrap_err().is_conflict());

    // Each reads what the other writes, and they write different tables: a
    // plain snapshot would let both through.
    let (one, two) = (db.db().begin().await, db.db().begin().await);
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_eq!(Left::query().all(&one).await.unwrap().len(), 1);
    assert!(Right::query().all(&two).await.unwrap().is_empty());
    Right { id: 0, n: 1 }.insert(&one).await.unwrap();
    Left { id: 0, n: 3 }.insert(&two).await.unwrap();
    one.commit().await.unwrap();
    assert!(two.commit().await.unwrap_err().is_conflict());

    // Many at once, tried again as HOSTRIX does: none is lost.
    let adding = (0..8).map(|_| {
        let db = db.clone();
        tokio::spawn(async move {
            for _ in 0..10 {
                db.transaction(|tx| {
                    Box::pin(async move {
                        let n = Right::query().all(tx).await?.iter().map(|r| r.n).max();
                        Right {
                            id: 0,
                            n: n.unwrap_or(0) + 1,
                        }
                        .insert(tx)
                        .await?;
                        Ok(())
                    })
                })
                .await
                .unwrap();
            }
        })
    });
    for task in adding.collect::<Vec<_>>() {
        task.await.unwrap();
    }
    let (_, right) = sides(&db).await;
    assert_eq!(
        right,
        (1..=81).collect(),
        "each number was given to one only"
    );
}

/// The process that writes until it is killed: run by the test below.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_writes_until_killed() {
    let Some(dir) = std::env::var_os("NUAGE_GUARANTEES_CHILD") else {
        return;
    };
    let db = Arc::new(open(options(Path::new(&dir), "db")).await);
    let round = sides(&db).await.0.iter().max().map_or(0, |n| n / 10_000) + 1;
    let reading = db.clone();
    tokio::spawn(async move {
        loop {
            let (left, _) = sides(&reading).await;
            if let Some(n) = left.last() {
                println!("told {n}");
            }
            tokio::task::yield_now().await;
        }
    });
    let writers: Vec<_> = (0..3)
        .map(|writer| {
            let db = db.clone();
            tokio::spawn(async move {
                for n in 0..1000 {
                    let n = round * 10_000 + writer * 1000 + n;
                    pair(&db, n).await;
                    println!("told {n}");
                }
            })
        })
        .collect();
    for writer in writers {
        writer.await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(60)).await;
}

#[tokio::test]
async fn nothing_acknowledged_or_read_is_lost_when_killed() {
    let dir = tempfile::tempdir().unwrap();
    let mut told = BTreeSet::new();
    for round in 0..5_usize {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["child_writes_until_killed", "--exact"])
            .args(["--nocapture", "--test-threads=1"])
            .env("NUAGE_GUARANTEES_CHILD", dir.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Killed in the middle of its writes, never at the same place.
        let enough = told.len() + 20 + round * 13;
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let number = |line: &str| -> Option<i64> { line.rsplit_once("told ")?.1.parse().ok() };
        while told.len() < enough {
            let line = lines.next().expect("the child writes").unwrap();
            told.extend(number(&line));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        // What it had said already was said; its last line may be cut.
        let mut rest: Vec<String> = lines.map_while(Result::ok).collect();
        rest.pop();
        told.extend(rest.iter().filter_map(|line| number(line)));

        let db = open(options(dir.path(), "db")).await;
        let (left, right) = sides(&db).await;
        assert_eq!(left, right, "half a transaction");
        let lost: Vec<_> = told.difference(&left).collect();
        assert!(lost.is_empty(), "round {round}: lost {lost:?}");
        assert_eq!(db.check_integrity().unwrap(), Ok(()));
        db.close().unwrap();
    }
}

#[tokio::test]
async fn one_at_a_time_has_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(options(dir.path(), "db")).await;
    let refused = Database::open(options(dir.path(), "db")).unwrap_err();
    assert!(refused.to_string().contains("already open"), "{refused}");
    pair(&db, 1).await;
    assert_eq!(sides(&db).await.0.len(), 1, "the first goes on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backup_is_a_moment_of_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let backup = dir.path().join("backup");
    let with_backup = options(dir.path(), "db").backup(BackupSettings::new(&backup));
    let db = Arc::new(open(with_backup).await);
    let writing = {
        let db = db.clone();
        tokio::spawn(async move {
            for n in 0..200 {
                pair(&db, n).await;
            }
        })
    };
    for copy in 0..4 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let before = sides(&db).await.0.len();
        let to = dir.path().join(format!("copy-{copy}"));
        db.copy_to_dir(&to).await.unwrap();
        let name = format!("restored-{copy}");
        Database::restore(&to, options(dir.path(), &name)).unwrap();
        let restored = open(options(dir.path(), &name)).await;
        let (left, right) = sides(&restored).await;
        assert_eq!(left, right, "half a transaction");
        let whole: BTreeSet<i64> = (0..i64::try_from(left.len()).unwrap()).collect();
        assert_eq!(left, whole, "one is there without those before it");
        assert!(left.len() >= before, "what was committed before is in it");
    }
    writing.await.unwrap();
    // What is not sent yet is not in the backup: it is behind, never wrong.
    db.backup_now().await.unwrap();
    pair(&db, 200).await;
    Database::restore(&backup, options(dir.path(), "behind")).unwrap();
    let restored = open(options(dir.path(), "behind")).await;
    assert_eq!(sides(&restored).await.0, (0..200).collect());
}

#[tokio::test]
async fn two_copies_that_both_go_on_are_not_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let backup = dir.path().join("backup");
    let on = |data: &str| options(dir.path(), data).backup(BackupSettings::new(&backup));
    let first = open(on("first")).await;
    pair(&first, 1).await;
    first.backup_now().await.unwrap();
    // Thought lost, it is not: another server takes over from its backup.
    let second = open(on("second")).await;
    assert!(second.backup_report().restored);
    pair(&first, 100).await;
    pair(&second, 200).await;
    // Neither is refused, on its own disk nor in the backup they share.
    first.backup_now().await.unwrap();
    second.backup_now().await.unwrap();
    second.close().unwrap();
    first.close().unwrap();
    Database::restore(&backup, options(dir.path(), "after")).unwrap();
    let after = open(options(dir.path(), "after")).await;
    let (left, right) = sides(&after).await;
    assert_eq!(left, right);
    assert!(left.contains(&1));
    // An acknowledged commit is lost, without a word: this is what the
    // global Control Plane must make impossible before it has two servers.
    assert_eq!(left.len(), 2, "{left:?}");
}
