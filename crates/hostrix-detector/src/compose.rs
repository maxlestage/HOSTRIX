//! What a `compose.yaml` says of a project made for Docker Compose.
//!
//! HOSTRIX does not run it: the application goes as any other, and what is
//! around it in the file is what it needs here too. The service that is built
//! from the project gives its variables, its volumes and its port; those made
//! of a known image (PostgreSQL, MySQL, Redis, MongoDB, RabbitMQ) are the
//! services it talks to. A folder of the machine mounted in a container is for
//! the developer, and left out; so is the address of another service of the
//! file, that has no meaning here.

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::needs::{Service, ServiceNeed, StorageNeed};
use crate::read_text;

/// Its names, the one Docker Compose prefers first.
const FILES: &[&str] = &[
    "compose.yaml",
    "compose.yml",
    "docker-compose.yaml",
    "docker-compose.yml",
];

/// What the file says of the project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compose {
    /// The file.
    pub file: String,
    /// The variables given to the project, with their value when it holds
    /// here as well.
    pub env: Vec<(String, Given)>,
    /// The volumes of the project.
    pub storage: Vec<StorageNeed>,
    /// The services beside it.
    pub services: Vec<ServiceNeed>,
    /// The port it listens on in its container.
    pub port: Option<u16>,
    /// The Dockerfile it is built with, relative to it, and the stage of it,
    /// unless they are for the development.
    pub dockerfile: Option<(String, Option<String>)>,
    /// The commands of the other services built from the project.
    pub beside: Vec<(String, String)>,
}

/// What a variable is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    /// This value.
    Value(String),
    /// What each developer says, on their machine.
    ByEach,
    /// The address, or another thing, of a service of the file.
    OfService,
}

/// What the compose file in `dir` says of the project in its folder `root`
/// (`.`): `None` without such a file, or when it does not read.
pub fn read(dir: &Path, root: &str) -> HostrixResult<Option<Compose>> {
    for file in FILES {
        let Some(text) = read_text(dir, file)? else {
            continue;
        };
        // Its own tool says what is wrong with it: here, it says nothing.
        let Ok(all) = serde_saphyr::from_str::<Value>(&text) else {
            return Ok(None);
        };
        return Ok(all
            .get("services")
            .and_then(Value::as_object)
            .map(|services| of(file, services, root)));
    }
    Ok(None)
}

type Services = serde_json::Map<String, Value>;

fn of(file: &str, services: &Services, root: &str) -> Compose {
    let mut said = Compose {
        file: file.to_owned(),
        ..Compose::default()
    };
    let built: Vec<(&Value, String)> = services
        .values()
        .filter_map(|service| Some((service, context(service)?)))
        .collect();
    // Of several made of the project, the one that is reached; the others work
    // beside it.
    let mine = || built.iter().filter(|(_, context)| context == clean(root));
    let here = mine()
        .find(|(service, _)| port(service).is_some())
        .or_else(|| mine().find(|(service, _)| command(service).is_none()))
        .or_else(|| mine().next());
    // Alone to be built, it is the project, wherever it is said to be.
    let own = here.or(match built.as_slice() {
        [one] => Some(one),
        _ => None,
    });
    if let Some((service, _)) = own {
        said.env = environment(service, services);
        said.dockerfile = dockerfile(service);
        said.storage = volumes(service, file);
        said.port = port(service);
        said.beside = beside(services, service);
    }
    for (name, service) in services {
        let Some((kind, image)) = known(service) else {
            continue;
        };
        if said.services.iter().any(|s| s.service == kind) {
            continue;
        }
        said.services.push(ServiceNeed {
            service: kind,
            variable: address_of(own.map(|(service, _)| *service), name)
                .unwrap_or_else(|| kind.variable().to_owned()),
            reason: format!("{name} ({image}) in {file}"),
        });
    }
    said.services.sort_by_key(|s| s.service);
    said
}

/// What a word of the name, or of the command, of a service for the developer
/// is.
const OF_DEVELOPER: &[&str] = &[
    "dev",
    "development",
    "local",
    "test",
    "tests",
    "debug",
    "lint",
    "watch",
];

/// Whether `text` says that it is for the development.
fn of_developer(text: &str) -> bool {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| OF_DEVELOPER.contains(&word))
}

