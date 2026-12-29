//! What is chosen from the dashboard, over the configuration file: whether
//! this server runs databases, has buckets and takes nodes, whether the
//! vulnerabilities are looked up, whether pull requests have previews, where
//! its backups go, the name it is at and that of its applications, nothing
//! else. `hostrixd` has no right on `/etc/hostrix`; it keeps the
//! choice in a file of its data, and what is secret in it in `secrets/`.
//!
//! A variable (`HOSTRIX_DATABASES__ENABLED`) goes before the choice: it is how
//! an administrator keeps it for themselves.
//!
//! A choice `hostrixd` does not start with is taken back at the next start:
//! nobody has a terminal on their phone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{HostrixConfig, S3Settings};

/// The file, in the folder of the data.
pub const CHOSEN: &str = "chosen.toml";
/// Where the backups go, with the keys of the bucket: for hostrixd alone.
pub const CHOSEN_BACKUPS: &str = "secrets/backups.toml";
/// The destination chosen, as the policies of the applications call it.
const BUCKET: &str = "bucket";
const BACKUPS_BEFORE: &str = "secrets/backups.before.toml";
/// The one before, until hostrixd started with the new one.
const BEFORE: &str = "chosen.before.toml";
/// Says that a start with the new one began.
const TRIED: &str = "chosen.tried";

/// What was chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Chosen {
    /// About `[databases]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub databases: Option<ChosenDatabases>,
    /// About `[objects]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objects: Option<ChosenService>,
    /// About `[cluster]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster: Option<ChosenService>,
    /// Whether the vulnerabilities of what runs are looked up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vulnerabilities: Option<ChosenService>,
    /// The name HOSTRIX itself is at: `api.public_url`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The domain the applications have a name under: `domains.base`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applications: Option<String>,
    /// Whether each pull request has its preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previews: Option<ChosenService>,
    /// Where the backups go, in a file of its own.
    #[serde(skip)]
    pub backups: Option<ChosenBackups>,
}

/// A bucket for the backups of a server that has no destination in its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenBackups {
    /// The bucket.
    pub s3: S3Settings,
    /// What seals the keys of the server beside each backup.
    pub passphrase: Secret<String>,
}

/// The same, as it is written: its secrets too.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenBackups {
    endpoint: String,
    bucket: String,
    prefix: String,
    region: String,
    access_key_id: String,
    secret_access_key: String,
    passphrase: String,
}

impl ChosenBackups {
    fn read(data: &Path) -> HostrixResult<Option<Self>> {
        let file = data.join(CHOSEN_BACKUPS);
        let text = match std::fs::read_to_string(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            read => read.with_context(|| format!("reading {}", file.display()))?,
        };
        let said: WrittenBackups = toml::from_str(&text)
            .map_err(|e| HostrixError::Config(format!("{}: {}", file.display(), e.message())))?;
        Ok(Some(Self {
            s3: S3Settings {
                endpoint: said.endpoint,
                bucket: said.bucket,
                prefix: said.prefix,
                region: said.region,
                access_key_id: said.access_key_id,
                secret_access_key: Secret::new(said.secret_access_key),
            },
            passphrase: Secret::new(said.passphrase),
        }))
    }

    fn keep(&self, data: &Path) -> HostrixResult<()> {
        let written = WrittenBackups {
            endpoint: self.s3.endpoint.clone(),
            bucket: self.s3.bucket.clone(),
            prefix: self.s3.prefix.clone(),
            region: self.s3.region.clone(),
            access_key_id: self.s3.access_key_id.clone(),
            secret_access_key: self.s3.secret_access_key.expose().clone(),
            passphrase: self.passphrase.expose().clone(),
        };
        let text = toml::to_string(&written).map_err(|e| HostrixError::other(e.to_string()))?;
        let file = data.join(CHOSEN_BACKUPS);
        keep_private(&file, &text)
    }
}

/// What was chosen of `[databases]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChosenDatabases {
    /// Whether this server runs any.
    pub enabled: bool,
    /// Their memory, all together, in MiB.
    pub memory_mib: u64,
    /// Their disk, all together, in MiB.
    pub disk_mib: u64,
}

/// What was chosen of a service that is only on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChosenService {
    /// Whether it is on.
    pub enabled: bool,
}

