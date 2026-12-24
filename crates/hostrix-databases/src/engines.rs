//! What is particular to each engine: how it is started, whether it
//! answers, its password, its address and what it says of itself.
//!
//! Each runs in the image its publisher makes, and finds three folders
//! there: [`DATA`], [`CONF`], which it only reads, and [`ARCHIVE`]. A
//! password is only ever in a file of `CONF` or on the input of a command:
//! never among its arguments, which others see.

use std::collections::BTreeMap;

use hostrix_contracts::cloud::{DatabasePlan, DatabaseUse, Engine, SERVER_NAME};
use hostrix_contracts::prelude::*;

/// Where an engine finds its data.
pub const DATA: &str = "/hostrix/data";
/// Where it finds what HOSTRIX tells it.
pub const CONF: &str = "/hostrix/conf";
/// Where it finds what it is put back from.
pub const ARCHIVE: &str = "/hostrix/archive";

/// How an engine is started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    /// What its image is given.
    pub command: Vec<String>,
    /// Its variables: no secret.
    pub env: BTreeMap<String, String>,
    /// The files of [`CONF`], by name.
    pub files: BTreeMap<String, String>,
    /// The folder of the image that is the one `init` of [`CONF`]: what is
    /// done there once, at the first start.
    pub init: Option<&'static str>,
}

/// A command to run beside an engine, in its container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    /// The command.
    pub command: Vec<String>,
    /// What it reads.
    pub input: String,
}

fn words(all: &[&str]) -> Vec<String> {
    all.iter().map(ToString::to_string).collect()
}

fn order(command: &[&str], input: impl Into<String>) -> Order {
    Order {
        command: words(command),
        input: input.into(),
    }
}

/// The user of a database, and what it opens: its name, as every engine
/// takes it.
pub fn account(name: &str) -> String {
    let name = name.replace('-', "_");
    let kept = [
        "postgres", "public", "root", "mysql", "mariadb", "sys", "test", "admin", "default",
    ];
    if kept.contains(&name.as_str())
        || name.starts_with("pg_")
        || name.starts_with(|c: char| c.is_ascii_digit())
    {
        format!("db_{name}")
    } else {
        name
    }
}

/// The address of a database for a program, `host` being the server.
pub fn address(engine: Engine, name: &str, password: &str, host: &str, port: u16) -> String {
    let account = account(name);
    match engine {
        Engine::Postgresql => format!("postgresql://{account}:{password}@{host}:{port}/{account}"),
        Engine::Mariadb | Engine::Mysql => {
            format!("mysql://{account}:{password}@{host}:{port}/{account}")
        }
        Engine::Valkey | Engine::Redis => format!("redis://default:{password}@{host}:{port}/0"),
    }
}

/// [`address`], the server under the name each instance has it replaced by.
pub fn address_given(engine: Engine, name: &str, password: &str, port: u16) -> String {
    address(engine, name, password, SERVER_NAME, port)
}

/// The least a database is given: its memory and its disk, in MiB.
pub fn least(engine: Engine) -> (u64, u64) {
    match engine {
        Engine::Postgresql | Engine::Mariadb => (256, 1024),
        Engine::Mysql => (640, 1024),
        Engine::Valkey | Engine::Redis => (64, 256),
    }
}

/// How many programs may be connected, for this memory.
fn connections(memory_mib: u64) -> u64 {
    (memory_mib / 8).clamp(40, 500)
}

