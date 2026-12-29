//! What a project needs around it, read from its files: the environment
//! variables it expects, the data it keeps, the services it talks to and
//! the resources it takes. These are proposals: HOSTRIX shows them, and
//! people accept them, change them or refuse them before they apply
//! (`hostrix-manifest`'s proposal).
//!
//! - **Variables**: the example files (`.env.example`, `.env.sample`,
//!   `.env.template`, `.env.dist`, `example.env`) and the source code
//!   (`process.env.X`, `os.getenv("X")`, `env::var("X")`, `os.Getenv("X")`,
//!   `getenv('X')`, `ENV["X"]`, `System.getenv("X")`…). A variable read
//!   without a fallback is required; one whose name looks like a secret is
//!   proposed as a secret. What HOSTRIX gives itself (`PORT`, `PATH`,
//!   `HOSTRIX_*`) and what the system has (`HOME`…) are left out.
//! - **Storage**: SQLite, the uploads of Laravel, Rails and Django, an
//!   `uploads/` folder, the `VOLUME`s of a Dockerfile.
//! - **Services**: PostgreSQL, MySQL, Redis, MongoDB, RabbitMQ and SMTP,
//!   from the dependencies, each with the variable that gives its address.
//! - All three, from the `compose.yaml` of a project made for Docker Compose
//!   ([`crate::compose`]).
//! - **Resources**: the memory and CPU an instance of this stack and
//!   framework usually takes.
//!
//! Reading stays bounded: at most [`MAX_FILES`] files of at most 256 KiB,
//! [`MAX_DEPTH`] folders deep, never in dependencies or build outputs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;
use serde::{Deserialize, Serialize};

use crate::compose::{Compose, Given};
use crate::hosts::Elsewhere;
use crate::packages::PackageNeed;
use crate::{Hints, read_text};

/// At most this many source files are read.
pub const MAX_FILES: usize = 3000;
/// Folders deeper than this are not read.
pub const MAX_DEPTH: usize = 8;
/// Source files larger than this are not read.
const MAX_SOURCE: u64 = 256 * 1024;
/// Where a variable was found: at most this many places are kept.
const MAX_PLACES: usize = 5;

/// The files that show what variables a project expects.
const EXAMPLE_FILES: &[&str] = &[
    ".env.example",
    ".env.sample",
    ".env.template",
    ".env.dist",
    "example.env",
];

/// Variables HOSTRIX or the system gives every instance.
const PROVIDED: &[&str] = &[
    "PORT",
    "PATH",
    "HOME",
    "PWD",
    "USER",
    "HOSTNAME",
    "LANG",
    "TZ",
    "TERM",
    "SHELL",
    "TMPDIR",
    "MIX_ENV",
    "PHX_HOST",
    "PHX_SERVER",
    "NODE_ENV",
    "RAILS_ENV",
    "RACK_ENV",
];

/// The files that list dependencies.
const DEPENDENCY_FILES: &[&str] = &[
    "package.json",
    "Cargo.toml",
    "requirements.txt",
    "pyproject.toml",
    "Pipfile",
    "go.mod",
    "composer.json",
    "Gemfile",
    "mix.exs",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
];

/// Where the applications of a repository that holds several are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folders {
    /// The one taken when nobody chooses.
    pub usual: String,
    /// All of them, sorted.
    pub all: Vec<String>,
    /// Whether this one is made of its folder alone: a change in the folders of
    /// the others is nothing to it.
    #[serde(default)]
    pub apart: bool,
}

/// What a project needs around it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Needs {
    /// The folders of the applications of its repository, when it holds
    /// several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folders: Option<Folders>,
    /// The variables it expects, by name.
    pub env: Vec<EnvNeed>,
    /// The data it keeps, which a release must not lose.
    pub storage: Vec<StorageNeed>,
    /// The services it talks to.
    pub services: Vec<ServiceNeed>,
    /// The programs and libraries of the system it calls.
    #[serde(default)]
    pub packages: Vec<PackageNeed>,
    /// The library that says it answers nobody, a bot, when nothing says that
    /// it serves pages too.
    #[serde(default)]
    pub bot: Option<String>,
    /// The processes it names beside its web one (`Procfile`), and their
    /// commands.
    #[serde(default)]
    pub processes: BTreeMap<String, String>,
    /// What runs its migrations, when nothing does.
    #[serde(default)]
    pub migration: Option<crate::beside::Command>,
    /// What does the background work of its libraries, when nothing does.
    #[serde(default)]
    pub workers: BTreeMap<String, crate::beside::Command>,
    /// What it runs at an hour, on one line as `cron` has it, by name.
    #[serde(default)]
    pub hours: BTreeMap<String, crate::beside::Command>,
    /// What an instance usually takes; `None` when nothing runs (static
    /// files).
    pub resources: Option<ResourceNeed>,
}

