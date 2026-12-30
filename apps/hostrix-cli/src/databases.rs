//! `hostrix databases`: the databases of the applications.

use chrono::{DateTime, NaiveDateTime, Utc};
use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    DatabaseBackups, DatabaseEngine, DatabaseExport, DatabaseSize, DatabaseUsage, ManagedDatabase,
    NewDatabase,
};

use crate::machines::organization;
use crate::{Done, Failure, Out, or_dash, table};

/// The databases of an organisation.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Databases {
    /// The organisation; not needed when you are in one only.
    #[arg(long, value_name = "ORGANISATION", global = true)]
    org: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// What there is, and at which versions.
    Engines,
    /// Makes a database.
    Create {
        /// Its name.
        name: String,
        /// `postgresql`, `mariadb`, `mysql`, `valkey` or `redis`, and its
        /// version if you want one: `postgresql:17`.
        engine: String,
        /// Its processor, in thousandths of one.
        #[arg(long, value_name = "MILLIS", default_value_t = 1000)]
        cpu: u64,
        /// Its memory, in MiB.
        #[arg(long, value_name = "MIB", default_value_t = 768)]
        memory: u64,
        /// The disk it is to take at most, in MiB.
        #[arg(long, value_name = "MIB", default_value_t = 5120)]
        disk: u64,
        /// An application to give it to at once.
        #[arg(long, value_name = "APP")]
        app: Option<String>,
    },
    /// One of them: how it is, who has it, what it takes.
    Show {
        /// Its name.
        name: String,
    },
    /// Gives a database to an application, which reads its address in a
    /// secret from its next deployment on.
    Give {
        /// The database.
        name: String,
        /// The application.
        app: String,
        /// The secret; `DATABASE_URL`, or `REDIS_URL`, unless said.
        #[arg(long)]
        secret: Option<String>,
    },
    /// Takes a database back from an application.
    TakeBack {
        /// The database.
        name: String,
        /// The application.
        app: String,
    },
    /// The address of a database with its password, from the server itself.
    Address {
        /// The database.
        name: String,
    },
    /// Gives a database another password; the applications have it, and
    /// start again with it.
    NewPassword {
        /// The database.
        name: String,
    },
    /// Gives it another size: it starts again with it.
    Resize {
        /// The database.
        name: String,
        /// Its processor, in thousandths of one.
        #[arg(long, value_name = "MILLIS")]
        cpu: Option<u64>,
        /// Its memory, in MiB.
        #[arg(long, value_name = "MIB")]
        memory: Option<u64>,
        /// The disk it is to take at most, in MiB.
        #[arg(long, value_name = "MIB")]
        disk: Option<u64>,
    },
    /// Starts one that is stopped.
    Start {
        /// The database.
        name: String,
    },
    /// Stops it; its data is kept.
    Stop {
        /// The database.
        name: String,
    },
    /// Stops it then starts it.
    Restart {
        /// The database.
        name: String,
    },
    /// Tries one that failed again.
    Retry {
        /// The database.
        name: String,
    },
    /// When a database can go back to, and its whole copies.
    Backups {
        /// The database.
        name: String,
    },
    /// Copies it whole now, besides each day.
    Backup {
        /// The database.
        name: String,
    },
    /// Puts it back as it was at the end of a second. What it holds now can
    /// be gone back to as well.
    Restore {
        /// The database.
        name: String,
        /// When: `2026-12-24T03:15:00Z`, or `2026-12-24 03:15` (UTC); without
        /// it, as it was last kept.
        #[arg(long, value_name = "DATE", value_parser = instant)]
        at: Option<DateTime<Utc>>,
        /// Its name again: nothing is replaced without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
    /// Takes away all it holds, in one file that any server of its engine
    /// reads: compressed SQL, or a dump of Valkey and Redis.
    Export {
        /// Its name.
        name: String,
        /// The file to write; `NAME.sql.gz`, or `NAME.rdb`, here.
        #[arg(long, value_name = "FILE")]
        to: Option<std::path::PathBuf>,
    },
    /// Has it, empty, take what another one holds, hosted elsewhere: its
    /// address is asked, or read from the input.
    Import {
        /// The database.
        name: String,
    },
    /// Gives it a later version, a whole copy made first.
    Update {
        /// The database.
        name: String,
        /// The version, or its series; without it, the newest of its own
        /// series.
        version: Option<String>,
    },
    /// Has a copy follow it on other servers, to take its place when it is
    /// lost.
    Standbys {
        /// The database.
        name: String,
        /// On how many other servers: 0, 1 or 2.
        count: u32,
    },
    /// Has the copy of another server take its place, nothing lost.
    Switch {
        /// The database.
        name: String,
        /// The server; without it, the one whose copy is the least behind.
        server: Option<String>,
    },
    /// Removes a database and its data.
    Remove {
        /// The database.
        name: String,
        /// Its name again: nothing is removed without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
}

/// Reads a date, in UTC unless it says otherwise.
fn instant(text: &str) -> Result<DateTime<Utc>, String> {
    let text = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Ok(at.to_utc());
    }
    ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|form| NaiveDateTime::parse_from_str(text, form).ok())
        .map(|at| at.and_utc())
        .ok_or_else(|| "a date like 2026-12-24T03:15:00Z, or \"2026-12-24 03:15\"".to_owned())
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Databases) -> Done {
    if let Some(Action::Engines) = asked.action {
        return out.show(&hostrix.database_engines().await?, |all| engines(all));
    }
    let org = organization(hostrix, asked.org).await?;
    let now = match asked.action {
        None | Some(Action::Engines) => {
            return out.show(&hostrix.databases(&org).await?, |all| databases(all));
        }
        Some(Action::Show { name }) => {
            let one = hostrix.database(&org, &name).await?;
            let used = match one.host {
                Some(_) => Some(hostrix.database_usage(&org, &name).await?),
                None => None,
            };
            let all = serde_json::json!({ "database": one, "usage": used });
            return out.show(&all, |_| shown(&one, used.as_ref()));
        }
        Some(Action::Address { name }) => {
            let address = hostrix.database_address(&org, &name).await?;
            return out.show(&address, |it| format!("{}\n", it.address));
        }
        Some(Action::Backups { name }) => {
            let kept = hostrix.database_backups(&org, &name).await?;
            return out.show(&kept, backups);
        }
        Some(Action::Create {
            name,
            engine,
            cpu,
            memory,
            disk,
            app,
        }) => {
            let (engine, version) = match engine.split_once(':') {
                Some((engine, version)) => (engine.to_owned(), Some(version.to_owned())),
                None => (engine, None),
            };
            let new = NewDatabase {
                name,
                engine,
                engine_version: version,
                size: DatabaseSize {
                    cpu_millis: cpu,
                    memory_mib: memory,
                    disk_mib: disk,
                },
            };
            let made = hostrix.create_database(&org, &new).await?;
            match app {
                Some(app) => hostrix.give_database(&org, &made.name, &app, None).await?,
                None => made,
            }
        }
        Some(Action::Give { name, app, secret }) => {
            hostrix
                .give_database(&org, &name, &app, secret.as_deref())
                .await?
        }
        Some(Action::TakeBack { name, app }) => {
            hostrix.take_database_back(&org, &name, &app).await?
        }
        Some(Action::Resize {
            name,
            cpu,
            memory,
            disk,
        }) => {
            let now = hostrix.database(&org, &name).await?;
            let size = DatabaseSize {
                cpu_millis: cpu.unwrap_or(now.capacity.cpu_millis),
                memory_mib: memory.unwrap_or(now.capacity.memory_mib),
                disk_mib: disk.unwrap_or(now.capacity.disk_mib),
            };
            let version = Some(now.version);
            hostrix.resize_database(&org, &name, size, version).await?
        }
        Some(Action::NewPassword { name }) => hostrix.ask_database(&org, &name, "password").await?,
        Some(Action::Start { name }) => hostrix.ask_database(&org, &name, "start").await?,
        Some(Action::Stop { name }) => hostrix.ask_database(&org, &name, "stop").await?,
        Some(Action::Restart { name }) => hostrix.ask_database(&org, &name, "restart").await?,
        Some(Action::Retry { name }) => hostrix.ask_database(&org, &name, "retry").await?,
        Some(Action::Backup { name }) => hostrix.ask_database(&org, &name, "backups").await?,
        Some(Action::Restore { name, at, confirm }) => {
            if name != confirm {
                return Err(Failure::usage(format!(
                    "nothing is replaced: say --confirm {name}"
                )));
            }
            hostrix.restore_database(&org, &name, at).await?
        }
        Some(Action::Export { name, to }) => {
            return export(hostrix, out, &org, &name, to).await;
        }
        Some(Action::Import { name }) => {
            let asked = "Address (postgresql://user:password@host:5432/name)";
            let from = crate::ask(asked, true)?;
            hostrix.import_database(&org, &name, &from).await?
        }
        Some(Action::Update { name, version }) => {
            let version = version.as_deref();
            hostrix.update_database(&org, &name, version).await?
        }
        Some(Action::Standbys { name, count }) => {
            hostrix.set_database_standbys(&org, &name, count).await?
        }
        Some(Action::Switch { name, server }) => {
            let server = server.as_deref();
            hostrix.switch_database(&org, &name, server).await?
        }
        Some(Action::Remove { name, confirm }) => {
            if name != confirm {
                return Err(Failure::usage(format!(
                    "nothing is removed: say --confirm {name}"
                )));
            }
            let gone = hostrix.remove_database(&org, &name).await?;
            return out.show(&gone, |it| {
                format!("{} goes away with its data.\n", it.name)
            });
        }
    };
    out.show(&now, |one| {
        databases(std::slice::from_ref(one)) + "Asked: `hostrix databases` says how far it is.\n"
    })
}

