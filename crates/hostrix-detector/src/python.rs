//! Python projects: `pyproject.toml`, `requirements.txt`, `Pipfile`,
//! `setup.py` or a `manage.py`.
//!
//! - the tool comes from the lockfile or the tool section: uv (`uv.lock`,
//!   `[tool.uv]`), Poetry (`poetry.lock`, `[tool.poetry]`), Pipenv
//!   (`Pipfile`), else pip;
//! - the framework from the dependencies (Django, FastAPI, Flask,
//!   Starlette, Litestar…);
//! - whatever the tool, the packages go in the user base of Python
//!   (`pip install --user`), a folder of the project
//!   ([`hostrix_core::programs`]): found wherever the project runs, unlike a
//!   virtual environment, which stays where it was made;
//! - the start from the `web:` line of a `Procfile` when there is one,
//!   else from the framework: the WSGI or ASGI module of Django, the
//!   variable holding the `FastAPI(…)` or `Flask(…)` application, served by
//!   the production server the project depends on (Gunicorn, Uvicorn,
//!   Hypercorn, Granian), else by the usual one, installed beside;
//! - the Python version from `.python-version`, `requires-python`,
//!   `runtime.txt` or the `Pipfile`.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::programs::TOOLS;

use crate::{Finding, Hints, procfile_web, read_text};

/// A Python packaging tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// uv.
    Uv,
    /// Poetry.
    Poetry,
    /// Pipenv.
    Pipenv,
    /// pip.
    Pip,
}

impl Tool {
    /// Its name.
    pub const fn name(self) -> &'static str {
        match self {
            Tool::Uv => "uv",
            Tool::Poetry => "poetry",
            Tool::Pipenv => "pipenv",
            Tool::Pip => "pip",
        }
    }
}

/// Frameworks, by the distribution that gives them away.
const FRAMEWORKS: &[(&str, &str)] = &[
    ("django", "django"),
    ("fastapi", "fastapi"),
    ("litestar", "litestar"),
    ("flask", "flask"),
    ("quart", "quart"),
    ("sanic", "sanic"),
    ("starlette", "starlette"),
    ("aiohttp", "aiohttp"),
    ("streamlit", "streamlit"),
    ("gradio", "gradio"),
];

/// Files that may hold the application, in the order they are looked at.
const APP_FILES: &[&str] = &[
    "main.py",
    "app.py",
    "server.py",
    "api.py",
    "wsgi.py",
    "asgi.py",
    "app/main.py",
    "app/__init__.py",
    "src/main.py",
    "src/app.py",
];

/// `Django-REST_framework[extra]>=3` → `django-rest-framework`.
fn normalize(requirement: &str) -> Option<String> {
    let name: String = requirement
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    (!name.is_empty()).then(|| name.to_ascii_lowercase().replace(['_', '.'], "-"))
}

/// Where the dependencies of the project in production are listed, the first
/// one being installed: the others are often taken by it (`-r base.txt`).
const REQUIREMENTS: &[&str] = &[
    "requirements.txt",
    "requirements/production.txt",
    "requirements/prod.txt",
    "requirements/base.txt",
];

/// The list of dependencies to install.
fn requirements(dir: &Path) -> Option<&'static str> {
    REQUIREMENTS
        .iter()
        .copied()
        .find(|file| dir.join(file).is_file())
}