impl Needs {
    /// Whether nothing was found.
    pub fn is_empty(&self) -> bool {
        self.env.is_empty()
            && self.storage.is_empty()
            && self.services.is_empty()
            && self.packages.is_empty()
            && self.processes.is_empty()
            && self.bot.is_none()
            && self.migration.is_none()
            && self.workers.is_empty()
            && self.hours.is_empty()
            && self.resources.is_none()
    }
}

/// A variable the project expects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvNeed {
    /// Its name.
    pub name: String,
    /// Whether the project fails without it (read without a fallback, or
    /// left empty in an example file).
    pub required: bool,
    /// Whether its name looks like a secret (a key, a token, a password,
    /// the address of a database): it belongs in the secrets.
    pub secret: bool,
    /// Whether it is a key that this application alone uses (it signs its
    /// sessions…): any long value drawn at random does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// The value of the example file, never for a secret.
    pub example: Option<String>,
    /// Where it was found (`.env.example`, `src/db.js`), at most five.
    pub found_in: Vec<String>,
}

/// Data the project keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageNeed {
    /// The name of the volume proposed.
    pub name: String,
    /// Where it is mounted in the container.
    pub path: String,
    /// Why.
    pub reason: String,
}

/// A service the project talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    /// PostgreSQL.
    Postgresql,
    /// MySQL or MariaDB.
    Mysql,
    /// Redis or Valkey.
    Redis,
    /// MongoDB.
    Mongodb,
    /// RabbitMQ (AMQP).
    Rabbitmq,
    /// A mail server (SMTP).
    Smtp,
}

impl Service {
    /// Every service, in order.
    pub const ALL: [Service; 6] = [
        Service::Postgresql,
        Service::Mysql,
        Service::Redis,
        Service::Mongodb,
        Service::Rabbitmq,
        Service::Smtp,
    ];

    /// Its key (`postgresql`).
    pub const fn key(self) -> &'static str {
        match self {
            Service::Postgresql => "postgresql",
            Service::Mysql => "mysql",
            Service::Redis => "redis",
            Service::Mongodb => "mongodb",
            Service::Rabbitmq => "rabbitmq",
            Service::Smtp => "smtp",
        }
    }

    /// The service of `key`.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    /// Its name for people.
    pub const fn label(self) -> &'static str {
        match self {
            Service::Postgresql => "PostgreSQL",
            Service::Mysql => "MySQL",
            Service::Redis => "Redis",
            Service::Mongodb => "MongoDB",
            Service::Rabbitmq => "RabbitMQ",
            Service::Smtp => "a mail server (SMTP)",
        }
    }

    /// The variable that usually gives its address.
    pub const fn variable(self) -> &'static str {
        match self {
            Service::Postgresql | Service::Mysql => "DATABASE_URL",
            Service::Redis => "REDIS_URL",
            Service::Mongodb => "MONGODB_URI",
            Service::Rabbitmq => "AMQP_URL",
            Service::Smtp => "SMTP_URL",
        }
    }

    /// The packages that give it away, lower case.
    const fn packages(self) -> &'static [&'static str] {
        match self {
            Service::Postgresql => &[
                "pg",
                "postgres",
                "postgresql",
                "psycopg",
                "psycopg2",
                "psycopg2-binary",
                "asyncpg",
                "tokio-postgres",
                "github.com/lib/pq",
                "github.com/jackc/pgx/v5",
                "org.postgresql",
                "npgsql",
                "postgrex",
                "@prisma/adapter-pg",
                "@prisma/orm-postgres",
                "@db/postgres",
                "psycopg2cffi",
                "github.com/jackc/pgx",
                "gorm.io/driver/postgres",
                "ext-pgsql",
                "ext-pdo_pgsql",
                "npgsql.entityframeworkcore.postgresql",
                "r2dbc-postgresql",
                "quarkus-jdbc-postgresql",
                "sqlx-postgres",
            ],
            Service::Mysql => &[
                "mysql",
                "mysql2",
                "mysqlclient",
                "pymysql",
                "mysql_async",
                "github.com/go-sql-driver/mysql",
                "mysql-connector-j",
                "mariadb",
                "myxql",
                "@prisma/adapter-mariadb",
                "aiomysql",
                "asyncmy",
                "gorm.io/driver/mysql",
                "ext-mysqli",
                "ext-pdo_mysql",
                "mysql-connector-java",
                "mariadb-java-client",
                "mysqlconnector",
                "mysql.data",
                "pomelo.entityframeworkcore.mysql",
                "quarkus-jdbc-mysql",
                "sqlx-mysql",
            ],
            Service::Redis => &[
                "redis",
                "ioredis",
                "github.com/redis/go-redis/v9",
                "predis/predis",
                "spring-boot-starter-data-redis",
                "stackexchange.redis",
                "valkey",
                "redix",
                "bull",
                "bullmq",
                "connect-redis",
                "@redis/client",
                "@keyv/redis",
                "django-redis",
                "channels-redis",
                "channels_redis",
                "rq",
                "sidekiq",
                "resque",
                "laravel/horizon",
                "ext-redis",
                "github.com/redis/go-redis",
                "github.com/go-redis/redis/v8",
                "jedis",
                "lettuce-core",
                "microsoft.extensions.caching.stackexchangeredis",
            ],
            Service::Mongodb => &[
                "mongodb",
                "@prisma/orm-mongo",
                "mongoose",
                "pymongo",
                "motor",
                "go.mongodb.org/mongo-driver",
                "mongodb/mongodb",
                "mongodb_driver",
                "spring-boot-starter-data-mongodb",
                "@nestjs/mongoose",
                "mongoengine",
                "beanie",
                "mongoid",
                "mongodb.driver",
                "mongodb-driver-sync",
            ],
            Service::Rabbitmq => &[
                "amqplib",
                "pika",
                "lapin",
                "github.com/rabbitmq/amqp091-go",
                "bunny",
                "amqp",
                "spring-boot-starter-amqp",
                "amqp-connection-manager",
                "aio-pika",
                "rabbitmq.client",
                "php-amqplib/php-amqplib",
            ],
            Service::Smtp => &[
                "nodemailer",
                "lettre",
                "symfony/mailer",
                "phpmailer/phpmailer",
                "spring-boot-starter-mail",
                "gen_smtp",
            ],
        }
    }
}

