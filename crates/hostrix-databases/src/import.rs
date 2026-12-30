//! What a database takes from one hosted elsewhere, by its address.
//!
//! The engine here reads the other one, which is only read: all it holds is
//! written in a file first, then loaded. The database here is empty before:
//! nothing of anyone is replaced, and when it does not go to its end,
//! nothing of it is left. The address, with its password, is only ever in a
//! file that the engine reads, and that is gone at the end.

use hostrix_contracts::cloud::Engine;
use hostrix_contracts::prelude::*;

use crate::engines::{self, ARCHIVE, CONF, Order};

/// The file of [`CONF`] that says where the other one is.
pub(crate) const FILE: &str = "origin.conf";
/// The folder of [`ARCHIVE`] where what it holds arrives.
pub(crate) const FOLDER: &str = "origin";
/// For how many seconds nothing may arrive.
const SILENT_SECS: u32 = 1800;

/// Where the data is now.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin {
    host: String,
    port: u16,
    user: String,
    password: String,
    database: String,
    options: Vec<(String, String)>,
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

/// `%40` is `@`.
fn plain(text: &str) -> HostrixResult<String> {
    let wrong = || HostrixError::invalid("the address does not read: `%` is written `%25`");
    let mut bytes = text.bytes();
    let mut out = Vec::with_capacity(text.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let mut digit = || {
            let one = bytes.next().map(char::from)?;
            u8::try_from(one.to_digit(16)?).ok()
        };
        let (high, low) = (digit(), digit());
        out.push(high.zip(low).map(|(h, l)| h * 16 + l).ok_or_else(wrong)?);
    }
    let text = String::from_utf8(out).map_err(|_| wrong())?;
    if text.chars().any(char::is_control) || text.trim() != text {
        return Err(HostrixError::invalid(
            "the address does not read: no part of it begins or ends with a space",
        ));
    }
    Ok(text)
}

/// Says that one was not brought to its end.
pub(crate) fn interrupted() -> HostrixError {
    HostrixError::Unavailable(
        "HOSTRIX stopped meanwhile, and nothing of it is left: ask again".into(),
    )
}

/// The images of the engines know no authority.
fn unverified(instead: &str) -> HostrixError {
    HostrixError::invalid(format!(
        "the certificate of the other server is not verified: write {instead}, for all to be encrypted"
    ))
}

