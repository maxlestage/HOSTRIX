//! What is particular to each engine: how it is started, whether it
//! answers, its password, its address and what it says of itself.
//!
//! Each runs in the image its publisher makes, and finds three folders
//! there: [`DATA`], [`CONF`], which it only reads, and [`ARCHIVE`]. A
//! password is only ever in a file of `CONF` or on the input of a command:
//! never among its arguments, which others see.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::{DatabaseFollows, DatabasePlan, DatabaseUse, Engine, SERVER_NAME};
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

/// The account of those that follow a database, with its password.
const FOLLOWER: &str = "hostrix_follow";
/// Says that PostgreSQL has all of the one it follows, beside its data.
pub const WHOLE: &str = "whole";

/// What lets others follow a database; none: nothing is needed.
pub fn lead(plan: &DatabasePlan) -> Option<Order> {
    let password = passes(plan);
    match plan.engine {
        Engine::Postgresql => Some(order(
            &[
                "bash",
                "-c",
                &format!(
                    "set -e; hba={DATA}/pg/pg_hba.conf; grep -q {FOLLOWER} $hba || \
                     echo 'host replication {FOLLOWER} all scram-sha-256' >> $hba; \
                     exec psql -Atqv ON_ERROR_STOP=1 -d postgres"
                ),
            ],
            format!(
                "DO $$ BEGIN CREATE ROLE {FOLLOWER} REPLICATION LOGIN; \
                 EXCEPTION WHEN duplicate_object THEN NULL; END $$;\n\
                 ALTER ROLE {FOLLOWER} PASSWORD '{password}';\n\
                 SELECT pg_reload_conf();\n"
            ),
        )),
        Engine::Mariadb | Engine::Mysql => {
            let may = match plan.engine {
                Engine::Mariadb => "BINLOG MONITOR",
                _ => "REPLICATION CLIENT, SHOW_ROUTINE, BACKUP_ADMIN",
            };
            Some(Order {
                command: sql(plan.engine),
                // Each server has its own accounts.
                input: format!(
                    "SET SESSION sql_log_bin = 0;\n\
                     CREATE USER IF NOT EXISTS {FOLLOWER}@'%' IDENTIFIED BY '{password}';\n\
                     ALTER USER {FOLLOWER}@'%' IDENTIFIED BY '{password}';\n\
                     GRANT REPLICATION SLAVE, {may}, RELOAD, PROCESS, SELECT, LOCK TABLES, \
                     SHOW VIEW, EVENT, TRIGGER, EXECUTE ON *.* TO {FOLLOWER}@'%';\n"
                ),
            })
        }
        Engine::Valkey | Engine::Redis => None,
    }
}

/// Changes how a database is started for it to follow the one at `to`.
pub fn following(plan: &DatabasePlan, launch: &mut Launch, to: SocketAddr, nth: u32) {
    let (host, port, password) = (to.ip(), to.port(), passes(plan));
    let mut file = |name: &str, content: String| {
        launch.files.insert(name.to_owned(), content);
    };
    match plan.engine {
        Engine::Postgresql => {
            file("pgpass", format!("*:*:*:{FOLLOWER}:{password}\n"));
            let pass = format!("{CONF}/pgpass");
            let copy = format!(
                "set -e; if [ ! -f {DATA}/{WHOLE} ]; then rm -rf {DATA}/pg; \
                 pg_basebackup -h {host} -p {port} -U {FOLLOWER} -D {DATA}/pg -Xs -cfast; \
                 touch {DATA}/pg/standby.signal {DATA}/{WHOLE}; fi; exec \"$@\""
            );
            let mut command = words(&["bash", "-c", &copy, "follow"]);
            command.append(&mut launch.command);
            let from = format!(
                "primary_conninfo=host={host} port={port} user={FOLLOWER} passfile={pass} \
                 connect_timeout=10"
            );
            command.extend(["-c".to_owned(), from]);
            launch.command = command;
            launch.env.insert("PGPASSFILE".to_owned(), pass);
        }
        Engine::Mariadb | Engine::Mysql => {
            file(
                "follow.cnf",
                format!(
                    "[client]\nhost={host}\nport={port}\nuser={FOLLOWER}\npassword={password}\n"
                ),
            );
            launch.command.extend([
                format!("--server-id={}", nth + 1),
                "--read-only=ON".into(),
                "--event-scheduler=OFF".into(),
                "--relay-log=relay".into(),
            ]);
        }
        Engine::Valkey | Engine::Redis => {
            if let Some(conf) = launch.files.get_mut("engine.conf") {
                conf.push_str(&format!(
                    "replicaof {host} {port}\nmasterauth {password}\nreplica-read-only yes\n"
                ));
            }
        }
    }
}

