//! What a project leaves to people: its migrations, when nothing runs them,
//! and the background work of its libraries, when nothing does it. Each is
//! proposed, never started by itself.

use std::collections::BTreeMap;
use std::path::Path;

use hostrix_contracts::model::{BEFORE_RELEASE, TASK, is_process_name};
use hostrix_contracts::prelude::HostrixResult;
use serde::{Deserialize, Serialize};

use crate::compose::Compose;
use crate::hosts::Elsewhere;
use crate::needs::Needs;
use crate::read_text;

/// A command proposed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// The command.
    pub command: String,
    /// Why it is proposed.
    pub reason: String,
}

impl Command {
    fn new(command: impl Into<String>, reason: impl Into<String>) -> Self {
        Command {
            command: command.into(),
            reason: reason.into(),
        }
    }
}

/// What says, in a script, that the migrations are run.
const RUN: &[&str] = &[
    "migrat",
    "db:prepare",
    "db:setup",
    "db push",
    "db:push",
    "upgrade head",
    "db upgrade",
];

/// The files that start the project, or build it.
const STARTS: &[&str] = &[
    "Procfile",
    "package.json",
    "start.sh",
    "run.sh",
    "entrypoint.sh",
    "docker-entrypoint.sh",
    "bin/start",
    "bin/start.sh",
    "scripts/start.sh",
    "build.sh",
    "bin/build.sh",
];

/// What the services beside the project do in its `compose.yaml`: said there,
/// it is known better than from its libraries.
pub(crate) fn add(needs: &mut Needs, around: &Compose) {
    let said = |name: &str, command: &str| {
        let reason = format!("the service {name} of {}", around.file);
        Command::new(command, reason)
    };
    let (once, others): (Vec<_>, Vec<_>) = around.beside.iter().partition(|(_, command)| {
        let command = command.to_ascii_lowercase();
        RUN.iter().any(|run| command.contains(run))
    });
    if let Some((name, command)) = once.first() {
        needs.migration = Some(said(name, command));
    }
    let others = others.into_iter().filter(|(name, _)| {
        is_process_name(name) && !["web", BEFORE_RELEASE, TASK].contains(&name.as_str())
    });
    let workers: BTreeMap<_, _> = others
        .map(|(name, command)| (name.clone(), said(name, command)))
        .collect();
    if !workers.is_empty() {
        needs.workers = workers;
    }
}

/// What the project does beside its site, or before it, on another host.
pub(crate) fn follow(needs: &mut Needs, said: &Elsewhere) {
    let of = |name: &str, command: &str| {
        let reason = match name.is_empty() {
            true => format!("said in {}", said.file),
            false => format!("{name} in {}", said.file),
        };
        Command::new(command, reason)
    };
    if let Some(command) = &said.before {
        needs.migration = Some(of("", command));
    }
    let known = |name: &str| {
        let name = usual_name(name);
        let taken = ["web", BEFORE_RELEASE, TASK].contains(&name.as_str());
        (is_process_name(&name) && !taken).then_some(name)
    };
    let workers: BTreeMap<_, _> = (said.workers.iter())
        .filter_map(|(name, command)| Some((known(name)?, of(name, command))))
        .collect();
    if !workers.is_empty() {
        needs.workers = workers;
    }
    for (name, schedule, command) in &said.hours {
        if let Some(at) = known(name) {
            let line = format!("{schedule} {command}");
            needs.hours.insert(at, of(name, &line));
        }
    }
}

/// A name as those of processes are.
fn usual_name(name: &str) -> String {
    let same = |c: char| match c.is_ascii_alphanumeric() {
        true => c.to_ascii_lowercase(),
        false => '-',
    };
    let name: String = name.chars().map(same).take(32).collect();
    name.trim_matches('-').to_owned()
}

/// What the project says it does at an hour, that nothing starts: the
/// scheduler of Laravel.
pub(crate) fn hours(dir: &Path) -> HostrixResult<BTreeMap<String, Command>> {
    let mut found = BTreeMap::new();
    if !dir.join("artisan").is_file() {
        return Ok(found);
    }
    for (file, says) in [
        ("routes/console.php", "Schedule::"),
        ("bootstrap/app.php", "withSchedule"),
        ("app/Console/Kernel.php", "$schedule->"),
    ] {
        let text = read_text(dir, file)?.unwrap_or_default();
        let said = |line: &str| {
            let line = line.trim_start();
            line.contains(says) && !line.starts_with("//") && !line.starts_with("use ")
        };
        if text.lines().any(said) {
            let reason = format!("the scheduler of Laravel, in {file}, that nothing starts");
            let line = "* * * * * php artisan schedule:run";
            found.insert("schedule".to_owned(), Command::new(line, reason));
            break;
        }
    }
    Ok(found)
}

