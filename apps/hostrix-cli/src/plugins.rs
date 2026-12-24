//! The external plugins: `hostrix plugins …`, for who runs a server, and
//! `hostrix plugin …`, for who writes one.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use clap::Subcommand;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_plugin_protocol::{
    Answer, Ask, Broker, Call, Manifest, Package, Permissions, Severity, Told, clean, talk,
    version_numbers,
};
use hostrix_sdk::Client;
use hostrix_sdk::models::{Plugin, PluginPackage, Plugins};
use hostrix_update::listing::{self, Item, Offered};
use hostrix_update::{Keys, ReleaseKey};

use crate::{Done, Failure, NOT_FOUND, Out, REFUSED, USAGE, WRONG, day_time, table, write};

/// The variable the secret key is read from: never from an argument, which
/// every user of the computer can read.
const KEY: &str = "PLUGIN_KEY";
/// How long a try may take: the most a server may give a run.
const TRY: Duration = Duration::from_secs(60);

#[derive(Debug, Subcommand)]
pub enum Action {
    /// The plugins the publishers of the server offer.
    Available {
        /// Asks them again.
        #[arg(long)]
        refresh: bool,
    },
    /// Brings a plugin a publisher offers to the server, where it waits to be
    /// approved: `hostrix plugins install` does it.
    Bring {
        /// Its name.
        name: String,
        /// The version; the newest when not said.
        #[arg(long)]
        version: Option<String>,
    },
    /// Installs a package waiting on the server.
    ///
    /// Says first who signed it and what it may do, and installs nothing.
    /// Said again with --accept and the digest shown, it approves that.
    Install {
        /// The name of the plugin.
        name: String,
        /// The version; the newest waiting when not said.
        #[arg(long)]
        version: Option<String>,
        /// The digest of the package read, to approve what it may do.
        #[arg(long, value_name = "DIGEST")]
        accept: Option<String>,
        /// Accepts a version before the one installed.
        #[arg(long)]
        older: bool,
    },
    /// Lets a plugin run again.
    Enable {
        /// Its name.
        name: String,
    },
    /// Stops a plugin, at once.
    Disable {
        /// Its name.
        name: String,
    },
    /// Stops a plugin and deletes its package.
    Remove {
        /// Its name.
        name: String,
        /// Its name again: nothing is deleted without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
    /// Never lets a key, a plugin or a version run again on this server.
    /// That is not undone.
    Revoke {
        /// `key:<64 hexadecimal digits>`, `plugin:<name>` or
        /// `version:<name>@<version>`.
        what: String,
        /// Why, for who reads it later.
        #[arg(long)]
        reason: String,
        /// What is revoked, again.
        #[arg(long, value_name = "WHAT")]
        confirm: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum Author {
    /// Makes a key to sign plugins with, in a new file; its public key.
    Key {
        /// The file, kept secret: who has it signs in your name.
        file: PathBuf,
    },
    /// Packs the plugin of a folder, signed with the key in PLUGIN_KEY.
    Pack {
        /// The folder: plugin.json and its files.
        dir: PathBuf,
        /// Where to write the package (NAME-VERSION.hostrix-plugin here).
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Adds the plugin of a folder to those you offer, signed with the key in
    /// PLUGIN_KEY.
    Publish {
        /// The folder: plugin.json and its files.
        dir: PathBuf,
        /// The folder you serve: the package and index.json are written there.
        #[arg(long, value_name = "FOLDER")]
        to: PathBuf,
    },
    /// Says what a package holds and asks for.
    Read {
        /// The package.
        file: PathBuf,
        /// Checks it is whole and signed with this public key.
        #[arg(long, value_name = "PUBLIC")]
        key: Option<String>,
    },
    /// Runs the plugin of a folder on this computer, WITHOUT its sandbox: it
    /// can do all you can. Its requests are shown, not sent.
    Try {
        /// The folder: plugin.json and its files.
        dir: PathBuf,
        /// A setting it is given; may be repeated.
        #[arg(long = "setting", value_name = "NAME=VALUE")]
        settings: Vec<String>,
    },
}

pub(crate) fn failure(code: u8) -> impl Fn(HostrixError) -> Failure {
    move |error| Failure {
        code,
        message: error.to_string(),
    }
}

pub async fn plugins(hostrix: &Client, out: &Out, action: Option<Action>) -> Done {
    match action {
        None => out.show(&hostrix.plugins().await?, text),
        Some(Action::Available { refresh }) => {
            out.show(&hostrix.plugin_offers(refresh).await?, |all| {
                if all.is_empty() {
                    return "No plugin offered: see `url` of [[plugins.publishers]].\n".into();
                }
                let rows: Vec<Vec<String>> = all
                    .iter()
                    .map(|one| {
                        vec![
                            one.name.clone(),
                            one.version.clone(),
                            one.publisher.clone(),
                            one.about.clone(),
                        ]
                    })
                    .collect();
                table(&["PLUGIN", "VERSION", "BY", "WHAT"], &rows)
            })
        }
        Some(Action::Bring { name, version }) => {
            let brought = hostrix.bring_plugin(&name, version.as_deref()).await?;
            out.show(&brought, |it| {
                format!(
                    "{} {} waits to be approved: `hostrix plugins install {}`\n",
                    it.offer.name, it.offer.version, it.offer.name
                )
            })
        }
        Some(Action::Install {
            name,
            version,
            accept,
            older,
        }) => {
            let all = hostrix.plugins().await?;
            let package = choose(&all.packages, &name, version.as_deref(), accept.as_deref())?;
            let Some(digest) = accept else {
                out.show(package, |package| {
                    asks(package, all.plugins.iter().find(|p| p.name == name))
                })?;
                return Err(match &package.problem {
                    Some(why) => Failure {
                        code: REFUSED,
                        message: format!("it cannot be installed: {why}"),
                    },
                    None => Failure {
                        code: USAGE,
                        message: format!(
                            "nothing is installed yet. To approve all of the above:\n  hostrix plugins install {name} --accept {}{}",
                            package.digest.as_deref().unwrap_or_default(),
                            if older { " --older" } else { "" },
                        ),
                    },
                });
            };
            // What was read of this very package, and nothing else.
            let installed = hostrix
                .install_plugin(&digest, &package.permissions, older)
                .await?;
            out.show(&installed, |p| {
                format!("{} {} is installed: {}\n", p.name, p.version, p.status)
            })
        }
        Some(Action::Enable { name }) => out.show(&hostrix.enable_plugin(&name).await?, state_text),
        Some(Action::Disable { name }) => {
            out.show(&hostrix.disable_plugin(&name).await?, state_text)
        }
        Some(Action::Remove { name, confirm }) => {
            again(&name, &confirm)?;
            hostrix.remove_plugin(&name).await?;
            eprintln!("hostrix: {name} is stopped, its package deleted");
            Ok(())
        }
        Some(Action::Revoke {
            what,
            reason,
            confirm,
        }) => {
            again(&what, &confirm)?;
            out.show(&hostrix.revoke_plugin(&what, &reason).await?, |r| {
                format!("{} never runs again on this server\n", r.what)
            })
        }
    }
}

pub(crate) fn again(what: &str, confirm: &str) -> Done {
    if what == confirm {
        return Ok(());
    }
    Err(Failure::usage(format!(
        "nothing was done: --confirm says `{confirm}`, not `{what}`"
    )))
}

/// Why it does not run, when its status does not say it all.
fn said(plugin: &Plugin) -> Option<&String> {
    let known = plugin.status == "disabled";
    plugin.problem.as_ref().filter(|_| !known)
}

fn state_text(plugin: &Plugin) -> String {
    let why = said(plugin);
    format!(
        "{} {}: {}{}\n",
        plugin.name,
        plugin.version,
        plugin.status,
        why.map(|why| format!(", {why}")).unwrap_or_default()
    )
}

/// The package a person means: that of the digest they read, or the newest
/// that waits.
fn choose<'a>(
    packages: &'a [PluginPackage],
    name: &str,
    version: Option<&str>,
    accept: Option<&str>,
) -> Result<&'a PluginPackage, Failure> {
    let numbers = |p: &PluginPackage| p.version.as_deref().and_then(version_numbers);
    packages
        .iter()
        .filter(|p| p.name.as_deref() == Some(name))
        .filter(|p| version.is_none_or(|v| p.version.as_deref() == Some(v)))
        .filter(|p| match accept {
            Some(digest) => p.digest.as_deref() == Some(digest),
            None => !p.installed,
        })
        // One that can be installed first, then the newest.
        .max_by_key(|p| (p.problem.is_none(), numbers(p)))
        .ok_or_else(|| Failure {
            code: NOT_FOUND,
            message: format!(
                "no such package of {name} waits on the server (see `hostrix plugins`)"
            ),
        })
}

/// What a person reads before approving `package`, instead of `installed`.
fn asks(package: &PluginPackage, installed: Option<&Plugin>) -> String {
    let or_dash = |text: &Option<String>| text.clone().unwrap_or_else(|| "-".into());
    let mut text = format!(
        "{} {}: {}\nsigned by {}, key {}\ndigest {}\n",
        or_dash(&package.name),
        or_dash(&package.version),
        or_dash(&package.summary),
        or_dash(&package.publisher),
        or_dash(&package.key),
        or_dash(&package.digest),
    );
    if let Some(installed) = installed {
        text.push_str(&format!("instead of {}\n", installed.version));
    }
    text.push_str("It may:\n");
    for permission in &package.permissions {
        let new = installed.is_some() && package.new_permissions.contains(permission);
        text.push_str(&format!(
            "  {}{}\n",
            means(permission),
            if new { "   (NEW)" } else { "" }
        ));
    }
    text
}

/// A permission, for a person.
fn means(permission: &str) -> String {
    let parts: Vec<&str> = permission.splitn(4, ':').collect();
    match parts[..] {
        ["alerts", "read"] => "read the alerts: titles, messages, names of applications".into(),
        ["https", method, host] => format!("make {method} requests to {host}, by HOSTRIX"),
        ["secret", name, host, place] => {
            format!("have the secret `{name}` put in its requests to {host} ({place}), unseen")
        }
        ["system", "read"] => "read the programs of the server (/usr)".into(),
        _ => permission.to_owned(),
    }
}

fn text(all: &Plugins) -> String {
    let mut text = match (&all.why_not, all.ready) {
        (_, true) => "External plugins run here.\n".to_owned(),
        (why, false) => format!(
            "No external plugin runs here: {}\n",
            why.as_deref().unwrap_or("not ready")
        ),
    };
    if !all.plugins.is_empty() {
        let rows: Vec<Vec<String>> = all
            .plugins
            .iter()
            .map(|p| {
                vec![
                    p.name.clone(),
                    p.version.clone(),
                    p.publisher.clone(),
                    p.status.clone(),
                    p.last_run_at.map_or_else(|| "-".into(), day_time),
                    said(p)
                        .or(p.last_error.as_ref())
                        .cloned()
                        .unwrap_or_default(),
                ]
            })
            .collect();
        text.push_str(&table(
            &["PLUGIN", "VERSION", "BY", "STATUS", "RAN (UTC)", "PROBLEM"],
            &rows,
        ));
    }
    let waiting: Vec<Vec<String>> = all
        .packages
        .iter()
        .filter(|p| !p.installed)
        .map(|p| {
            vec![
                p.file.clone(),
                p.name.clone().unwrap_or_else(|| "-".into()),
                p.version.clone().unwrap_or_else(|| "-".into()),
                p.publisher.clone().unwrap_or_else(|| "-".into()),
                p.problem.clone().unwrap_or_default(),
            ]
        })
        .collect();
    if !waiting.is_empty() {
        text.push_str("\nWaiting, see them with `hostrix plugins install <name>`:\n");
        text.push_str(&table(
            &["PACKAGE", "PLUGIN", "VERSION", "BY", "PROBLEM"],
            &waiting,
        ));
    }
    if !all.revocations.is_empty() {
        let rows: Vec<Vec<String>> = all
            .revocations
            .iter()
            .map(|r| vec![r.what.clone(), day_time(r.at), r.reason.clone()])
            .collect();
        text.push('\n');
        text.push_str(&table(&["REVOKED", "WHEN (UTC)", "WHY"], &rows));
    }
    let rows: Vec<Vec<String>> = all
        .adapters
        .iter()
        .map(|a| vec![a.name.clone(), a.kind.clone(), a.about.clone()])
        .collect();
    text.push('\n');
    text.push_str(&table(&["BUILT IN", "KIND", "WHAT"], &rows));
    text
}

pub async fn author(action: Author, json: bool) -> Done {
    let out = Out { json };
    match action {
        Author::Key { file } => key(&out, &file),
        Author::Pack { dir, output } => pack(&out, &dir, output),
        Author::Publish { dir, to } => offer(&out, &dir, &to),
        Author::Read { file, key } => read(&out, &file, key.as_deref()),
        Author::Try { dir, settings } => try_it(&dir, &settings).await,
    }
}

fn key(out: &Out, file: &Path) -> Done {
    let (key, secret) = ReleaseKey::generate().map_err(failure(WRONG))?;
    // A key already there is never written over: it may be the only one.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .and_then(|mut to| writeln!(to, "{secret}"))
        .map_err(|e| Failure::usage(format!("{}: {e}", file.display())))?;
    out.show(&serde_json::json!({ "public": key.public() }), |_| {
        format!(
            "{}\nThis is the public key, for `keys` in [[plugins.publishers]].\nThe secret one is in {}: keep it, and keep it secret.\n",
            key.public(),
            file.display()
        )
    })
}

/// The key what is offered is signed with.
pub(crate) fn signing_key() -> Result<ReleaseKey, Failure> {
    let secret = std::env::var(KEY)
        .map_err(|_| Failure::usage(format!("{KEY} holds no key (see `hostrix plugin key`)")))?;
    // The error of a release key would speak of releases.
    ReleaseKey::parse(secret.trim())
        .map_err(|_| Failure::usage(format!("{KEY} is not 64 hexadecimal digits")))
}

fn offer(out: &Out, dir: &Path, to: &Path) -> Done {
    let key = signing_key()?;
    let (bytes, digest) = Package::pack(dir, &key).map_err(failure(REFUSED))?;
    let (manifest, _) = Package::unverified(&mut bytes.as_slice()).map_err(failure(REFUSED))?;
    let item = Item {
        kind: Offered::Plugin,
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        about: manifest.summary.clone(),
        file: manifest.file_name(),
        sha256: String::new(),
        bytes: 0,
    };
    listing::publish(to, vec![(item, bytes)], &key).map_err(failure(REFUSED))?;
    let said = serde_json::json!({
        "file": to.join(manifest.file_name()), "name": manifest.name,
        "version": manifest.version, "digest": digest, "key": key.public(),
    });
    out.show(&said, |_| {
        crate::services::offered(to, &manifest.name, &manifest.version)
    })
}

fn pack(out: &Out, dir: &Path, output: Option<PathBuf>) -> Done {
    let key = signing_key()?;
    let (bytes, digest) = Package::pack(dir, &key).map_err(failure(REFUSED))?;
    let (manifest, _) = Package::unverified(&mut bytes.as_slice()).map_err(failure(REFUSED))?;
    let file = output.unwrap_or_else(|| PathBuf::from(manifest.file_name()));
    std::fs::write(&file, &bytes)
        .map_err(|e| Failure::usage(format!("{}: {e}", file.display())))?;
    let said = serde_json::json!({
        "file": file, "name": manifest.name, "version": manifest.version,
        "digest": digest, "key": key.public(),
    });
    out.show(&said, |_| {
        format!(
            "{}\ndigest {digest}\nsigned with {}\n",
            file.display(),
            key.public()
        )
    })
}

fn read(out: &Out, file: &Path, key: Option<&str>) -> Done {
    let mut from = std::fs::File::open(file)
        .map_err(|e| Failure::usage(format!("{}: {e}", file.display())))?;
    let (manifest, digest) = match key {
        None => Package::unverified(&mut from).map_err(failure(REFUSED))?,
        Some(key) => {
            let keys = Keys::parse(&[key]).map_err(failure(USAGE))?;
            let bytes = whole(from).map_err(failure(REFUSED))?;
            let package = Package::open(&bytes, &keys).map_err(failure(REFUSED))?;
            (package.manifest, package.digest)
        }
    };
    let said = serde_json::json!({
        "digest": digest, "checked": key.is_some(), "manifest": manifest,
    });
    out.show(&said, |_| {
        format!(
            "{}digest {digest}\n{}\n",
            described(&manifest),
            match key {
                Some(_) => "whole, and signed with that key",
                None => "its signature was NOT checked: give --key",
            }
        )
    })
}

/// All that `from` holds, if it is no longer than a package may be.
fn whole(from: std::fs::File) -> HostrixResult<Vec<u8>> {
    use std::io::Read as _;
    let most = hostrix_plugin_protocol::MAX_PACKAGE;
    let mut bytes = Vec::new();
    from.take(most + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| HostrixError::InvalidInput(format!("the package does not read: {e}")))?;
    if bytes.len() as u64 > most {
        return Err(HostrixError::InvalidInput(format!(
            "a package weighs {most} bytes at most"
        )));
    }
    Ok(bytes)
}

fn described(manifest: &Manifest) -> String {
    // Hosts the server gives stay as they are written (`$server`).
    let asked = manifest
        .permissions(&as_written(&manifest.permissions))
        .unwrap_or_default();
    let mut text = format!(
        "{} {}: {}\nIt asks to:\n",
        manifest.name, manifest.version, manifest.summary
    );
    for permission in asked {
        text.push_str(&format!("  {}\n", means(&permission)));
    }
    if !manifest.settings.is_empty() {
        text.push_str("Its settings:\n");
        for setting in &manifest.settings {
            let must = if setting.required { " (required)" } else { "" };
            text.push_str(&format!("  {}{must}: {}\n", setting.name, setting.about));
        }
    }
    text
}

/// A host for each name the configuration would give: one that is nobody's.
fn as_written(permissions: &Permissions) -> BTreeMap<String, String> {
    permissions
        .https
        .iter()
        .filter_map(|host| host.given())
        .map(|name| {
            (
                name.to_owned(),
                format!("{name}.given-by-the-server.invalid"),
            )
        })
        .collect()
}

/// Answers `200 {}` to each request it declared, and shows it.
struct Shown {
    permissions: Permissions,
}

#[async_trait::async_trait]
impl Broker for Shown {
    async fn https(&mut self, ask: Ask) -> HostrixResult<Answer> {
        let allowed = self
            .permissions
            .https
            .iter()
            .any(|host| host.host == ask.host && host.methods.contains(&ask.method));
        if !allowed {
            return Err(HostrixError::Permission(format!(
                "asked for {} {}, which plugin.json does not declare",
                ask.method.as_str(),
                clean(&ask.host, 253)
            )));
        }
        eprintln!(
            "  it asks: {} https://{}{}",
            ask.method.as_str(),
            clean(&ask.host, 253),
            clean(&ask.path, 1000)
        );
        for (name, value) in &ask.headers {
            eprintln!("    {}: {}", clean(name, 200), clean(value, 1000));
        }
        if !ask.body.is_empty() {
            eprintln!("    {}", clean(&ask.body, 2000));
        }
        for secret in &self.permissions.secrets {
            if secret.host == ask.host {
                eprintln!(
                    "    (a server would add the secret `{}` in {})",
                    secret.name, secret.place
                );
            }
        }
        eprintln!("  answered: 200 {{}}, nothing was sent");
        Ok(Answer {
            status: 200,
            headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
            body: "{}".into(),
            cut: false,
        })
    }
}

async fn try_it(dir: &Path, settings: &[String]) -> Done {
    let settings: BTreeMap<String, String> = settings
        .iter()
        .map(|pair| {
            pair.split_once('=')
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .ok_or_else(|| Failure::usage(format!("`{pair}` is not NAME=VALUE")))
        })
        .collect::<Result<_, _>>()?;
    // Packed as it will be, so that what would be refused is refused here.
    let (key, _) = ReleaseKey::generate().map_err(failure(WRONG))?;
    let (bytes, _) = Package::pack(dir, &key).map_err(failure(REFUSED))?;
    let keys = Keys::parse(&[key.public()]).map_err(failure(WRONG))?;
    let package = Package::open(&bytes, &keys).map_err(failure(REFUSED))?;
    let manifest = package.manifest;
    for name in settings.keys() {
        if !manifest.settings.iter().any(|s| s.name == *name) {
            return Err(Failure::usage(format!(
                "plugin.json has no setting `{name}`"
            )));
        }
    }
    if let Some(missing) = manifest
        .settings
        .iter()
        .find(|s| s.required && !settings.contains_key(&s.name))
    {
        return Err(Failure::usage(format!(
            "it needs --setting {}=…: {}",
            missing.name, missing.about
        )));
    }
    let place = tempfile::tempdir().map_err(|e| Failure::usage(e.to_string()))?;
    let home = place.path().join("tmp");
    let folder = place.path().join("plugin");
    let put = || -> std::io::Result<()> {
        std::fs::create_dir_all(&home)?;
        for (path, contents) in &package.files {
            let file = folder.join(path);
            std::fs::create_dir_all(file.parent().unwrap_or(&folder))?;
            std::fs::write(&file, contents)?;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o555))?;
        }
        Ok(())
    };
    put().map_err(|e| Failure::usage(format!("{}: {e}", place.path().display())))?;
    eprintln!(
        "hostrix: {} {} runs here WITHOUT the sandbox of a server",
        manifest.name, manifest.version
    );
    let trial = Call::Trial {
        settings: settings.clone(),
    };
    let notify = Call::Notify {
        settings,
        notification: Told {
            at: chrono::Utc::now(),
            severity: Severity::Critical,
            title: "Alert".into(),
            message: "shop does not answer (a try: nothing is wrong)".into(),
            app: Some("shop".into()),
            server: "this computer".into(),
        },
    };
    for (what, call) in [("the trial of the install", trial), ("an alert", notify)] {
        eprintln!("hostrix: {what}");
        let mut child = tokio::process::Command::new(folder.join(&manifest.run))
            .current_dir(&folder)
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Failure {
                code: WRONG,
                message: format!("{} does not start: {e}", manifest.run),
            })?;
        let (Some(mut input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Failure::usage("the plugin has no input or no output"));
        };
        let mut shown = Shown {
            permissions: manifest.permissions.clone(),
        };
        // No request is made in a trial: HOSTRIX would refuse it.
        if matches!(call, Call::Trial { .. }) {
            shown.permissions.https.clear();
        }
        let talked = tokio::time::timeout(TRY, talk(&mut input, &mut output, &call, &mut shown))
            .await
            .unwrap_or_else(|_| {
                Err(HostrixError::Timeout(format!(
                    "was not done after {} s",
                    TRY.as_secs()
                )))
            });
        talked.map_err(|error| Failure {
            code: WRONG,
            message: format!("{} {error}", manifest.name),
        })?;
        eprintln!("  done");
    }
    write("it works\n")
}