/// How `plan` is started, listening on `port`; `root`: the password of who
/// administers it, from inside only.
pub fn launch(plan: &DatabasePlan, port: u16, root: &str) -> Launch {
    let (account, password) = (account(&plan.name), plan.password.expose());
    let memory = plan.capacity.memory_mib;
    let mut launch = Launch::default();
    let env = |launch: &mut Launch, name: &str, value: String| {
        launch.env.insert(name.to_owned(), value);
    };
    let file = |launch: &mut Launch, name: &str, content: String| {
        launch.files.insert(name.to_owned(), content);
    };
    match plan.engine {
        Engine::Postgresql => {
            env(&mut launch, "PGDATA", format!("{DATA}/pg"));
            env(&mut launch, "PGPORT", port.to_string());
            env(&mut launch, "PGUSER", "postgres".into());
            env(
                &mut launch,
                "POSTGRES_PASSWORD_FILE",
                format!("{CONF}/root"),
            );
            let how =
                "--auth-host=scram-sha-256 --auth-local=trust --data-checksums --encoding=UTF8";
            env(&mut launch, "POSTGRES_INITDB_ARGS", how.into());
            file(&mut launch, "root", root.into());
            launch.init = Some("/docker-entrypoint-initdb.d");
            file(
                &mut launch,
                "init/account.sql",
                format!(
                    "CREATE ROLE \"{account}\" LOGIN PASSWORD '{password}';\n\
                     CREATE DATABASE \"{account}\" OWNER \"{account}\";\n\
                     REVOKE CONNECT ON DATABASE postgres FROM PUBLIC;\n\
                     REVOKE CONNECT ON DATABASE \"{account}\" FROM PUBLIC;\n"
                ),
            );
            launch.command = words(&["postgres"]);
            // A quarter of its memory, as its documentation says.
            let settings = [
                format!("port={port}"),
                "listen_addresses=*".into(),
                format!("max_connections={}", connections(memory)),
                format!("shared_buffers={}MB", (memory / 4).max(32)),
                format!("effective_cache_size={}MB", (memory / 2).max(64)),
                "wal_level=replica".into(),
                "archive_mode=on".into(),
                // Whole or not at all, and never over another.
                format!(
                    "archive_command=test -f {ARCHIVE}/logs/%f || \
                     (cp %p {ARCHIVE}/logs/%f.partial && mv {ARCHIVE}/logs/%f.partial {ARCHIVE}/logs/%f)"
                ),
                "archive_timeout=60s".into(),
            ];
            for setting in settings {
                launch.command.extend(["-c".to_owned(), setting]);
            }
        }
        Engine::Mariadb | Engine::Mysql => {
            let (of, program) = match plan.engine {
                Engine::Mariadb => ("MARIADB", "mariadbd"),
                _ => ("MYSQL", "mysqld"),
            };
            for (what, value) in [
                ("ROOT_PASSWORD_FILE", format!("{CONF}/root")),
                ("ROOT_HOST", "localhost".into()),
                ("DATABASE", account.clone()),
                ("USER", account.clone()),
                ("PASSWORD_FILE", format!("{CONF}/password")),
            ] {
                env(&mut launch, &format!("{of}_{what}"), value);
            }
            if plan.engine == Engine::Mariadb {
                // Its own tables follow a newer version; HOSTRIX made a
                // backup before.
                env(&mut launch, "MARIADB_AUTO_UPGRADE", "1".into());
                env(&mut launch, "MARIADB_DISABLE_UPGRADE_BACKUP", "1".into());
            }
            file(&mut launch, "root", root.into());
            file(&mut launch, "password", password.clone());
            file(
                &mut launch,
                "root.cnf",
                format!("[client]\nuser=root\npassword={root}\n"),
            );
            launch.command = words(&[program]);
            launch.command.extend([
                format!("--port={port}"),
                format!("--datadir={DATA}/db"),
                format!("--max-connections={}", connections(memory)),
                format!("--innodb-buffer-pool-size={}M", (memory / 4).max(32)),
                "--server-id=1".into(),
                "--log-bin=binlog".into(),
                "--binlog-format=ROW".into(),
                "--sync-binlog=1".into(),
                "--innodb-flush-log-at-trx-commit=1".into(),
                "--character-set-server=utf8mb4".into(),
                "--skip-name-resolve".into(),
            ]);
            if plan.engine == Engine::Mysql {
                launch.command.push("--mysqlx=OFF".into());
            }
        }
        Engine::Valkey | Engine::Redis => {
            // Beside its data, what a rewrite of its file takes.
            let most = memory * 3 / 4;
            file(
                &mut launch,
                "engine.conf",
                format!(
                    "bind * -::*\nport {port}\nrequirepass {password}\ndir {DATA}\n\
                     appendonly yes\nappendfsync everysec\naof-timestamp-enabled yes\nsave \"\"\n\
                     maxmemory {most}mb\nmaxmemory-policy noeviction\nmaxclients {}\n",
                    connections(memory) * 10
                ),
            );
            file(&mut launch, "password", password.clone());
            let program = match plan.engine {
                Engine::Valkey => "valkey-server",
                _ => "redis-server",
            };
            launch.command = words(&[program, &format!("{CONF}/engine.conf")]);
        }
    }
    launch
}