/// The commands of the services made of what `own` is, that are not reached
/// and always run.
fn beside(services: &Services, own: &Value) -> Vec<(String, String)> {
    let image = own.get("image").and_then(Value::as_str);
    services
        .iter()
        .filter(|(name, service)| {
            let same = match context(service) {
                Some(folder) => context(own).as_deref() == Some(folder.as_str()),
                None => image.is_some() && service.get("image").and_then(Value::as_str) == image,
            };
            same && !std::ptr::eq(*service, own)
                && port(service).is_none()
                // Started when asked only.
                && service.get("profiles").is_none()
                && !of_developer(name)
        })
        .filter_map(|(name, service)| {
            let command = command(service)?;
            (!of_developer(&command)).then(|| (name.clone(), command))
        })
        .collect()
}

/// The command of `service`, as a shell reads it.
fn command(service: &Value) -> Option<String> {
    let plain = |word: &str| {
        let usual = |c: char| c.is_ascii_alphanumeric() || "-_./:=,@%+".contains(c);
        !word.is_empty() && word.chars().all(usual)
    };
    let said = match service.get("command")? {
        Value::String(line) => line.split_whitespace().collect::<Vec<_>>().join(" "),
        Value::Array(words) => {
            let words = words.iter().map(|word| {
                let word = text(word)?;
                Some(match plain(&word) {
                    true => word,
                    false => format!("'{}'", word.replace('\'', r"'\''")),
                })
            });
            words.collect::<Option<Vec<_>>>()?.join(" ")
        }
        _ => return None,
    };
    // What the file gives by a variable is of the machine of each.
    (!said.is_empty() && !said.contains('$')).then_some(said)
}

/// `./api/` is `api`, and the folder itself is `.`.
fn clean(folder: &str) -> &str {
    match folder.trim_start_matches("./").trim_end_matches('/') {
        "" => ".",
        folder => folder,
    }
}

/// The folder `service` is built from.
fn context(service: &Value) -> Option<String> {
    let build = service.get("build")?;
    let folder = build
        .as_str()
        .or_else(|| build.get("context")?.as_str())
        .unwrap_or(".");
    Some(clean(folder).to_owned())
}

/// The Dockerfile `service` names, and its stage: neither for the
/// development, nor outside of the folder it is built from.
fn dockerfile(service: &Value) -> Option<(String, Option<String>)> {
    let build = service.get("build")?;
    let file = clean(build.get("dockerfile")?.as_str()?);
    let stage = build.get("target").and_then(Value::as_str);
    let inside = !file.starts_with('/') && file.split('/').all(|part| part != "..");
    (inside && !of_developer(file) && !stage.is_some_and(of_developer))
        .then(|| (file.to_owned(), stage.map(str::to_owned)))
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(yes) => Some(yes.to_string()),
        _ => None,
    }
}

