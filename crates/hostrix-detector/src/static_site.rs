//! Sites made of plain files: an `index.html`, or the sources of a static
//! site generator (Hugo, Zola, Jekyll, MkDocs, Middleman, nanoc, Pelican,
//! Sphinx).
//!
//! Nothing runs: the files of the output directory are served as they
//! are. A generator builds them first.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, read_text};

/// Hugo is taken from PyPI where the server has none: it is one program,
/// that Python brings. `HUGO_VERSION`, in `[build.env]`, says which.
const HUGO: &str = "{ command -v hugo >/dev/null || \
    pip install --user \"hugo${HUGO_VERSION:+==$HUGO_VERSION}\"; } && hugo --minify";

/// What installs and calls the tool `command` of a site made with Ruby.
fn bundled(command: &str) -> String {
    format!(
        "bundle config set --local path vendor/bundle && bundle install && bundle exec {command}"
    )
}

/// What installs `tool`, with what `dir` asks for, then calls `command`.
fn with_pip(dir: &Path, tool: &str, command: &str) -> String {
    let asked = if dir.join("requirements.txt").is_file() {
        " -r requirements.txt"
    } else {
        ""
    };
    format!("pip install --user {tool}{asked} && {command}")
}

/// The folder that the only quotes of the line of `text` with `key` say:
/// `set :build_dir, 'public'`.
fn quoted(text: &str, key: &str) -> Option<String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.starts_with('#') && line.contains(key))?;
    plain(line.split(['\'', '"']).nth(1)?)
}

/// `folder`, when it is one of the project.
fn plain(folder: &str) -> Option<String> {
    let folder = folder.trim_start_matches("./").trim_matches('/');
    let usual = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
    (!folder.is_empty() && !folder.contains("..") && folder.chars().all(usual))
        .then(|| folder.to_owned())
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let file = |name: &str| dir.join(name).is_file();
    let folder = |name: &str| dir.join(name).is_dir();
    let config_toml = read_text(dir, "config.toml")?.unwrap_or_default();
    let gemfile = read_text(dir, "Gemfile")?.unwrap_or_default();
    let nanoc = match read_text(dir, "nanoc.yaml")? {
        Some(text) => Some(text),
        None => read_text(dir, "nanoc.yml")?,
    };
    let own = |build: &str, output: &str| (build.to_owned(), output.to_owned());
    let generator: Option<(&str, (String, String), &str)> = if ["toml", "yaml", "yml", "json"]
        .iter()
        .any(|kind| file(&format!("hugo.{kind}")))
        || (config_toml.contains("baseURL") && folder("content"))
    {
        Some(("hugo", own(HUGO, "public"), "Hugo configuration"))
    } else if config_toml.contains("base_url") && folder("templates") {
        Some(("zola", own("zola build", "public"), "Zola configuration"))
    } else if file("mkdocs.yml") || file("mkdocs.yaml") {
        let build = with_pip(dir, "mkdocs", "mkdocs build");
        Some(("mkdocs", own(&build, "site"), "mkdocs.yml"))
    } else if file("_config.yml") && file("Gemfile") {
        let build = bundled("jekyll build");
        Some(("jekyll", own(&build, "_site"), "_config.yml"))
    } else if file("config.rb") && gemfile.contains("middleman") {
        let config = read_text(dir, "config.rb")?.unwrap_or_default();
        let output = quoted(&config, ":build_dir").unwrap_or_else(|| "build".to_owned());
        let build = bundled("middleman build");
        Some(("middleman", (build, output), "config.rb"))
    } else if let Some(config) = nanoc.filter(|_| !gemfile.is_empty()) {
        let output = serde_saphyr::from_str::<serde_json::Value>(&config)
            .ok()
            .and_then(|config| plain(config.get("output_dir")?.as_str()?))
            .unwrap_or_else(|| "output".to_owned());
        let build = bundled("nanoc compile");
        Some(("nanoc", (build, output), "nanoc.yaml"))
    } else if file("pelicanconf.py") {
        // The one for the public, that takes the other.
        let settings = if file("publishconf.py") {
            "publishconf.py"
        } else {
            "pelicanconf.py"
        };
        let command = format!("pelican content -s {settings} -o output");
        let build = with_pip(dir, "'pelican[markdown]'", &command);
        Some(("pelican", own(&build, "output"), "pelicanconf.py"))
    } else if file("conf.py") && (file("index.rst") || file("index.md")) {
        let build = with_pip(dir, "sphinx", "sphinx-build -b html . _build/html");
        Some(("sphinx", own(&build, "_build/html"), "conf.py"))
    } else {
        None
    };
    let mut hints = Hints::default();
    let (framework, confidence, reasons) = match generator {
        Some((name, (build, output), why)) => {
            hints.build = Some(build);
            hints.output = Some(output.clone());
            (
                Some(name.to_owned()),
                85,
                vec![why.to_owned(), format!("built into {output}/")],
            )
        }
        None => {
            let Some(output) = [
                "index.html",
                "public/index.html",
                "dist/index.html",
                "docs/index.html",
            ]
            .into_iter()
            .find(|f| file(f)) else {
                return Ok(None);
            };
            let directory = output.trim_end_matches("index.html").trim_end_matches('/');
            hints.output = Some(if directory.is_empty() {
                ".".to_owned()
            } else {
                directory.to_owned()
            });
            (
                None,
                if directory.is_empty() { 70 } else { 60 },
                vec![format!("{output}: served as it is")],
            )
        }
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Static,
            framework,
            confidence,
            reasons,
        },
        hints,
    }))
}
