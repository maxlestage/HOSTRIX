//! `hostrix services`: what is installed in one click; `hostrix service`:
//! for who makes one.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    Catalog, CatalogEdition, Installation, Installed, NewInstallation, ServicePoint,
    WholeInstallation,
};
use hostrix_templates::check::check;
use hostrix_templates::service::Edition;
use hostrix_update::listing::{Item, Offered, publish};

use crate::machines::organization;
use crate::plugins::{again, failure, signing_key};
use crate::{Done, Failure, Out, REFUSED, USAGE, day_time, or_dash, table};

/// The services installed from the catalogue.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Services {
    /// The organisation; not needed when you are in one only.
    #[arg(long, value_name = "ORGANISATION", global = true)]
    org: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// What there is to install.
    Catalog {
        /// Asks the publishers again.
        #[arg(long)]
        refresh: bool,
    },
    /// A service before it is installed: what it is, and what it would do.
    Read {
        /// Its name.
        service: String,
        /// The version; the newest when not said.
        #[arg(long)]
        version: Option<String>,
    },
    /// Installs a service, with its settings, its secrets and its databases.
    ///
    /// One that does not come with HOSTRIX is first shown, and nothing is
    /// installed. Said again with --accept and the digest shown, it is.
    Install {
        /// The service.
        service: String,
        /// The name it gets; that of the service when not said.
        name: Option<String>,
        /// The project it goes in; not needed when there is one only.
        #[arg(long)]
        project: Option<String>,
        /// The version; the newest when not said.
        #[arg(long)]
        version: Option<String>,
        /// A setting; may be repeated.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        settings: Vec<String>,
        /// The digest of what was read.
        #[arg(long, value_name = "DIGEST")]
        accept: Option<String>,
    },
    /// Installs every part of an infrastructure, or none.
    InstallAll {
        /// The infrastructure.
        infrastructure: String,
        /// What the name of each part begins with.
        name: String,
        /// The project they go in; not needed when there is one only.
        #[arg(long)]
        project: Option<String>,
    },
    /// One of those installed, and what goes away with it.
    Show {
        /// Its name.
        name: String,
    },
    /// Goes to another version, the data copied first.
    Update {
        /// Its name.
        name: String,
        /// The version; the newest when not said.
        #[arg(long)]
        version: Option<String>,
        /// The digest of what was read, for one that does not come with
        /// HOSTRIX.
        #[arg(long, value_name = "DIGEST")]
        accept: Option<String>,
    },
    /// Goes back to the version before the last update.
    Rollback {
        /// Its name.
        name: String,
        /// With its data as it was then: what was written since is lost.
        #[arg(long, requires = "confirm")]
        data: bool,
        /// Its name again, for --data.
        #[arg(long, value_name = "NAME")]
        confirm: Option<String>,
    },
    /// Tries again one that never ran.
    Retry {
        /// Its name.
        name: String,
    },
    /// Takes it away: its application, its secrets, its volumes, its
    /// databases.
    Remove {
        /// Its name.
        name: String,
        /// Its name again: nothing is removed without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
        /// Leaves its volumes and its databases.
        #[arg(long)]
        keep_data: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum Author {
    /// Says whether the service of a folder may be installed, and what it
    /// would do.
    Check {
        /// The folder: service.json, hostrix.toml, Dockerfile.
        dir: PathBuf,
    },
    /// Adds the service of a folder to those you offer, signed with the key
    /// in PLUGIN_KEY (see `hostrix plugin key`).
    Publish {
        /// The folder: service.json, hostrix.toml, Dockerfile.
        dir: PathBuf,
        /// The folder you serve: the package and index.json are written there.
        #[arg(long, value_name = "FOLDER")]
        to: PathBuf,
    },
}

/// The project things go in: the one said, or the only one.
async fn project(hostrix: &Client, org: &str, said: Option<String>) -> Result<String, Failure> {
    if let Some(said) = said {
        return Ok(said);
    }
    let path = format!("/v1/organizations/{org}/projects");
    let all: Vec<serde_json::Value> = hostrix.request("GET", &path, &[], None).await?;
    match all.as_slice() {
        [one] => Ok(one["name"].as_str().unwrap_or_default().to_owned()),
        [] => Err(Failure::usage(
            "it goes in a project, and there is none: make one first",
        )),
        _ => Err(Failure::usage("which project? say it with --project")),
    }
}

/// Shows what `service` would do, and says how to accept it.
async fn to_accept(
    hostrix: &Client,
    out: &Out,
    service: &str,
    version: Option<&str>,
    accept: &str,
) -> Done {
    let read = hostrix.catalog_service(service, version).await?;
    out.show(&read, one_service)?;
    Err(match read.report.refused.is_empty() {
        false => Failure {
            code: REFUSED,
            message: "it cannot be installed".into(),
        },
        true => Failure {
            code: USAGE,
            message: format!(
                "nothing is done yet. To accept all of the above:\n  {accept} --version {} --accept {}",
                read.service.version, read.digest
            ),
        },
    })
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Services) -> Done {
    match &asked.action {
        Some(Action::Catalog { refresh }) => {
            return out.show(&hostrix.catalog(*refresh).await?, catalog);
        }
        Some(Action::Read { service, version }) => {
            let read = hostrix.catalog_service(service, version.as_deref()).await?;
            return out.show(&read, one_service);
        }
        _ => {}
    }
    let org = organization(hostrix, asked.org).await?;
    let now = match asked.action {
        None | Some(Action::Catalog { .. } | Action::Read { .. }) => {
            return out.show(&hostrix.installations(&org).await?, |all| installed(all));
        }
        Some(Action::Install {
            service,
            name,
            project: wanted,
            version,
            settings,
            accept,
        }) => {
            let mut given = std::collections::BTreeMap::new();
            for setting in settings {
                let (name, value) = setting.split_once('=').ok_or_else(|| {
                    Failure::usage(format!("--set {setting}: it is written NAME=VALUE"))
                })?;
                given.insert(name.to_owned(), value.to_owned());
            }
            if accept.is_none() {
                let read = hostrix
                    .catalog_service(&service, version.as_deref())
                    .await?;
                if read.service.publisher.is_some() {
                    let mut again = format!("hostrix services install {service}");
                    again.extend(name.map(|name| format!(" {name}")));
                    again.extend(wanted.map(|project| format!(" --project {project}")));
                    if !given.is_empty() {
                        // What they hold may be a secret: not written again.
                        again.push_str(" --set …");
                    }
                    return to_accept(hostrix, out, &service, version.as_deref(), &again).await;
                }
            }
            let new = NewInstallation {
                name: name.unwrap_or_else(|| service.clone()),
                service: Some(service),
                project: project(hostrix, &org, wanted).await?,
                version,
                digest: accept,
                settings: given,
                ..NewInstallation::default()
            };
            return out.show(&hostrix.install(&org, &new).await?, |all| {
                just_installed(all)
            });
        }
        Some(Action::InstallAll {
            infrastructure,
            name,
            project: wanted,
        }) => {
            let new = NewInstallation {
                infrastructure: Some(infrastructure),
                name,
                project: project(hostrix, &org, wanted).await?,
                ..NewInstallation::default()
            };
            return out.show(&hostrix.install(&org, &new).await?, |all| {
                just_installed(all)
            });
        }
        Some(Action::Show { name }) => {
            return out.show(&hostrix.installation(&org, &name).await?, whole);
        }
        Some(Action::Update {
            name,
            version,
            accept,
        }) => {
            let one = hostrix.installation(&org, &name).await?.installation;
            if let (Some(_), Some(service), None) = (&one.publisher, &one.service, &accept) {
                let again = format!("hostrix services update {name}");
                return to_accept(hostrix, out, service, version.as_deref(), &again).await;
            }
            let (version, accept) = (version.as_deref(), accept.as_deref());
            vec![
                hostrix
                    .update_installation(&org, &name, version, accept)
                    .await?,
            ]
        }
        Some(Action::Rollback {
            name,
            data,
            confirm,
        }) => {
            if data {
                again(&name, confirm.as_deref().unwrap_or_default())?;
            }
            vec![hostrix.rollback_installation(&org, &name, data).await?]
        }
        Some(Action::Retry { name }) => vec![hostrix.retry_installation(&org, &name).await?],
        Some(Action::Remove {
            name,
            confirm,
            keep_data,
        }) => {
            again(&name, &confirm)?;
            hostrix.uninstall(&org, &name, &confirm, keep_data).await?;
            let left = match keep_data {
                true => "its volumes and its databases stay",
                false => "with its data",
            };
            eprintln!("hostrix: {name} goes away, {left}");
            return Ok(());
        }
    };
    out.show(&now, |all| {
        installed(all) + "Asked: `hostrix services` says how far it is.\n"
    })
}

fn installed(all: &[Installation]) -> String {
    if all.is_empty() {
        return "Nothing installed: `hostrix services catalog` says what there is.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|one| {
            vec![
                one.name.clone(),
                one.title.clone(),
                match &one.newer {
                    Some(newer) => format!("{} ({newer} is out)", one.version),
                    None => one.version.clone(),
                },
                one.state.replace('_', " "),
                or_dash(one.url.as_deref()),
                one.error.clone().unwrap_or_default(),
            ]
        })
        .collect();
    table(
        &["NAME", "WHAT", "VERSION", "STATE", "AT", "PROBLEM"],
        &rows,
    )
}