/// A service the project talks to, and why it is thought so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceNeed {
    /// The service.
    pub service: Service,
    /// The variable proposed for its address.
    pub variable: String,
    /// Why.
    pub reason: String,
}

/// What an instance usually takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceNeed {
    /// Its memory, in MiB.
    pub memory_mib: u32,
    /// Its CPU, in thousandths (1000 = one CPU).
    pub cpu_millis: u32,
    /// Why.
    pub reason: String,
}

/// What the project in `dir`, recognized as `detection`, needs; `around` is
/// what its `compose.yaml` says, and `elsewhere` what it says to another host.
pub fn detect(
    dir: &Path,
    detection: &Detection,
    hints: &Hints,
    around: Option<&Compose>,
    elsewhere: Option<&Elsewhere>,
) -> HostrixResult<Needs> {
    let files = sources(dir);
    let deps = dependencies(dir)?;
    let env = variables(dir, &files)?;
    let mut needs = Needs {
        folders: None,
        services: services::services(dir, &deps, &env)?,
        env,
        storage: storage(dir, detection, &deps)?,
        packages: crate::packages::read(dir)?,
        processes: processes(dir)?,
        migration: crate::beside::migration(dir, &deps, &crate::migrations::files(dir, &[]))?,
        workers: crate::beside::worker(dir, &deps)?
            .map(|worker| ("jobs".to_owned(), worker))
            .into_iter()
            .collect(),
        hours: BTreeMap::new(),
        bot: match crate::procfile_web(dir)? {
            Some(_) => None,
            None => bot(&deps, hints),
        },
        resources: resources(detection, hints),
    };
    needs.hours = crate::beside::hours(dir)?;
    // The last one said wins: a host says what runs in production.
    if let Some(around) = around {
        crate::beside::add(&mut needs, around);
        add(&mut needs, around);
    }
    if let Some(elsewhere) = elsewhere {
        crate::beside::follow(&mut needs, elsewhere);
        add(&mut needs, &elsewhere.around);
    }
    if let Some(key) = rails_key(dir, detection)
        && !needs.env.iter().any(|e| e.name == key.name && e.required)
    {
        needs.env.retain(|e| e.name != key.name);
        needs.env.push(key);
    }
    // A service's address is a variable the project needs, as a secret.
    for service in &needs.services {
        if let Some(env) = needs.env.iter_mut().find(|e| e.name == service.variable) {
            env.secret = true;
            env.example = None;
        }
    }
    needs.env.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(needs)
}

