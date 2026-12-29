//! Sites made of plain files: an `index.html`, or the sources of a static
//! site generator (Hugo, Zola, Jekyll, MkDocs).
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

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let file = |name: &str| dir.join(name).is_file();
    let folder = |name: &str| dir.join(name).is_dir();
    let config_toml = read_text(dir, "config.toml")?.unwrap_or_default();
    let generator: Option<(&str, &str, &str, &str)> = if ["toml", "yaml", "yml", "json"]
        .iter()
        .any(|kind| file(&format!("hugo.{kind}")))
        || (config_toml.contains("baseURL") && folder("content"))
    {
        Some(("hugo", HUGO, "public", "Hugo configuration"))
    } else if config_toml.contains("base_url") && folder("templates") {
        Some(("zola", "zola build", "public", "Zola configuration"))
    } else if file("mkdocs.yml") || file("mkdocs.yaml") {
        let build = if file("requirements.txt") {
            "pip install --user -r requirements.txt && mkdocs build"
        } else {
            "pip install --user mkdocs && mkdocs build"
        };
        Some(("mkdocs", build, "site", "mkdocs.yml"))
    } else if file("_config.yml") && file("Gemfile") {
        Some((
            "jekyll",
            "bundle config set --local path vendor/bundle && bundle install && \
             bundle exec jekyll build",
            "_site",
            "_config.yml",
        ))
    } else {
        None
    };
    let mut hints = Hints::default();
    let (framework, confidence, reasons) = match generator {
        Some((name, build, output, why)) => {
            hints.build = Some(build.to_owned());
            hints.output = Some(output.to_owned());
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