impl Origin {
    /// Reads the address of a database that `engine` can take:
    /// `postgres://user:password@host:5432/name`.
    pub fn read(engine: Engine, address: &str) -> HostrixResult<Self> {
        let (schemes, port, example): (&[&str], _, _) = match engine {
            Engine::Postgresql => (&["postgres", "postgresql"], 5432, "postgresql"),
            Engine::Mariadb | Engine::Mysql => (&["mysql", "mariadb"], 3306, "mysql"),
            Engine::Valkey | Engine::Redis => {
                return Err(HostrixError::invalid(format!(
                    "what {} keeps is not brought from elsewhere: the applications write it again",
                    engine.title()
                )));
            }
        };
        let wrong = |why: &str| {
            HostrixError::invalid(format!(
                "{why}: its address is written {example}://user:password@host:{port}/name"
            ))
        };
        let (scheme, rest) = address
            .trim()
            .split_once("://")
            .ok_or_else(|| wrong("this is not the address of a database"))?;
        if !schemes.contains(&scheme.to_ascii_lowercase().as_str()) {
            return Err(wrong(&format!(
                "this is not one that {} reads",
                engine.title()
            )));
        }
        // A password may have been pasted with an `@` or a `?` in it.
        let (who, rest) = rest
            .rsplit_once('@')
            .ok_or_else(|| wrong("the user is missing"))?;
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (user, password) = who.split_once(':').unwrap_or((who, ""));
        let (place, database) = rest
            .split_once('/')
            .ok_or_else(|| wrong("the name of the database is missing"))?;
        let (host, number) = match place.strip_prefix('[') {
            Some(six) => {
                let (host, after) = six
                    .split_once(']')
                    .ok_or_else(|| wrong("the host does not read"))?;
                (host, after.strip_prefix(':'))
            }
            None => match place.split_once(':') {
                Some((host, number)) => (host, Some(number)),
                None => (place, None),
            },
        };
        let port = match number {
            Some(number) => number.parse().ok().filter(|port| *port > 0),
            None => Some(port),
        };
        let port = port.ok_or_else(|| wrong("the port is not a number"))?;
        let known = |c: char| c.is_ascii_alphanumeric() || "-._:".contains(c);
        if host.is_empty() || !host.chars().all(known) || host.starts_with('-') {
            return Err(wrong("the host does not read"));
        }
        let here = match host.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(ip)) => {
                ip.is_loopback() || ip.is_unspecified() || ip.is_link_local()
            }
            Ok(std::net::IpAddr::V6(ip)) => {
                ip.is_loopback() || ip.is_unspecified() || ip.is_unicast_link_local()
            }
            Err(_) => host.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        };
        if here {
            return Err(HostrixError::invalid(format!(
                "`{host}` is the machine itself: give the address at which the others reach the database"
            )));
        }
        let mut options = Vec::new();
        for (name, value) in query.split('&').filter_map(|one| one.split_once('=')) {
            options.push((plain(name)?.to_ascii_lowercase(), plain(value)?));
        }
        let read = Self {
            host: host.to_owned(),
            port,
            user: plain(user)?,
            password: plain(password)?,
            database: plain(database)?,
            options,
        };
        if read.user.is_empty() || read.database.is_empty() {
            return Err(wrong("the user or the name of the database is missing"));
        }
        read.file(engine)?;
        Ok(read)
    }

    /// Where it is, for people: neither its user nor its password.
    pub fn name(&self) -> String {
        format!("{}/{}", self.host, self.database)
    }

    fn option(&self, names: &[&str]) -> Option<&str> {
        let mut all = self.options.iter();
        all.find(|(name, _)| names.contains(&name.as_str()))
            .map(|(_, value)| value.as_str())
    }

    /// What [`FILE`] says.
    pub(crate) fn file(&self, engine: Engine) -> HostrixResult<String> {
        if engine == Engine::Postgresql {
            let mut text = format!(
                "[origin]\nhost={}\nport={}\nuser={}\npassword={}\ndbname={}\n\
                 connect_timeout=15\nkeepalives_idle=30\nkeepalives_interval=10\nkeepalives_count=6\n",
                self.host, self.port, self.user, self.password, self.database
            );
            if self
                .option(&["sslmode"])
                .is_some_and(|mode| mode.starts_with("verify"))
            {
                return Err(unverified("sslmode=require"));
            }
            for name in ["sslmode", "channel_binding", "options"] {
                if let Some(value) = self.option(&[name]) {
                    text.push_str(&format!("{name}={value}\n"));
                }
            }
            return Ok(text);
        }
        let quoted = |text: &str| {
            let text = text.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{text}\"")
        };
        let mode = self.option(&["ssl-mode", "sslmode", "ssl_mode"]);
        let mode = mode.map(|mode| mode.to_ascii_uppercase().replace('-', "_"));
        let ssl = match (mode.as_deref(), engine) {
            (Some(mode), _) if mode.starts_with("VERIFY") => {
                return Err(unverified("ssl-mode=REQUIRED"));
            }
            (Some("REQUIRED" | "REQUIRE"), Engine::Mariadb) => {
                "ssl=1\nskip-ssl-verify-server-cert\n"
            }
            (Some("REQUIRED" | "REQUIRE"), _) => "ssl-mode=REQUIRED\n",
            (Some("DISABLED" | "DISABLE"), Engine::Mariadb) => "skip-ssl\n",
            (Some("DISABLED" | "DISABLE"), _) => "ssl-mode=DISABLED\n",
            (_, Engine::Mariadb) => "skip-ssl-verify-server-cert\n",
            _ => "ssl-mode=PREFERRED\n",
        };
        Ok(format!(
            "[client]\nprotocol=tcp\nhost={}\nport={}\nuser={}\npassword={}\nloose-connect-timeout=15\n{ssl}",
            self.host,
            self.port,
            quoted(&self.user),
            quoted(&self.password)
        ))
    }

    /// Asks the other one which it is, what it takes, and what it needs
    /// from the engine: [`Seen::read`] reads the answer.
    pub(crate) fn look(&self, engine: Engine) -> Order {
        match engine {
            Engine::Postgresql => run(
                "exec psql -XAtqv ON_ERROR_STOP=1 -d service=origin",
                &[],
                "SELECT current_setting('server_version_num')::int / 10000;\n\
                 SELECT pg_database_size(current_database());\n\
                 SELECT n.nspname || '/' || e.extname FROM pg_extension e \
                 JOIN pg_namespace n ON n.oid = e.extnamespace \
                 WHERE n.nspname <> 'pg_catalog' ORDER BY 1;\n",
            ),
            _ => run(
                &format!(
                    "exec {} --defaults-extra-file={CONF}/{FILE} --batch --skip-column-names -- \"$1\"",
                    program(engine)
                ),
                &[&self.database],
                "SELECT 0;\nSELECT COALESCE(SUM(DATA_LENGTH + INDEX_LENGTH), 0) \
                 FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE();\n",
            ),
        }
    }

    /// Writes all the other one holds in a file, given up when nothing
    /// arrives, or when the file is taken away.
    pub(crate) fn fetch(&self, engine: Engine) -> Order {
        let dump = match engine {
            Engine::Postgresql => "pg_dump -Fc --no-owner --no-acl --no-publications \
                 --no-subscriptions -d service=origin > $file"
                .to_owned(),
            _ => {
                let (dump, more) = match engine {
                    Engine::Mariadb => ("mariadb-dump", ""),
                    _ => ("mysqldump", "--set-gtid-purged=OFF --column-statistics=0 "),
                };
                format!(
                    "set -o pipefail; {dump} --defaults-extra-file={CONF}/{FILE} {more}\
                     --single-transaction --quick --no-tablespaces --routines --events --triggers \
                     --hex-blob -- \"$1\" | gzip -1 > $file"
                )
            }
        };
        let script = format!(
            "set -m; file={ARCHIVE}/{FOLDER}/all; : > $file\n\
             ({dump}) & pid=$!; last=; still=0\n\
             while kill -0 $pid 2>/dev/null; do sleep 0.5\n\
             size=$(stat -c %s $file 2>/dev/null) || {{ kill -- -$pid; exit 1; }}\n\
             if [ \"$size\" = \"$last\" ]; then still=$((still + 1)); else still=0; last=$size; fi\n\
             if [ $still -gt {} ]; then kill -- -$pid; echo 'nothing arrives any more' >&2; exit 1; fi\n\
             done; wait $pid",
            SILENT_SECS * 2
        );
        run(&script, &[&self.database], "")
    }
}