/// Adds what the `compose.yaml` of the project says.
fn add(needs: &mut Needs, around: &Compose) {
    for (name, given) in &around.env {
        if !variable_name(name) {
            continue;
        }
        let at = needs.env.iter().position(|e| e.name == *name);
        let at = at.unwrap_or_else(|| {
            needs.env.push(EnvNeed {
                name: name.clone(),
                // With a value there, it may have another in the code.
                required: !matches!(given, Given::Value(_)),
                secret: looks_secret(name),
                own: own_key(name),
                example: None,
                found_in: Vec::new(),
            });
            needs.env.len() - 1
        });
        let need = &mut needs.env[at];
        // `https://user:password@…`
        if matches!(given, Given::Value(v) if v.contains("://") && v.contains('@')) {
            need.secret = true;
            need.example = None;
        }
        if let Given::Value(value) = given
            && need.example.is_none()
            && !need.secret
        {
            need.example = Some(value.clone());
        }
        if need.found_in.len() < MAX_PLACES {
            need.found_in.push(around.file.clone());
        }
    }
    for found in &around.services {
        match needs
            .services
            .iter_mut()
            .find(|s| s.service == found.service)
        {
            // The file says by which variable.
            Some(known) => {
                known.variable.clone_from(&found.variable);
                known.reason = format!("{}, {}", known.reason, found.reason);
            }
            None => needs.services.push(found.clone()),
        }
    }
    needs.services.sort_by_key(|s| s.service);
    for volume in &around.storage {
        let known = |s: &StorageNeed| s.path == volume.path || s.name == volume.name;
        if !needs.storage.iter().any(known) {
            needs.storage.push(volume.clone());
        }
    }
}

/// What Rails does not start without in production: the key of its
/// credentials, that `rails new` keeps out of the repository, else the one it
/// signs the sessions with.
fn rails_key(dir: &Path, detection: &Detection) -> Option<EnvNeed> {
    if detection.framework.as_deref() != Some("rails") {
        return None;
    }
    let (name, place) = [
        "config/credentials/production.yml.enc",
        "config/credentials.yml.enc",
    ]
    .into_iter()
    .find(|file| dir.join(file).is_file())
    .map_or(("SECRET_KEY_BASE", "Gemfile"), |file| {
        ("RAILS_MASTER_KEY", file)
    });
    Some(EnvNeed {
        name: name.to_owned(),
        required: true,
        secret: true,
        own: own_key(name),
        example: None,
        found_in: vec![place.to_owned()],
    })
}

/// The files of the project worth reading, relative to `dir`, sorted.
fn sources(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new(), 0usize)];
    while let Some((path, rel, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            if found.len() >= MAX_FILES {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < MAX_DEPTH
                    && !name.starts_with('.')
                    && !crate::analysis::SKIPPED.contains(&name.as_str())
                {
                    stack.push((entry.path(), child, depth + 1));
                }
            } else if kind.is_file()
                && language(&name).is_some()
                && entry.metadata().is_ok_and(|m| m.len() <= MAX_SOURCE)
            {
                found.push(child);
            }
        }
    }
    found.sort();
    found
}

/// The languages whose way of reading a variable is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Language {
    JavaScript,
    Python,
    Rust,
    Go,
    Php,
    Ruby,
    Java,
    CSharp,
    Elixir,
}

fn language(name: &str) -> Option<Language> {
    // The settings of Elixir for elsewhere than production.
    if ["dev.exs", "test.exs"].contains(&name) || name.ends_with("_test.exs") {
        return None;
    }
    let extension = name.rsplit_once('.')?.1;
    Some(match extension {
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "vue" | "svelte" => {
            Language::JavaScript
        }
        "py" => Language::Python,
        "rs" => Language::Rust,
        "go" => Language::Go,
        "php" => Language::Php,
        "rb" => Language::Ruby,
        "java" | "kt" => Language::Java,
        "cs" => Language::CSharp,
        "ex" | "exs" => Language::Elixir,
        _ => return None,
    })
}

