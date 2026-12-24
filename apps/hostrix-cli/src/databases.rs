//! `hostrix databases`: the databases of the applications.

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    DatabaseEngine, DatabaseSize, DatabaseUsage, ManagedDatabase, NewDatabase,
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
    /// Removes a database and its data.
    Remove {
        /// The database.
        name: String,
        /// Its name again: nothing is removed without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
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

fn shown(one: &ManagedDatabase, usage: Option<&DatabaseUsage>) -> String {
    let mut text = databases(std::slice::from_ref(one));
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