fn program(engine: Engine) -> &'static str {
    match engine {
        Engine::Mariadb => "mariadb",
        _ => "mysql",
    }
}

/// `script`, its words after it.
fn run(script: &str, words: &[&str], input: &str) -> Order {
    let script = format!("export PGSERVICEFILE={CONF}/{FILE} LC_ALL=C; {script}");
    let mut command = vec!["bash".to_owned(), "-c".into(), script, "origin".into()];
    command.extend(words.iter().map(ToString::to_string));
    Order {
        command,
        input: input.to_owned(),
    }
}

/// What the other one said of itself.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Its series; 0: any does.
    pub(crate) series: u32,
    /// What it takes, in bytes.
    pub(crate) bytes: u64,
    /// The extensions it has, each after the schema it is in.
    pub(crate) extensions: Vec<(String, String)>,
}

impl Seen {
    pub(crate) fn read(said: &str) -> HostrixResult<Self> {
        let mut lines = said.lines();
        let mut number = || lines.next()?.trim().parse::<u64>().ok();
        let read = number().zip(number());
        let (series, bytes) =
            read.ok_or_else(|| HostrixError::other("the other one does not say what it is"))?;
        let extensions = lines.filter_map(|line| line.split_once('/'));
        Ok(Self {
            series: u32::try_from(series).unwrap_or_default(),
            bytes,
            extensions: extensions
                .map(|(schema, name)| (schema.to_owned(), name.to_owned()))
                .collect(),
        })
    }
}

/// Counts what a database holds: its tables, then all that can be asked as
/// one.
pub(crate) fn count(engine: Engine, name: &str) -> Order {
    let account = engines::account(name);
    match engine {
        Engine::Postgresql => run(
            &format!("exec psql -XAtqv ON_ERROR_STOP=1 -d {account}"),
            &[],
            "SELECT count(*) FILTER (WHERE relkind IN ('r', 'p')), count(*) FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE relkind IN ('r', 'p', 'v', 'm', 'f', 'S') \
             AND nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' \
             AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_class'::regclass \
             AND d.objid = c.oid AND d.deptype = 'e');\n",
        ),
        _ => Order {
            command: engines::sql(engine),
            input: format!(
                "SELECT CONCAT(COALESCE(SUM(TABLE_TYPE = 'BASE TABLE'), 0), '|', COUNT(*)) \
                 FROM information_schema.TABLES WHERE TABLE_SCHEMA = '{account}';\n"
            ),
        },
    }
}

/// Reads what [`count`] was answered.
pub(crate) fn read_count(said: &str) -> HostrixResult<(u64, u64)> {
    let read = said.trim().split_once('|');
    read.and_then(|(tables, all)| Some((tables.parse().ok()?, all.parse().ok()?)))
        .ok_or_else(|| HostrixError::other("what it holds is not said"))
}