/// How a language reads a variable: what comes before its name.
#[derive(Debug, Clone, Copy)]
enum Read {
    /// `process.env.NAME`.
    Member(&'static str),
    /// `getenv("NAME"…)`: a fallback when a second argument follows.
    Call(&'static str),
    /// `os.LookupEnv("NAME")`: the code handles its absence.
    Lookup(&'static str),
    /// `ENV["NAME"]`.
    Index(&'static str),
    /// `System.get_env("NAME") || raise "…"`: missed only when it is said so.
    Raised(&'static str),
}

fn reads(language: Language) -> &'static [Read] {
    match language {
        Language::JavaScript => &[Read::Member("process.env."), Read::Index("process.env[")],
        Language::Python => &[
            Read::Call("getenv("),
            Read::Call("environ.get("),
            Read::Index("environ["),
        ],
        Language::Rust => &[Read::Call("env::var("), Read::Call("env::var_os(")],
        Language::Go => &[Read::Call("os.Getenv("), Read::Lookup("os.LookupEnv(")],
        Language::Php => &[Read::Call("env("), Read::Index("$_ENV[")],
        Language::Ruby => &[Read::Call("ENV.fetch("), Read::Index("ENV[")],
        Language::Java => &[Read::Call("System.getenv(")],
        Language::CSharp => &[Read::Call("GetEnvironmentVariable(")],
        Language::Elixir => &[
            Read::Raised("System.get_env("),
            Read::Lookup("System.fetch_env("),
            Read::Call("System.fetch_env!("),
        ],
    }
}

/// A name of variable worth proposing: upper case, digits and `_`.
fn variable_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !PROVIDED.contains(&name)
        && !name.starts_with("HOSTRIX_")
}

/// Whether a name looks like a secret.
pub fn looks_secret(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "PASSPHRASE",
        "PRIVATE",
        "CREDENTIAL",
        "KEY",
        "DSN",
        "SALT",
    ];
    const ADDRESSES: &[&str] = &[
        "DATABASE", "DB", "POSTGRES", "MYSQL", "REDIS", "MONGO", "AMQP", "RABBIT", "SMTP", "MAIL",
    ];
    WORDS.iter().any(|w| name.contains(w))
        || ((name.ends_with("_URL") || name.ends_with("_URI"))
            && ADDRESSES.iter().any(|a| name.contains(a)))
}

/// Whether `name` is that of a key an application keeps for itself: nobody
/// gives it, it only has to be long, and to stay the same.
pub fn own_key(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "APP_KEY",
        "APP_KEYS",
        "APP_SECRET",
        "CRON_SECRET",
        "PAYLOAD_SECRET",
        "SECRET",
        "SECRET_KEY",
        "SECRET_KEY_BASE",
        "DJANGO_SECRET_KEY",
        "FLASK_SECRET_KEY",
    ];
    const ENDS: &[&str] = &[
        "AUTH_SECRET",
        "COOKIE_KEY",
        "COOKIE_SECRET",
        "ENCRYPTION_KEY",
        "JWT_KEY",
        "JWT_SECRET",
        "JWT_REFRESH_SECRET",
        "SALT",
        "SESSION_KEY",
        "SESSION_SECRET",
    ];
    // Those of the providers people sign in with come from them.
    let given = ["OAUTH", "CLIENT", "PUBLIC"];
    NAMES.contains(&name)
        || ENDS.iter().any(|end| name.ends_with(end)) && !given.iter().any(|g| name.contains(g))
}

/// Whether the value of an example only stands for the one to give.
fn stands_for(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    let value: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    [
        "tobemodified",
        "changeme",
        "changethis",
        "replaceme",
        "replacewith",
        "yoursecret",
    ]
    .iter()
    .any(|word| value.contains(word))
}

/// The name in quotes at the start of `text`, and what follows it.
fn quoted(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let quote = text.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let rest = &text[1..];
    let end = rest.find(quote)?;
    Some((&rest[..end], &rest[end + 1..]))
}

/// Whether what follows the read of a variable gives a fallback.
fn falls_back(after: &str) -> bool {
    let after = after.trim_start();
    [
        "||",
        "??",
        "or ",
        ".unwrap_or",
        ".ok()",
        ".is_ok()",
        ".is_err()",
    ]
    .iter()
    .any(|f| after.starts_with(f))
}

/// The variables read in `text`, each with whether it has a fallback.
fn read_in(text: &str, language: Language) -> Vec<(String, bool)> {
    let code;
    let text = if language == Language::Elixir {
        code = crate::elixir::code(text);
        &code
    } else {
        text
    };
    let mut found = Vec::new();
    for read in reads(language) {
        let (Read::Member(prefix)
        | Read::Call(prefix)
        | Read::Lookup(prefix)
        | Read::Raised(prefix)
        | Read::Index(prefix)) = *read;
        for (at, _) in text.match_indices(prefix) {
            let rest = &text[at + prefix.len()..];
            let (name, optional) = match read {
                Read::Member(_) => {
                    let end = rest
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                        .unwrap_or(rest.len());
                    (&rest[..end], falls_back(&rest[end..]))
                }
                Read::Call(_) => {
                    let Some((name, after)) = quoted(rest) else {
                        continue;
                    };
                    let after = after.trim_start();
                    let optional =
                        after.starts_with(',') || after.strip_prefix(')').is_some_and(falls_back);
                    (name, optional)
                }
                Read::Lookup(_) => {
                    let Some((name, _)) = quoted(rest) else {
                        continue;
                    };
                    (name, true)
                }
                Read::Raised(_) => {
                    let Some((name, after)) = quoted(rest) else {
                        continue;
                    };
                    let raised = after
                        .trim_start()
                        .strip_prefix(')')
                        .and_then(|after| after.trim_start().strip_prefix("||"))
                        .is_some_and(|after| after.trim_start().starts_with("raise"));
                    (name, !raised)
                }
                Read::Index(_) => {
                    let Some((name, after)) = quoted(rest) else {
                        continue;
                    };
                    let after = after.trim_start();
                    let Some(after) = after.strip_prefix(']') else {
                        continue;
                    };
                    (name, falls_back(after))
                }
            };
            if variable_name(name) {
                found.push((name.to_owned(), optional));
            }
        }
    }
    found
}

/// A line of an example file: its name and value.
fn example_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (name, value) = line.split_once('=')?;
    let name = name.trim();
    let mut value = value.trim();
    if let Some((before, _)) = value.split_once(" #") {
        value = before.trim_end();
    }
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|v| v.strip_suffix(quote))
        {
            value = inner;
        }
    }
    Some((name, value))
}

