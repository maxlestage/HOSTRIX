//! What a project says of itself to the host it comes from: `render.yaml`,
//! `railway.toml` and `railway.json`, `fly.toml`, and the `app.json` of Heroku
//! and of Dokku. HOSTRIX runs none of them: the command that starts it and the
//! path that says it is well are followed, the rest is proposed.

use std::path::Path;

use hostrix_contracts::model::Stack;
use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::analysis::Candidate;
use crate::compose::{Compose, Given};
use crate::needs::{Service, ServiceNeed, StorageNeed};
use crate::{Finding, read_text};

/// What these files say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Elsewhere {
    /// The file.
    pub file: String,
    /// What starts it.
    pub web: Option<String>,
    /// The path that answers when it is well.
    pub health: Option<String>,
    /// The command run before each release.
    pub before: Option<String>,
    /// Its background processes, and their commands.
    pub workers: Vec<(String, String)>,
    /// The commands run at an hour: their name, the hour, the command.
    pub hours: Vec<(String, String, String)>,
    /// Its variables, its disks and its databases.
    pub around: Compose,
}

type Reader = fn(&Value, &str, &mut Elsewhere);

/// The files read, the first that says something first.
const FILES: &[(&str, Reader)] = &[
    ("render.yaml", render),
    ("railway.toml", railway),
    ("railway.json", railway),
    ("fly.toml", fly),
    ("app.json", heroku),
];

/// What the files of `dir` say of the project in its folder `root` (`.`).
/// One that does not read says nothing: its own host says what is wrong.
pub fn read(dir: &Path, root: &str) -> HostrixResult<Option<Elsewhere>> {
    for (file, reader) in FILES {
        let Some(text) = read_text(dir, file)? else {
            continue;
        };
        let all: Option<Value> = match file.rsplit('.').next() {
            Some("yaml") => serde_saphyr::from_str(&text).ok(),
            Some("toml") => toml::from_str(&text).ok(),
            _ => serde_json::from_str(&text).ok(),
        };
        let Some(all) = all else {
            continue;
        };
        let mut said = Elsewhere {
            file: (*file).to_owned(),
            ..Elsewhere::default()
        };
        said.around.file = (*file).to_owned();
        reader(&all, root, &mut said);
        let nothing = Elsewhere {
            file: said.file.clone(),
            around: Compose {
                file: said.file.clone(),
                ..Compose::default()
            },
            ..Elsewhere::default()
        };
        if said != nothing {
            return Ok(Some(said));
        }
    }
    Ok(None)
}

/// The starts that say no more than what is recognized already.
const PLAIN: &[&str] = &[
    "npm start",
    "npm run start",
    "yarn start",
    "yarn run start",
    "yarn",
    "pnpm start",
    "pnpm run start",
    "bun start",
    "bun run start",
];

/// Starts the project `chosen`, in `project`, as `said` does, when its
/// `Procfile` says nothing, and asks the path it is well at. What starts a
/// program built there is not followed: it names where that host builds it.
pub(crate) fn follow(
    project: &Path,
    said: &Elsewhere,
    chosen: &mut Candidate,
) -> HostrixResult<()> {
    let Finding { detection, hints } = &mut chosen.finding;
    let follows = matches!(detection.stack, Stack::Node | Stack::Python | Stack::Ruby);
    // Files alone need no server.
    let files_alone = hints.run.is_none() && hints.output.is_some();
    if let Some(web) = said
        .web
        .as_ref()
        .filter(|web| !PLAIN.contains(&web.as_str()))
        && follows
        && !files_alone
        && chosen.workspace.is_none()
        && crate::procfile_web(project)?.is_none()
    {
        hints.run = Some(web.clone());
        detection
            .reasons
            .push(format!("started as {} says", said.file));
    }
    if let Some(health) = &said.health {
        for hints in [Some(hints), chosen.workspace.as_mut()]
            .into_iter()
            .flatten()
        {
            hints.health.get_or_insert_with(|| health.clone());
        }
    }
    Ok(())
}

/// A text that says something.
fn text(value: Option<&Value>) -> Option<String> {
    let said = match value? {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Bool(yes) => yes.to_string(),
        _ => return None,
    };
    (!said.is_empty()).then_some(said)
}

/// A command, on one line, that is not one of the image of that host
/// (`/app/bin/server`).
fn command(value: Option<&Value>) -> Option<String> {
    let said = match value? {
        Value::Array(lines) => {
            let lines: Option<Vec<String>> = lines.iter().map(|line| text(Some(line))).collect();
            lines?.join(" && ")
        }
        one => text(Some(one))?,
    };
    (!said.is_empty() && !said.starts_with('/') && !said.contains(['\n', '\r'])).then_some(said)
}

fn path(value: Option<&Value>) -> Option<String> {
    text(value).filter(|path| path.starts_with('/'))
}