/// Writes in `file` all that `name`, of this server, holds, as
/// [`Origin::fetch`] does.
pub(crate) fn fetch_here(engine: Engine, name: &str, port: u16, file: &str) -> Order {
    let account = engines::account(name);
    match engine {
        Engine::Postgresql => run(
            &format!(
                "exec pg_dump -Fc --no-owner --no-acl --no-publications --no-subscriptions \
                 -d {account} > {file}"
            ),
            &[],
            "",
        ),
        _ => engines::export(engine, name, port, file),
    }
}

/// Asks PostgreSQL which extensions `name` has, each after its schema.
pub(crate) fn extensions(name: &str) -> Order {
    let account = engines::account(name);
    run(
        &format!("exec psql -XAtqv ON_ERROR_STOP=1 -d {account}"),
        &[],
        "SELECT n.nspname || '/' || e.extname FROM pg_extension e \
         JOIN pg_namespace n ON n.oid = e.extnamespace \
         WHERE n.nspname <> 'pg_catalog' ORDER BY 1;\n",
    )
}

/// Asks PostgreSQL which extensions it has.
pub(crate) fn available() -> Order {
    let sql = "SELECT name FROM pg_available_extensions;\n";
    run("exec psql -XAtq -d postgres", &[], sql)
}

/// Loads what arrived, the extensions `with` made before; none of it when it
/// fails, but for MariaDB and MySQL, which [`clear`] empties.
pub(crate) fn load(engine: Engine, name: &str, with: &[(String, String)]) -> Order {
    let account = engines::account(name);
    let file = format!("{ARCHIVE}/{FOLDER}/all");
    match engine {
        Engine::Postgresql => {
            let word = |text: &str| format!("\"{}\"", text.replace('"', "\"\""));
            let mut before = String::new();
            // Those that are made here: the other says the same of itself.
            let mut schemas = Vec::new();
            for (schema, extension) in with {
                if schema != "public" && !schemas.contains(&schema.as_str()) {
                    schemas.push(schema);
                    before.push_str(&format!(
                        "CREATE SCHEMA IF NOT EXISTS {} AUTHORIZATION \"{account}\";\n",
                        word(schema)
                    ));
                }
                before.push_str(&format!(
                    "CREATE EXTENSION IF NOT EXISTS {} SCHEMA {} CASCADE;\n",
                    word(extension),
                    word(schema)
                ));
            }
            // What only who administers PostgreSQL may make, and is made
            // before or left.
            let script = format!(
                "set -e -o pipefail; list={ARCHIVE}/{FOLDER}/list\n\
                 psql -XqAtv ON_ERROR_STOP=1 -d {account} > /dev/null\n\
                 pg_restore -l {file} | awk 'BEGIN {{ for (i = 1; i < ARGC; i++) made[ARGV[i]] = 1; ARGC = 1 }}\n\
                 / (EXTENSION|EVENT TRIGGER) - / || / COMMENT - (EXTENSION|EVENT TRIGGER) / {{ next }}\n\
                 $4 == \"SCHEMA\" && $5 == \"-\" && ($6 in made) {{ next }} {{ print }}' \"$@\" > $list\n\
                 pg_restore --no-owner --no-acl --single-transaction --exit-on-error -U {account} \
                 -d {account} -L $list {file}\n\
                 psql -Xqd {account} -c ANALYZE"
            );
            run(&script, &schemas, &before)
        }
        _ => {
            let sql = engines::sql(engine).join(" ");
            // Those who wrote the views and the programs there are not here:
            // they are of who has the database. What it holds begins no
            // line so.
            let mine =
                format!("/^(\\/\\*!|CREATE )/s/DEFINER=`[^`]*`@`[^`]*`/DEFINER=`{account}`@`%`/");
            let script = format!(
                "set -o pipefail; gzip -dc {file} | sed -E \"$1\" | {sql} --binary-mode {account}"
            );
            run(&script, &[&mine], "")
        }
    }
}

