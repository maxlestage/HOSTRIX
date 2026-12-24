//! What is particular to each engine: how it is started, whether it
//! answers, its password, its address and what it says of itself.
//!
//! Each runs in the image its publisher makes, and finds three folders
//! there: [`DATA`], [`CONF`], which it only reads, and [`ARCHIVE`]. A
//! password is only ever in a file of `CONF` or on the input of a command:
//! never among its arguments, which others see.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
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

/// How `plan` is started, listening on `port`, its logs going to the line
/// `line` of its archive; `root`: the password of who administers it, from
/// inside only.
pub fn launch(plan: &DatabasePlan, port: u16, root: &str, line: u32) -> Launch {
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
                    "archive_command=cd {ARCHIVE}/{line}/logs && \
                     case %f in *.backup) ;; *) test -f %f.gz || \
                     (gzip -1 < {DATA}/pg/%p > %f.partial && mv %f.partial %f.gz) ;; esac"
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
                // HOSTRIX keeps them longer, on its side.
                "--binlog-expire-logs-seconds=86400".into(),
                "--max-binlog-size=64M".into(),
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
                     auto-aof-rewrite-percentage 0\n\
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

/// Changes how a database is started for it to be put back: the logs of
/// the line `from` read up to `to`, no one but HOSTRIX being there.
pub fn restoring(engine: Engine, launch: &mut Launch, from: u32, to: Option<DateTime<Utc>>) {
    match engine {
        Engine::Postgresql => {
            // Reached by nobody until it is what it is to be, whatever its
            // size was.
            let mut settings = vec![
                "hot_standby=off".to_owned(),
                format!("restore_command=gzip -dc {ARCHIVE}/{from}/logs/%f.gz > %p"),
                "recovery_target_timeline=current".into(),
                "recovery_target_action=promote".into(),
            ];
            if let Some(to) = to {
                let to = to.format("%Y-%m-%d %H:%M:%S.999999+00");
                settings.push(format!("recovery_target_time={to}"));
            }
            for setting in settings {
                launch.command.extend(["-c".to_owned(), setting]);
            }
        }
        // Another number: it would leave out what it wrote itself.
        Engine::Mariadb => launch.command.extend(words(&[
            "--server-id=2",
            "--event-scheduler=OFF",
            "--skip-log-bin",
        ])),
        Engine::Mysql => launch.command.extend(words(&[
            "--server-id=2",
            "--event-scheduler=OFF",
            "--skip-log-bin",
            "--relay-log=relay",
            // 9 numbers its transactions, 8 does not: either is read.
            "--gtid-mode=OFF_PERMISSIVE",
            "--enforce-gtid-consistency=OFF",
            "--replica-parallel-workers=1",
            "--replica-checkpoint-period=1",
        ])),
        Engine::Valkey | Engine::Redis => {}
    }
}

/// What makes a whole copy of a database in the folder `into`, there and
/// empty.
pub fn base(engine: Engine, name: &str, port: u16, into: &str) -> Order {
    let account = account(name);
    match engine {
        // The log it writes now, before the copy begins: the first to keep.
        Engine::Postgresql => order(
            &[
                "sh",
                "-c",
                &format!(
                    "set -e; psql -Atqd postgres -c 'SELECT pg_walfile_name(pg_current_wal_lsn())'; \
                     exec pg_basebackup -D {into} -Ft -z -Xs -cfast"
                ),
            ],
            "",
        ),
        Engine::Mariadb | Engine::Mysql => {
            let dump = match engine {
                Engine::Mariadb => ("mariadb-dump", "--master-data=2"),
                _ => ("mysqldump", "--source-data=2 --set-gtid-purged=OFF"),
            };
            order(
                &[
                    "bash",
                    "-c",
                    &format!(
                        "set -o pipefail; {} --defaults-extra-file={CONF}/root.cnf {} \
                         --single-transaction --quick --no-tablespaces --routines --events \
                         --triggers --hex-blob --databases {account} | gzip > {into}/dump.gz",
                        dump.0, dump.1
                    ),
                ],
                "",
            )
        }
        Engine::Valkey | Engine::Redis => {
            order(&["sh", "-c", &speak(engine, port, "BGREWRITEAOF")], "")
        }
    }
}

/// Has an engine go on in another log, for the one before to change no
/// more. PostgreSQL says which that was. None: it goes on in the same.
pub fn next_log(engine: Engine) -> Option<Order> {
    match engine {
        Engine::Postgresql => {
            let sql = "SELECT pg_walfile_name(pg_switch_wal())";
            Some(order(&["psql", "-Atqd", "postgres", "-c", sql], ""))
        }
        Engine::Mariadb | Engine::Mysql => Some(Order {
            command: sql(engine),
            input: "FLUSH BINARY LOGS;\n".into(),
        }),
        Engine::Valkey | Engine::Redis => None,
    }
}

/// What writes all a database holds, and what is said of it, in the file
/// `file`, for a PostgreSQL of another series to read.
pub fn dump(name: &str, file: &str) -> Order {
    let account = account(name);
    let dump = format!(
        "set -o pipefail; pg_dump --create --clean --if-exists {account} | gzip -1 > {file}"
    );
    order(&["bash", "-c", &dump], "")
}

/// What reads it there.
pub fn load_dump(name: &str, file: &str) -> Order {
    let account = account(name);
    let load = format!(
        "set -e -o pipefail; gzip -dc {file} | psql -qXv ON_ERROR_STOP=1 -d postgres >/dev/null; \
         psql -qXd {account} -c ANALYZE"
    );
    order(&["bash", "-c", &load], "")
}

/// What loads the dump `file` in MariaDB or MySQL.
pub fn load(engine: Engine, file: &str) -> Order {
    let sql = sql(engine).join(" ");
    let load = format!("set -o pipefail; gzip -dc {file} | {sql} --binary-mode");
    order(&["bash", "-c", &load], "")
}

/// What makes MariaDB read `logs` again, the first one from `position`.
pub fn replay(logs: &[String], position: u64) -> Order {
    let (sql, logs) = (sql(Engine::Mariadb).join(" "), logs.join(" "));
    let replay = format!(
        "set -o pipefail; mariadb-binlog --start-position={position} {logs} | {sql} --binary-mode"
    );
    order(&["bash", "-c", &replay], "")
}

/// Asks MySQL to read its logs again, laid down as those of another one,
/// from `position` of the one numbered `first`.
pub fn relay(first: u64, position: u64) -> Order {
    Order {
        command: sql(Engine::Mysql),
        input: format!(
            "CHANGE REPLICATION SOURCE TO RELAY_LOG_FILE='relay.{first:06}', \
             RELAY_LOG_POS={position}, SOURCE_HOST='none';\nSTART REPLICA SQL_THREAD;\n"
        ),
    }
}

/// Asks MySQL how far it read them.
pub fn relayed() -> Order {
    Order {
        command: sql(Engine::Mysql),
        input: "SHOW REPLICA STATUS;\n\
                SELECT LAST_ERROR_MESSAGE FROM performance_schema.replication_applier_status_by_worker;\n"
            .into(),
    }
}

/// Reads what [`relayed`] was answered: the log and where in it; an error:
/// it stopped.
pub fn read_relayed(said: &str) -> HostrixResult<(u64, u64)> {
    let mut lines = said.lines();
    let parts: Vec<&str> = lines.next().unwrap_or_default().split('\t').collect();
    let part = |at: usize| parts.get(at).copied().unwrap_or_default();
    if part(11) == "No" {
        let why = lines.next().unwrap_or_default();
        return Err(HostrixError::Unavailable(format!(
            "its logs are not read again: {why}"
        )));
    }
    let file = part(7).strip_prefix("relay.").and_then(|n| n.parse().ok());
    let read = file.zip(part(8).parse().ok());
    read.ok_or_else(|| HostrixError::other("how far its logs are read is not said"))
}

/// What ends [`relay`].
pub fn relay_done() -> Order {
    Order {
        command: sql(Engine::Mysql),
        input: "STOP REPLICA;\nRESET REPLICA ALL;\n".into(),
    }
}

/// Whether Valkey or Redis is still writing its file anew: none, or why it
/// was not done.
pub fn rewriting(said: &str) -> HostrixResult<bool> {
    let known: BTreeMap<&str, &str> = said.lines().filter_map(|l| l.split_once(':')).collect();
    let of = |name: &str| known.get(name).map(|value| value.trim());
    let on = |name| of(name).is_some_and(|value| value != "0");
    if on("aof_rewrite_in_progress") || on("aof_rewrite_scheduled") {
        return Ok(true);
    }
    match of("aof_last_bgrewrite_status") {
        Some("ok") => Ok(false),
        _ => Err(HostrixError::Unavailable(
            "it could not write its file anew".into(),
        )),
    }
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
            // Not in its logs: put back, it has the password of then on.
            input: format!(
                "SET SESSION sql_log_bin = 0;\n\
                 ALTER USER '{account}'@'%' IDENTIFIED BY '{password}';\n"
            ),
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
            let mut started = launch(&plan, 43_000, "rootsecret", 1);
            restoring(engine, &mut started, 1, None);
            let said = format!("{:?} {:?}", started.command, started.env);
            let (alive, _) = ready(engine, 43_000);
            let given = give_password(&plan, 43_000);
            let said = format!("{said} {:?} {:?}", alive.command, given.command);
            let base = base(engine, "my-shop", 43_000, "/hostrix/archive/1/bases/x");
            let said = format!("{said} {:?} {:?}", base.command, load(engine, "x").command);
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
    fn how_far_it_is_is_read() {
        let row = |running: &str| {
            let mut row = vec!["x"; 40];
            (row[7], row[8], row[10], row[11]) = ("relay.000003", "656", "No", running);
            format!("{}\n\nwhy\n", row.join("\t"))
        };
        assert_eq!(read_relayed(&row("Yes")).unwrap(), (3, 656));
        assert!(read_relayed(&row("No")).is_err());
        assert!(read_relayed("").is_err());
        let info = |now, last| {
            rewriting(&format!(
                "aof_rewrite_in_progress:{now}\r\naof_rewrite_scheduled:0\r\n\
                 aof_last_bgrewrite_status:{last}\r\n"
            ))
        };
        assert!(info(1, "ok").unwrap());
        assert!(!info(0, "ok").unwrap());
        assert!(info(0, "err").is_err());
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