/// Every dependency the project declares, normalized.
fn dependencies(dir: &Path, pyproject: Option<&toml::Table>) -> HostrixResult<Vec<String>> {
    let mut found = Vec::new();
    for file in REQUIREMENTS {
        if let Some(text) = read_text(dir, file)? {
            found.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|l| !l.starts_with(['#', '-']))
                    .filter_map(normalize),
            );
        }
    }
    if let Some(pyproject) = pyproject {
        let project_deps = pyproject
            .get("project")
            .and_then(|p| p.get("dependencies"))
            .and_then(toml::Value::as_array);
        found.extend(
            project_deps
                .into_iter()
                .flatten()
                .filter_map(toml::Value::as_str)
                .filter_map(normalize),
        );
        let poetry_deps = pyproject
            .get("tool")
            .and_then(|t| t.get("poetry"))
            .and_then(|p| p.get("dependencies"))
            .and_then(toml::Value::as_table);
        found.extend(
            poetry_deps
                .into_iter()
                .flatten()
                .filter_map(|(k, _)| normalize(k)),
        );
    }
    if let Some(text) = read_text(dir, "Pipfile")?
        && let Ok(pipfile) = text.parse::<toml::Table>()
        && let Some(packages) = pipfile.get("packages").and_then(toml::Value::as_table)
    {
        found.extend(packages.keys().filter_map(|k| normalize(k)));
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// Every dependency the project in `dir` declares, normalized.
pub(crate) fn packages(dir: &Path) -> HostrixResult<Vec<String>> {
    let pyproject = read_text(dir, "pyproject.toml")?.and_then(|text| text.parse().ok());
    dependencies(dir, pyproject.as_ref())
}

fn tool(dir: &Path, pyproject: Option<&toml::Table>) -> (Tool, &'static str) {
    let section = |name: &str| {
        pyproject
            .and_then(|p| p.get("tool"))
            .and_then(|t| t.get(name))
            .is_some()
    };
    if dir.join("uv.lock").is_file() {
        (Tool::Uv, "uv.lock")
    } else if dir.join("poetry.lock").is_file() {
        (Tool::Poetry, "poetry.lock")
    } else if dir.join("Pipfile").is_file() {
        (Tool::Pipenv, "Pipfile")
    } else if section("poetry") {
        (Tool::Poetry, "[tool.poetry]")
    } else if section("uv") {
        (Tool::Uv, "[tool.uv]")
    } else {
        (Tool::Pip, requirements(dir).unwrap_or("pip"))
    }
}

/// The commands installing what the project depends on as its lockfile says,
/// then `server`, which it lacks.
fn install(
    dir: &Path,
    tool: Tool,
    pyproject: Option<&toml::Table>,
    server: Option<&str>,
) -> Option<String> {
    let has = |file: &str| dir.join(file).is_file();
    // A tool in a place of its own: neither with the packages of the
    // project, nor in the artifact.
    let made = |packages: &str| {
        format!("python3 -m venv {TOOLS} && {TOOLS}/bin/pip install --quiet {packages}")
    };
    let list = format!("{TOOLS}/requirements.txt");
    let mut commands = Vec::new();
    let mut also = server
        .map(|server| format!(" {server}"))
        .unwrap_or_default();
    match (tool, requirements(dir)) {
        (Tool::Uv, _) => {
            let frozen = if has("uv.lock") { "--frozen " } else { "" };
            commands.push(made("uv"));
            commands.push(format!(
                "{TOOLS}/bin/uv export --quiet {frozen}--no-dev --no-editable -o {list}"
            ));
            commands.push(format!(
                "{TOOLS}/bin/uv pip install --python \"$(command -v python3)\" \
                 --prefix \"$PYTHONUSERBASE\" -r {list}{also}"
            ));
            also.clear();
        }
        (Tool::Poetry, _) => {
            commands.push(made("poetry poetry-plugin-export"));
            commands.push(format!("{TOOLS}/bin/poetry export --only main -o {list}"));
            commands.push(format!("pip install --user -r {list}"));
            if poetry_package(dir, pyproject) {
                commands.push("pip install --user --no-deps .".to_owned());
            }
        }
        (Tool::Pipenv, _) => {
            commands.push(made("pipenv"));
            if !has("Pipfile.lock") {
                commands.push(format!("{TOOLS}/bin/pipenv lock"));
            }
            commands.push(format!("{TOOLS}/bin/pipenv requirements --hash > {list}"));
            commands.push(format!("pip install --user -r {list}"));
        }
        (Tool::Pip, Some(list)) => {
            commands.push(format!("pip install --user -r {list}{also}"));
            also.clear();
        }
        (Tool::Pip, None) if pyproject.is_some_and(installable) || has("setup.py") => {
            commands.push(format!("pip install --user .{also}"));
            also.clear();
        }
        (Tool::Pip, None) => {}
    }
    if !also.is_empty() {
        commands.push(format!("pip install --user{also}"));
    }
    if !commands.is_empty() && pinned(dir) {
        commands.push(PKG_RESOURCES.to_owned());
    }
    (!commands.is_empty()).then(|| commands.join(" && "))
}

/// Gunicorn before 21 and others of its time start with `pkg_resources`, that
/// setuptools no longer has: the last one with it is installed beside, when a
/// package, or the project, asks for it from its first lines.
const PKG_RESOURCES: &str = "{ python3 -c 'import pkg_resources' 2>/dev/null || \
     ! grep -rqE --include='*.py' '^(import|from) pkg_resources' . || \
     pip install --user 'setuptools<81'; }";

/// What pydub imports, that Python no longer has from 3.13.
const AUDIOOP: &str = "pip install --user 'audioop-lts; python_version >= \"3.13\"'";

/// Whether the project asks for packages at the versions of a time that may be
/// far; uv came after them.
fn pinned(dir: &Path) -> bool {
    let says = |file: &str, what: &str| matches!(read_text(dir, file), Ok(Some(text)) if text.contains(what));
    dir.join("Pipfile.lock").is_file()
        || dir.join("poetry.lock").is_file() && !says("poetry.lock", "@generated by Poetry 2")
        || requirements(dir).is_some_and(|list| says(list, "=="))
}

/// Whether `pyproject.toml` describes something to install, and not only the
/// settings of a linter.
fn installable(pyproject: &toml::Table) -> bool {
    pyproject.contains_key("project") || pyproject.contains_key("build-system")
}

/// Whether a project of Poetry is a package itself, and not only an
/// application with dependencies.
fn poetry_package(dir: &Path, pyproject: Option<&toml::Table>) -> bool {
    let Some(pyproject) = pyproject else {
        return false;
    };
    let poetry = pyproject.get("tool").and_then(|t| t.get("poetry"));
    let said = |key: &str| poetry.and_then(|p| p.get(key));
    if said("package-mode").and_then(toml::Value::as_bool) == Some(false) {
        return false;
    }
    if said("packages").is_some() {
        return true;
    }
    let name = said("name").or_else(|| pyproject.get("project")?.get("name"));
    name.and_then(toml::Value::as_str).is_some_and(|name| {
        let folder = name.to_lowercase().replace(['-', '.'], "_");
        dir.join(&folder).join("__init__.py").is_file() || dir.join("src").join(&folder).is_dir()
    })
}

/// Whether the settings of Django say where `collectstatic` puts its files:
/// without it, it fails.
fn collects_static(dir: &Path) -> HostrixResult<bool> {
    let settings = settings_text(dir)?.unwrap_or_default();
    // Settings split in several files, made elsewhere: it may be there.
    let whole = settings.contains("INSTALLED_APPS");
    // The command is brought by this application.
    if whole && !settings.contains("django.contrib.staticfiles") {
        return Ok(false);
    }
    let said = settings
        .lines()
        .any(|line| line.trim_start().starts_with("STATIC_ROOT"));
    Ok(said || !whole)
}

/// `app/main.py` → `app.main`; `app/__init__.py` → `app`.
fn module_of(file: &str) -> String {
    let module = file.trim_end_matches(".py").replace('/', ".");
    let module = module
        .strip_suffix(".__init__")
        .unwrap_or(&module)
        .to_owned();
    module
        .strip_prefix("src.")
        .map(str::to_owned)
        .unwrap_or(module)
}

/// The variable assigned `constructor(…)` in `text`: `app = FastAPI(` → `app`.
fn variable_of(text: &str, constructor: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (left, right) = line.split_once('=')?;
        let name = left.trim().split(':').next()?.trim();
        let valid = !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !name.starts_with(|c: char| c.is_ascii_digit());
        let call = right.trim_start();
        (valid
            && (call.starts_with(&format!("{constructor}("))
                || call.contains(&format!(".{constructor}("))))
        .then(|| name.to_owned())
    })
}

