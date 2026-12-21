//! Python projects: `pyproject.toml`, `requirements.txt`, `Pipfile`,
//! `setup.py` or a `manage.py`.
//!
//! - the tool comes from the lockfile or the tool section: uv (`uv.lock`,
//!   `[tool.uv]`), Poetry (`poetry.lock`, `[tool.poetry]`), Pipenv
//!   (`Pipfile`), else pip;
//! - the framework from the dependencies (Django, FastAPI, Flask,
//!   Starlette, Litestar…);
//! - the start from the `web:` line of a `Procfile` when there is one,
//!   else from the framework: the WSGI or ASGI module of Django, the
//!   variable holding the `FastAPI(…)` or `Flask(…)` application, served by
//!   the production server the project depends on (Gunicorn, Uvicorn,
//!   Hypercorn, Granian);
//! - the Python version from `.python-version`, `requires-python`,
//!   `runtime.txt` or the `Pipfile`.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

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

    /// Runs `command` in the environment of the project.
    fn run(self, command: &str) -> String {
        match self {
            Tool::Uv => format!("uv run {command}"),
            Tool::Poetry => format!("poetry run {command}"),
            Tool::Pipenv => format!("pipenv run {command}"),
            Tool::Pip => command.to_owned(),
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

/// Every dependency the project declares, normalized.
fn dependencies(dir: &Path, pyproject: Option<&toml::Table>) -> HostrixResult<Vec<String>> {
    let mut found = Vec::new();
    for file in [
        "requirements.txt",
        "requirements/base.txt",
        "requirements/prod.txt",
    ] {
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
    } else if dir.join("requirements.txt").is_file() {
        (Tool::Pip, "requirements.txt")
    } else {
        (Tool::Pip, "pip")
    }
}

fn install(dir: &Path, tool: Tool, pyproject: bool) -> String {
    match tool {
        Tool::Uv if dir.join("uv.lock").is_file() => "uv sync --frozen --no-dev".to_owned(),
        Tool::Uv => "uv sync --no-dev".to_owned(),
        Tool::Poetry => "poetry install --only main --no-interaction".to_owned(),
        Tool::Pipenv => "pipenv install --deploy".to_owned(),
        Tool::Pip if dir.join("requirements.txt").is_file() => {
            "pip install -r requirements.txt".to_owned()
        }
        Tool::Pip if pyproject || dir.join("setup.py").is_file() => "pip install .".to_owned(),
        Tool::Pip => "pip install -r requirements.txt".to_owned(),
    }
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
    let mut build = install(dir, tool, pyproject.is_some());
    let server = ["gunicorn", "uvicorn", "hypercorn", "granian"]
        .into_iter()
        .find(|s| depends(s));
    let bind = "0.0.0.0";

    let run = if let Some(web) = procfile_web(dir)? {
        reasons.push("the web process of the Procfile".to_owned());
        Some(web)
    } else {
        match framework {
            Some("django") => {
                if depends("django") && dir.join("manage.py").is_file() {
                    build.push_str(&format!(
                        " && {}",
                        tool.run("python manage.py collectstatic --noinput")
                    ));
                }
                match django_project(dir)? {
                    Some(project) => {
                        reasons.push(format!("Django project {project}"));
                        Some(match server {
                            Some("uvicorn") => format!("uvicorn {project}.asgi:application --host {bind} --port $PORT"),
                            Some("hypercorn") => format!("hypercorn {project}.asgi:application --bind {bind}:$PORT"),
                            Some("granian") => format!("granian --interface asgi {project}.asgi:application --host {bind} --port $PORT"),
                            _ => {
                                if server.is_none() {
                                    reasons.push("no gunicorn in the dependencies: add it".to_owned());
                                }
                                format!("gunicorn {project}.wsgi --bind {bind}:$PORT")
                            }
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
                        Some("gunicorn") if depends("uvicorn-worker") || depends("uvicorn") => format!(
                            "gunicorn {target} -k uvicorn_worker.UvicornWorker --bind {bind}:$PORT"
                        ),
                        _ => format!("uvicorn {target} --host {bind} --port $PORT"),
                    }
                })
            }
            Some("flask") => find_app(dir, "Flask")?.map(|target| {
                reasons.push(format!("application {target}"));
                match server {
                    Some("gunicorn") => format!("gunicorn {target} --bind {bind}:$PORT"),
                    Some("granian") => format!("granian --interface wsgi {target} --host {bind} --port $PORT"),
                    _ => {
                        reasons.push("no gunicorn in the dependencies: add it for production".to_owned());
                        let (module, variable) = target.split_once(':').unwrap_or((&target, "app"));
                        format!("flask --app {module}:{variable} run --host {bind} --port $PORT")
                    }
                }
            }),
            Some("streamlit") => APP_FILES
                .iter()
                .find(|f| dir.join(f).is_file())
                .map(|f| format!("streamlit run {f} --server.address {bind} --server.port $PORT")),
            _ => None,
        }
        .map(|command| tool.run(&command))
        .or_else(|| {
            ["main.py", "app.py", "server.py"]
                .into_iter()
                .find(|f| dir.join(f).is_file())
                .map(|f| {
                    reasons.push(format!("an entry file {f}"));
                    tool.run(&format!("python {f}"))
                })
        })
    };
    if run.is_none() {
        reasons.push("nothing to start found: set run.command in hostrix.toml".to_owned());
    }
    hints.build = Some(build);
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