fn just_installed(all: &[Installed]) -> String {
    let every: Vec<_> = all.iter().map(|one| one.installation.clone()).collect();
    let mut text = installed(&every);
    for one in all {
        for (setting, value) in &one.told {
            let name = &one.installation.name;
            text.push_str(&format!("{name}, {setting}: {value}\n"));
        }
    }
    if all.iter().any(|one| !one.told.is_empty()) {
        text.push_str("Write it down: it is never shown again.\n");
    }
    text + "Asked: `hostrix services` says how far it is.\n"
}

fn whole(whole: &WholeInstallation) -> String {
    let one = &whole.installation;
    let mut text = installed(std::slice::from_ref(one));
    if let Some(before) = &one.before {
        text.push_str(&format!(
            "It may go back to {}, its data as on {} (UTC)\n",
            before.version,
            day_time(before.at)
        ));
    }
    let goes = &whole.removal;
    text.push_str("Removed, it takes with it:\n");
    text.push_str("  its application, its secrets, its images\n");
    for domain in &goes.domains {
        text.push_str(&format!("  its address {domain}\n"));
    }
    for volume in &goes.volumes {
        let mib = volume.bytes >> 20;
        text.push_str(&format!("  its volume {} ({mib} MiB)\n", volume.name));
    }
    for database in &goes.databases {
        text.push_str(&match goes.shared.contains(&database.name) {
            true => format!("  not its database {}: used elsewhere\n", database.name),
            false => format!("  its database {} ({})\n", database.name, database.engine),
        });
    }
    text
}