fn name_of(value: Option<&Value>) -> String {
    text(value).unwrap_or_else(|| "worker".to_owned())
}

fn list<'a>(all: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    all.get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn folder(value: Option<&Value>) -> String {
    let said = text(value).unwrap_or_default();
    match said.trim_start_matches("./").trim_matches('/') {
        "" => ".".to_owned(),
        folder => folder.to_owned(),
    }
}

fn disk(said: &mut Elsewhere, name: Option<&Value>, at: Option<&Value>) {
    let (Some(name), Some(path)) = (text(name), path(at)) else {
        return;
    };
    said.around.storage.push(StorageNeed {
        reason: format!("the disk {name} in {}", said.file),
        name: name.to_ascii_lowercase().replace('_', "-"),
        path,
    });
}

fn service(said: &mut Elsewhere, kind: Service, variable: Option<String>, name: &str) {
    if said.around.services.iter().any(|one| one.service == kind) {
        return;
    }
    let reason = format!("{name} in {}", said.file);
    said.around.services.push(ServiceNeed {
        service: kind,
        variable: variable.unwrap_or_else(|| kind.variable().to_owned()),
        reason,
    });
}

fn render(all: &Value, root: &str, said: &mut Elsewhere) {
    let kind = |service: &Value| text(service.get("type")).unwrap_or_default();
    let mut variables: Vec<(String, String)> = Vec::new();
    for one in list(all, "services").filter(|one| folder(one.get("rootDir")) == root) {
        let start = || command(one.get("startCommand").or_else(|| one.get("dockerCommand")));
        let name = name_of(one.get("name"));
        match kind(one).as_str() {
            "web" | "pserv" if said.web.is_none() && said.around.env.is_empty() => {
                said.web = start();
                said.health = path(one.get("healthCheckPath"));
                said.before = command(one.get("preDeployCommand"));
                if let Some(held) = one.get("disk") {
                    disk(said, held.get("name"), held.get("mountPath"));
                }
                for variable in list(one, "envVars") {
                    let Some(key) = text(variable.get("key")) else {
                        continue;
                    };
                    let from =
                        |what: &str| text(variable.get(what).and_then(|from| from.get("name")));
                    let given = match text(variable.get("value")) {
                        Some(value) => Given::Value(value),
                        None => match from("fromDatabase").or_else(|| from("fromService")) {
                            Some(other) => {
                                variables.push((other, key.clone()));
                                Given::OfService
                            }
                            None => Given::ByEach,
                        },
                    };
                    said.around.env.push((key, given));
                }
            }
            "worker" => said.workers.extend(start().map(|command| (name, command))),
            "cron" => {
                let hour = text(one.get("schedule")).zip(start());
                said.hours
                    .extend(hour.map(|(schedule, command)| (name, schedule, command)));
            }
            _ => {}
        }
    }
    let of = |name: &str| {
        let found = variables.iter().find(|(other, _)| other == name);
        found.map(|(_, variable)| variable.clone())
    };
    for one in list(all, "databases") {
        let name = name_of(one.get("name"));
        service(said, Service::Postgresql, of(&name), &name);
    }
    for one in list(all, "services") {
        if ["redis", "keyvalue"].contains(&kind(one).as_str()) {
            let name = name_of(one.get("name"));
            service(said, Service::Redis, of(&name), &name);
        }
    }
}

fn railway(all: &Value, root: &str, said: &mut Elsewhere) {
    let Some(deploy) = all.get("deploy").filter(|_| root == ".") else {
        return;
    };
    // The whole of it runs at an hour, and answers nobody.
    if let Some(schedule) = text(deploy.get("cronSchedule")) {
        let hour = command(deploy.get("startCommand"));
        said.hours
            .extend(hour.map(|command| ("railway".to_owned(), schedule, command)));
        return;
    }
    said.web = command(deploy.get("startCommand"));
    said.health = path(deploy.get("healthcheckPath"));
    said.before = command(deploy.get("preDeployCommand"));
}

fn fly(all: &Value, root: &str, said: &mut Elsewhere) {
    if root != "." {
        return;
    }
    let deploy = all.get("deploy");
    said.before = command(deploy.and_then(|deploy| deploy.get("release_command")));
    // Its commands are those of an image: what starts it is not followed.
    for (name, value) in all
        .get("processes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(name, _)| !["app", "web"].contains(&name.as_str()))
    {
        said.workers
            .extend(command(Some(value)).map(|command| (name.clone(), command)));
    }
    let served = all
        .get("http_service")
        .or_else(|| list(all, "services").next());
    if let Some(served) = served {
        let port = text(served.get("internal_port")).and_then(|port| port.parse().ok());
        said.around.port = port;
        said.health = list(served, "checks")
            .chain(list(served, "http_checks"))
            .find_map(|check| path(check.get("path")));
    }
    if said.health.is_none() {
        let checks = all.get("checks").and_then(Value::as_object);
        said.health = checks
            .into_iter()
            .flatten()
            .find_map(|(_, check)| path(check.get("path")));
    }
    for (name, value) in all
        .get("env")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        // Its port is that of its image.
        if let Some(value) = text(Some(value)).filter(|_| name != "PORT") {
            said.around.env.push((name.clone(), Given::Value(value)));
        }
    }
    match all.get("mounts") {
        Some(Value::Array(mounts)) => {
            for mount in mounts {
                disk(said, mount.get("source"), mount.get("destination"));
            }
        }
        Some(mount) => disk(said, mount.get("source"), mount.get("destination")),
        None => {}
    }
}

