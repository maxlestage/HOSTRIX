//! The services a project talks to: said by the addresses its examples give,
//! by its ORM, else by the packages it depends on.

use std::collections::BTreeMap;
use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;

use super::{EXAMPLE_FILES, EnvNeed, Service, ServiceNeed, example_line, variable_name};
use crate::read_text;

/// How the address of `service` is called, besides its usual name.
const fn names(service: Service) -> &'static [&'static str] {
    match service {
        Service::Postgresql => &[
            "DATABASE_URL",
            "POSTGRES_URL",
            "POSTGRESQL_URL",
            "POSTGRES_URI",
            "PG_URL",
            "DB_URL",
            "DATABASE_URI",
            "SQLALCHEMY_DATABASE_URI",
        ],
        Service::Mysql => &[
            "DATABASE_URL",
            "MYSQL_URL",
            "MARIADB_URL",
            "DB_URL",
            "DATABASE_URI",
            "SQLALCHEMY_DATABASE_URI",
        ],
        Service::Redis => &["REDIS_URL", "REDIS_URI", "VALKEY_URL", "CACHE_URL"],
        Service::Mongodb => &[
            "MONGODB_URI",
            "MONGODB_URL",
            "MONGO_URL",
            "MONGO_URI",
            "DATABASE_URL",
            "DATABASE_URI",
        ],
        Service::Rabbitmq => &["AMQP_URL", "RABBITMQ_URL", "CLOUDAMQP_URL"],
        Service::Smtp => &["SMTP_URL", "MAILER_DSN", "MAILER_URL"],
    }
}

/// The service that an address is one of.
fn of_address(value: &str) -> Option<Service> {
    let (scheme, _) = value.split_once("://")?;
    // `postgresql+asyncpg://`, `mongodb+srv://`
    let scheme = scheme.split('+').next()?;
    match scheme {
        "postgres" | "postgresql" => Some(Service::Postgresql),
        "mysql" | "mysql2" | "mariadb" => Some(Service::Mysql),
        "redis" | "rediss" | "valkey" => Some(Service::Redis),
        "mongodb" => Some(Service::Mongodb),
        "amqp" | "amqps" => Some(Service::Rabbitmq),
        "smtp" | "smtps" => Some(Service::Smtp),
        _ => None,
    }
}

/// The engine that an ORM or a framework calls so.
fn of_provider(name: &str) -> Option<Service> {
    match name {
        "postgresql" | "postgres" | "pgsql" => Some(Service::Postgresql),
        "mysql" | "mariadb" => Some(Service::Mysql),
        "mongodb" => Some(Service::Mongodb),
        _ => None,
    }
}

/// What the schema of Prisma says: its provider, and the variable of its
/// address when it names one.
fn prisma(dir: &Path) -> HostrixResult<Option<ServiceNeed>> {
    for file in [
        "prisma/schema.prisma",
        "prisma/schema/schema.prisma",
        "schema.prisma",
    ] {
        let Some(text) = read_text(dir, file)? else {
            continue;
        };
        let Some((_, source)) = text
            .split_once("\ndatasource ")
            .or_else(|| text.strip_prefix("datasource ").map(|rest| ("", rest)))
        else {
            continue;
        };
        let source = source.split('}').next().unwrap_or_default();
        let given = |name: &str| {
            source.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == name).then(|| value.trim())
            })
        };
        let quoted = |value: &str| value.split('"').nth(1).map(str::to_owned);
        let provider = given("provider").and_then(quoted);
        let Some(service) = provider.as_deref().and_then(of_provider) else {
            return Ok(None);
        };
        let variable = given("url")
            .filter(|url| url.starts_with("env("))
            .and_then(quoted)
            .filter(|name| variable_name(name));
        return Ok(Some(ServiceNeed {
            service,
            variable: variable.unwrap_or_else(|| "DATABASE_URL".to_owned()),
            reason: format!("{} in {file}", provider.unwrap_or_default()),
        }));
    }
    Ok(None)
}

/// What the examples of the variables say, by an address or by the name of a
/// connection of Laravel.
fn examples(dir: &Path) -> HostrixResult<Vec<ServiceNeed>> {
    let mut found = Vec::new();
    // Symfony keeps the values of the development in the repository.
    // Laravel before 11 calls the address of its database otherwise.
    let laravel = read_text(dir, "config/database.php")?.unwrap_or_default();
    let older = laravel.contains("'DATABASE_URL'") && !laravel.contains("'DB_URL'");
    let of_laravel = if older { "DATABASE_URL" } else { "DB_URL" };
    let symfony = dir.join("bin/console").is_file();
    let own = symfony.then_some(".env").into_iter();
    for file in EXAMPLE_FILES.iter().copied().chain(own) {
        let Some(text) = read_text(dir, file)? else {
            continue;
        };
        for (name, value) in text.lines().filter_map(example_line) {
            let (service, variable) = match name {
                "DB_CONNECTION" => (of_provider(value), of_laravel),
                _ => (of_address(value), name),
            };
            if let Some(service) = service
                && variable_name(variable)
            {
                found.push(ServiceNeed {
                    service,
                    variable: variable.to_owned(),
                    reason: format!("{name} in {file}"),
                });
            }
        }
    }
    Ok(found)
}

