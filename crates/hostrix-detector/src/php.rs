//! PHP projects: a `composer.json` (or an `index.php`).
//!
//! Laravel is recognized by `laravel/framework` and its `artisan`, and
//! started by Octane when the project has it; Symfony, Slim and plain PHP
//! are served from their public directory (`public/` when there is one).
//! The PHP version comes from `config.platform.php`, else `require.php`.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::{Finding, Hints, procfile_web, read_text};

/// Frameworks, by the package that gives them away.
const FRAMEWORKS: &[(&str, &str)] = &[
    ("laravel/framework", "laravel"),
    ("symfony/framework-bundle", "symfony"),
    ("slim/slim", "slim"),
    ("cakephp/cakephp", "cakephp"),
    ("yiisoft/yii2", "yii"),
    ("codeigniter4/framework", "codeigniter"),
];

/// The folders served, but for `public`, by usage: Drupal, Bedrock, Craft and
/// Yii (`web`), CakePHP (`webroot`), and those of the servers of before.
const FOLDERS: &[&str] = &[
    "web",
    "webroot",
    "htdocs",
    "public_html",
    "httpdocs",
    "docroot",
    "www",
];

/// Where [`GUARD`] is written.
const GUARD_FILE: &str = ".hostrix-guard.php";

/// Asked before each file when the whole project is served: `.env`,
/// `hostrix.toml` and the like are not for the visitors.
const GUARD: &str = r##"<?php $path = rawurldecode(strtok($_SERVER["REQUEST_URI"], "?")); if (!preg_match("#/(\.(?!well-known/)|(hostrix\.toml|composer\.(json|lock)|Dockerfile)(/|$))#", $path)) { return false; } http_response_code(404); echo "Not Found";"##;

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let composer = read_text(dir, "composer.json")?;
    if composer.is_none()
        && !dir.join("index.php").is_file()
        && !dir.join("public/index.php").is_file()
        && !(FOLDERS.iter()).any(|folder| dir.join(folder).join("index.php").is_file())
    {
        return Ok(None);
    }
    let mut reasons = Vec::new();
    let json: Value = match &composer {
        Some(text) => {
            reasons.push("composer.json".to_owned());
            serde_json::from_str(text).unwrap_or_else(|_| {
                reasons.push("composer.json cannot be read".to_owned());
                Value::Null
            })
        }
        None => {
            reasons.push("index.php".to_owned());
            Value::Null
        }
    };
    let requires = |name: &str| {
        ["require", "require-dev"]
            .iter()
            .any(|key| json.get(key).and_then(|r| r.get(name)).is_some())
    };
    let framework = FRAMEWORKS
        .iter()
        .find(|(package, _)| requires(package))
        .map(|(package, name)| {
            reasons.push(format!("requires {package}"));
            *name
        });

    let mut hints = Hints::default();
    let mut build = Vec::new();
    if composer.is_some() {
        build.push("composer install --no-dev --optimize-autoloader --no-interaction".to_owned());
        if dir.join("composer.lock").is_file() {
            reasons.push("composer.lock: the versions are pinned".to_owned());
        }
    }
    let laravel = framework == Some("laravel") && dir.join("artisan").is_file();
    // After Composer: they may read what it installed.
    if let Some(assets) = crate::node::assets(dir)? {
        build.push(assets);
        reasons.push("package.json: the assets are built with it".to_owned());
    }

    // `vendor/bin/heroku-php-apache2 -C apache.conf public/` is of the servers
    // of Heroku alone: what it serves is kept.
    let (served, web) = match procfile_web(dir)? {
        Some(web) if web.contains("heroku-php-") => {
            let last = web.split_whitespace().last().unwrap_or_default();
            let last = last.trim_start_matches("./").trim_end_matches('/');
            let usual = |c: char| c.is_alphanumeric() || "-_.".contains(c);
            let plain = (last.split('/'))
                .all(|part| !part.is_empty() && part != ".." && part.chars().all(usual));
            let served = plain && dir.join(last).is_dir();
            (served.then(|| last.to_owned()), None)
        }
        web => (None, web),
    };
    let pages = |folder: &str| dir.join(folder).join("index.php").is_file();
    // Drupal is put in its folder by Composer.
    let made = json
        .pointer("/extra/drupal-scaffold/locations/web-root")
        .and_then(Value::as_str)
        .map(|folder| folder.trim_start_matches("./").trim_end_matches('/'))
        .filter(|folder| FOLDERS.contains(folder));
    let docroot = match &served {
        Some(served) => served.as_str(),
        None if dir.join("public").is_dir() => "public",
        None if pages(".") => ".",
        None => (FOLDERS.iter().copied())
            .find(|folder| pages(folder))
            .or(made)
            .unwrap_or("."),
    };
    hints.run = Some(if let Some(web) = web {
        reasons.push("the web process of the Procfile".to_owned());
        web
    } else if laravel && requires("laravel/octane") {
        reasons.push("Laravel Octane".to_owned());
        "php artisan octane:start --host=0.0.0.0 --port=$PORT".to_owned()
    } else {
        reasons.push(format!(
            "served from {docroot}/: by FrankenPHP in a container, natively by the server of PHP"
        ));
        if docroot == "." {
            build.push(format!("printf '%s' '{GUARD}' > {GUARD_FILE}"));
            format!("php -S 0.0.0.0:$PORT -t . {GUARD_FILE}")
        } else {
            format!("php -S 0.0.0.0:$PORT -t {docroot}")
        }
    });

    hints.build = (!build.is_empty()).then(|| build.join(" && "));

    let platform = json
        .get("config")
        .and_then(|c| c.get("platform"))
        .and_then(|p| p.get("php"))
        .and_then(Value::as_str);
    let required = json
        .get("require")
        .and_then(|r| r.get("php"))
        .and_then(Value::as_str);
    hints.runtime_version = platform.or(required).map(|version| {
        reasons.push(format!("PHP {version}"));
        version.to_owned()
    });

    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Php,
            framework: framework.map(str::to_owned),
            confidence: if framework.is_some() {
                90
            } else if composer.is_some() {
                75
            } else {
                60
            },
            reasons,
        },
        hints,
    }))
}