/// What runs the migrations `files`, unless something does already.
pub(crate) fn migration(
    dir: &Path,
    deps: &BTreeMap<String, String>,
    files: &[String],
) -> HostrixResult<Option<Command>> {
    let own = files.is_empty() && deps.contains_key("django") && tables_of_django(dir)?;
    if files.is_empty() && !own || run_already(dir)? {
        return Ok(None);
    }
    if own {
        let reason = "the tables of Django itself (accounts, sessions…), that nothing makes";
        let command = "python manage.py migrate --noinput";
        return Ok(Some(Command::new(command, reason.to_owned())));
    }
    let has = |path: &str| dir.join(path).is_file();
    let under = |folder: &str| files.iter().any(|file| file.contains(folder));
    let npm = |name: &str| deps.contains_key(name) && has("package.json");
    let (tool, command) = if has("manage.py") && deps.contains_key("django") {
        ("Django", "python manage.py migrate --noinput")
    } else if has("config/application.rb") && under("db/migrate/") {
        ("Rails", "bundle exec rails db:migrate")
    } else if has("artisan") && under("database/migrations/") {
        ("Laravel", "php artisan migrate --force")
    } else if has("bin/console") && deps.contains_key("doctrine/doctrine-migrations-bundle") {
        (
            "Doctrine",
            "php bin/console doctrine:migrations:migrate --no-interaction --allow-no-migration",
        )
    } else if npm("prisma") && prisma_8(dir)? {
        // The repository says where the database is, not the server.
        ("Prisma", "npx prisma db migrate --no-advance-ref")
    } else if under("prisma/migrations/") && npm("prisma") {
        ("Prisma", "npx prisma migrate deploy")
    } else if has("migrations/alembic.ini") {
        ("Flask-Migrate", "flask db upgrade")
    } else if has("alembic.ini") {
        ("Alembic", "alembic upgrade head")
    } else if npm("drizzle-kit") {
        ("Drizzle", "npx drizzle-kit migrate")
    } else if npm("knex") {
        ("Knex", "npx knex migrate:latest")
    } else if npm("sequelize-cli") {
        ("Sequelize", "npx sequelize-cli db:migrate")
    } else {
        return Ok(None);
    };
    let many = match files.len() {
        1 => "1 migration".to_owned(),
        many => format!("{many} migrations"),
    };
    let reason = format!("{many} of {tool}, that nothing runs");
    Ok(Some(Command::new(command, reason)))
}

