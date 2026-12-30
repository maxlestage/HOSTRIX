//! Building images: from the project's own `Dockerfile` (or
//! `Containerfile`), or from one HOSTRIX writes from the plan.
//!
//! - [`context`] packs the project into the tar the engine builds from,
//!   leaving out `.git` and what `.dockerignore` lists;
//! - [`generate`] writes a Dockerfile from the plan: the official image of
//!   the runtime at the version the project asks for, the build command,
//!   the start command; plain files are served by Caddy, and PHP by
//!   FrankenPHP;
//! - [`build`] chooses the Dockerfile, sends the context to the engine
//!   and follows the build in the log; the image is tagged
//!   `hostrix/<app>:<build>`.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use hostrix_contracts::model::Stack;
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, BuildId};
use hostrix_core::programs::{MIX, PYTHON};
use hostrix_dependency::choice::{FRANKENPHP, image_of};
use hostrix_dependency::{Runtime, RuntimeRequest};
use hostrix_manifest::Plan;

use crate::buildkit::{text_of, with_text};
use crate::{BuildAsked, ContainerEngine, DEFAULT_USER};

/// The name the generated Dockerfile takes in the context.
pub const GENERATED: &str = "Dockerfile.hostrix";
/// The port generated images listen on, unless the plan fixes one.
pub const DEFAULT_PORT: u16 = 8080;

/// The tag of the image of `build` of `app`.
pub fn tag(app: AppId, build: BuildId) -> String {
    format!("hostrix/{app}:{build}")
}

/// One rule of `.dockerignore`.
#[derive(Debug, Clone)]
struct Rule {
    pattern: String,
    negated: bool,
}

/// Whether `pattern` (with `*` and `?`, `**` across folders) matches
/// `path` or one of its parent folders.
fn matches(pattern: &str, path: &str) -> bool {
    fn glob(pattern: &[u8], text: &[u8]) -> bool {
        match (pattern.first(), text.first()) {
            (None, None) => true,
            (Some(b'*'), _) if pattern.get(1) == Some(&b'*') => {
                let rest = pattern[2..].strip_prefix(b"/").unwrap_or(&pattern[2..]);
                (0..=text.len()).any(|i| glob(rest, &text[i..]))
            }
            (Some(b'*'), _) => (0..=text.len())
                .take_while(|&i| i == 0 || text[i - 1] != b'/')
                .any(|i| glob(&pattern[1..], &text[i..])),
            (Some(b'?'), Some(c)) if *c != b'/' => glob(&pattern[1..], &text[1..]),
            (Some(p), Some(c)) if p == c => glob(&pattern[1..], &text[1..]),
            _ => false,
        }
    }
    let pattern = pattern
        .trim_start_matches("./")
        .trim_start_matches('/')
        .trim_end_matches('/');
    let mut prefix = String::new();
    for part in path.split('/') {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        if glob(pattern.as_bytes(), prefix.as_bytes()) {
            return true;
        }
    }
    false
}

fn rules(dir: &Path) -> Vec<Rule> {
    std::fs::read_to_string(dir.join(".dockerignore"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.strip_prefix('!') {
            Some(rest) => Rule {
                pattern: rest.trim().to_owned(),
                negated: true,
            },
            None => Rule {
                pattern: l.to_owned(),
                negated: false,
            },
        })
        .collect()
}

fn ignored(rules: &[Rule], path: &str) -> bool {
    if path == ".git" || path.starts_with(".git/") {
        return true;
    }
    // The last matching rule decides, as Docker does.
    rules
        .iter()
        .rev()
        .find(|rule| matches(&rule.pattern, path))
        .is_some_and(|rule| !rule.negated)
}

/// The build context of the project in `dir`, as a tar, with its Dockerfile
/// `own`; `extra` adds a file (the generated Dockerfile).
pub fn context(
    dir: &Path,
    own: Option<&str>,
    extra: Option<(&str, &str)>,
) -> HostrixResult<Vec<u8>> {
    let rules = rules(dir);
    // The engine needs them even when they are ignored, and then leaves them
    // out itself.
    let needed = [Some(".dockerignore"), own];
    let mut lacks = own;
    let mut tar = tar::Builder::new(Vec::new());
    tar.follow_symlinks(false);
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder)?.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(dir)
                .map_err(|e| HostrixError::other(e.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            if ignored(&rules, &relative) && !needed.contains(&Some(relative.as_str())) {
                continue;
            }
            lacks = lacks.filter(|own| *own != relative);
            let kind = entry.file_type()?;
            if kind.is_dir() {
                tar.append_dir(&relative, &path)?;
                pending.push(path);
            } else {
                tar.append_path_with_name(&path, &relative)?;
            }
        }
    }
    // In a folder that is left out.
    if let Some(own) = lacks {
        tar.append_path_with_name(dir.join(own), own)?;
    }
    if let Some((name, content)) = extra {
        add(&mut tar, name, content)?;
    }
    let mut bytes = tar.into_inner()?;
    bytes.flush()?;
    Ok(bytes)
}

