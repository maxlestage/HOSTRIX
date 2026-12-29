//! Elixir projects: a `mix.exs`.
//!
//! Phoenix is recognized by its dependency, in the project or in one of the
//! applications of an umbrella (`apps_path`), which is built and started from
//! its root. Its assets are made by the task the project has for it
//! (`assets.deploy`), else by the `deploy` script of `assets/package.json`,
//! as Phoenix did before 1.6. Another project that starts something (`mod:`)
//! is started by `mix run --no-halt`; a library is not. A `web:` line in a
//! `Procfile` wins.
//!
//! It is started by Mix rather than made a release: `config/runtime.exs` and
//! what older projects read in `config/prod.exs` are then read at each start,
//! and `mix ecto.migrate` is there.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, procfile_web, read_text};

/// The packages by which a program answers over HTTP without Phoenix.
const SERVERS: &[&str] = &["bandit", "plug_cowboy", "cowboy", "raxx"];

/// `text` without the lines that are comments: `mix new` and Phoenix write
/// examples there.
pub(crate) fn code(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| [line, "\n"])
        .collect()
}

/// The dependencies that `mix`, a `mix.exs` without its comments, names.
pub(crate) fn dependencies(mix: &str) -> Vec<&str> {
    mix.match_indices("{:")
        .filter_map(|(at, open)| {
            let rest = &mix[at + open.len()..];
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
            rest[end..]
                .trim_start()
                .starts_with(',')
                .then_some(&rest[..end])
        })
        .collect()
}

/// The applications of the umbrella in `dir`, relative to it; none when it is
/// not one.
pub(crate) fn members(dir: &Path) -> HostrixResult<Vec<String>> {
    let Some(mix) = read_text(dir, "mix.exs")? else {
        return Ok(Vec::new());
    };
    let mix = code(&mix);
    let Some(folder) = mix
        .split_once("apps_path:")
        .and_then(|(_, rest)| rest.split('"').nth(1))
    else {
        return Ok(Vec::new());
    };
    let inside = !folder.is_empty()
        && folder
            .split('/')
            .all(|part| !part.is_empty() && part != ".." && part != ".");
    if !inside {
        return Ok(Vec::new());
    }
    let mut found: Vec<String> = std::fs::read_dir(dir.join(folder))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.path().join("mix.exs").is_file())
        .map(|e| format!("{folder}/{}", e.file_name().to_string_lossy()))
        // Written in a command.
        .filter(|path| {
            path.chars()
                .all(|c| c.is_alphanumeric() || "-_./".contains(c))
        })
        .collect();
    found.sort();
    Ok(found)
}

/// What makes the assets of the application at `at`, whose `mix.exs` is `mix`.
fn assets(at: &Path, mix: &str) -> HostrixResult<Option<String>> {
    let package = read_text(at, "assets/package.json")?
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let install = package.as_ref().map(|_| {
        // It names Phoenix by its folder: after Mix brought it.
        if at.join("assets/package-lock.json").is_file() {
            "npm ci --prefix assets"
        } else {
            "npm install --prefix assets"
        }
    });
    let made = if mix.contains("assets.deploy") {
        "mix assets.deploy"
    } else if package.is_some_and(|p| p.pointer("/scripts/deploy").is_some()) {
        "npm run deploy --prefix assets && mix phx.digest"
    } else if at.join("priv/static").is_dir() {
        "mix phx.digest"
    } else {
        return Ok(None);
    };
    Ok(Some(match install {
        Some(install) => format!("{install} && {made}"),
        None => made.to_owned(),
    }))
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let Some(mix) = read_text(dir, "mix.exs")? else {
        return Ok(None);
    };
    let mix = code(&mix);
    let mut reasons = vec!["mix.exs".to_owned()];

    // An umbrella is as many projects as it has applications.
    let members = members(dir)?;
    let mut projects = Vec::new();
    if members.is_empty() {
        projects.push((String::new(), mix.clone()));
    }
    for member in &members {
        let text = read_text(dir, &format!("{member}/mix.exs"))?.unwrap_or_default();
        projects.push((member.clone(), code(&text)));
    }
    if !members.is_empty() {
        reasons.push(format!("an umbrella: {}", members.join(", ")));
    }
    let phoenix = projects
        .iter()
        .find(|(_, mix)| dependencies(mix).contains(&"phoenix"));
    let server = projects.iter().find_map(|(_, mix)| {
        dependencies(mix)
            .into_iter()
            .find(|name| SERVERS.contains(name))
    });

    // The tools of Mix are its own, and are in no image.
    let mut build = asked_early(dir)?;
    build.push_str(
        "mix local.hex --force && mix local.rebar --force && mix deps.get --only prod && mix compile",
    );
    if let Some((member, mix)) = phoenix {
        reasons.push(match member.as_str() {
            "" => "the dependency phoenix".to_owned(),
            member => format!("the dependency phoenix, in {member}"),
        });
        if let Some(assets) = assets(&dir.join(member), mix)? {
            build = match member.as_str() {
                "" => format!("{build} && {assets}"),
                member => format!("{build} && (cd {member} && {assets})"),
            };
        }
    }

    // A package made to be published starts something too, for others.
    let program = |mix: &str| mix.contains("mod: {") && !mix.contains("package:");
    let run = if let Some(web) = procfile_web(dir)? {
        reasons.push("the web process of the Procfile".to_owned());
        Some(web)
    } else if phoenix.is_some() {
        Some("mix phx.server".to_owned())
    } else if projects.iter().any(|(_, mix)| program(mix)) {
        if let Some(server) = server {
            reasons.push(format!("the dependency {server}"));
        }
        Some("mix run --no-halt".to_owned())
    } else {
        reasons.push("nothing to start found: set run.command in hostrix.toml".to_owned());
        None
    };

    let confidence = match (&run, phoenix.is_some() || server.is_some()) {
        (Some(_), true) => 95,
        (Some(_), false) => 75,
        (None, true) => 60,
        (None, false) => 50,
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Elixir,
            framework: phoenix.map(|_| "phoenix".to_owned()),
            confidence,
            reasons,
        },
        hints: Hints {
            build: Some(build),
            run,
            runtime_version: asked(&mix),
            ..Hints::default()
        },
    }))
}

/// What the settings read while it is built, before `config/runtime.exs`, stop
/// it for: they are read again at each start, with their true values. What the
/// build is given wins.
fn asked_early(dir: &Path) -> HostrixResult<String> {
    let mut names = Vec::new();
    for file in ["config.exs", "prod.exs", "prod.secret.exs"] {
        let Some(text) = read_text(dir, &format!("config/{file}"))? else {
            continue;
        };
        let (read, _) = crate::needs::read_file(file, &text);
        names.extend(read.into_iter().filter(|(_, needed)| *needed));
    }
    names.sort();
    names.dedup();
    let said: Vec<String> = names
        .iter()
        .map(|(name, _)| {
            let meanwhile = if name.ends_with("_URL") {
                "ecto://build:build@localhost/build".to_owned()
            } else {
                "0".repeat(64)
            };
            format!("{name}=\"${{{name}:-{meanwhile}}}\"")
        })
        .collect();
    Ok(if said.is_empty() {
        String::new()
    } else {
        format!("export {} && ", said.join(" "))
    })
}

/// The versions of Elixir that `mix` accepts.
fn asked(mix: &str) -> Option<String> {
    let (_, rest) = mix.split_once("elixir:")?;
    let rest = rest.trim_start().strip_prefix('"')?;
    Some(rest.split('"').next()?.to_owned())
}