/// The password of the one that follows: MySQL has one of 32 at most.
fn passes(plan: &DatabasePlan) -> &str {
    let password = plan.password.expose();
    match plan.engine {
        Engine::Mysql => password.get(..32).unwrap_or(password),
        _ => password,
    }
}

/// How each says it: its commands, then its columns.
fn replica(engine: Engine) -> (&'static str, &'static str, &'static str) {
    match engine {
        Engine::Mariadb => ("SLAVE", "MASTER", "Master"),
        _ => ("REPLICA", "SOURCE", "Source"),
    }
}

/// A script that writes all of a MariaDB or a MySQL, and where its log then
/// is (`mark`: 1 as an order, 2 as a remark), read as `conf` says.
///
/// Without more, a table made meanwhile is in the copy and in the log after
/// it: read again, that log fails. So nothing is made, changed or removed
/// until the copy ends; rows still are, and what waits a minute in vain for
/// that lets the copy fail, made again later.
fn whole(engine: Engine, name: &str, conf: &str, mark: u8) -> String {
    let account = account(name);
    let (program, still, dump) = match engine {
        Engine::Mariadb => (
            "mariadb",
            "BACKUP STAGE START; BACKUP STAGE BLOCK_DDL;",
            format!("mariadb-dump --defaults-extra-file={CONF}/{conf} --master-data={mark}"),
        ),
        // The program that copies takes the first of these too: not held
        // before, it would wait for who waits for the second.
        _ => (
            "mysql",
            "FLUSH TABLES WITH READ LOCK; LOCK INSTANCE FOR BACKUP;",
            format!(
                "mysqldump --defaults-extra-file={CONF}/{conf} --source-data={mark} \
                 --set-gtid-purged=OFF"
            ),
        ),
    };
    format!(
        "set -e -o pipefail\n\
         coproc HELD {{ exec {program} --defaults-extra-file={CONF}/{conf} --batch \
         --skip-column-names --unbuffered; }}\n\
         held=$HELD_PID; exec {{to}}>&${{HELD[1]}} {{from}}<&${{HELD[0]}}\n\
         echo \"SET SESSION lock_wait_timeout = 60, wait_timeout = 604800; {still} SELECT 'held';\" >&$to\n\
         read -r said <&$from; [ \"$said\" = held ]\n\
         {dump} --single-transaction --quick --no-tablespaces --routines --events \
         --triggers --hex-blob --databases {account} | {{\n\
         while IFS= read -r line; do printf '%s\\n' \"$line\"\n\
         case $line in *_LOG_POS=*) break;; esac; done\n\
         echo 'UNLOCK TABLES;' >&$to; exec cat; }}\n\
         echo \"SELECT 'still';\" >&$to; read -r said <&$from; [ \"$said\" = still ]\n\
         kill $held\n"
    )
}