/// The `module:variable` of the application built with `constructor`.
fn find_app(dir: &Path, constructor: &str) -> HostrixResult<Option<String>> {
    for file in APP_FILES {
        if let Some(text) = read_text(dir, file)?
            && let Some(variable) = variable_of(&text, constructor)
        {
            return Ok(Some(format!("{}:{variable}", module_of(file))));
        }
    }
    Ok(None)
}

/// The application that `wsgi.py`, written for the servers, gives:
/// `from shop import app`, `application = create_app()`. Without it, the one
/// of what starts the project for its developer.
fn given_to_servers(dir: &Path) -> HostrixResult<Option<String>> {
    for file in ["wsgi.py", "run.py", "main.py", "server.py", "app.py"] {
        if let Some(text) = read_text(dir, file)?
            && let Some(name) = application_in(&text)
        {
            return Ok(Some(format!("{}:{name}", module_of(file))));
        }
    }
    Ok(None)
}

/// The name under which a module has an application made elsewhere.
fn application_in(text: &str) -> Option<&'static str> {
    let gives = |name: &str| {
        text.lines().any(|line| {
            let assigned = line
                .strip_prefix(name)
                .is_some_and(|rest| rest.trim_start().starts_with('=') && !rest.contains("=="));
            let imported = line.starts_with("from ")
                && line.split_once(" import ").is_some_and(|(_, names)| {
                    names
                        .split(',')
                        .any(|one| one.split_whitespace().last() == Some(name))
                });
            assigned || imported
        })
    };
    ["app", "application"].into_iter().find(|name| gives(name))
}