/// Adds the text file `name` to `tar`.
pub(crate) fn add(tar: &mut tar::Builder<Vec<u8>>, name: &str, content: &str) -> HostrixResult<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, name, content.as_bytes())?;
    Ok(())
}

/// Where the applications of the images HOSTRIX writes keep their own files.
const HOME: &str = "/home/app";

/// Added to the image of a project that would run as root: HOSTRIX does not
/// run it so. What it may write to, as root would have, is then of its user:
/// the folder it starts in, and those of the usual servers (nginx, Apache,
/// Caddy). The libraries and the large files stay as they are, not to be in
/// the image twice.
fn not_root() -> String {
    format!(
        "USER 0\n\
         RUN here=\"$PWD\"; [ \"$here\" != / ] || here=; \
         for dir in $here /run /var/run /var/cache /var/log /var/lib/nginx /data /config; do \
         [ ! -d \"$dir\" ] || find \"$dir/\" -xdev \
         \\( -name node_modules -o -name vendor -o -name .venv -o -name venv \\) -prune -o \
         \\( -type d -o -size -40960 \\) -exec chown -h {DEFAULT_USER} {{}} + ; done\n\
         USER {DEFAULT_USER}\n"
    )
}

/// A shell command as an exec-form JSON array, for `CMD`.
fn exec_form(command: &str) -> String {
    let quoted = serde_json::to_string(command).unwrap_or_else(|_| "\"\"".to_owned());
    format!("[\"/bin/sh\", \"-c\", {quoted}]")
}

/// What reads the packages of Debian there are. Those of a release that is no
/// longer kept have moved, with the older images.
const APT_UPDATE: &str = "{ apt-get update || { \
     sed -i -e 's|https\\?://[a-z.]*debian.org|http://archive.debian.org|' -e '/-updates/d' \
     /etc/apt/sources.list && apt-get -o Acquire::Check-Valid-Until=false update; }; }";

/// The packages of the system that `plan` needs. One that is only thought to
/// be needed does not stop the build where it does not exist.
fn packages(plan: &Plan) -> String {
    let named = |asked: bool| -> Vec<&str> {
        let of = plan.packages.iter().filter(|p| p.asked == asked);
        of.map(|p| p.name.as_str()).collect()
    };
    let (asked, thought) = (named(true), named(false));
    if asked.is_empty() && thought.is_empty() {
        return String::new();
    }
    let mut set = asked.join(" ");
    let mut text = format!("RUN {APT_UPDATE}");
    if !thought.is_empty() {
        let _ = write!(
            text,
            " && set -- {set}; for one in {}; do \
             ! apt-get install -s $one > /dev/null 2>&1 || set -- \"$@\" $one; done",
            thought.join(" ")
        );
        set = "\"$@\"".to_owned();
    }
    let _ = writeln!(
        text,
        " && apt-get install -y --no-install-recommends {set} && rm -rf /var/lib/apt/lists/*"
    );
    let browser: Vec<String> = plan
        .browser(true)
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    if !browser.is_empty() {
        let _ = writeln!(text, "ENV {}", browser.join(" "));
    }
    text
}

