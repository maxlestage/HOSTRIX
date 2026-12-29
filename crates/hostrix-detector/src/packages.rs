//! What a project needs of the system itself: the programs its libraries
//! call (FFmpeg, ImageMagick, a browser…) and the libraries they are
//! compiled with, as packages of Debian and Ubuntu.
//!
//! The project may name them, in the files other platforms read: `Aptfile`,
//! `nixpacks.toml` (`aptPkgs`), `railpack.json` (`aptPackages`). Otherwise
//! they are those that its dependencies are known to need, development ones
//! left out: a browser that only tests drive is not wanted in production.

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::read_text;

/// A package of the system, and why it is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageNeed {
    /// Its name in Debian.
    pub name: String,
    /// Why.
    pub reason: String,
    /// Whether the project names it itself: nothing works around it then.
    pub asked: bool,
}

/// Whether `name` is the name of a package, with the version or the
/// architecture it may be followed by, and nothing that a shell or `apt-get`
/// would read otherwise.
pub fn is_package(name: &str) -> bool {
    name.len() > 1
        && name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.:=~".contains(c))
}

/// Dependencies, and the packages they need.
type Known = &'static [(&'static [&'static str], &'static [&'static str])];

const FFMPEG: &[&str] = &["ffmpeg"];
const BROWSER: &[&str] = &["chromium", "fonts-liberation"];
const DRIVEN: &[&str] = &["chromium", "chromium-driver", "fonts-liberation"];
const MAGICK: &[&str] = &["imagemagick"];
const PDF: &[&str] = &["poppler-utils"];
const TEXT: &[&str] = &["tesseract-ocr"];

const NODE: Known = &[
    (&["fluent-ffmpeg"], FFMPEG),
    (&["puppeteer", "playwright", "playwright-chromium"], BROWSER),
    (&["selenium-webdriver"], DRIVEN),
    (&["gm", "imagemagick"], &["graphicsmagick", "imagemagick"]),
    (&["pdf2pic"], &["graphicsmagick", "ghostscript"]),
    (&["node-poppler", "pdf-poppler", "pdf-img-convert"], PDF),
    (&["node-tesseract-ocr"], TEXT),
    (&["simple-git", "nodegit"], &["git"]),
    (&["node-pandoc", "pandoc-filter"], &["pandoc"]),
];

/// Those that bring FFmpeg themselves.
const OWN_FFMPEG: &[&str] = &["ffmpeg-static", "@ffmpeg-installer/ffmpeg"];

const PYTHON: Known = &[
    (&["ffmpeg-python", "pydub", "openai-whisper"], FFMPEG),
    (&["playwright"], BROWSER),
    (&["selenium"], DRIVEN),
    (&["pdf2image", "pdftotext"], PDF),
    (&["pytesseract"], TEXT),
    (
        &["weasyprint"],
        &[
            "libpango-1.0-0",
            "libpangoft2-1.0-0",
            "libharfbuzz-subset0",
            "fonts-liberation",
        ],
    ),
    (&["cairosvg", "cairocffi"], &["libcairo2"]),
    (
        &["pycairo"],
        &["build-essential", "pkg-config", "libcairo2-dev"],
    ),
    (&["wand"], &["libmagickwand-dev"]),
    (&["python-magic"], &["file"]),
    (&["opencv-python"], &["libgl1", "libglib2.0-0"]),
    (&["graphviz", "pydot"], &["graphviz"]),
    (&["pypandoc"], &["pandoc"]),
    (&["gitpython"], &["git"]),
    (&["pyzbar"], &["libzbar0"]),
    (&["ghostscript", "camelot-py"], &["ghostscript"]),
    (
        &["mysqlclient"],
        &[
            "build-essential",
            "pkg-config",
            "default-libmysqlclient-dev",
        ],
    ),
    (&["psycopg2"], &["build-essential", "libpq-dev"]),
    (
        &["python-ldap"],
        &["build-essential", "libldap2-dev", "libsasl2-dev"],
    ),
    (&["pyaudio"], &["build-essential", "portaudio19-dev"]),
];

const RUBY: Known = &[
    (&["mini_magick"], MAGICK),
    (
        &["rmagick"],
        &["build-essential", "pkg-config", "libmagickwand-dev"],
    ),
    (&["image_processing", "ruby-vips"], &["libvips42"]),
    (&["streamio-ffmpeg"], FFMPEG),
    (&["ferrum", "cuprite", "grover"], BROWSER),
    (&["selenium-webdriver"], DRIVEN),
    (
        &["mysql2"],
        &["build-essential", "default-libmysqlclient-dev"],
    ),
    (&["pg"], &["build-essential", "libpq-dev"]),
    (&["rtesseract"], TEXT),
];

const PHP: Known = &[
    (&["php-ffmpeg/php-ffmpeg"], FFMPEG),
    (&["pbmedia/laravel-ffmpeg"], FFMPEG),
    (&["spatie/browsershot", "chrome-php/chrome"], BROWSER),
    (&["spatie/pdf-to-image"], &["ghostscript"]),
    (&["spatie/pdf-to-text"], PDF),
    (&["thiagoalessio/tesseract_ocr"], TEXT),
];

const GO: Known = &[
    (
        &["github.com/h2non/bimg", "github.com/davidbyttow/govips"],
        &["gcc", "libc6-dev", "pkg-config", "libvips-dev"],
    ),
    (
        &["gopkg.in/gographics/imagick"],
        &["gcc", "libc6-dev", "pkg-config", "libmagickwand-dev"],
    ),
    (&["github.com/mattn/go-sqlite3"], &["gcc", "libc6-dev"]),
    (
        &["github.com/chromedp/chromedp", "github.com/go-rod/rod"],
        BROWSER,
    ),
    (&["github.com/u2takey/ffmpeg-go"], FFMPEG),
];

const ELIXIR: Known = &[
    (&["chromic_pdf"], BROWSER),
    (&["mogrify"], MAGICK),
    (&["ffmpex"], FFMPEG),
];

/// The crates that look for a library of the system, the one that brings it
/// instead, and its packages.
const RUST: &[(&str, &[&str], &[&str])] = &[
    (
        "openssl-sys",
        &["openssl-src"],
        &["libssl-dev", "pkg-config"],
    ),
    ("pq-sys", &["pq-src"], &["libpq-dev"]),
    (
        "mysqlclient-sys",
        &["mysqlclient-src"],
        &["default-libmysqlclient-dev", "pkg-config"],
    ),
    (
        "prost-build",
        &["protoc-bin-vendored", "protobuf-src", "protox"],
        &["protobuf-compiler"],
    ),
];

/// The packages the project in `dir` needs.
pub fn read(dir: &Path) -> HostrixResult<Vec<PackageNeed>> {
    let mut found = Vec::new();
    asked(dir, &mut found)?;
    node(dir, &mut found)?;
    known(
        &mut found,
        PYTHON,
        &crate::python::packages(dir)?,
        "the packages of Python",
    );
    known(&mut found, RUBY, &gems(dir)?, "Gemfile");
    let composer = json(dir, "composer.json")?;
    known(
        &mut found,
        PHP,
        &keys(&composer, "require"),
        "composer.json",
    );
    known(&mut found, GO, &modules(dir)?, "go.mod");
    if let Some(mix) = read_text(dir, "mix.exs")? {
        let code = crate::elixir::code(&mix);
        let deps: Vec<String> = crate::elixir::dependencies(&code)
            .into_iter()
            .map(str::to_owned)
            .collect();
        known(&mut found, ELIXIR, &deps, "mix.exs");
    }
    rust(dir, &mut found)?;
    Ok(found)
}

/// Adds the package `name`, unless it is there.
fn add(found: &mut Vec<PackageNeed>, name: &str, reason: &str, asked: bool) {
    if !found.iter().any(|p| p.name == name) {
        found.push(PackageNeed {
            name: name.to_owned(),
            reason: reason.to_owned(),
            asked,
        });
    }
}

/// Adds the packages that `dependencies`, read in `file`, are known to need.
fn known(found: &mut Vec<PackageNeed>, table: Known, dependencies: &[String], file: &str) {
    for (needing, packages) in table {
        if let Some(one) = needing
            .iter()
            .find(|one| dependencies.iter().any(|d| d == *one))
        {
            for package in *packages {
                add(found, package, &format!("{one} in {file}"), false);
            }
        }
    }
}

/// The packages the project names itself.
pub(crate) fn asked(dir: &Path, found: &mut Vec<PackageNeed>) -> HostrixResult<()> {
    let mut named = |names: Vec<String>, file: &str| {
        for name in names.iter().filter(|name| is_package(name)) {
            add(found, name, file, true);
        }
    };
    if let Some(text) = read_text(dir, "Aptfile")? {
        // Its other lines are the address of a package, or a repository.
        let lines = text
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default().trim().to_owned());
        named(lines.collect(), "Aptfile");
    }
    if let Some(text) = read_text(dir, "nixpacks.toml")?
        && let Ok(table) = text.parse::<toml::Table>()
    {
        let phases = table.get("phases").and_then(toml::Value::as_table);
        let names = phases
            .into_iter()
            .flat_map(toml::Table::values)
            .filter_map(|phase| phase.get("aptPkgs")?.as_array())
            .flatten()
            .filter_map(toml::Value::as_str)
            .map(str::to_owned);
        named(names.collect(), "nixpacks.toml");
    }
    if let Some(railpack) = json(dir, "railpack.json")? {
        let listed = |of: &Value, name: &str| -> Vec<String> {
            let names = of.get(name).and_then(Value::as_array);
            names
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let mut names = listed(&railpack, "buildAptPackages");
        if let Some(deploy) = railpack.get("deploy") {
            names.extend(listed(deploy, "aptPackages"));
        }
        named(names, "railpack.json");
    }
    Ok(())
}

fn json(dir: &Path, file: &str) -> HostrixResult<Option<Value>> {
    Ok(read_text(dir, file)?.and_then(|text| serde_json::from_str(&text).ok()))
}

/// The names of the object `section` of `of`.
fn keys(of: &Option<Value>, section: &str) -> Vec<String> {
    of.as_ref()
        .and_then(|of| of.get(section)?.as_object())
        .map(|names| names.keys().cloned().collect())
        .unwrap_or_default()
}

fn node(dir: &Path, found: &mut Vec<PackageNeed>) -> HostrixResult<()> {
    let package = json(dir, "package.json")?;
    let mut names = keys(&package, "dependencies");
    names.extend(keys(&package, "optionalDependencies"));
    if names.iter().any(|name| OWN_FFMPEG.contains(&name.as_str())) {
        names.retain(|name| name != "fluent-ffmpeg");
    }
    known(found, NODE, &names, "package.json");
    if let Some(one) = compiled(dir)? {
        for package in ["build-essential", "python3"] {
            let reason = format!("{one} in package-lock.json is compiled");
            add(found, package, &reason, false);
        }
    }
    Ok(())
}

/// A package of the lock file of npm that is compiled when it is installed:
/// it is made of C++, and nothing brings it already compiled.
fn compiled(dir: &Path) -> HostrixResult<Option<String>> {
    /// What one is compiled with.
    const COMPILED: &[&str] = &["nan", "node-addon-api", "bindings", "node-gyp"];
    /// What finds one already compiled.
    const READY: &[&str] = &[
        "prebuild-install",
        "node-gyp-build",
        "node-gyp-build-optional-packages",
        "node-pre-gyp",
        "@mapbox/node-pre-gyp",
        "install-artifact-from-github",
        "detect-libc",
    ];
    let Some(lock) = json(dir, "package-lock.json")? else {
        return Ok(None);
    };
    let packages = lock.get("packages").and_then(Value::as_object);
    Ok(packages.into_iter().flatten().find_map(|(at, package)| {
        let said = |field: &str| package.get(field) == Some(&Value::Bool(true));
        let uses = |names: &[&str]| {
            let of = package.get("dependencies").and_then(Value::as_object);
            of.is_some_and(|of| names.iter().any(|name| of.contains_key(*name)))
        };
        let name = at.rsplit("node_modules/").next()?;
        // node-sass fetches its own; what is optional may fail.
        (said("hasInstallScript")
            && !said("optional")
            && package.get("os").is_none()
            && name != "node-sass"
            && uses(COMPILED)
            && !uses(READY))
        .then(|| name.to_owned())
    }))
}

/// The gems of the `Gemfile` that are there in production.
fn gems(dir: &Path) -> HostrixResult<Vec<String>> {
    let Some(text) = read_text(dir, "Gemfile")? else {
        return Ok(Vec::new());
    };
    // Whether each block that is open is left out.
    let mut blocks: Vec<bool> = Vec::new();
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let aside = line.contains(":development") || line.contains(":test");
        let out = blocks.contains(&true);
        if line == "end" {
            blocks.pop();
        } else if line.ends_with(" do") || line.starts_with("if ") || line.starts_with("unless ") {
            blocks.push(aside && !line.contains(":production"));
        } else if !out && !aside {
            found.extend(crate::ruby::gems(line));
        }
    }
    Ok(found)
}

/// The modules of `go.mod`, without the number of their version (`/v2`).
fn modules(dir: &Path) -> HostrixResult<Vec<String>> {
    let text = read_text(dir, "go.mod")?.unwrap_or_default();
    let mut found = Vec::new();
    for line in text.lines().filter(|line| !line.contains("// indirect")) {
        for word in line.split_whitespace().filter(|word| word.contains('/')) {
            let bare = word.rsplit_once("/v").filter(|(_, number)| {
                !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
            });
            let bare = bare.map_or(word, |(name, _)| name);
            // `gopkg.in/gographics/imagick.v3`.
            let bare = match bare.rsplit_once(".v") {
                Some((name, _)) if bare.starts_with("gopkg.in/") => name,
                _ => bare,
            };
            found.push(bare.to_owned());
        }
    }
    Ok(found)
}

fn rust(dir: &Path, found: &mut Vec<PackageNeed>) -> HostrixResult<()> {
    let Some(text) = read_text(dir, "Cargo.lock")? else {
        return Ok(());
    };
    let has = |name: &str| {
        text.lines()
            .any(|line| line.strip_prefix("name = ").map(|n| n.trim_matches('"')) == Some(name))
    };
    for (needing, bringing, packages) in RUST {
        if has(needing) && !bringing.iter().any(|one| has(one)) {
            for package in *packages {
                add(found, package, &format!("{needing} in Cargo.lock"), false);
            }
        }
    }
    Ok(())
}

/// What a build adds for Playwright, that drives a browser of its own: kept
/// with the project, where [`BROWSERS`] says.
pub(crate) const PLAYWRIGHT: &str = "PLAYWRIGHT_BROWSERS_PATH=0 playwright install chromium";

/// Where Playwright keeps and finds its browsers: in its own folder.
pub const BROWSERS: (&str, &str) = ("PLAYWRIGHT_BROWSERS_PATH", "0");

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn of(files: &[(&str, &str)]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let found = read(dir.path()).unwrap();
        found.into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn those_named_are_kept_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Aptfile"),
            "# for the videos\nffmpeg # all of it\nlibvips42=8.16.1-1\n\n\
             :repo:deb https://example.com/ stable main\nhttps://example.com/a.deb\n\
             -oDebug=1\njq; reboot\n$(reboot)\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("nixpacks.toml"),
            "[phases.setup]\naptPkgs = [\"...\", \"jq\", \"ffmpeg\"]\nnixPkgs = [\"zip\"]\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("railpack.json"),
            r#"{"buildAptPackages": ["cmake"], "deploy": {"aptPackages": ["...", "curl"]}}"#,
        )
        .unwrap();
        let found = read(dir.path()).unwrap();
        let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["ffmpeg", "libvips42=8.16.1-1", "jq", "cmake", "curl"]
        );
        assert!(found.iter().all(|p| p.asked));
        assert_eq!(found[0].reason, "Aptfile");
    }

    #[test]
    fn those_of_the_dependencies_in_production() {
        let node = |deps: &str| of(&[("package.json", deps)]);
        assert_eq!(
            node(r#"{"dependencies": {"puppeteer": "^24"}}"#),
            ["chromium", "fonts-liberation"]
        );
        // For the tests alone.
        assert!(node(r#"{"devDependencies": {"playwright": "^1"}}"#).is_empty());
        assert_eq!(
            node(r#"{"dependencies": {"fluent-ffmpeg": "^2"}}"#),
            ["ffmpeg"]
        );
        assert!(
            node(r#"{"dependencies": {"fluent-ffmpeg": "^2", "ffmpeg-static": "^5"}}"#).is_empty()
        );
        assert_eq!(
            of(&[("requirements.txt", "PyTesseract==0.3\nmysqlclient>=2\n")]),
            [
                "tesseract-ocr",
                "build-essential",
                "pkg-config",
                "default-libmysqlclient-dev"
            ]
        );
        assert_eq!(
            of(&[(
                "Gemfile",
                "gem 'rails'\ngem \"image_processing\", \"~> 1.2\"\n\
                 gem 'mini_magick', group: :test\n# gem 'rmagick'\n\
                 group :development, :test do\n  platforms :mri do\n    gem 'pg'\n  end\n  \
                 gem 'selenium-webdriver'\nend\ngem 'streamio-ffmpeg'\n"
            )]),
            ["libvips42", "ffmpeg"]
        );
        assert_eq!(
            of(&[(
                "composer.json",
                r#"{"require": {"spatie/pdf-to-text": "^1"}, "require-dev": {"spatie/browsershot": "^5"}}"#
            )]),
            ["poppler-utils"]
        );
        assert_eq!(
            of(&[(
                "go.mod",
                "module example.com/a\n\nrequire (\n\tgithub.com/davidbyttow/govips/v2 v2.16.0\n\
                 \tgithub.com/mattn/go-sqlite3 v1.14.0 // indirect\n)\n"
            )]),
            ["gcc", "libc6-dev", "pkg-config", "libvips-dev"]
        );
        assert_eq!(
            of(&[(
                "mix.exs",
                "defp deps do\n[\n{:chromic_pdf, \"~> 1.17\"}\n]\nend\n"
            )]),
            ["chromium", "fonts-liberation"]
        );
    }

    #[test]
    fn what_the_crates_look_for_in_the_system() {
        let lock = |names: &[&str]| -> Vec<String> {
            let text: String = names
                .iter()
                .map(|n| format!("[[package]]\nname = \"{n}\"\nversion = \"1.0.0\"\n\n"))
                .collect();
            of(&[("Cargo.lock", &text)])
        };
        assert_eq!(lock(&["openssl-sys"]), ["libssl-dev", "pkg-config"]);
        assert!(lock(&["openssl-sys", "openssl-src"]).is_empty());
        assert_eq!(lock(&["prost-build"]), ["protobuf-compiler"]);
        assert!(lock(&["openssl-probe", "rustls"]).is_empty());
    }

    #[test]
    fn a_compiler_for_what_npm_compiles() {
        let lock = |package: &str| {
            let text = format!(
                r#"{{"packages": {{"": {{}}, "node_modules/a/node_modules/b": {package}}}}}"#
            );
            of(&[("package.json", "{}"), ("package-lock.json", &text)])
        };
        assert_eq!(
            lock(r#"{"hasInstallScript": true, "dependencies": {"nan": "^2"}}"#),
            ["build-essential", "python3"]
        );
        for ready in [
            r#"{"hasInstallScript": true, "dependencies": {"bindings": "^1", "prebuild-install": "^7"}}"#,
            r#"{"hasInstallScript": true, "optional": true, "dependencies": {"nan": "^2"}}"#,
            r#"{"hasInstallScript": true, "os": ["darwin"], "dependencies": {"nan": "^2"}}"#,
            r#"{"dependencies": {"node-gyp": "^11"}}"#,
        ] {
            assert!(lock(ready).is_empty(), "{ready}");
        }
    }
}