/// What has MariaDB or MySQL, which runs, take all of the one it follows,
/// then follow it, in order; `whole`: it has it already, and is told its
/// password alone.
pub fn follow(plan: &DatabasePlan, to: SocketAddr, whole: bool) -> Vec<Order> {
    let engine = plan.engine;
    if !matches!(engine, Engine::Mariadb | Engine::Mysql) {
        return Vec::new();
    }
    let (replica, source, _) = replica(engine);
    let (host, port, password) = (to.ip(), to.port(), passes(plan));
    let (change, key) = match engine {
        Engine::Mariadb => ("MASTER", ""),
        _ => ("REPLICATION SOURCE", ", GET_SOURCE_PUBLIC_KEY=1"),
    };
    let say = |input: String| Order {
        command: sql(engine),
        input,
    };
    let start = say(format!("START {replica};\n"));
    if whole {
        let told = format!("STOP {replica};\nCHANGE {change} TO {source}_PASSWORD='{password}';\n");
        return vec![say(told), start];
    }
    let sql = sql(engine).join(" ");
    let whole = self::whole(engine, &plan.name, "follow.cnf", 1);
    vec![
        say(format!(
            "STOP {replica};\nRESET {replica} ALL;\nCHANGE {change} TO {source}_HOST='{host}', \
             {source}_PORT={port}, {source}_USER='{FOLLOWER}', {source}_PASSWORD='{password}', \
             {source}_CONNECT_RETRY=5{key};\n"
        )),
        order(
            &[
                "bash",
                "-c",
                &format!(
                    "set -o pipefail; (echo 'SET SESSION sql_log_bin = 0;'\n{whole}) \
                     | {sql} --binary-mode"
                ),
            ],
            "",
        ),
        start,
    ]
}

/// Asks one that follows another how far it is.
pub fn ask_follows(engine: Engine, port: u16) -> Order {
    match engine {
        Engine::Postgresql => order(
            &["psql", "-Atqd", "postgres"],
            "SELECT CASE WHEN NOT EXISTS (SELECT FROM pg_stat_wal_receiver \
             WHERE status = 'streaming') THEN 'cut' \
             WHEN pg_last_wal_receive_lsn() <= pg_last_wal_replay_lsn() THEN '0' \
             ELSE greatest(0, extract(epoch FROM now() - pg_last_xact_replay_timestamp()) \
             ::bigint)::text END;\n",
        ),
        Engine::Mariadb | Engine::Mysql => {
            let mut command = sql(engine);
            command.extend(words(&["--vertical", "--column-names"]));
            Order {
                command,
                input: format!("SHOW {} STATUS;\n", replica(engine).0),
            }
        }
        Engine::Valkey | Engine::Redis => {
            order(&["sh", "-c", &speak(engine, port, "INFO replication")], "")
        }
    }
}

/// Where a log is, and what is in it, as one number.
fn position(file: &str, at: &str) -> Option<u64> {
    let (_, number) = file.rsplit_once('.')?;
    let number: u64 = number.parse().ok()?;
    Some((number << 40) + at.parse::<u64>().ok()?)
}

/// Reads what [`ask_follows`] was answered: what it is, and whether it
/// wrote all it was sent. An error: it cannot go on from where it is.
pub fn read_follows(engine: Engine, said: &str) -> HostrixResult<(DatabaseFollows, bool)> {
    let known: BTreeMap<&str, &str> = said
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim(), value.trim()))
        .collect();
    let of = |name: &str| known.get(name).copied().unwrap_or_default();
    let mut now = DatabaseFollows::default();
    match engine {
        Engine::Postgresql => {
            now.behind_secs = said.trim().parse().ok();
            Ok((now, now.behind_secs == Some(0)))
        }
        Engine::Mariadb | Engine::Mysql => {
            let source = replica(engine).2;
            let of = |name: &str| of(&name.replace('*', source));
            // 1236: what it was to read next is no longer there.
            if of("Last_IO_Errno") == "1236" || !matches!(of("Last_SQL_Errno"), "" | "0") {
                return Err(HostrixError::Unavailable(format!(
                    "it follows no more: {}{}",
                    of("Last_IO_Error"),
                    of("Last_SQL_Error")
                )));
            }
            now.behind_secs = of("Seconds_Behind_*").parse().ok();
            let done = of("Exec_*_Log_Pos");
            now.position = position(of("Relay_*_Log_File"), done);
            let read = position(of("*_Log_File"), of("Read_*_Log_Pos"));
            Ok((now, now.position == read))
        }
        Engine::Valkey | Engine::Redis => {
            if of("master_link_status") == "up" {
                now.behind_secs = of("master_last_io_seconds_ago").parse().ok();
                // It is told every ten seconds that there is nothing.
                now.behind_secs = now.behind_secs.map(|secs: u64| secs.saturating_sub(10));
            }
            now.position = of("slave_repl_offset").parse().ok();
            Ok((now, true))
        }
    }
}