fn catalog(all: &Catalog) -> String {
    let rows: Vec<Vec<String>> = all
        .services
        .iter()
        .map(|one| {
            vec![
                one.name.clone(),
                one.version.clone(),
                one.publisher.clone().unwrap_or_else(|| "HOSTRIX".into()),
                one.about.en.clone(),
            ]
        })
        .collect();
    let mut text = table(&["SERVICE", "VERSION", "BY", "WHAT"], &rows);
    let rows: Vec<Vec<String>> = all
        .infrastructures
        .iter()
        .map(|one| {
            let parts = one.parts.iter();
            let parts = parts.filter_map(|p| p.service.clone().or_else(|| p.project.clone()));
            vec![
                one.name.clone(),
                parts.collect::<Vec<_>>().join(", "),
                one.about.en.clone(),
            ]
        })
        .collect();
    text.push('\n');
    text.push_str(&table(&["INFRASTRUCTURE", "PARTS", "WHAT"], &rows));
    for (publisher, why) in &all.troubles {
        text.push_str(&format!("{publisher} could not be read: {why}\n"));
    }
    text
}

fn point(point: &ServicePoint) -> String {
    let said = |text: &Option<String>| text.clone().unwrap_or_default();
    match point.kind.as_str() {
        "image" => format!("starts from {}", said(&point.image)),
        "runs" => format!("runs, to be made: {}", said(&point.command)),
        "keeps" => format!(
            "keeps data in {} ({})",
            said(&point.volume),
            said(&point.path)
        ),
        "database" => format!("is given a {} database", said(&point.engine)),
        "memory" => format!("is given {} MiB of memory", point.mib.unwrap_or_default()),
        "called" => "is called by HOSTRIX by itself".into(),
        other => other.to_owned(),
    }
}