fn state(one: &ManagedDatabase) -> &str {
    match (one.state.as_str(), one.ready) {
        ("active", true) => "answers",
        ("active", false) if one.power == "off" => "stopped",
        ("active" | "pending", _) => "on its way",
        ("deleting", _) => "goes away",
        (other, _) => other,
    }
}

fn given(one: &ManagedDatabase) -> String {
    let name = |app: &hostrix_sdk::models::DatabaseGiven| {
        let name = app.name.as_deref().unwrap_or(&app.app);
        format!("{name} ({})", app.secret)
    };
    let all: Vec<String> = one.apps.iter().map(name).collect();
    if all.is_empty() {
        return "-".into();
    }
    all.join(", ")
}

fn databases(all: &[ManagedDatabase]) -> String {
    if all.is_empty() {
        return "No database: `hostrix databases create` makes one.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|one| {
            vec![
                one.name.clone(),
                state(one).to_owned(),
                format!("{} {}", one.engine, one.engine_version),
                one.capacity.memory_mib.to_string(),
                one.capacity.disk_mib.to_string(),
                given(one),
                or_dash(one.note.as_deref()),
            ]
        })
        .collect();
    table(
        &["NAME", "STATE", "ENGINE", "MIB", "DISK", "GIVEN TO", "NOTE"],
        &rows,
    )
}