/// The variable that decides of the service `name`.
pub fn variable(name: &str) -> String {
    match name {
        "vulnerabilities" => "HOSTRIX_SECURITY__VULNERABILITIES".to_owned(),
        "previews" => "HOSTRIX_DEPLOYMENTS__PREVIEWS".to_owned(),
        "applications" => "HOSTRIX_DOMAINS__BASE".to_owned(),
        section => format!("HOSTRIX_{}__ENABLED", section.to_ascii_uppercase()),
    }
}

/// Whether a variable among `vars` decides of the service `name`.
pub fn fixed(vars: &BTreeMap<String, String>, name: &str) -> bool {
    vars.contains_key(&variable(name))
}

/// Writes `text` in `file`, whole or not at all, for hostrixd alone.
pub(crate) fn keep_private(file: &Path, text: &str) -> HostrixResult<()> {
    use std::io::Write as _;
    let next = file.with_extension("toml.new");
    forget(&next)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut open = options
        .open(&next)
        .with_context(|| format!("writing {}", next.display()))?;
    open.write_all(text.as_bytes())?;
    open.sync_all()?;
    std::fs::rename(&next, file)?;
    Ok(())
}

/// Removes `file`, there or not.
fn forget(file: &Path) -> HostrixResult<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", file.display()))
        }
        _ => Ok(()),
    }
}

impl Chosen {
    /// What was chosen for the server whose data is in `data`.
    pub fn read(data: &Path) -> HostrixResult<Self> {
        let file = data.join(CHOSEN);
        let mut chosen: Self = match std::fs::read_to_string(&file) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                // Without its content: it may be read by root.
                HostrixError::Config(format!("{}: {}", file.display(), e.message()))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        chosen.backups = ChosenBackups::read(data)?;
        Ok(chosen)
    }

    /// Keeps it in `data`, for the next start; the one before is put back if
    /// hostrixd does not start with it.
    pub fn keep(&self, data: &Path) -> HostrixResult<()> {
        let text = toml::to_string(self).map_err(|e| HostrixError::other(e.to_string()))?;
        let (file, before) = (data.join(CHOSEN), data.join(BEFORE));
        let (backups, backups_before) = (data.join(CHOSEN_BACKUPS), data.join(BACKUPS_BEFORE));
        let next = data.join("chosen.toml.new");
        std::fs::write(&next, text).with_context(|| format!("writing {}", next.display()))?;
        forget(&data.join(TRIED))?;
        // Chosen again before a start: the one that worked stays the one before.
        if !before.exists() {
            match std::fs::copy(&backups, &backups_before) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => forget(&backups_before)?,
                done => drop(done?),
            }
            match std::fs::copy(&file, &before) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::write(&before, "")?,
                done => drop(done?),
            }
        }
        match &self.backups {
            Some(chosen) => chosen.keep(data)?,
            None => forget(&backups)?,
        }
        std::fs::rename(&next, &file)?;
        Ok(())
    }

    /// Before a start: whether the last choice was taken back, hostrixd having
    /// begun with it and never been ready.
    pub fn taken_back(data: &Path) -> HostrixResult<bool> {
        let (before, tried) = (data.join(BEFORE), data.join(TRIED));
        if !before.exists() {
            return Ok(false);
        }
        if !tried.exists() {
            std::fs::write(&tried, "")?;
            return Ok(false);
        }
        let backups = data.join(CHOSEN_BACKUPS);
        match std::fs::rename(data.join(BACKUPS_BEFORE), &backups) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => forget(&backups)?,
            done => done?,
        }
        std::fs::rename(&before, data.join(CHOSEN))?;
        forget(&tried)?;
        Ok(true)
    }

    /// hostrixd is ready: the last choice is a good one.
    pub fn works(data: &Path) -> HostrixResult<()> {
        // In this order: cut between the two, nothing is taken back.
        forget(&data.join(BEFORE))?;
        forget(&data.join(TRIED))?;
        forget(&data.join(BACKUPS_BEFORE))
    }
}