fn one_service(read: &CatalogEdition) -> String {
    let one = &read.service;
    let mut text = format!(
        "{} {}: {}\n{}, {}\nby {}, digest {}\nIt:\n",
        one.title,
        one.version,
        one.about.en,
        one.site,
        one.licence,
        one.publisher.as_deref().unwrap_or("HOSTRIX"),
        read.digest
    );
    for known in &read.report.points {
        text.push_str(&format!("  {}\n", point(known)));
    }
    for why in &read.report.refused {
        text.push_str(&format!("REFUSED: {why}\n"));
    }
    if !one.settings.is_empty() {
        text.push_str("Its settings (--set NAME=VALUE):\n");
        for setting in &one.settings {
            let own = match (&setting.default, &setting.fill, setting.generate) {
                (Some(default), _, _) => format!("`{default}`"),
                (_, Some(_), _) => "its address".into(),
                (_, _, Some(_)) => "made by HOSTRIX".into(),
                _ => "to be said".into(),
            };
            let line = format!("  {} ({own}): {}\n", setting.name, setting.about.en);
            text.push_str(&line);
        }
    }
    text.push_str(&format!("First: {}\n", one.first.en));
    text
}

pub fn author(action: Author, json: bool) -> Done {
    let out = Out { json };
    match action {
        Author::Check { dir } => read(&dir).and_then(|(edition, report)| {
            let said = serde_json::json!({ "digest": edition.digest(), "report": report });
            out.show(&said, |_| reported(&report))?;
            match report.refused.is_empty() {
                true => Ok(()),
                false => Err(refused()),
            }
        }),
        Author::Publish { dir, to } => {
            let key = signing_key()?;
            let (edition, report) = read(&dir)?;
            if !report.refused.is_empty() {
                eprint!("{}", reported(&report));
                return Err(refused());
            }
            let service = edition.service().map_err(failure(REFUSED))?;
            let item = Item {
                kind: Offered::Service,
                name: service.name.clone(),
                version: service.version.clone(),
                about: service.about.en.clone(),
                file: format!(
                    "{}-{}.{}",
                    service.name,
                    service.version,
                    hostrix_templates::service::EXTENSION
                ),
                sha256: String::new(),
                bytes: 0,
            };
            let bytes = edition.pack(&key).map_err(failure(REFUSED))?;
            let said = serde_json::json!({
                "name": item.name, "version": item.version, "file": to.join(&item.file),
                "digest": edition.digest(), "key": key.public(),
            });
            publish(&to, vec![(item, bytes)], &key).map_err(failure(REFUSED))?;
            out.show(&said, |_| offered(&to, &service.name, &service.version))
        }
    }
}

/// What to do of the folder `to`, once something is written there.
pub(crate) fn offered(to: &Path, name: &str, version: &str) -> String {
    format!(
        "{name} {version} is in {}, and in its index.json.\nServe that folder over https: its address is the `url` of [[plugins.publishers]].\n",
        to.display()
    )
}

fn refused() -> Failure {
    Failure {
        code: REFUSED,
        message: "no HOSTRIX would install it".into(),
    }
}

fn read(dir: &Path) -> Result<(Edition, hostrix_templates::check::Report), Failure> {
    let edition = Edition::of_folder(dir).map_err(failure(REFUSED))?;
    let report = check(&edition).map_err(failure(REFUSED))?;
    Ok((edition, report))
}

fn reported(report: &hostrix_templates::check::Report) -> String {
    let mut text = String::new();
    // Said as the server says it.
    let points: Vec<ServicePoint> = serde_json::to_value(&report.points)
        .and_then(serde_json::from_value)
        .unwrap_or_default();
    for known in &points {
        text.push_str(&format!("{}\n", point(known)));
    }
    for why in &report.refused {
        text.push_str(&format!("REFUSED: {why}\n"));
    }
    text
}