fn when(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Has it written, waits for it, then takes it.
async fn export(
    hostrix: &Client,
    out: &Out,
    org: &str,
    name: &str,
    to: Option<std::path::PathBuf>,
) -> Done {
    use std::io::Write as _;
    if let Some(to) = to.as_ref().filter(|to| to.exists()) {
        let there = format!("{} is there already: nothing is replaced", to.display());
        return Err(Failure::usage(there));
    }
    let mut now = hostrix.export_database(org, name).await?;
    loop {
        match now.exported {
            Some(it) if it.bytes.is_some() => break,
            Some(DatabaseExport {
                error: Some(why), ..
            }) => return Err(Failure::usage(format!("{name}: {why}"))),
            _ => {}
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        now = hostrix.database(org, name).await?;
    }
    let file = hostrix.take_database_export(org, name).await?;
    // Its name comes from the server: never a path.
    let own = file.name.replace(['/', '\\'], "-");
    let to = to.unwrap_or_else(|| own.into());
    let cannot = |e: std::io::Error| Failure::usage(format!("{}: {e}", to.display()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut written = options.open(&to).map_err(cannot)?;
    let took = hostrix.download(&file, |part| written.write_all(part));
    let took = match took.await {
        Ok(size) => written.sync_all().map(|()| size).map_err(cannot),
        Err(error) => Err(error.into()),
    };
    let size = match took {
        Ok(size) => size,
        Err(error) => {
            // Half of it would be taken for all of it.
            let _ = std::fs::remove_file(&to);
            return Err(error);
        }
    };
    let done = serde_json::json!({ "file": to, "bytes": size });
    out.show(&done, |_| {
        format!(
            "{name}: all it holds is in {} ({size} bytes)\n",
            to.display()
        )
    })
}

fn backups(kept: &DatabaseBackups) -> String {
    if kept.spans.is_empty() {
        return "Nothing yet: the first copy is to come.\n".into();
    }
    let mut text = "It can go back to any second (UTC):\n".to_owned();
    for span in &kept.spans {
        let to = span.to.map_or_else(|| "now".to_owned(), when);
        text.push_str(&format!("  from {} to {to}\n", when(span.from)));
    }
    let rows: Vec<Vec<String>> = kept
        .bases
        .iter()
        .map(|base| {
            let kib = base.bytes.div_ceil(1024).to_string();
            vec![when(base.at), base.version.clone(), kib]
        })
        .collect();
    text.push_str(&table(&["WHOLE COPY OF", "VERSION", "KIB"], &rows));
    text.push_str(&format!("All of it takes {} MiB.\n", kept.bytes >> 20));
    text
}

fn shown(one: &ManagedDatabase, usage: Option<&DatabaseUsage>) -> String {
    let mut text = databases(std::slice::from_ref(one));
    if let Some(why) = &one.unsaved {
        text.push_str(&format!("NOT BACKED UP: {why}\n"));
    }
    if let Some(back) = &one.restored {
        let to = back.to.map_or_else(|| "it was last kept".to_owned(), when);
        text.push_str(&match &back.error {
            None => format!("Put back on {}, as on: {to}\n", when(back.at)),
            Some(why) => format!("NOT PUT BACK on {}: {why}\n", when(back.at)),
        });
    }
    if let Some(from) = &one.importing {
        text.push_str(&format!("What {from} holds is arriving\n"));
    }
    if let Some(done) = &one.imported {
        let (from, at) = (&done.from, when(done.at));
        text.push_str(&match &done.error {
            None => format!("Has what {from} held on {at}: {} table(s)\n", done.tables),
            Some(why) => format!("NOTHING ARRIVED from {from} on {at}: {why}\n"),
        });
        if !done.left_out.is_empty() {
            text.push_str(&format!(
                "Extensions not here: {}\n",
                done.left_out.join(", ")
            ));
        }
    }
    if let Some(new) = &one.updated {
        let (from, to) = (&new.from, &new.to);
        text.push_str(&match &new.error {
            None => format!("Went from {from} to {to} on {}\n", when(new.at)),
            Some(why) => format!("DID NOT GO to {to} on {}: {why}\n", when(new.at)),
        });
    }
    for copy in &one.following {
        text.push_str(&format!("Followed on {}: ", copy.server));
        text.push_str(&match (copy.whole, copy.behind_secs) {
            (true, Some(secs)) => format!("{secs} s behind"),
            (true, None) => "CUT, it has what it had".to_owned(),
            (false, _) => "being copied".to_owned(),
        });
        if let Some(why) = &copy.note {
            text.push_str(&format!(" ({why})"));
        }
        text.push('\n');
    }
    if let Some(it) = &one.switched {
        let (from, at) = (&it.from, when(it.at));
        text.push_str(&match (&it.to, &it.error) {
            (Some(to), _) if it.asked => format!("Went from {from} to {to} on {at}\n"),
            (Some(to), _) => format!("Lost on {from} on {at}: its copy of {to} took its place\n"),
            (None, why) => {
                let why = why.as_deref().unwrap_or_default();
                format!("STAYED on {from} on {at}: {why}\n")
            }
        });
    }
    if !one.newer.is_empty() {
        text.push_str(&format!("Later versions: {}\n", one.newer.join(", ")));
    }
    let Some(now) = usage.map(|usage| &usage.now) else {
        return text;
    };
    let count = |much: Option<u64>| much.map_or_else(|| "-".to_owned(), |much| much.to_string());
    text.push_str(&format!(
        "Processor: {:.0} % of one\nMemory: {} of {} MiB\nDisk: {} of {} MiB\n\
         Connections: {} of {}\nAsked of it since it started: {}\n",
        now.cpu_percent,
        now.memory_bytes >> 20,
        one.capacity.memory_mib,
        now.disk_bytes >> 20,
        one.capacity.disk_mib,
        count(now.connections),
        count(now.max_connections),
        count(now.queries),
    ));
    text
}

fn engines(all: &[DatabaseEngine]) -> String {
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|one| {
            let versions: Vec<&str> = one.series.iter().map(|s| s.newest.as_str()).collect();
            vec![
                one.engine.clone(),
                versions.join(", "),
                one.secret.clone(),
                one.min_memory_mib.to_string(),
                one.min_disk_mib.to_string(),
            ]
        })
        .collect();
    table(
        &["ENGINE", "VERSIONS", "SECRET", "MIB, LEAST", "DISK, LEAST"],
        &rows,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn each_database_says_how_it_is_and_who_has_it() {
        let one = |name: &str, state: &str, power: &str, ready: bool| {
            let json = serde_json::json!({
                "id": "dbs_1", "name": name, "engine": "postgresql", "engine_version": "18.7",
                "running_version": null, "state": state, "version": 1, "power": power,
                "capacity": { "cpu_millis": 1000, "memory_mib": 768, "disk_mib": 5120, "gpus": 0 },
                "ready": ready, "host": "local-a", "port": 40001,
                "note": (state == "failed").then_some("its data is lost"),
                "apps": [{ "app": "app_1", "name": "shop", "secret": "DATABASE_URL", "given": true }],
            });
            serde_json::from_value::<ManagedDatabase>(json).unwrap()
        };
        let web = one("web", "active", "on", true);
        let text = databases(&[
            web.clone(),
            one("old", "active", "off", false),
            one("new", "pending", "on", false),
            one("bad", "failed", "on", false),
        ]);
        let line = |name: &str| text.lines().find(|l| l.starts_with(name)).unwrap();
        assert!(line("web").contains("answers"), "{text}");
        assert!(line("web").contains("shop (DATABASE_URL)"), "{text}");
        assert!(line("old").contains("stopped"), "{text}");
        assert!(line("new").contains("on its way"), "{text}");
        assert!(line("bad").contains("its data is lost"), "{text}");
        assert!(databases(&[]).contains("create"));
        let mut lost = one("lost", "active", "on", true);
        lost.unsaved = Some("no room".into());
        lost.newer = vec!["19.0".into()];
        assert!(shown(&lost, None).contains("Later versions: 19.0"));
        lost.following = vec![hostrix_sdk::models::DatabaseFollowing {
            server: "node-1".into(),
            whole: true,
            behind_secs: Some(2),
            at: None,
            note: None,
        }];
        assert!(shown(&lost, None).contains("Followed on node-1: 2 s behind"));
        assert!(shown(&lost, None).contains("NOT BACKED UP: no room"));
        let at = instant("2026-12-24 03:15").unwrap();
        assert_eq!(instant("2026-12-24T04:15:00+01:00").unwrap(), at);
        assert!(instant("yesterday").is_err());
        let kept = serde_json::json!({
            "spans": [{ "from": "2026-12-23T00:00:00Z", "to": null }],
            "bases": [{ "at": "2026-12-23T00:00:00Z", "version": "18.7", "bytes": 4096 }],
            "bytes": 4096,
        });
        let text = backups(&serde_json::from_value(kept).unwrap());
        assert!(text.contains("from 2026-12-23 00:00:00 to now"), "{text}");
        let used = serde_json::json!({
            "now": {
                "cpu_percent": 3.0, "memory_bytes": 104857600, "disk_bytes": 52428800,
                "connections": 4, "max_connections": 96, "queries": null, "up_secs": 9,
                "at": "2026-12-24T00:00:00Z",
            },
            "history": [],
        });
        let used = serde_json::from_value(used).unwrap();
        let text = shown(&web, Some(&used));
        assert!(text.contains("Connections: 4 of 96"), "{text}");
        assert!(text.contains("Memory: 100 of 768 MiB"), "{text}");
    }
}