fn variables(dir: &Path, files: &[String]) -> HostrixResult<Vec<EnvNeed>> {
    let mut found: BTreeMap<String, EnvNeed> = BTreeMap::new();
    let mut note = |name: &str, required: bool, example: Option<&str>, place: &str| {
        let need = found.entry(name.to_owned()).or_insert_with(|| EnvNeed {
            name: name.to_owned(),
            required: false,
            secret: looks_secret(name),
            own: own_key(name),
            example: None,
            found_in: Vec::new(),
        });
        need.required |= required;
        if need.example.is_none() && !need.secret {
            need.example = example.filter(|v| !v.is_empty()).map(str::to_owned);
        }
        if need.found_in.len() < MAX_PLACES && !need.found_in.iter().any(|p| p == place) {
            need.found_in.push(place.to_owned());
        }
    };
    for file in EXAMPLE_FILES {
        if let Some(text) = read_text(dir, file)? {
            for (name, value) in text.lines().filter_map(example_line) {
                if variable_name(name) {
                    let asked = value.is_empty() || stands_for(value);
                    note(name, asked, (!asked).then_some(value), file);
                }
            }
        }
    }
    for file in files {
        let Some(language) = language(file) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(dir.join(file)) else {
            continue;
        };
        for (name, optional) in read_in(&text, language) {
            note(&name, !optional, None, file);
        }
    }
    Ok(found.into_values().collect())
}

/// The packages the project depends on, lower case, and the file of each.
pub(crate) fn dependencies(dir: &Path) -> HostrixResult<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    let mut files: Vec<String> = DEPENDENCY_FILES.iter().map(|f| (*f).to_owned()).collect();
    files.extend(crate::files_ending(dir, ".csproj"));
    for member in crate::elixir::members(dir)? {
        files.push(format!("{member}/mix.exs"));
    }
    for file in files {
        if let Some(mut text) = read_text(dir, &file)? {
            if file.ends_with("mix.exs") {
                text = crate::elixir::code(&text);
            }
            for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || "_.-/@".contains(c))) {
                let token = token.trim_matches(|c| c == '.' || c == '/');
                if !token.is_empty() {
                    found
                        .entry(token.to_ascii_lowercase())
                        .or_insert_with(|| file.clone());
                }
            }
        }
    }
    Ok(found)
}

/// What a bot is made with, and what is made to answer visitors.
const BOTS: &[&str] = &[
    // JavaScript.
    "discord.js",
    "eris",
    "oceanic.js",
    "@sapphire/framework",
    "telegraf",
    "grammy",
    "node-telegram-bot-api",
    "whatsapp-web.js",
    "tmi.js",
    "mineflayer",
    // Python.
    "discord.py",
    "discord",
    "py-cord",
    "nextcord",
    "disnake",
    "hikari",
    "aiogram",
    "python-telegram-bot",
    "pytelegrambotapi",
    "telethon",
    "pyrogram",
    "twitchio",
    // Ruby, PHP, Rust, Go, Java, .NET, Elixir.
    "discordrb",
    "telegram-bot-ruby",
    "team-reflex/discord-php",
    "serenity",
    "poise",
    "teloxide",
    "twilight-gateway",
    "github.com/bwmarrin/discordgo",
    "github.com/go-telegram-bot-api/telegram-bot-api/v5",
    "gopkg.in/telebot.v3",
    "discord.net",
    "dsharpplus",
    "telegram.bot",
    "nostrum",
];
const PAGES: &[&str] = &[
    "express",
    "fastify",
    "koa",
    "hono",
    "@hapi/hapi",
    "@nestjs/core",
    "next",
    "nuxt",
    "astro",
    "vite",
    "@sveltejs/kit",
    "@remix-run/node",
    "react-router",
    "polka",
    "restify",
    "h3",
    "flask",
    "fastapi",
    "django",
    "starlette",
    "quart",
    "sanic",
    "tornado",
    "bottle",
    "falcon",
    "streamlit",
    "gradio",
    "uvicorn",
    "gunicorn",
    "sinatra",
    "rails",
    "hanami",
    "roda",
    "puma",
    "laravel/framework",
    "symfony/framework-bundle",
    "slim/slim",
    "axum",
    "actix-web",
    "rocket",
    "warp",
    "hyper",
    "github.com/gin-gonic/gin",
    "github.com/labstack/echo/v4",
    "github.com/gofiber/fiber/v2",
    "github.com/go-chi/chi/v5",
    "phoenix",
    "bandit",
    "plug_cowboy",
];