impl HostrixConfig {
    /// This configuration with what was chosen, but what a variable among
    /// `vars` decides. Not validated.
    #[must_use]
    pub fn with(&self, chosen: &Chosen, vars: &BTreeMap<String, String>) -> Self {
        let mut config = self.clone();
        if let Some(databases) = chosen.databases.filter(|_| !fixed(vars, "databases")) {
            config.databases.enabled = databases.enabled;
            config.databases.memory_mib = databases.memory_mib;
            config.databases.disk_mib = databases.disk_mib;
        }
        if let Some(objects) = chosen.objects.filter(|_| !fixed(vars, "objects")) {
            config.objects.enabled = objects.enabled;
        }
        if let Some(cluster) = chosen.cluster.filter(|_| !fixed(vars, "cluster")) {
            config.cluster.enabled = cluster.enabled;
        }
        if let Some(asked) = chosen
            .vulnerabilities
            .filter(|_| !fixed(vars, "vulnerabilities"))
        {
            let who = if asked.enabled { "osv" } else { "off" };
            config.security.vulnerabilities = who.to_owned();
        }
        if let Some(previews) = chosen.previews.filter(|_| !fixed(vars, "previews")) {
            config.deployments.previews = previews.enabled;
        }
        if let Some(base) = &chosen.applications
            && !fixed(vars, "applications")
        {
            config.domains.base = Some(base.clone());
        }
        if let Some(name) = &chosen.address
            && !vars.contains_key("HOSTRIX_API__PUBLIC_URL")
        {
            config.api.public_url = Some(format!("https://{name}"));
        }
        // The destinations of the file are the only ones, when it has some.
        if let Some(backups) = chosen
            .backups
            .as_ref()
            .filter(|_| !self.backups.is_configured())
        {
            config.backups.s3 = Some(backups.s3.clone());
            let own = config.backups.passphrase.take();
            config.backups.passphrase = own.or_else(|| Some(backups.passphrase.clone()));
            // The databases, the buckets and the disks too.
            if config.copies.to.is_empty() {
                config.copies.to = vec![BUCKET.to_owned()];
            }
        }
        config
    }

    /// Where the choices of this server are kept.
    pub fn chosen_file(&self) -> PathBuf {
        self.paths.data_dir.join(CHOSEN)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn databases(enabled: bool) -> Chosen {
        Chosen {
            databases: Some(ChosenDatabases {
                enabled,
                memory_mib: 1024,
                disk_mib: 8192,
            }),
            ..Chosen::default()
        }
    }

    #[test]
    fn nodes_and_vulnerabilities_are_on_or_off_as_chosen_unless_a_variable_says() {
        let one = |enabled| Some(ChosenService { enabled });
        let chosen = Chosen {
            cluster: one(true),
            vulnerabilities: one(true),
            previews: one(true),
            applications: Some("apps.example.com".into()),
            ..Chosen::default()
        };
        let none = BTreeMap::new();
        let config = HostrixConfig::default().with(&chosen, &none);
        assert!(config.deployments.previews);
        assert_eq!(config.domains.base.as_deref(), Some("apps.example.com"));
        assert!(config.cluster.is_on());
        assert_eq!(config.security.vulnerabilities, "osv");
        // The nodes join at the address of HOSTRIX: it has to have one.
        let why = config.validate().unwrap_err().to_string();
        assert!(why.contains("cluster.enabled"), "{why}");
        let mut named = config;
        named.api.public_url = Some("https://hostrix.example.com".into());
        named.proxy.acme_email = Some("max@example.com".into());
        named.validate().unwrap();

        let vars: BTreeMap<String, String> = ["cluster", "vulnerabilities"]
            .map(|name| (variable(name), "off".to_owned()))
            .into();
        let kept = HostrixConfig::default().with(&chosen, &vars);
        assert!(!kept.cluster.is_on());
        assert_eq!(kept.security.vulnerabilities, "off");
        let off = Chosen {
            vulnerabilities: one(false),
            ..Chosen::default()
        };
        assert_eq!(named.with(&off, &none).security.vulnerabilities, "off");
    }

    #[test]
    fn the_backups_go_where_it_is_chosen_unless_the_file_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        std::fs::create_dir(data.join("secrets")).unwrap();
        let mut chosen = databases(true);
        chosen.backups = Some(ChosenBackups {
            s3: S3Settings {
                endpoint: "https://s3.example.com".into(),
                bucket: "kept".into(),
                prefix: "shop".into(),
                region: "auto".into(),
                access_key_id: "AKIA".into(),
                secret_access_key: Secret::new("s3cr3t-key".into()),
            },
            passphrase: Secret::new("correct horse battery".into()),
        });
        chosen.keep(data).unwrap();
        assert_eq!(Chosen::read(data).unwrap(), chosen);
        let file = data.join(CHOSEN_BACKUPS);
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&file).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        let open = std::fs::read_to_string(data.join(CHOSEN)).unwrap();
        assert!(!open.contains("s3cr3t") && !format!("{chosen:?}").contains("s3cr3t"));