/// The program that speaks to Valkey or Redis, its password read from its
/// file.
fn speak(engine: Engine, port: u16, what: &str) -> String {
    let program = match engine {
        Engine::Valkey => "valkey-cli",
        _ => "redis-cli",
    };
    format!(
        "REDISCLI_AUTH=\"$(cat {CONF}/password)\"; export REDISCLI_AUTH; \
         VALKEYCLI_AUTH=\"$REDISCLI_AUTH\" exec {program} -p {port} {what}"
    )
}

/// The program that speaks to MariaDB or MySQL, as who administers it.
fn sql(engine: Engine) -> Vec<String> {
    let program = match engine {
        Engine::Mariadb => "mariadb",
        _ => "mysql",
    };
    let root = format!("--defaults-extra-file={CONF}/root.cnf");
    words(&[program, &root, "--batch", "--skip-column-names"])
}

/// What says that an engine answers: it ends well, and says this.
pub fn ready(engine: Engine, port: u16) -> (Order, &'static str) {
    match engine {
        // Over the network: at its first start it answers inside alone, not
        // yet as it will.
        Engine::Postgresql => (
            order(
                &["pg_isready", "-h", "127.0.0.1", "-p", &port.to_string()],
                "",
            ),
            "accepting connections",
        ),
        // At its first start it answers inside alone too, without a network.
        Engine::Mariadb | Engine::Mysql => (
            Order {
                command: sql(engine),
                input: "SELECT IF(@@skip_networking, 'not yet', 'it answers');\n".into(),
            },
            "it answers",
        ),
        Engine::Valkey | Engine::Redis => (
            order(&["sh", "-c", &speak(engine, port, "PING")], ""),
            "PONG",
        ),
    }
}

/// What replaces the password of who uses a database. The files of
/// [`CONF`] have the one before.
pub fn give_password(plan: &DatabasePlan, port: u16) -> Order {
    let (account, password) = (account(&plan.name), plan.password.expose());
    match plan.engine {
        Engine::Postgresql => order(
            &["psql", "-v", "ON_ERROR_STOP=1", "-q", "-d", "postgres"],
            format!("ALTER ROLE \"{account}\" PASSWORD '{password}';\n"),
        ),
        Engine::Mariadb | Engine::Mysql => Order {
            command: sql(plan.engine),
            input: format!("ALTER USER '{account}'@'%' IDENTIFIED BY '{password}';\n"),
        },
        Engine::Valkey | Engine::Redis => order(
            &["sh", "-c", &speak(plan.engine, port, "")],
            format!("CONFIG SET requirepass {password}\n"),
        ),
    }
}

/// What an engine is asked of itself: [`read_use`] reads the answer.
pub fn ask_use(engine: Engine, port: u16) -> Order {
    match engine {
        Engine::Postgresql => order(
            &[
                "psql",
                "-v",
                "ON_ERROR_STOP=1",
                "-Atq",
                "-F",
                "\t",
                "-d",
                "postgres",
            ],
            "SELECT (SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend' \
             AND pid <> pg_backend_pid()), current_setting('max_connections'), \
             (SELECT sum(xact_commit + xact_rollback) FROM pg_stat_database), \
             extract(epoch FROM now() - pg_postmaster_start_time())::bigint;\n",
        ),
        Engine::Mariadb | Engine::Mysql => Order {
            command: sql(engine),
            input: "SHOW GLOBAL STATUS WHERE Variable_name IN \
                    ('Threads_connected', 'Questions', 'Uptime');\n\
                    SHOW GLOBAL VARIABLES LIKE 'max_connections';\n"
                .into(),
        },
        Engine::Valkey | Engine::Redis => order(&["sh", "-c", &speak(engine, port, "INFO")], ""),
    }
}