/// The library that says that the project is a bot, and nothing else.
fn bot(deps: &BTreeMap<String, String>, hints: &Hints) -> Option<String> {
    let has = |all: &[&'static str]| all.iter().find(|name| deps.contains_key(**name)).copied();
    if hints.port.is_some() || hints.health.is_some() || has(PAGES).is_some() {
        return None;
    }
    has(BOTS).map(str::to_owned)
}

/// The processes of the project beside its web one.
pub(crate) fn processes(dir: &Path) -> HostrixResult<BTreeMap<String, String>> {
    let all = crate::procfile(dir)?.into_iter();
    Ok(all.filter(|(name, _)| name != "web").collect())
}

fn storage(
    dir: &Path,
    detection: &Detection,
    deps: &BTreeMap<String, String>,
) -> HostrixResult<Vec<StorageNeed>> {
    const SQLITE: &[&str] = &[
        "sqlite",
        "sqlite3",
        "better-sqlite3",
        "rusqlite",
        "libsqlite3-sys",
        "aiosqlite",
        "github.com/mattn/go-sqlite3",
        "modernc.org/sqlite",
        "microsoft.data.sqlite",
        "sqlite-jdbc",
        "exqlite",
        "ecto_sqlite3",
    ];
    let mut found: Vec<StorageNeed> = Vec::new();
    let mut add = |name: &str, path: &str, reason: String| {
        if !found.iter().any(|s| s.path == path || s.name == name) {
            found.push(StorageNeed {
                name: name.to_owned(),
                path: path.to_owned(),
                reason,
            });
        }
    };
    let framework = detection
        .framework
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();

    let sqlite_file = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.ends_with(".sqlite") || n.ends_with(".sqlite3") || n.ends_with(".db"));
    let django_sqlite = crate::python::settings_text(dir)?
        .is_some_and(|text| text.contains("django.db.backends.sqlite3"));
    let rails_sqlite =
        read_text(dir, "config/database.yml")?.is_some_and(|text| text.contains("sqlite3"));
    let sqlite_reason =
        if let Some((package, file)) = SQLITE.iter().find_map(|p| deps.get(*p).map(|f| (*p, f))) {
            Some(format!("{package} in {file}"))
        } else if django_sqlite {
            Some("the Django settings use SQLite".to_owned())
        } else if rails_sqlite {
            Some("config/database.yml uses SQLite".to_owned())
        } else {
            sqlite_file.map(|file| format!("{file} in the repository"))
        };
    // It has its own folders for them.
    let strapi = deps.contains_key("@strapi/strapi");
    if strapi {
        let uploads = "Strapi keeps the files people send in public/uploads/".to_owned();
        add("uploads", "/app/public/uploads", uploads);
    }
    if let Some(why) = sqlite_reason.as_ref().filter(|_| strapi) {
        let why = format!("Strapi keeps its SQLite database ({why}) in .tmp/");
        add("data", "/app/.tmp", why);
    } else if let Some(why) = sqlite_reason {
        add(
            "data",
            "/app/data",
            format!(
                "a SQLite database ({why}): keep its file in /app/data, or it is lost at each release"
            ),
        );
    }

    if framework.contains("laravel") {
        add(
            "storage",
            "/app/storage",
            "Laravel keeps uploads, sessions and logs in storage/".to_owned(),
        );
    }
    if framework.contains("rails")
        && read_text(dir, "config/storage.yml")?.is_some_and(|text| text.contains("Disk"))
    {
        add(
            "storage",
            "/app/storage",
            "Active Storage keeps files on disk (config/storage.yml)".to_owned(),
        );
    }
    if framework.contains("django")
        && crate::python::settings_text(dir)?.is_some_and(|text| text.contains("MEDIA_ROOT"))
    {
        add(
            "media",
            "/app/media",
            "the Django settings set MEDIA_ROOT: the files people upload".to_owned(),
        );
    }
    for folder in ["uploads", "public/uploads", "storage/uploads"] {
        if dir.join(folder).is_dir() {
            add(
                "uploads",
                &format!("/app/{folder}"),
                format!("an {folder}/ folder: the files people upload"),
            );
        }
    }
    if let Some(text) = read_text(dir, "Dockerfile")? {
        for path in dockerfile_volumes(&text) {
            let name: String = path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .take(32)
                .collect();
            let name = if name.is_empty() {
                "data".to_owned()
            } else {
                name
            };
            add(&name, &path, format!("VOLUME {path} in the Dockerfile"));
        }
    }
    Ok(found)
}