        let none = BTreeMap::new();
        let config = HostrixConfig::default().with(&chosen, &none);
        config.validate().unwrap();
        assert_eq!(config.backups.every_destination()[0].name, "bucket");
        assert_eq!(config.copies.to, ["bucket"]);
        assert!(config.backups.passphrase.is_some());
        let own = HostrixConfig::from_toml_str("[backups]\ndir = \"/mnt/disk\"").unwrap();
        assert_eq!(own.with(&chosen, &none).backups, own.backups);

        // No longer: the file goes too; and comes back with the choice before.
        Chosen::works(data).unwrap();
        let mut none_now = chosen.clone();
        none_now.backups = None;
        none_now.keep(data).unwrap();
        assert!(!file.exists());
        assert_eq!(Chosen::read(data).unwrap(), none_now);
        assert!(!Chosen::taken_back(data).unwrap());
        assert!(Chosen::taken_back(data).unwrap());
        assert_eq!(Chosen::read(data).unwrap(), chosen);
    }

    #[test]
    fn a_choice_goes_over_the_file_and_under_the_variables() {
        let file = HostrixConfig::from_toml_str("[databases]\nenabled = false\ncpus = 3").unwrap();
        let none = BTreeMap::new();
        assert_eq!(file.with(&Chosen::default(), &none), file);
        let on = file.with(&databases(true), &none);
        assert!(on.databases.enabled && !on.objects.enabled);
        assert_eq!((on.databases.memory_mib, on.databases.cpus), (1024, 3));
        on.validate().unwrap();
        let given = BTreeMap::from([("HOSTRIX_DATABASES__ENABLED".to_owned(), "false".to_owned())]);
        assert!(fixed(&given, "databases") && !fixed(&given, "objects"));
        assert_eq!(file.with(&databases(true), &given), file);
    }

    #[test]
    fn a_choice_that_does_not_start_is_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        assert_eq!(Chosen::read(data).unwrap(), Chosen::default());
        assert!(!Chosen::taken_back(data).unwrap());

        // It works: it stays, however many times hostrixd starts.
        databases(true).keep(data).unwrap();
        assert!(!Chosen::taken_back(data).unwrap());
        Chosen::works(data).unwrap();
        assert!(!Chosen::taken_back(data).unwrap());
        assert!(!Chosen::taken_back(data).unwrap());
        assert_eq!(Chosen::read(data).unwrap(), databases(true));

        // Two choices before a start that fails: back to what worked.
        databases(false).keep(data).unwrap();
        Chosen::default().keep(data).unwrap();
        assert!(!Chosen::taken_back(data).unwrap());
        assert!(Chosen::taken_back(data).unwrap());
        assert_eq!(Chosen::read(data).unwrap(), databases(true));
        assert!(!Chosen::taken_back(data).unwrap());
    }

    #[test]
    fn what_hostrix_did_not_write_there_is_refused_without_being_said() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CHOSEN), "root:s3cret:1").unwrap();
        let said = Chosen::read(dir.path()).unwrap_err().to_string();
        assert!(said.contains(CHOSEN) && !said.contains("s3cret"), "{said}");
        std::fs::write(dir.path().join(CHOSEN), "[api]\nlisten = \"0.0.0.0:1\"").unwrap();
        assert!(Chosen::read(dir.path()).is_err());
    }

    #[test]
    fn hostrix_is_at_the_name_chosen_unless_a_variable_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = Chosen {
            address: Some("hostrix.example.com".into()),
            ..Chosen::default()
        };
        chosen.keep(dir.path()).unwrap();
        assert_eq!(Chosen::read(dir.path()).unwrap(), chosen);
        let file =
            "[api]\npublic_url = \"https://51.38.1.7\"\n[proxy]\nacme_email = \"me@example.com\"";
        let file = HostrixConfig::from_toml_str(file).unwrap();
        let none = BTreeMap::new();
        let home = file.with(&chosen, &none).home();
        assert_eq!(home.as_deref(), Some("hostrix.example.com"));
        assert_eq!(file.home().as_deref(), Some("51.38.1.7"));
        assert_eq!(file.home_address(), "51.38.1.7".parse().ok());
        let key = "HOSTRIX_API__PUBLIC_URL".to_owned();
        let said = BTreeMap::from([(key, "https://51.38.1.7".to_owned())]);
        assert_eq!(file.with(&chosen, &said), file);
    }
}
