//! Ruby projects: a `Gemfile`.
//!
//! Rails is recognized by its gem and `config/application.rb`: its assets
//! are precompiled at build time and it is started by Puma when the
//! project has `config/puma.rb`. Other Rack applications (Sinatra, Hanami,
//! Roda) start from `config.ru`. A `web:` line in a `Procfile` wins. The
//! Ruby version comes from `.ruby-version`, else the `ruby` line of the
//! `Gemfile`.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, procfile_web, read_text};

/// Frameworks, by the gem that gives them away.
const FRAMEWORKS: &[(&str, &str)] = &[
    ("rails", "rails"),
    ("hanami", "hanami"),
    ("sinatra", "sinatra"),
    ("roda", "roda"),
];

/// The gems the `Gemfile` names.
pub(crate) fn gems(gemfile: &str) -> Vec<String> {
    gemfile
        .lines()
        .map(str::trim)
        .filter_map(|line| line.strip_prefix("gem "))
        .filter_map(|rest| rest.trim().split(['\'', '"']).nth(1))
        .map(str::to_owned)
        .collect()
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let Some(gemfile) = read_text(dir, "Gemfile")? else {
        return Ok(None);
    };
    let mut reasons = vec!["Gemfile".to_owned()];
    let gems = gems(&gemfile);
    let has = |name: &str| gems.iter().any(|g| g == name);
    let framework = FRAMEWORKS
        .iter()
        .find(|(gem, _)| has(gem))
        .map(|(gem, name)| {
            reasons.push(format!("gem {gem}"));
            *name
        });
    let rails = framework == Some("rails") && dir.join("config/application.rb").is_file();

    // Bundler refuses its deployment mode without a lock file.
    let pinned = dir.join("Gemfile.lock").is_file();
    let mut build = format!(
        "bundle config set --local {} && bundle config set --local without development:test && bundle install",
        if pinned {
            "deployment true"
        } else {
            "path vendor/bundle"
        }
    );
    if pinned {
        reasons.push("Gemfile.lock: the versions are pinned".to_owned());
    }
    if rails {
        build.push_str(" && SECRET_KEY_BASE_DUMMY=1 bundle exec rails assets:precompile");
    }
    let mut hints = Hints {
        build: Some(build),
        ..Hints::default()
    };

    let puma = has("puma") && dir.join("config/puma.rb").is_file();
    hints.run = if let Some(web) = procfile_web(dir)? {
        reasons.push("the web process of the Procfile".to_owned());
        Some(web)
    } else if puma {
        reasons.push("config/puma.rb".to_owned());
        Some("bundle exec puma -C config/puma.rb".to_owned())
    } else if rails {
        Some("bundle exec rails server -b 0.0.0.0 -p $PORT".to_owned())
    } else if dir.join("config.ru").is_file() {
        reasons.push("config.ru".to_owned());
        Some(if has("puma") {
            "bundle exec puma -b tcp://0.0.0.0:$PORT".to_owned()
        } else {
            "bundle exec rackup -o 0.0.0.0 -p $PORT".to_owned()
        })
    } else {
        reasons.push("nothing to start found: set run.command in hostrix.toml".to_owned());
        None
    };

    let from_file = read_text(dir, ".ruby-version")?
        .map(|t| t.trim().trim_start_matches("ruby-").to_owned())
        .filter(|v| !v.is_empty());
    let from_gemfile = gemfile
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("ruby "))
        .and_then(|rest| rest.split(['\'', '"']).nth(1))
        .map(str::to_owned);
    hints.runtime_version = from_file.or(from_gemfile).inspect(|version| {
        reasons.push(format!("Ruby {version}"));
    });

    let confidence = match (framework.is_some(), hints.run.is_some()) {
        (true, true) => 90,
        (false, true) => 75,
        (true, false) => 65,
        (false, false) => 50,
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Ruby,
            framework: framework.map(str::to_owned),
            confidence,
            reasons,
        },
        hints,
    }))
}