/// Whether the settings that `manage.py` names use what Django keeps in the
/// database by itself: every project starts so, before its first model.
fn tables_of_django(dir: &Path) -> HostrixResult<bool> {
    const KEPT: &[&str] = &[
        "django.contrib.admin",
        "django.contrib.auth",
        "django.contrib.contenttypes",
        "django.contrib.sessions",
        "django.contrib.sites",
    ];
    let manage = read_text(dir, "manage.py")?.unwrap_or_default();
    // os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")
    let named = manage
        .split_once("DJANGO_SETTINGS_MODULE")
        .and_then(|(_, after)| after.split(['"', '\'']).nth(2));
    let Some(module) = named else {
        return Ok(false);
    };
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    if module.is_empty() || module.contains("..") || !module.chars().all(word) {
        return Ok(false);
    }
    let path = module.replace('.', "/");
    // `shop.settings.production` starts from `shop/settings/base.py`.
    let beside = match path.rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/base.py"),
        None => "base.py".to_owned(),
    };
    for file in [
        format!("{path}.py"),
        format!("{path}/__init__.py"),
        format!("{path}/base.py"),
        beside,
    ] {
        let text = read_text(dir, &file)?.unwrap_or_default();
        let said = |line: &str| {
            !line.trim_start().starts_with('#') && KEPT.iter().any(|kept| line.contains(kept))
        };
        if text.lines().any(said) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the project is one of Prisma 8, that calls everything otherwise.
fn prisma_8(dir: &Path) -> HostrixResult<bool> {
    for file in ["prisma.config.ts", "prisma.config.js", "prisma.config.mjs"] {
        if let Some(text) = read_text(dir, file)? {
            return Ok(text.contains("@prisma/orm-") || text.contains("definePrismaConfig"));
        }
    }
    Ok(false)
}

fn run_already(dir: &Path) -> HostrixResult<bool> {
    for file in STARTS {
        if let Some(text) = read_text(dir, file)? {
            let text = text.to_ascii_lowercase();
            // What a package is called starts nothing.
            let said = |line: &str| {
                RUN.iter().any(|run| line.contains(run)) && !line.trim_start().starts_with('#')
            };
            let scripts = match *file {
                "package.json" => scripts(&text),
                _ => text,
            };
            if scripts.lines().any(said) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The scripts npm runs by itself, or that start the project.
fn scripts(package: &str) -> String {
    const OURS: &[&str] = &[
        "start",
        "prestart",
        "build",
        "prebuild",
        "postbuild",
        "postinstall",
    ];
    let read: serde_json::Value = serde_json::from_str(package).unwrap_or_default();
    let said = OURS
        .iter()
        .filter_map(|name| read["scripts"][name].as_str());
    said.collect::<Vec<_>>().join("\n")
}

/// The background work of the libraries of the project, and what does it.
pub(crate) fn worker(
    dir: &Path,
    deps: &BTreeMap<String, String>,
) -> HostrixResult<Option<Command>> {
    let has = |path: &str| dir.join(path).exists();
    let gem = |name: &str| {
        deps.get(name)
            .is_some_and(|file| file.starts_with("Gemfile"))
    };
    let python = |name: &str| {
        deps.get(name).is_some_and(|file| {
            file.contains("require") || file.contains("py") || file == "Pipfile"
        })
    };
    let of = |library: &str, command: &str| {
        let reason =
            format!("{library} does its work in a process of its own, that nothing starts");
        Some(Command::new(command, reason))
    };
    Ok(if gem("sidekiq") {
        of("Sidekiq", "bundle exec sidekiq")
    } else if gem("good_job") {
        of("GoodJob", "bundle exec good_job start")
    } else if gem("solid_queue") && has("bin/jobs") {
        let puma = read_text(dir, "config/puma.rb")?.unwrap_or_default();
        // It may run inside of Puma, when a variable says so.
        let inside = puma
            .lines()
            .any(|line| line.trim() == "plugin :solid_queue");
        (!inside).then(|| of("Solid Queue", "bin/jobs")).flatten()
    } else if gem("delayed_job") || gem("delayed_job_active_record") {
        of("Delayed Job", "bundle exec rake jobs:work")
    } else if gem("resque") {
        of("Resque", "QUEUE=* bundle exec rake resque:work")
    } else if has("artisan") && deps.contains_key("laravel/horizon") {
        of("Horizon", "php artisan horizon")
    } else if has("artisan") && has("app/Jobs") {
        of("The queue of Laravel", "php artisan queue:work --tries=3")
    } else if python("celery") {
        celery(dir)?.and_then(|app| of("Celery", &format!("celery -A {app} worker")))
    } else {
        None
    })
}

/// The module that makes the application of Celery.
fn celery(dir: &Path) -> HostrixResult<Option<String>> {
    // Django: `shop/celery.py`, given by `shop`.
    let mut found: Vec<String> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(None);
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let (file, module) = if kind.is_dir() {
            (format!("{name}/celery.py"), name)
        } else if let Some(module) = name.strip_suffix(".py").map(str::to_owned) {
            (name, module)
        } else {
            continue;
        };
        let usual = module
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if usual && read_text(dir, &file)?.is_some_and(|text| text.contains("Celery(")) {
            found.push(module);
        }
    }
    found.sort();
    Ok(found.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations::files;

    /// The commands proposed to the project made of `project`.
    fn proposed(project: &[(&str, &str)]) -> (Option<String>, Option<String>) {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in project {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let deps = crate::needs::dependencies(dir.path()).unwrap();
        let found = files(dir.path(), &[]);
        let migration = migration(dir.path(), &deps, &found).unwrap();
        let worker = worker(dir.path(), &deps).unwrap();
        (migration.map(|c| c.command), worker.map(|c| c.command))
    }

    #[test]
    fn migrations_that_nothing_runs_are_seen() {
        let django = [
            ("manage.py", ""),
            ("requirements.txt", "Django==5.2\n"),
            ("shop/migrations/0001_initial.py", ""),
        ];
        let run = |project: &[(&str, &str)]| proposed(project).0;
        assert_eq!(
            run(&django).as_deref(),
            Some("python manage.py migrate --noinput")
        );
        // Its script does it, unless it is a comment.
        for (script, seen) in [
            ("python manage.py migrate\nexec gunicorn shop", false),
            ("# migrate by hand\nexec gunicorn shop", true),
        ] {
            let with = [&django[..], &[("start.sh", script)]].concat();
            assert_eq!(run(&with).is_some(), seen, "{script}");
        }
        // No migration, no command.
        assert_eq!(run(&django[..2]), None);
        // But the tables of Django itself, in a project that starts.
        let names = |module: &str| {
            format!("import os\nos.environ.setdefault('DJANGO_SETTINGS_MODULE', '{module}')\n")
        };
        for (module, file, text, seen) in [
            (
                "shop.settings",
                "shop/settings.py",
                "INSTALLED_APPS = ['django.contrib.auth']",
                true,
            ),
            (
                "shop.settings.live",
                "shop/settings/base.py",
                "    \"django.contrib.sessions\",",
                true,
            ),
            (
                "shop.settings",
                "shop/settings.py",
                "# 'django.contrib.auth'\nINSTALLED_APPS = []",
                false,
            ),
            (
                "../shop.settings",
                "shop/settings.py",
                "'django.contrib.auth'",
                false,
            ),
        ] {
            let manage = names(module);
            let project = [
                ("manage.py", manage.as_str()),
                ("requirements.txt", "Django\n"),
                (file, text),
            ];
            assert_eq!(run(&project).is_some(), seen, "{module} {text}");
        }

        // Prisma 8 has other words, and other folders.
        let eight = [
            (
                "package.json",
                r#"{"dependencies":{"@prisma/orm-postgres":"^8.0.1"},"devDependencies":{"prisma":"^8.0.1"}}"#,
            ),
            (
                "prisma.config.ts",
                "import { definePrismaConfig } from 'prisma/config';",
            ),
            ("migrations/app/20261229T1451_first/migration.ts", ""),
        ];
        assert_eq!(
            run(&eight).as_deref(),
            Some("npx prisma db migrate --no-advance-ref")
        );
        assert_eq!(run(&eight[..2]), None);

        let prisma = |scripts: &str| {
            run(&[
                (
                    "package.json",
                    &format!(r#"{{"scripts":{{{scripts}}},"devDependencies":{{"prisma":"^7"}}}}"#),
                ),
                ("prisma/migrations/1_init/migration.sql", "select 1;"),
            ])
        };
        assert_eq!(
            prisma(r#""migrate":"prisma migrate dev""#).as_deref(),
            Some("npx prisma migrate deploy"),
            "nobody types it on a server"
        );
        assert_eq!(prisma(r#""build":"prisma migrate deploy && tsc""#), None);

        let rails = [
            ("config/application.rb", ""),
            ("Gemfile", "gem 'rails'\n"),
            ("db/migrate/1_users.rb", ""),
        ];
        assert_eq!(run(&rails).as_deref(), Some("bundle exec rails db:migrate"));
        let laravel = [("artisan", ""), ("database/migrations/1_users.php", "")];
        assert_eq!(
            run(&laravel).as_deref(),
            Some("php artisan migrate --force")
        );
        let alembic = [("alembic.ini", ""), ("alembic/versions/1_users.py", "")];
        assert_eq!(run(&alembic).as_deref(), Some("alembic upgrade head"));
        // Whose tool is not known.
        assert_eq!(run(&[("migrations/1_users.sql", "select 1;")]), None);
    }

    #[test]
    fn background_work_that_nothing_does_is_seen() {
        let run = |project: &[(&str, &str)]| proposed(project).1;
        let sidekiq = ("Gemfile", "gem \"sidekiq\"\n");
        assert_eq!(run(&[sidekiq]).as_deref(), Some("bundle exec sidekiq"));
        let solid = ("Gemfile", "gem \"solid_queue\"\n");
        let jobs = ("bin/jobs", "");
        assert_eq!(run(&[solid, jobs]).as_deref(), Some("bin/jobs"));
        let puma = ("config/puma.rb", "plugin :solid_queue\n");
        assert_eq!(run(&[solid, jobs, puma]), None);
        let celery = ("requirements.txt", "celery[redis]==5.5\n");
        let app = ("shop/celery.py", "app = Celery('shop')\n");
        assert_eq!(
            run(&[celery, app]).as_deref(),
            Some("celery -A shop worker")
        );
        // Which module makes it is not known.
        assert_eq!(run(&[celery]), None);
        let laravel = [("artisan", ""), ("app/Jobs/Mail.php", "")];
        assert_eq!(
            run(&laravel).as_deref(),
            Some("php artisan queue:work --tries=3")
        );
        assert_eq!(run(&[("requirements.txt", "flask\n")]), None);
    }
}