fn heroku(all: &Value, root: &str, said: &mut Elsewhere) {
    if root != "." {
        return;
    }
    for (name, value) in all
        .get("env")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let given = match text(Some(value)).or_else(|| text(value.get("value"))) {
            Some(value) => Given::Value(value),
            // Made by Heroku, or not needed.
            None if value.get("required") == Some(&Value::Bool(false)) => continue,
            None => Given::ByEach,
        };
        said.around.env.push((name.clone(), given));
    }
    for one in list(all, "addons") {
        let Some(plan) = text(Some(one)).or_else(|| text(one.get("plan"))) else {
            continue;
        };
        let name = plan.split(':').next().unwrap_or_default().to_owned();
        let kind = match name.as_str() {
            "heroku-postgresql" => Service::Postgresql,
            "heroku-redis" | "heroku-kvs" | "rediscloud" => Service::Redis,
            "jawsdb" | "jawsdb-maria" | "cleardb" => Service::Mysql,
            "cloudamqp" => Service::Rabbitmq,
            _ => continue,
        };
        service(said, kind, None, &name);
    }
    // Dokku.
    let dokku = all
        .get("scripts")
        .and_then(|scripts| scripts.get("dokku"))
        .and_then(|scripts| scripts.get("predeploy"));
    said.before = command(dokku);
    for (at, one) in list(all, "cron").enumerate() {
        let hour = text(one.get("schedule")).zip(command(one.get("command")));
        said.hours.extend(
            hour.map(|(schedule, command)| (format!("cron-{}", at + 1), schedule, command)),
        );
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn made(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn said(file: &str, text: &str, root: &str) -> Elsewhere {
        read(made(&[(file, text)]).path(), root).unwrap().unwrap()
    }

    const RENDER: &str = r"
databases: [{ name: shop-db }]
services:
  - { type: keyvalue, name: cache }
  - type: web
    name: shop
    buildCommand: pip install -r requirements.txt
    startCommand: gunicorn shop.wsgi --workers 3
    preDeployCommand: python manage.py migrate
    healthCheckPath: /up
    disk: { name: Up_Loads, mountPath: /data }
    envVars:
      - { key: DB, fromDatabase: { name: shop-db, property: connectionString } }
      - { key: LEVEL, value: 3 }
      - { key: API_KEY, sync: false }
      - fromGroup: all
  - { type: worker, name: Shop jobs, startCommand: celery -A shop worker }
  - { type: cron, name: clean, schedule: '0 3 * * *', startCommand: python manage.py clean }
  - { type: web, name: docs, rootDir: ./docs/, startCommand: npm run serve }
";

    #[test]
    fn what_render_is_told() {
        let shop = said("render.yaml", RENDER, ".");
        assert_eq!(shop.web.as_deref(), Some("gunicorn shop.wsgi --workers 3"));
        assert_eq!(shop.health.as_deref(), Some("/up"));
        assert_eq!(shop.before.as_deref(), Some("python manage.py migrate"));
        let jobs = ("Shop jobs".to_owned(), "celery -A shop worker".to_owned());
        assert_eq!(shop.workers, [jobs]);
        assert_eq!(shop.hours[0].1, "0 3 * * *");
        let disk = &shop.around.storage[0];
        assert_eq!(
            (disk.name.as_str(), disk.path.as_str()),
            ("up-loads", "/data")
        );
        let env: Vec<_> = shop
            .around
            .env
            .iter()
            .map(|(n, g)| (n.as_str(), g))
            .collect();
        assert_eq!(
            env,
            [
                ("DB", &Given::OfService),
                ("LEVEL", &Given::Value("3".into())),
                ("API_KEY", &Given::ByEach),
            ]
        );
        let services = &shop.around.services;
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].variable, "DB");
        let docs = said("render.yaml", RENDER, "docs");
        assert_eq!(docs.web.as_deref(), Some("npm run serve"));
        assert_eq!((docs.health, docs.workers.len()), (None, 0));
    }

    #[test]
    fn what_railway_fly_and_heroku_are_told() {
        let railway = said(
            "railway.toml",
            "[deploy]\nstartCommand = \"node dist/main.js\"\nhealthcheckPath = \"/health\"\n\
             preDeployCommand = [\"npm run migrate\", \"npm run seed\"]\n",
            ".",
        );
        assert_eq!(railway.web.as_deref(), Some("node dist/main.js"));
        assert_eq!(
            railway.before.as_deref(),
            Some("npm run migrate && npm run seed")
        );
        let hour = said(
            "railway.json",
            r#"{"deploy":{"startCommand":"node clean.js","cronSchedule":"0 * * * *"}}"#,
            ".",
        );
        assert_eq!((hour.web, hour.hours.len()), (None, 1));

        let fly = said(
            "fly.toml",
            "app = \"x\"\n[env]\nLEVEL = \"info\"\nPORT = \"8080\"\n\
             [deploy]\nrelease_command = \"bin/rails db:prepare\"\n\
             [processes]\napp = \"bin/rails server\"\njobs = \"bundle exec sidekiq\"\nraw = \"/app/x\"\n\
             [http_service]\ninternal_port = 8080\n[[http_service.checks]]\npath = \"/up\"\n\
             [[mounts]]\nsource = \"data\"\ndestination = \"/data\"\n",
            ".",
        );
        assert_eq!(
            (fly.web, fly.before.as_deref()),
            (None, Some("bin/rails db:prepare"))
        );
        assert_eq!(
            fly.workers,
            [("jobs".to_owned(), "bundle exec sidekiq".to_owned())]
        );
        assert_eq!(
            (fly.around.port, fly.health.as_deref()),
            (Some(8080), Some("/up"))
        );
        assert_eq!((fly.around.env.len(), fly.around.storage.len()), (1, 1));

        let heroku = said(
            "app.json",
            r#"{"env":{"A":"1","B":{"required":false},"C":{"generator":"secret"}},
                "addons":["heroku-postgresql:mini",{"plan":"heroku-redis"},"papertrail"],
                "cron":[{"command":"rake clean","schedule":"@daily"}]}"#,
            ".",
        );
        let names: Vec<_> = heroku
            .around
            .env
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names, ["A", "C"]);
        assert_eq!(heroku.around.services.len(), 2);
        assert_eq!(heroku.hours[0].0, "cron-1");

        // Another thing that has the same name, and one that does not read.
        for (file, text) in [
            ("app.json", r#"{"expo":{"name":"shop"}}"#),
            ("app.json", "{"),
            ("render.yaml", "- a"),
            ("fly.toml", "app = 3"),
        ] {
            assert_eq!(
                read(made(&[(file, text)]).path(), ".").unwrap(),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn a_project_starts_as_its_host_was_told() {
        let start = |files: &[(&str, &str)]| {
            let analysis = crate::analyze(made(files).path(), None).unwrap();
            let hints = analysis.chosen.unwrap().finding.hints;
            (hints.run.unwrap(), hints.health, analysis.needs)
        };
        let python = ("requirements.txt", "django\ngunicorn\n");
        let render = ("render.yaml", RENDER);
        let (run, health, needs) = start(&[python, render]);
        assert_eq!(run, "gunicorn shop.wsgi --workers 3");
        assert_eq!(health.as_deref(), Some("/up"));
        assert_eq!(needs.workers["shop-jobs"].command, "celery -A shop worker");
        assert_eq!(
            needs.hours["clean"].command,
            "0 3 * * * python manage.py clean"
        );
        assert_eq!(needs.migration.unwrap().reason, "said in render.yaml");
        assert!(
            needs
                .env
                .iter()
                .any(|env| env.name == "API_KEY" && env.required)
        );
        // Its Procfile is said for any host.
        let procfile = ("Procfile", "web: gunicorn other\n");
        assert_eq!(start(&[python, render, procfile]).0, "gunicorn other");
        // A program is built here, not there.
        let go = [
            ("go.mod", "module shop\n\ngo 1.26\n"),
            ("main.go", "package main\n\nfunc main() {}\n"),
            (
                "render.yaml",
                "services: [{ type: web, startCommand: ./build/app }]",
            ),
        ];
        assert_ne!(start(&go).0, "./build/app");
    }

    #[test]
    fn the_scheduler_of_laravel_is_seen() {
        let hours = |text: &str| {
            let dir = made(&[("artisan", ""), ("routes/console.php", text)]);
            crate::beside::hours(dir.path()).unwrap()
        };
        let found = hours("Schedule::command('clean')->daily();\n");
        assert_eq!(
            found["schedule"].command,
            "* * * * * php artisan schedule:run"
        );
        let nothing = "use Illuminate\\Support\\Facades\\Schedule;\n// Schedule::command('x');\n";
        assert!(hours(nothing).is_empty());
    }
}