/// The services of the project in `dir`, that depends on `deps` and reads
/// `env`: each once, in order.
pub(super) fn services(
    dir: &Path,
    deps: &BTreeMap<String, String>,
    env: &[EnvNeed],
) -> HostrixResult<Vec<ServiceNeed>> {
    let mut said: Vec<ServiceNeed> = prisma(dir)?.into_iter().collect();
    said.extend(examples(dir)?);
    let read = |name: &&&str| env.iter().any(|one| one.name == **name);
    said.extend(Service::ALL.into_iter().filter_map(|service| {
        let mut packages = service.packages().iter();
        let (package, file) = packages.find_map(|p| deps.get(*p).map(|file| (*p, file)))?;
        // As the project calls it, when it is known.
        let variable = names(service).iter().find(read).copied();
        Some(ServiceNeed {
            service,
            variable: variable.unwrap_or(service.variable()).to_owned(),
            reason: format!("{package} in {file}"),
        })
    }));
    let once = |service| said.iter().find(|one| one.service == service).cloned();
    Ok(Service::ALL.into_iter().filter_map(once).collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The services of a project, each with its variable.
    fn of(files: &[(&str, &str)]) -> Vec<(Service, String)> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let found = crate::analyze(dir.path(), None).unwrap().needs.services;
        found.into_iter().map(|s| (s.service, s.variable)).collect()
    }

    fn one(service: Service, variable: &str) -> Vec<(Service, String)> {
        vec![(service, variable.to_owned())]
    }

    #[test]
    fn a_service_is_said_by_what_the_project_is_made_with() {
        let package = |name: &str| {
            let text =
                format!(r#"{{"scripts":{{"start":"node a"}},"dependencies":{{"{name}":"1"}}}}"#);
            of(&[("package.json", &text)])
        };
        assert_eq!(
            package("@prisma/adapter-pg"),
            one(Service::Postgresql, "DATABASE_URL")
        );
        assert_eq!(package("bullmq"), one(Service::Redis, "REDIS_URL"));
        assert_eq!(package("express"), []);
        let go = "module shop\n\ngo 1.26\n\nrequire gorm.io/driver/mysql v1.6.0\n";
        assert_eq!(
            of(&[("go.mod", go), ("main.go", "")]),
            one(Service::Mysql, "DATABASE_URL")
        );
    }

    #[test]
    fn the_schema_of_prisma_names_its_database() {
        let package = (
            "package.json",
            r#"{"scripts":{"start":"node a"},"dependencies":{"@prisma/client":"6"}}"#,
        );
        let schema = |source: &str| {
            let text = format!(
                "generator client {{\n  provider = \"prisma-client-js\"\n}}\n\ndatasource db {{\n{source}\n}}\n"
            );
            of(&[package, ("prisma/schema.prisma", &text)])
        };
        assert_eq!(
            schema("  provider = \"postgresql\"\n  url      = env(\"POSTGRES_PRISMA_URL\")"),
            one(Service::Postgresql, "POSTGRES_PRISMA_URL")
        );
        assert_eq!(
            schema("  provider = \"mysql\""),
            one(Service::Mysql, "DATABASE_URL")
        );
        assert_eq!(
            schema("  provider = \"sqlite\"\n  url = \"file:./dev.db\""),
            []
        );
    }

    #[test]
    fn the_examples_say_the_service_and_its_variable() {
        let package = (
            "package.json",
            r#"{"scripts":{"start":"node a"},"dependencies":{"ioredis":"5"}}"#,
        );
        let example = "DB=postgresql+asyncpg://me:secret@localhost/shop\nQUEUE=redis://localhost\nSITE=https://example.com\n";
        assert_eq!(
            of(&[package, (".env.example", example)]),
            [
                (Service::Postgresql, "DB".to_owned()),
                (Service::Redis, "QUEUE".to_owned())
            ]
        );
        let laravel = [
            (
                "composer.json",
                r#"{"require":{"laravel/framework":"^12"}}"#,
            ),
            ("artisan", ""),
        ];
        for (connection, wanted) in [
            ("pgsql", one(Service::Postgresql, "DB_URL")),
            ("mysql", one(Service::Mysql, "DB_URL")),
            ("sqlite", Vec::new()),
        ] {
            let example = format!("APP_NAME=Shop\nDB_CONNECTION={connection}\n");
            let files = [&laravel[..], &[(".env.example", example.as_str())]].concat();
            assert_eq!(of(&files), wanted, "{connection}");
        }
        let older = [
            (".env.example", "DB_CONNECTION=mysql\n"),
            ("config/database.php", "'url' => env('DATABASE_URL'),"),
        ];
        let files = [&laravel[..], &older[..]].concat();
        assert_eq!(of(&files), one(Service::Mysql, "DATABASE_URL"));
        // The name that the code reads.
        let code = ("a.js", "connect(process.env.REDIS_URI);");
        assert_eq!(of(&[package, code]), one(Service::Redis, "REDIS_URI"));
    }
}