/// The variables of `service`: a table, or a list of `NAME=value`.
fn pairs(service: &Value) -> Vec<(String, Option<String>)> {
    match service.get("environment") {
        Some(Value::Object(table)) => table
            .iter()
            .map(|(name, value)| (name.clone(), text(value)))
            .collect(),
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(Value::as_str)
            .map(|line| match line.split_once('=') {
                Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
                None => (line.to_owned(), None),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn environment(service: &Value, services: &Services) -> Vec<(String, Given)> {
    pairs(service)
        .into_iter()
        .map(|(name, value)| {
            let given = match value.filter(|value| !value.is_empty()) {
                None => Given::ByEach,
                Some(value) if services.keys().any(|other| mentions(&value, other)) => {
                    Given::OfService
                }
                Some(value) if value.contains('$') => match fallback(&value) {
                    Some(value) => Given::Value(value),
                    None => Given::ByEach,
                },
                Some(value) => Given::Value(value),
            };
            (name, given)
        })
        .collect()
}

/// `${NAME:-value}` alone: `value`.
fn fallback(value: &str) -> Option<String> {
    let inside = value.strip_prefix("${")?.strip_suffix('}')?;
    let (_, value) = inside.split_once(":-").or_else(|| inside.split_once('-'))?;
    (!value.is_empty() && !value.contains('$')).then(|| value.to_owned())
}

/// Whether `value` reaches the service `name`: its name alone, or where the
/// name of a server is in an address (`redis://cache:6379`, `db:5432`).
fn mentions(value: &str, name: &str) -> bool {
    value == name
        || value.match_indices(name).any(|(at, _)| {
            let (before, after) = (&value[..at], &value[at + name.len()..]);
            let starts = before.ends_with("://")
                || before.ends_with('@')
                || before.ends_with(',')
                || (before.is_empty() && after.starts_with(':'));
            starts && (after.is_empty() || after.starts_with([':', '/', ',', '?']))
        })
}

/// The variable by which `service` is given the whole address of `other`.
fn address_of(service: Option<&Value>, other: &str) -> Option<String> {
    pairs(service?).into_iter().find_map(|(name, value)| {
        let value = value?;
        (value.contains("://") && mentions(&value, other)).then_some(name)
    })
}

/// The volumes of `service` that have a name; not the folders of the machine
/// (`./src:/app`), nor those without one (`/app/node_modules`).
fn volumes(service: &Value, file: &str) -> Vec<StorageNeed> {
    let list = service.get("volumes").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|volume| {
            let (name, path) = match volume {
                Value::String(line) => {
                    let mut parts = line.split(':');
                    (parts.next()?.to_owned(), parts.next()?.to_owned())
                }
                _ if volume.get("type").and_then(Value::as_str) == Some("volume") => {
                    (text(volume.get("source")?)?, text(volume.get("target")?)?)
                }
                _ => return None,
            };
            let named = name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            (named && !name.is_empty() && path.starts_with('/')).then(|| StorageNeed {
                reason: format!("the volume {name} in {file}"),
                name: name.to_ascii_lowercase().replace('_', "-"),
                path,
            })
        })
        .collect()
}

/// The port in the container of the first `service` publishes: `8080:3000`,
/// `127.0.0.1:8080:3000/tcp`, `3000`, `target: 3000`.
fn port(service: &Value) -> Option<u16> {
    let of = |list: &str| {
        let one = service.get(list)?.as_array()?.first()?;
        let said = text(one.get("target").unwrap_or(one))?;
        let inside = said.rsplit(':').next()?;
        inside.split('/').next()?.parse().ok()
    };
    of("ports").or_else(|| of("expose"))
}

/// The service an image is, and the image (`postgres:17`).
fn known(service: &Value) -> Option<(Service, String)> {
    let image = service.get("image")?.as_str()?;
    let name = image.split('@').next()?;
    let last = name.rsplit('/').next()?.split(':').next()?;
    let kind = match last {
        "postgres" | "postgresql" | "postgis" | "pgvector" | "timescaledb" => Service::Postgresql,
        "mysql" | "mariadb" | "percona" => Service::Mysql,
        "redis" | "valkey" | "redis-stack" | "redis-stack-server" | "keydb" => Service::Redis,
        "mongo" | "mongodb" => Service::Mongodb,
        "rabbitmq" => Service::Rabbitmq,
        _ => return None,
    };
    Some((kind, name.to_owned()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn said(text: &str, root: &str) -> Compose {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("docker-compose.yml"), text).unwrap();
        read(dir.path(), root).unwrap().unwrap()
    }

    #[test]
    fn the_dockerfile_it_names() {
        let named = |build: &str| {
            let text = format!("services: {{ web: {{ build: {{ context: ., {build} }} }} }}");
            said(&text, ".").dockerfile
        };
        assert_eq!(
            named("dockerfile: ./docker/Dockerfile, target: production"),
            Some((
                "docker/Dockerfile".to_owned(),
                Some("production".to_owned())
            ))
        );
        for of_no_use in [
            "target: production",
            "dockerfile: docker/dev.Dockerfile",
            "dockerfile: docker/Dockerfile, target: development",
            "dockerfile: ../Dockerfile",
            "dockerfile: /etc/Dockerfile",
        ] {
            assert_eq!(named(of_no_use), None, "{of_no_use}");
        }
    }

    const SHOP: &str = "
x-common: &common
  restart: always
services:
  web:
    <<: *common
    build:
      context: ./
    ports: ['127.0.0.1:8080:3000/tcp']
    environment:
      DB: postgres://shop:pw@db:5432/shop
      CACHE_HOST: cache
      LOG_LEVEL: debug
      REGION: ${REGION:-eu}
      API_KEY: ${API_KEY}
      EMPTY:
      WORKERS: 4
    volumes:
      - ./src:/app/src
      - /app/node_modules
      - user_files:/app/files:rw
      - { type: volume, source: cache, target: /cache }
  db:
    image: docker.io/library/postgres:17-alpine
    volumes: ['pg:/var/lib/postgresql/data']
  cache:
    image: valkey/valkey
  mail:
    image: axllent/mailpit
";

    #[test]
    fn what_is_around_a_project() {
        let shop = said(SHOP, ".");
        assert_eq!(shop.port, Some(3000));
        let given = |name: &str| {
            let found = shop.env.iter().find(|(known, _)| known == name);
            found.unwrap().1.clone()
        };
        assert_eq!(given("DB"), Given::OfService);
        assert_eq!(given("CACHE_HOST"), Given::OfService);
        assert_eq!(given("LOG_LEVEL"), Given::Value("debug".into()));
        assert_eq!(given("REGION"), Given::Value("eu".into()));
        assert_eq!(given("API_KEY"), Given::ByEach);
        assert_eq!(given("EMPTY"), Given::ByEach);
        assert_eq!(given("WORKERS"), Given::Value("4".into()));
        let volumes: Vec<_> = shop
            .storage
            .iter()
            .map(|s| (s.name.as_str(), s.path.as_str()))
            .collect();
        assert_eq!(volumes, [("user-files", "/app/files"), ("cache", "/cache")]);
        let services: Vec<_> = shop
            .services
            .iter()
            .map(|s| (s.service, s.variable.as_str(), s.reason.as_str()))
            .collect();
        assert_eq!(
            services,
            [
                (
                    Service::Postgresql,
                    "DB",
                    "db (docker.io/library/postgres:17-alpine) in docker-compose.yml"
                ),
                (
                    Service::Redis,
                    "REDIS_URL",
                    "cache (valkey/valkey) in docker-compose.yml"
                ),
            ]
        );
    }

    #[test]
    fn what_works_beside_a_project() {
        let shop = said(
            r#"
services:
  beat: { build: ., command: [celery, -A, shop, beat, -l, "a b"] }
  celery: { build: ., command: "celery -A shop worker" }
  api: { build: ., command: "gunicorn shop", ports: ['8000:8000'], environment: { A: 1 } }
  migrate: { build: ., command: python manage.py migrate }
  shell: { build: ., command: bash, profiles: [tools] }
  test: { build: ., command: pytest }
  watch: { build: ., command: npm run dev }
  other: { build: ./other, command: "./other" }
  flower: { build: ., command: celery flower, ports: ['5555'] }
  each: { build: ., command: "celery -c ${COUNT}" }
"#,
            ".",
        );
        // The one that is reached, wherever it is written.
        assert_eq!(shop.port, Some(8000));
        assert_eq!(shop.env.len(), 1);
        let beside: Vec<_> = shop
            .beside
            .iter()
            .map(|(name, command)| (name.as_str(), command.as_str()))
            .collect();
        assert_eq!(
            beside,
            [
                ("beat", "celery -A shop beat -l 'a b'"),
                ("celery", "celery -A shop worker"),
                ("migrate", "python manage.py migrate"),
            ]
        );
        // Several of the same image, made once.
        let once = said(
            "services: { a: { image: shop, command: run }, web: { image: shop, build: . } }",
            ".",
        );
        assert_eq!(once.beside, [("a".to_owned(), "run".to_owned())]);
    }

    #[test]
    fn each_project_has_its_own_service() {
        let two = "
services:
  api: { build: ./api, environment: ['PORT=1', 'A=b=c', 'TOKEN'], expose: [9000] }
  front: { build: { context: front }, ports: [{ target: 4000, published: 80 }] }
  db: { image: 'mongo@sha256:0123' }
  nothing:
";
        let api = said(two, "api");
        assert_eq!(api.port, Some(9000));
        assert_eq!(api.env[1], ("A".into(), Given::Value("b=c".into())));
        assert_eq!(api.env[2], ("TOKEN".into(), Given::ByEach));
        assert_eq!(said(two, "front/").port, Some(4000));
        // Which of the two it is cannot be known; the database is there.
        let other = said(two, ".");
        assert_eq!((other.port, other.env.len()), (None, 0));
        assert_eq!(other.services[0].service, Service::Mongodb);
    }

    #[test]
    fn a_file_that_does_not_read_says_nothing() {
        for text in ["services: [", "services: web", "- a", ""] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("compose.yaml"), text).unwrap();
            assert_eq!(read(dir.path(), ".").unwrap(), None, "{text}");
        }
        // As many copies as one wants, in a few lines: refused.
        let mut bomb = "a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n".to_owned();
        for n in 1..12 {
            let before = format!("*a{}, ", n - 1).repeat(10);
            bomb.push_str(&format!(
                "a{n}: &a{n} [{}]\n",
                before.trim_end_matches(", ")
            ));
        }
        bomb.push_str("services: {}\n");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("compose.yaml"), bomb).unwrap();
        assert_eq!(read(dir.path(), ".").unwrap(), None);
    }
}