/// What the official image of a runtime does not have, and that `build`
/// calls: the other runtimes of the project, Composer, Maven, Gradle.
fn beside(build: &str, requests: &[RuntimeRequest]) -> String {
    let mut text = String::new();
    let first = requests.first().map(|r| r.runtime);
    let frankenphp = requests
        .first()
        .and_then(image_of)
        .is_some_and(|image| image.starts_with(FRANKENPHP));
    if let Some(node) = requests.iter().skip(1).find(|r| r.runtime == Runtime::Node)
        && let Some(image) = image_of(node)
    {
        // Node.js, with a library it asks for and these images lack (libatomic,
        // from Node.js 25: copied beside it, so that one file is always
        // there), and npm.
        let _ = writeln!(
            text,
            "COPY --from={image} /usr/local/bin/node /usr/lib/*-linux-gnu/libatomic.so.1* /usr/local/node/\n\
             COPY --from={image} /usr/local/lib/node_modules /usr/local/lib/node_modules\n\
             RUN mv /usr/local/node/node /usr/local/bin/node && \
             cp -an /usr/local/node/. /usr/local/lib/ && ldconfig && \
             ln -sf ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm && \
             ln -sf ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx"
        );
    }
    let calls = |tool: &str| {
        build
            .split("&&")
            .any(|command| command.split_whitespace().next() == Some(tool))
    };
    // The image of PHP reaches no database, and its frameworks ask for more.
    if first == Some(Runtime::Php) {
        text.push_str(&if calls("composer") {
            format!("COPY --from=docker.io/library/composer:2 /usr/bin/composer /usr/local/bin/composer\n\
             RUN {APT_UPDATE} && apt-get install -y --no-install-recommends \
             git unzip libicu-dev libpq-dev libzip-dev && rm -rf /var/lib/apt/lists/* && \
             docker-php-ext-install -j\"$(nproc)\" bcmath intl mysqli pcntl pdo_mysql pdo_pgsql zip\n")
        } else {
            "RUN docker-php-ext-install -j\"$(nproc)\" mysqli pdo_mysql\n".to_owned()
        });
    }
    if frankenphp && calls("composer") {
        // The Dockerfile is there with them, whether or not they are: from
        // nothing, nothing is copied.
        let _ = writeln!(
            text,
            "COPY {GENERATED} composer.* /tmp/needs/\n\
             RUN set -- $(php -r '{EXTENSIONS}'); [ $# = 0 ] || install-php-extensions \"$@\""
        );
    }
    if first == Some(Runtime::Java) {
        for (tool, image, home) in [
            ("mvn", "docker.io/library/maven:3", "/usr/share/maven"),
            ("gradle", "docker.io/library/gradle:jdk", "/opt/gradle"),
        ] {
            if calls(tool) {
                let _ = writeln!(
                    text,
                    "COPY --from={image} {home} {home}\nRUN ln -s {home}/bin/{tool} /usr/local/bin/{tool}"
                );
            }
        }
    }
    text
}

/// The options of Caddy, that serves the sites and, within FrankenPHP, PHP:
/// it is behind the proxy of HOSTRIX, which has the names and certificates.
const CADDY: &str = "{
	admin off
	auto_https off
	persist_config off
	log {
		level WARN
	}
	servers {
		protocols h1
	}
";

/// How a site is served: as the program of HOSTRIX does natively
/// ([`hostrix_contracts::site`]).
const SITE_SERVER: &str = r#"}

:{$PORT} {
	root /www
	header X-Content-Type-Options nosniff
	header ?Cache-Control "public, max-age=0, must-revalidate"
	@kept {
		path_regexp ^/(_next/static|_astro|_app/immutable|_nuxt)/|^/assets/.*-[A-Za-z0-9_-]{8}\.(js|mjs|css)$|-[A-Z2-7]{8}\.(js|mjs|css)$
		not path_regexp ^/assets/.*-[a-z]{8}\.(js|mjs|css)$
		file
	}
	header @kept Cache-Control "public, max-age=31536000, immutable"
	try_files {path} {path}/ {path}.html
	import /etc/caddy/missing
	file_server
}"#;