/// The Django settings package: `mysite` from `mysite.settings`.
fn django_project(dir: &Path) -> HostrixResult<Option<String>> {
    let Some(text) = read_text(dir, "manage.py")? else {
        return Ok(None);
    };
    let found = text.lines().find_map(|line| {
        let start = line.find("DJANGO_SETTINGS_MODULE")?;
        let rest = &line[start..];
        let quoted = rest.split(['"', '\'']).nth(2)?;
        quoted.split('.').next().map(str::to_owned)
    });
    Ok(found.filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')))
}

/// The text of the Django settings (`mysite/settings.py`, or the
/// `base.py` of a `settings/` package), when there are some.
pub(crate) fn settings_text(dir: &Path) -> HostrixResult<Option<String>> {
    let Some(project) = django_project(dir)? else {
        return Ok(None);
    };
    for file in ["settings.py", "settings/__init__.py", "settings/base.py"] {
        if let Some(text) = read_text(dir, &format!("{project}/{file}"))? {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

/// Whether the settings of Django accept no address yet, as they are made.
fn refuses_every_name(dir: &Path) -> HostrixResult<bool> {
    let settings = settings_text(dir)?.unwrap_or_default();
    let empty = |line: &str| line.split_whitespace().collect::<String>() == "ALLOWED_HOSTS=[]";
    Ok(settings.lines().any(empty))
}

fn python_version(
    dir: &Path,
    pyproject: Option<&toml::Table>,
) -> HostrixResult<Option<(String, String)>> {
    if let Some(text) = read_text(dir, ".python-version")? {
        let version = text.lines().next().unwrap_or_default().trim();
        if !version.is_empty() {
            return Ok(Some((
                version.to_owned(),
                format!(".python-version {version}"),
            )));
        }
    }
    if let Some(requires) = pyproject
        .and_then(|p| p.get("project"))
        .and_then(|p| p.get("requires-python"))
        .and_then(toml::Value::as_str)
    {
        return Ok(Some((
            requires.to_owned(),
            format!("requires-python {requires}"),
        )));
    }
    if let Some(text) = read_text(dir, "runtime.txt")?
        && let Some(version) = text.trim().strip_prefix("python-")
    {
        return Ok(Some((version.to_owned(), format!("runtime.txt {version}"))));
    }
    if let Some(text) = read_text(dir, "Pipfile")?
        && let Ok(pipfile) = text.parse::<toml::Table>()
        && let Some(version) = pipfile
            .get("requires")
            .and_then(|r| r.get("python_version"))
            .and_then(toml::Value::as_str)
    {
        return Ok(Some((
            version.to_owned(),
            format!("Pipfile python_version {version}"),
        )));
    }
    Ok(None)
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let markers = [
        "pyproject.toml",
        "requirements.txt",
        "Pipfile",
        "setup.py",
        "manage.py",
        "uv.lock",
        "poetry.lock",
    ];
    let present: Vec<&str> = markers
        .iter()
        .copied()
        .filter(|m| dir.join(m).is_file())
        .collect();
    if present.is_empty() {
        return Ok(None);
    }
    let mut reasons: Vec<String> = present.iter().map(|m| (*m).to_owned()).collect();
    let pyproject = match read_text(dir, "pyproject.toml")? {
        Some(text) => match text.parse::<toml::Table>() {
            Ok(table) => Some(table),
            Err(_) => {
                reasons.push("pyproject.toml cannot be read".to_owned());
                None
            }
        },
        None => None,
    };
    let pyproject = pyproject.as_ref();
    let (tool, why) = tool(dir, pyproject);
    reasons.push(format!("{}: {why}", tool.name()));
    let deps = dependencies(dir, pyproject)?;
    let depends = |name: &str| deps.iter().any(|d| d == name);
    let framework = FRAMEWORKS
        .iter()
        .find(|(dist, _)| depends(dist))
        .map(|(_, name)| *name);
    if let Some(framework) = framework {
        reasons.push(format!("depends on {framework}"));
    }

    let mut hints = Hints::default();
    // Those that serve it: Flask is not asynchronous, and Gunicorn alone
    // serves nothing that is.
    let servers: &[&str] = match framework {
        Some("flask") => &["gunicorn", "granian"],
        Some("fastapi" | "litestar" | "starlette" | "quart") if !depends("uvicorn-worker") => {
            &["uvicorn", "hypercorn", "granian"]
        }
        _ => &["gunicorn", "uvicorn", "hypercorn", "granian"],
    };
    let server = servers.iter().copied().find(|s| depends(s));
    let procfile = procfile_web(dir)?;
    // Without one, the project would be served by what its framework gives
    // for development, or not at all.
    let usual = match framework {
        Some("django" | "flask") => Some("gunicorn"),
        Some("fastapi" | "litestar" | "starlette" | "quart") => Some("uvicorn"),
        _ => None,
    };
    let added = usual.filter(|_| server.is_none() && procfile.is_none());
    if let Some(added) = added {
        reasons.push(format!(
            "no production server in the dependencies: {added} is added"
        ));
    }
    let server = server.or(added);
    let mut build = install(dir, tool, pyproject, added);
    if deps.iter().any(|d| d == "pydub")
        && let Some(build) = &mut build
    {
        *build = format!("{build} && {AUDIOOP}");
    }
    if deps.iter().any(|d| d == "playwright")
        && let Some(build) = &mut build
    {
        *build = format!("{build} && {}", crate::packages::PLAYWRIGHT);
    }
    let bind = "0.0.0.0";

    let run = if let Some(web) = procfile {
        reasons.push("the web process of the Procfile".to_owned());
        Some(web)
    } else {
        match framework {
            Some("django") => {
                if dir.join("manage.py").is_file() && collects_static(dir)? {
                    let collect = "python manage.py collectstatic --noinput";
                    build = Some(match build {
                        Some(build) => format!("{build} && {collect}"),
                        None => collect.to_owned(),
                    });
                }
                if refuses_every_name(dir)? {
                    reasons.push(
                        "ALLOWED_HOSTS is empty in the settings: Django refuses every address \
                         but localhost"
                            .to_owned(),
                    );
                }
                match django_project(dir)? {
                    Some(project) => {
                        reasons.push(format!("Django project {project}"));
                        Some(match server {
                            Some("uvicorn") => format!("uvicorn {project}.asgi:application --host {bind} --port $PORT"),
                            Some("hypercorn") => format!("hypercorn {project}.asgi:application --bind {bind}:$PORT"),
                            Some("granian") => format!("granian --interface asgi {project}.asgi:application --host {bind} --port $PORT"),
                            _ => format!("gunicorn {project}.wsgi --bind {bind}:$PORT"),
                        })
                    }
                    None => None,
                }
            }
            Some(asgi @ ("fastapi" | "litestar" | "starlette" | "quart")) => {
                let constructor = match asgi {
                    "fastapi" => "FastAPI",
                    "litestar" => "Litestar",
                    "quart" => "Quart",
                    _ => "Starlette",
                };
                find_app(dir, constructor)?.map(|target| {
                    reasons.push(format!("application {target}"));
                    match server {
                        Some("hypercorn") => format!("hypercorn {target} --bind {bind}:$PORT"),
                        Some("granian") => format!("granian --interface asgi {target} --host {bind} --port $PORT"),
                        Some("gunicorn") => format!(
                            "gunicorn {target} -k uvicorn_worker.UvicornWorker --bind {bind}:$PORT"
                        ),
                        _ => format!("uvicorn {target} --host {bind} --port $PORT"),
                    }
                })
            }
            Some("flask") => match find_app(dir, "Flask")? {
                Some(target) => Some(target),
                None => given_to_servers(dir)?,
            }
            .map(|target| {
                reasons.push(format!("application {target}"));
                match server {
                    Some("granian") => {
                        format!("granian --interface wsgi {target} --host {bind} --port $PORT")
                    }
                    _ => format!("gunicorn {target} --bind {bind}:$PORT"),
                }
            }),
            Some("streamlit") => APP_FILES
                .iter()
                .find(|f| dir.join(f).is_file())
                .map(|f| format!("streamlit run {f} --server.address {bind} --server.port $PORT")),
            _ => None,
        }
        .or_else(|| {
            ["main.py", "app.py", "server.py"]
                .into_iter()
                .find(|f| dir.join(f).is_file())
                .map(|f| {
                    reasons.push(format!("an entry file {f}"));
                    format!("python {f}")
                })
        })
    };
    if run.is_none() {
        reasons.push("nothing to start found: set run.command in hostrix.toml".to_owned());
    }
    hints.build = build;
    hints.run = run;
    if let Some((version, why)) = python_version(dir, pyproject)? {
        reasons.push(why);
        hints.runtime_version = Some(version);
    }

    let confidence = match (framework.is_some(), hints.run.is_some()) {
        (true, true) => 90,
        (false, true) => 75,
        (true, false) => 65,
        (false, false) => 50,
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Python,
            framework: framework.map(str::to_owned),
            confidence,
            reasons,
        },
        hints,
    }))
}