/// Empties a MariaDB or a MySQL of what did not arrive whole.
pub(crate) fn clear(engine: Engine, name: &str) -> Option<Order> {
    let account = engines::account(name);
    matches!(engine, Engine::Mariadb | Engine::Mysql).then(|| Order {
        command: engines::sql(engine),
        input: format!("DROP DATABASE IF EXISTS `{account}`;\nCREATE DATABASE `{account}`;\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_read() {
        let pg = |address: &str| Origin::read(Engine::Postgresql, address);
        let given = " postgres://a%40b:p@s%2Fs%25@db.example.com/shop?sslmode=require&x=y\n"; // pragma: allowlist secret (made up)
        let read = pg(given).unwrap();
        assert_eq!(read.name(), "db.example.com/shop");
        assert_eq!((read.user.as_str(), read.port), ("a@b", 5432));
        assert_eq!(read.password, "p@s/s%");
        let file = read.file(Engine::Postgresql).unwrap();
        assert!(file.contains("\npassword=p@s/s%\n") && file.contains("\nsslmode=require\n"));
        assert!(!format!("{read:?}").contains("p@s"));
        let six = pg("postgresql://u:p@[2001:db8::1]:5433/x").unwrap();
        assert_eq!((six.host.as_str(), six.port), ("2001:db8::1", 5433));

        // As it was given, not as it should be written.
        let raw = pg("postgres://u:a/b?c#d@h/x").unwrap();
        assert_eq!(
            (raw.password.as_str(), raw.database.as_str()),
            ("a/b?c#d", "x")
        );

        for (address, why) in [
            ("db.example.com", "not the address"),
            ("mysql://u:p@h/x", "PostgreSQL reads"),
            ("postgres://h/x", "user is missing"),
            ("postgres://u:p@h", "name of the database"),
            ("postgres://u:p@h/", "missing"),
            ("postgres://u:p@h:0/x", "port"),
            ("postgres://u:p@h:port/x", "port"),
            ("postgres://u:p%zz@h/x", "%25"),
            ("postgres://u:p%0Ahost=x@h/x", "does not read"),
            ("postgres://u:p@h/x?sslmode=a%0Ab", "does not read"),
            ("postgres://u:p@h/x?sslmode=verify-full", "sslmode=require"),
            ("postgres://u:p@-h/x", "host"),
            ("postgres://u:p@h h/x", "host"),
            ("postgres://u:p@localhost/x", "machine itself"),
            ("postgres://u:p@127.0.0.1:5432/x", "machine itself"),
            ("postgres://u:p@[::1]/x", "machine itself"),
            ("postgres://u:p@169.254.169.254/x", "machine itself"),
        ] {
            let error = pg(address).unwrap_err().to_string();
            assert!(error.contains(why), "{address}: {error}");
            assert!(!error.contains("u:p"), "{error}");
        }
        let error = Origin::read(Engine::Valkey, "redis://h/0").unwrap_err();
        assert!(error.to_string().contains("write it again"));
    }

    #[test]
    fn mysql_reads_any_password() {
        let read = |address: &str, engine| Origin::read(engine, address);
        let one = read(r#"mysql://u:a"b\c %23d@h/shop"#, Engine::Mysql).unwrap();
        let file = one.file(Engine::Mysql).unwrap();
        assert!(file.contains(r#"password="a\"b\\c #d""#), "{file}");
        assert!(file.contains("ssl-mode=PREFERRED"));
        let one = read("mariadb://u:p@h/x?ssl-mode=required", Engine::Mariadb).unwrap();
        assert!(one.file(Engine::Mariadb).unwrap().contains("\nssl=1\n"));
        let error = read("mysql://u:p@h/x?ssl-mode=VERIFY_CA", Engine::Mysql).unwrap_err();
        assert!(error.to_string().contains("REQUIRED"));
        // A name is a word, never a part of the command.
        let one = read("mysql://u:p@h/x;id", Engine::Mysql).unwrap();
        let fetch = one.fetch(Engine::Mysql);
        assert_eq!(fetch.command.last().unwrap(), "x;id");
        assert!(!fetch.command[2].contains("x;id"));
    }

    #[test]
    fn what_is_said_is_read() {
        let seen = Seen::read("17\n8192\npublic/citext\nmore/hstore\n").unwrap();
        assert_eq!((seen.series, seen.bytes), (17, 8192));
        assert_eq!(seen.extensions[1], ("more".into(), "hstore".into()));
        assert!(Seen::read("").is_err());
        assert_eq!(read_count("3|5\n").unwrap(), (3, 5));
        assert!(read_count("no").is_err());
        let order = load(Engine::Postgresql, "shop", &seen.extensions);
        assert!(order.input.contains("CREATE SCHEMA IF NOT EXISTS \"more\""));
        assert!(!order.input.contains("EXISTS \"public\""));
        assert_eq!(order.command[4..], ["more"]);
        assert!(clear(Engine::Postgresql, "shop").is_none());
    }
}