/// What is shown for what is not found: the `404.html` of the site, else the
/// only page of an application that reads the address itself.
const MISSING: [(&str, &str); 3] = [
    (
        "[ -f /www/404.html ]",
        "handle_errors 404 {
	rewrite * /404.html
	file_server {
		status 404
	}
}",
    ),
    (
        "[ \"$(find /www -name '*.html')\" = /www/index.html ]",
        "@page {
	header Accept *text/html*
	not path */.* */hostrix.toml
	not file {path} {path}/index.html
}
rewrite @page /index.html",
    ),
    (
        "true",
        "handle_errors 404 {
	respond \"Not Found\" 404
}",
    ),
];

/// The command writing `lines` in a file, for a shell.
fn written(lines: &str, file: &str) -> String {
    let lines: Vec<String> = lines.lines().map(|line| format!("'{line}'")).collect();
    format!("printf '%s\\n' {} > {file}", lines.join(" "))
}

/// What makes the image of a site, once its files are in `/www`: without what
/// the project keeps for itself.
fn site() -> String {
    let missing: Vec<String> = MISSING
        .iter()
        .map(|(when, what)| format!("if {when}; then {}; ", written(what, "/etc/caddy/missing")))
        .collect();
    format!(
        // Let to listen under the port 1024, it would not start in a
        // container without that right.
        "RUN setcap -r /usr/bin/caddy && {}\n\
         RUN find /www -mindepth 1 -name '.*' ! -name .well-known -prune -exec rm -rf {{}} + && \
         rm -f /www/hostrix.toml /www/_redirects /www/_headers /www/netlify.toml \
         /www/vercel.json && {}{}\n\
         ENV XDG_CONFIG_HOME=/tmp XDG_DATA_HOME=/tmp\n",
        written(&format!("{CADDY}{SITE_SERVER}"), "/etc/caddy/Caddyfile"),
        missing.join("el").trim_end(),
        " fi"
    )
}

/// How FrankenPHP serves a folder of the application (`FOLDER`): the pages of
/// PHP, else the files, else its `index.php`; never a hidden file, nor those
/// that say how the project is built.
const PHP_SERVER: &str = r#"	frankenphp {
		num_threads 4
		max_threads 16
	}
}