/// What has an engine write nothing more until it is stopped, and say how
/// far it wrote; none: stopping it sends all of it.
pub fn hold(engine: Engine, port: u16) -> Option<Order> {
    match engine {
        Engine::Postgresql => None,
        Engine::Mariadb => Some(Order {
            command: sql(engine),
            input: "SET GLOBAL read_only = 1;\nSHOW MASTER STATUS;\n".into(),
        }),
        Engine::Mysql => Some(Order {
            command: sql(engine),
            input: "SET GLOBAL super_read_only = 1;\nSHOW BINARY LOG STATUS;\n".into(),
        }),
        Engine::Valkey | Engine::Redis => Some(order(
            &["sh", "-c", &speak(engine, port, "")],
            "CLIENT PAUSE 60000 WRITE\nINFO replication\n",
        )),
    }
}

/// Reads how far [`hold`] says it wrote.
pub fn read_hold(engine: Engine, said: &str) -> Option<u64> {
    match engine {
        Engine::Postgresql => None,
        Engine::Mariadb | Engine::Mysql => {
            let mut parts = said.lines().next()?.split('\t');
            position(parts.next()?, parts.next()?)
        }
        Engine::Valkey | Engine::Redis => {
            let mut lines = said.lines();
            lines.find_map(|line| {
                line.strip_prefix("master_repl_offset:")?
                    .trim()
                    .parse()
                    .ok()
            })
        }
    }
}

/// What has one read no more from the other, all it was sent being still to
/// be done; none: nothing is needed.
pub fn cut(engine: Engine) -> Option<Order> {
    matches!(engine, Engine::Mariadb | Engine::Mysql).then(|| Order {
        command: sql(engine),
        input: format!("STOP {} IO_THREAD;\n", replica(engine).0),
    })
}

/// What has one that did all it was sent follow no more, in order.
pub fn promote(engine: Engine) -> Vec<Order> {
    match engine {
        Engine::Postgresql => {
            let sql = "SELECT 1 / (CASE WHEN pg_is_in_recovery() THEN pg_promote(true, 300) \
                       ELSE true END)::int";
            vec![order(
                &[
                    "psql",
                    "-Atqv",
                    "ON_ERROR_STOP=1",
                    "-d",
                    "postgres",
                    "-c",
                    sql,
                ],
                "",
            )]
        }
        Engine::Mariadb | Engine::Mysql => {
            let replica = replica(engine).0;
            let program = sql(engine).join(" ");
            // Those of the other one are off here.
            let events = format!(
                "set -o pipefail; echo \"SELECT CONCAT('ALTER EVENT \\`', EVENT_SCHEMA, '\\`.\\`', \
                 EVENT_NAME, '\\` ENABLE;') FROM information_schema.EVENTS \
                 WHERE STATUS LIKE '%SIDE_DISABLED'\" | {program} --raw | {program}"
            );
            vec![
                Order {
                    command: sql(engine),
                    input: format!(
                        "STOP {replica};\nRESET {replica} ALL;\nSET GLOBAL read_only = 0;\n"
                    ),
                },
                order(&["bash", "-c", &events], ""),
            ]
        }
        Engine::Valkey | Engine::Redis => Vec::new(),
    }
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
                // For those that follow it to go on after a cut.
                format!(
                    "wal_keep_size={}MB",
                    (plan.capacity.disk_mib / 20).clamp(64, 512)
                ),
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
            let whole = whole(engine, name, "root.cnf", 2);
            let copy = format!("set -o pipefail; ({whole}) | gzip > {into}/dump.gz");
            order(&["bash", "-c", &copy], "")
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

/// How the file of [`export`] ends.
pub fn exported_as(engine: Engine) -> &'static str {
    match engine {
        Engine::Postgresql | Engine::Mariadb | Engine::Mysql => "sql.gz",
        Engine::Valkey | Engine::Redis => "rdb",
    }
}