/// What one file of a project, named `name`, says: the variables it reads
/// (each with whether it is required) and, for a Dockerfile, its volumes.
/// The variables of an example file are required when left empty.
pub fn read_file(name: &str, text: &str) -> (Vec<(String, bool)>, Vec<String>) {
    if name == "Dockerfile" {
        return (Vec::new(), dockerfile_volumes(text));
    }
    if EXAMPLE_FILES.contains(&name) {
        let variables = text
            .lines()
            .filter_map(example_line)
            .filter(|(name, _)| variable_name(name))
            .map(|(name, value)| (name.to_owned(), value.is_empty()))
            .collect();
        return (variables, Vec::new());
    }
    let variables = language(name)
        .map(|language| {
            read_in(text, language)
                .into_iter()
                .map(|(name, optional)| (name, !optional))
                .collect()
        })
        .unwrap_or_default();
    (variables, Vec::new())
}

/// The paths of the `VOLUME` instructions of a Dockerfile.
fn dockerfile_volumes(text: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line
            .split_once(char::is_whitespace)
            .filter(|(word, _)| word.eq_ignore_ascii_case("VOLUME"))
            .map(|(_, rest)| rest.trim())
        else {
            continue;
        };
        let paths: Vec<String> = if rest.starts_with('[') {
            serde_json::from_str(rest).unwrap_or_default()
        } else {
            rest.split_whitespace().map(str::to_owned).collect()
        };
        for path in paths {
            if path.starts_with('/') && path != "/" && !path.contains("..") && !path.contains(':') {
                found.insert(path);
            }
        }
    }
    found.into_iter().collect()
}

/// What an instance of `detection` usually takes.
fn resources(detection: &Detection, hints: &Hints) -> Option<ResourceNeed> {
    if detection.stack == Stack::Static || (hints.run.is_none() && hints.output.is_some()) {
        return None;
    }
    let framework = detection
        .framework
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let heavy = |names: &[&str]| names.iter().any(|n| framework.contains(n));
    let (memory_mib, cpu_millis, what) = match detection.stack {
        Stack::Rust | Stack::Go | Stack::Rythme => (128, 500, "a compiled program"),
        Stack::Node if heavy(&["next", "nuxt", "nest", "remix", "sveltekit", "react-router"]) => {
            (512, 1000, "a Node.js framework that renders on the server")
        }
        Stack::Node => (256, 500, "a Node.js server"),
        Stack::Python if heavy(&["django"]) => (384, 500, "a Django application and its workers"),
        Stack::Python => (256, 500, "a Python server and its workers"),
        Stack::Php if heavy(&["laravel", "symfony"]) => (384, 500, "a PHP framework"),
        Stack::Php => (256, 500, "a PHP server"),
        Stack::Ruby if heavy(&["rails"]) => (512, 1000, "a Rails application"),
        Stack::Ruby => (384, 500, "a Ruby server"),
        Stack::Java if heavy(&["quarkus", "micronaut"]) => (512, 1000, "a compact Java framework"),
        Stack::Java => (1024, 1000, "a Java virtual machine"),
        Stack::Elixir => (384, 500, "an Elixir application"),
        Stack::Dotnet => (384, 1000, "an ASP.NET Core application"),
        Stack::Docker => (256, 500, "a container whose needs are unknown"),
        Stack::Static | Stack::Wasm => return None,
    };
    Some(ResourceNeed {
        memory_mib,
        cpu_millis,
        reason: format!(
            "{what} usually takes about {memory_mib} MiB and {} CPU",
            f64::from(cpu_millis) / 1000.0
        ),
    })
}

mod services;
#[cfg(test)]
mod tests;