:{$PORT} {
	root FOLDER
	@hidden {
		path_regexp (?i)/(\.|(hostrix\.toml|composer\.(json|lock)|Dockerfile)(/|$))
		not path /.well-known/*
	}
	respond @hidden "Not Found" 404
	php_server {
		try_files {path} {path}/index.php {path}/index.html index.php
	}
}"#;

/// The folder that `run` serves with the small server of PHP, as the
/// detection writes it: `php -S 0.0.0.0:$PORT -t public`.
fn served_by_php(run: &str) -> Option<&str> {
    let folder = run.strip_prefix("php -S 0.0.0.0:$PORT -t ")?;
    let folder = folder.strip_suffix(" .hostrix-guard.php").unwrap_or(folder);
    folder
        .chars()
        .all(|c| c.is_alphanumeric() || "-_./".contains(c))
        .then_some(folder)
}

/// Prints the extensions of PHP that a project and its packages ask for
/// (`ext-redis`) and that the image lacks.
const EXTENSIONS: &str = r#"$read = fn($f) => json_decode((string) @file_get_contents("/tmp/needs/composer.$f"), true) ?: []; $all = [$read("json"), ...($read("lock")["packages"] ?? [])]; $found = []; foreach ($all as $one) foreach ($one["require"] ?? [] as $name => $_) if (preg_match("/^ext-([a-z0-9_-]+)$/i", $name, $m) && !extension_loaded($m[1]) && !extension_loaded(strtr($m[1], "-", " "))) $found[strtolower($m[1])] = 1; echo implode(" ", array_keys($found));"#;

/// What an image of PHP needs once: the settings of production (its errors
/// are for the log, not for the visitors) and, for FrankenPHP, a program that
/// starts without any privilege and the way it serves `folder`.
fn php(frankenphp: bool, folder: Option<&str>) -> String {
    let mut text =
        String::from("RUN cp \"$PHP_INI_DIR/php.ini-production\" \"$PHP_INI_DIR/php.ini\"\n");
    if !frankenphp {
        return text;
    }
    // Let to listen under the port 1024, it would not start in a container
    // without that right.
    text.push_str(
        "RUN setcap -r /usr/local/bin/frankenphp\n\
         ENV XDG_CONFIG_HOME=/tmp XDG_DATA_HOME=/tmp OCTANE_SERVER=frankenphp\n",
    );
    if let Some(folder) = folder {
        let root = match folder {
            "." => "/app".to_owned(),
            folder => format!("/app/{folder}"),
        };
        let server = format!("{CADDY}{}", PHP_SERVER.replace("FOLDER", &root));
        let _ = writeln!(
            text,
            "RUN {}",
            written(&server, "/etc/frankenphp/Caddyfile")
        );
    }
    text
}

/// The command `build`, given `secrets` while it runs: they are files of
/// that command alone, in no layer of the image. An image never holds a
/// secret: one found in `folders` afterwards refuses it. The engine does not
/// see that a value changed and would keep what the one before made: the
/// version is in the command.
pub(crate) fn given(build: &str, secrets: &[(&str, i64)], folders: &str) -> (String, String) {
    let (mut mounts, mut before, mut after) = (String::new(), String::new(), String::new());
    for (name, version) in secrets {
        let _ = write!(mounts, "--mount=type=secret,id={name},mode=0444 ");
        let _ = write!(
            before,
            ": {name} {version}; export {name}=\"$(cat /run/secrets/{name})\"; "
        );
        // By its longest line: the first one of a key is that of all keys.
        let _ = write!(
            after,
            "; line=\"$(printf '%s\\n' \"${name}\" | \
             awk 'length > n {{ n = length; l = $0 }} END {{ print l }}')\"; \
             if [ ${{#line}} -ge 8 ] && \
             found=\"$(grep -rlF -e \"$line\" {folders} | head -n 1)\" && [ -n \"$found\" ]; \
             then echo \"the build wrote the secret {name} into $found: an image never holds a \
             secret. Read it when the application starts instead (give it to the instances), or \
             keep it out of the files the build makes\" >&2; exit 1; fi"
        );
    }
    let build = match secrets.is_empty() {
        true => build.to_owned(),
        // Apart: an `exit` of its own does not skip what follows.
        false => format!("{before}( {build} ) || exit $?{after}"),
    };
    (mounts, build)
}

/// A Dockerfile for `plan`, with the runtimes of `requests`.
pub fn generate(plan: &Plan, requests: &[RuntimeRequest]) -> HostrixResult<String> {
    generate_with(plan, requests, &[])
}

/// The same, whose build is given these `secrets`.
pub fn generate_with(
    plan: &Plan,
    requests: &[RuntimeRequest],
    secrets: &[(&str, i64)],
) -> HostrixResult<String> {
    let port = plan.port.unwrap_or(DEFAULT_PORT);
    let mut text = String::from("# Written by HOSTRIX from the plan of the application.\n");
    if plan.serve_static {
        let output = plan.output.clone().unwrap_or_else(|| ".".to_owned());
        match &plan.build {
            Some(build) => {
                let builder = requests
                    .first()
                    .and_then(image_of)
                    .unwrap_or_else(|| "docker.io/library/node:lts-slim".to_owned());
                let (mounts, command) = given(build, secrets, &format!("/app/{output}"));
                let _ = writeln!(
                    text,
                    "FROM {builder} AS build\n{}{}WORKDIR /app\nCOPY . .\n\
                     ENV PATH=/app/{PYTHON}/bin:/app/node_modules/.bin:$PATH \
                     PYTHONUSERBASE=/app/{PYTHON}\nRUN {mounts}{command}\n",
                    packages(plan),
                    beside(build, requests)
                );
                let _ = writeln!(
                    text,
                    "FROM docker.io/library/caddy:2-alpine\nCOPY --from=build /app/{output} /www"
                );
            }
            None => {
                let _ = writeln!(
                    text,
                    "FROM docker.io/library/caddy:2-alpine\nCOPY {output} /www"
                );
            }
        }
        text.push_str(&site());
        let _ = writeln!(text, "ENV PORT={port}\nEXPOSE {port}");
        let _ = writeln!(
            text,
            "CMD {}",
            exec_form("exec caddy run --config /etc/caddy/Caddyfile")
        );
        return Ok(text);
    }
    let run = plan.run.as_deref().ok_or_else(|| {
        HostrixError::invalid(
            "nothing says how to start the application: set run.command in hostrix.toml",
        )
    })?;
    let request = requests.first().ok_or_else(|| {
        HostrixError::invalid(format!(
            "no runtime known for {}: add a Dockerfile",
            plan.stack.label()
        ))
    })?;
    let image = image_of(request).ok_or_else(|| {
        HostrixError::NotImplemented(format!(
            "no official image for {}: add a Dockerfile, or run it natively",
            request.runtime
        ))
    })?;
    let _ = writeln!(text, "FROM {image}");
    let mut run = run;
    if request.runtime == Runtime::Php {
        let frankenphp = image.starts_with(FRANKENPHP);
        let folder = served_by_php(run).filter(|_| frankenphp);
        text.push_str(&php(frankenphp, folder));
        if folder.is_some() {
            run = "exec frankenphp run --config /etc/frankenphp/Caddyfile";
        }
    }
    // Before the project: kept from a build to the next.
    text.push_str(&packages(plan));
    text.push_str(&beside(plan.build.as_deref().unwrap_or_default(), requests));
    // The application writes to its own folder: Laravel, Rails, Next.js… do
    // not start otherwise. Its user has a name, that Java asks for.
    let (id, group) = DEFAULT_USER.split_once(':').unwrap_or((DEFAULT_USER, "0"));
    let _ = writeln!(
        text,
        "RUN echo app:x:{id}:{group}::{HOME}:/bin/sh >> /etc/passwd && \
         echo app:x:{group}: >> /etc/group && mkdir -p /app {HOME} && \
         chown {DEFAULT_USER} /app {HOME}\nWORKDIR /app\nENV HOME={HOME}"
    );
    let _ = writeln!(text, "COPY --chown={DEFAULT_USER} . .");
    // Called by root, the npm of before Node.js 15 runs what the packages
    // bring as the owner of the folder, who may not write there yet.
    let old = |r: &RuntimeRequest| {
        r.runtime == Runtime::Node && r.requirement.line().is_some_and(|v| v.major < 15)
    };
    if requests.iter().any(old) {
        text.push_str("ENV npm_config_unsafe_perm=true\n");
    }
    if request.runtime == Runtime::Elixir {
        let _ = writeln!(text, "ENV MIX_HOME=/app/{MIX}");
    }
    // What the project installs for itself, as in a native build.
    let _ = writeln!(
        text,
        "ENV PATH=/app/{PYTHON}/bin:/app/node_modules/.bin:$PATH PYTHONUSERBASE=/app/{PYTHON}"
    );
    let pairs = |env: &[(&str, &str)]| -> Vec<String> {
        env.iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect()
    };
    let building = pairs(plan.production_build());
    if !building.is_empty() {
        let _ = writeln!(text, "ENV {}", building.join(" "));
    }
    if let Some(build) = &plan.build {
        // Given to it in the same layer: the files are in the image once.
        // Its group writes there too: with a volume, the user is another.
        let (mounts, build) = given(build, secrets, &format!("/app {HOME}"));
        let _ = writeln!(
            text,
            "RUN {mounts}trap 'chown -Rh {DEFAULT_USER} /app {HOME}; chmod -R g+rwX /app {HOME}' EXIT; \
             {build}"
        );
    }
    let _ = writeln!(text, "USER {DEFAULT_USER}");
    let mut env = vec![format!("PORT={port}"), "HOST=0.0.0.0".to_owned()];
    env.extend(
        pairs(plan.production())
            .into_iter()
            .filter(|pair| !building.contains(pair)),
    );
    if plan.stack == Stack::Python {
        env.push("PYTHONUNBUFFERED=1".to_owned());
    }
    let _ = writeln!(text, "ENV {}", env.join(" "));
    let _ = writeln!(text, "EXPOSE {port}");
    let _ = writeln!(text, "CMD {}", exec_form(run));
    Ok(text)
}

/// The build context of the project in `dir`, made by its own Dockerfile
/// `file`, at its stage `target`.
pub(crate) fn own_context(dir: &Path, file: &str, target: Option<&str>) -> HostrixResult<Vec<u8>> {
    let tar = context(dir, Some(file), None)?;
    let Some(stage) = target else {
        return Ok(tar);
    };
    let text = text_of(&tar, file)?.ok_or_else(|| {
        HostrixError::invalid(format!(
            "build.target: {file} cannot be read, to build its stage {stage}"
        ))
    })?;
    // The last stage is the one built, by every engine.
    with_text(tar, file, &format!("{}\n\nFROM {stage}\n", text.trim_end()))
}

/// The Dockerfile of the project in `dir`, when it has one.
pub fn own_dockerfile(dir: &Path) -> Option<&'static str> {
    ["Dockerfile", "Containerfile"]
        .into_iter()
        .find(|name| dir.join(name).is_file())
}

/// Builds the image of the project in `dir` and tags it `image`: from its
/// own Dockerfile, else from one generated from `plan` and `requests`.
pub async fn build(
    engine: &dyn ContainerEngine,
    dir: &Path,
    plan: &Plan,
    requests: &[RuntimeRequest],
    image: &str,
    asked: &BuildAsked,
    logs: &dyn LogSink,
) -> HostrixResult<()> {
    let own = match &plan.dockerfile {
        Some(name) => {
            // As it is said, or it would be read from elsewhere.
            let file = dir.join(name);
            let place = file.canonicalize().ok().filter(|place| place.is_file());
            if !place.is_some_and(|place| place.starts_with(dir.canonicalize().unwrap_or_default()))
            {
                return Err(HostrixError::invalid(format!(
                    "build.dockerfile: there is no file {name} in the project"
                )));
            }
            Some(name.as_str())
        }
        None => own_dockerfile(dir),
    };
    let target = plan.target.clone().filter(|_| own.is_some());
    let (dockerfile, generated) = match own {
        Some(name) => {
            let stage = target.as_ref().map(|t| format!(", stage {t}"));
            logs.line(&format!(
                "building from the project's {name}{}",
                stage.unwrap_or_default()
            ));
            (name.to_owned(), None)
        }
        None => {
            let version = |name: &String| asked.versions.get(name).copied().unwrap_or_default();
            let names = asked.secrets.0.keys();
            let names: Vec<_> = names.map(|name| (name.as_str(), version(name))).collect();
            let text = generate_with(plan, requests, &names)?;
            logs.line("building from a Dockerfile written by HOSTRIX:");
            for line in text.lines() {
                logs.line(&format!("  {line}"));
            }
            (GENERATED.to_owned(), Some(text))
        }
    };
    let own = generated.is_none();
    let dir = dir.to_path_buf();
    let file = dockerfile.clone();
    let tar = tokio::task::spawn_blocking(move || match generated {
        Some(text) => context(&dir, None, Some((GENERATED, &text))),
        None => own_context(&dir, &file, target.as_deref()),
    })
    .await
    .map_err(|e| HostrixError::other(e.to_string()))??;
    logs.line(&format!("sending a context of {} KiB", tar.len() / 1024));
    engine
        .build_within(tar, &dockerfile, image, asked, logs)
        .await?;
    if own && engine.user_of(image).await?.is_none() {
        logs.line(&format!(
            "it would run as root: HOSTRIX runs it as {DEFAULT_USER}, who may write to its folder"
        ));
        // An image without a shell has nothing to be given: it stays as it is.
        if let Err(error) = engine.add_to(image, &not_root()).await {
            tracing::debug!(%image, %error, "its folder stays that of root");
        }
    }
    Ok(())
}