/// What writes all a database holds in `file`, for any server of its engine,
/// under any name and for any account: SQL, compressed; for Valkey and
/// Redis, a file they start on.
pub fn export(engine: Engine, name: &str, port: u16, file: &str) -> Order {
    let account = account(name);
    let dump = match engine {
        Engine::Postgresql => format!("pg_dump --no-owner --no-privileges {account}"),
        Engine::Mariadb | Engine::Mysql => {
            let program = match engine {
                Engine::Mariadb => "mariadb-dump",
                _ => "mysqldump",
            };
            let gtid = match engine {
                Engine::Mariadb => "",
                _ => " --set-gtid-purged=OFF",
            };
            format!(
                "{program} --defaults-extra-file={CONF}/root.cnf{gtid} --single-transaction \
                 --quick --no-tablespaces --routines --events --triggers --hex-blob {account}"
            )
        }
        Engine::Valkey | Engine::Redis => {
            let copy = format!("--rdb {file}");
            return order(&["sh", "-c", &speak(engine, port, &copy)], "");
        }
    };
    let dump = format!("set -o pipefail; {dump} | gzip > {file}");
    order(&["bash", "-c", &dump], "")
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
pub(crate) fn sql(engine: Engine) -> Vec<String> {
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
            let to = SocketAddr::from(([172, 17, 0, 1], 43_000));
            following(&plan, &mut started, to, 1);
            let mut said = format!("{:?} {:?}", started.command, started.env);
            let all = [lead(&plan), hold(engine, 43_000), cut(engine)];
            let all = all.into_iter().flatten().chain(follow(&plan, to, false));
            for order in all.chain(follow(&plan, to, true)).chain(promote(engine)) {
                said.push_str(&format!("{:?}", order.command));
            }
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
    fn how_far_one_that_follows_is_is_read() {
        let at = |file: u64, at: u64| Some((file << 40) + at);
        let read = |engine, said: &str| {
            let (now, done) = read_follows(engine, said).unwrap();
            (now.behind_secs, now.position, done)
        };
        assert_eq!(read(Engine::Postgresql, "0\n"), (Some(0), None, true));
        assert_eq!(read(Engine::Postgresql, "7\n"), (Some(7), None, false));
        assert_eq!(read(Engine::Postgresql, "cut\n"), (None, None, false));
        let said = "*** 1. row ***\n  Source_Log_File: binlog.000004\n Read_Source_Log_Pos: 926\n \
                    Relay_Source_Log_File: binlog.000003\n Exec_Source_Log_Pos: 926\n \
                    Seconds_Behind_Source: 3\n Last_IO_Errno: 0\n Last_SQL_Errno: 0\n";
        assert_eq!(read(Engine::Mysql, said), (Some(3), at(3, 926), false));
        let other = said.replace("Source", "Master").replace("000003", "000004");
        assert_eq!(read(Engine::Mariadb, &other), (Some(3), at(4, 926), true));
        for (is, not) in [
            ("IO_Errno: 0", "IO_Errno: 1236"),
            ("SQL_Errno: 0", "SQL_Errno: 1062"),
        ] {
            assert!(read_follows(Engine::Mysql, &said.replace(is, not)).is_err());
        }
        assert_eq!(
            read_hold(Engine::Mysql, "binlog.000003\t926\t\t\t\n"),
            at(3, 926)
        );
        let said = "role:slave\r\nmaster_link_status:up\r\nmaster_last_io_seconds_ago:1\r\n\
                    slave_repl_offset:42\r\nmaster_repl_offset:42\r\n";
        assert_eq!(read(Engine::Valkey, said), (Some(0), Some(42), true));
        assert_eq!(read_hold(Engine::Redis, &format!("OK\r\n{said}")), Some(42));
        let said = said.replace("up", "down");
        assert_eq!(read(Engine::Valkey, &said), (None, Some(42), true));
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