/// Reads what [`ask_use`] was answered.
pub fn read_use(engine: Engine, said: &str, into: &mut DatabaseUse) {
    let number = |text: Option<&str>| text.and_then(|text| text.trim().parse::<u64>().ok());
    if engine == Engine::Postgresql {
        let mut parts = said.trim().split('\t');
        into.connections = number(parts.next());
        into.max_connections = number(parts.next());
        into.queries = number(parts.next());
        into.up_secs = number(parts.next());
        return;
    }
    let (by, names) = match engine {
        Engine::Mariadb | Engine::Mysql => (
            '\t',
            [
                "Threads_connected",
                "max_connections",
                "Questions",
                "Uptime",
            ],
        ),
        _ => (
            ':',
            [
                "connected_clients",
                "maxclients",
                "total_commands_processed",
                "uptime_in_seconds",
            ],
        ),
    };
    let known: BTreeMap<&str, &str> = said.lines().filter_map(|l| l.split_once(by)).collect();
    let of = |name: &str| number(known.get(name).copied());
    // The one that asks is not counted.
    into.connections = of(names[0]).map(|n| n.saturating_sub(1));
    into.max_connections = of(names[1]);
    into.queries = of(names[2]);
    into.up_secs = of(names[3]);
}

/// Makes a password: letters and digits only, which every address takes as
/// they are.
pub fn password() -> HostrixResult<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    Ok(hex(&bytes))
}

/// `bytes` in letters and digits.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use hostrix_contracts::cloud::{Capacity, ResourceId, ResourceKind};
    use hostrix_core::secret::Secret;

    use super::*;

    #[test]
    fn a_password_is_never_among_the_arguments() {
        for engine in Engine::ALL {
            let plan = DatabasePlan {
                id: ResourceId::new(ResourceKind::Database),
                name: "my-shop".into(),
                engine,
                version: "1".into(),
                capacity: Capacity {
                    memory_mib: 1024,
                    ..Capacity::default()
                },
                password: Secret::new("verysecret".into()),
            };
            let started = launch(&plan, 43_000, "rootsecret");
            let said = format!("{:?} {:?}", started.command, started.env);
            let (alive, _) = ready(engine, 43_000);
            let given = give_password(&plan, 43_000);
            let said = format!("{said} {:?} {:?}", alive.command, given.command);
            assert!(!said.contains("secret"), "{said}");
            assert!(given.input.contains("verysecret"));
            assert!(!said.contains("my-shop"), "{said}");
            let address = address_given(engine, "my-shop", "verysecret", 40_001);
            assert!(address.contains("verysecret@server.hostrix.internal:40001/"));
        }
        assert_eq!(account("postgres"), "db_postgres");
        assert_eq!(account("9lives"), "db_9lives");
    }

    #[test]
    fn what_each_engine_says_of_itself_is_read() {
        let read = |engine, said| {
            let mut used = DatabaseUse::default();
            read_use(engine, said, &mut used);
            (
                used.connections.unwrap(),
                used.max_connections.unwrap(),
                used.queries.unwrap(),
                used.up_secs.unwrap(),
            )
        };
        assert_eq!(
            read(Engine::Postgresql, "3\t128\t42\t60\n"),
            (3, 128, 42, 60)
        );
        let said = "Questions\t42\nThreads_connected\t4\nUptime\t60\nmax_connections\t128\n";
        assert_eq!(read(Engine::Mysql, said), (3, 128, 42, 60));
        let said = "# Server\r\nuptime_in_seconds:60\r\nconnected_clients:4\r\nmaxclients:128\r\n\
                    total_commands_processed:42\r\n";
        assert_eq!(read(Engine::Valkey, said), (3, 128, 42, 60));
    }
}
