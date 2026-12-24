//! The services ready to install (the `services/` folder of the repository,
//! built into HOSTRIX), and what publishers make in the same format.
//!
//! A service is a small project: a `Dockerfile` that starts from the image
//! of its authors, pinned by its digest, a `hostrix.toml`, and a
//! `service.json` that says what it is and what it needs. Installed, it is
//! an application like another, deployed from its [`Edition`] rather than
//! from a repository.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use hostrix_contracts::cloud::Engine;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_manifest::Manifest;
use hostrix_update::{Keys, ReleaseKey, sha256};
use serde::{Deserialize, Serialize};

use crate::built;

/// The format of the services written here.
pub const FORMAT: u32 = 1;
/// The file that says what a service is.
pub const DESCRIPTION: &str = "service.json";
/// What a packed service ends with, after a dot.
pub const EXTENSION: &str = "hostrix-service";
/// How many files a service has, at most.
pub const MAX_FILES: usize = 16;
/// What they weigh together, at most.
pub const MAX_BYTES: usize = 256 * 1024;
/// What a packed service weighs, at most: its files, written in JSON.
pub const MAX_PACKAGE: usize = 4 * MAX_BYTES;
/// What is signed starts with this: a signature given for something else is
/// never one of a service.
const CONTEXT: &[u8] = b"hostrix service\n";

fn wrong(what: impl std::fmt::Display) -> HostrixError {
    HostrixError::invalid(format!("this service is not right: {what}"))
}

/// A few words, in the languages of HOSTRIX.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Words {
    /// In English.
    pub en: String,
    /// In French.
    pub fr: String,
    /// In Spanish.
    pub es: String,
}

impl Words {
    fn check(&self, of: &str) -> HostrixResult<()> {
        for text in [&self.en, &self.fr, &self.es] {
            let length = text.chars().count();
            if length == 0 || length > 200 || text.chars().any(char::is_control) {
                return Err(wrong(format!(
                    "{of} is from 1 to 200 characters, on a line"
                )));
            }
        }
        Ok(())
    }
}

/// A database something needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Need {
    /// What keeps the data.
    pub engine: Engine,
    /// The secret its address is given in.
    pub secret: String,
}

/// What HOSTRIX knows and gives by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fill {
    /// The address it is reached at (`https://notes.example.org`).
    Url,
}

/// A setting of a service: a variable it reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    /// The variable.
    pub name: String,
    /// What it is.
    pub about: Words,
    /// What it is when nobody says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// What HOSTRIX fills it with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    /// A secret HOSTRIX makes, of so many characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generate: Option<u8>,
    /// Whether it is kept as a secret; one that is made always is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// Whether what HOSTRIX makes is said to who installs it, once: a
    /// password to sign in with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub told: bool,
}

impl Setting {
    /// Whether it is kept as a secret.
    pub fn is_secret(&self) -> bool {
        self.secret || self.generate.is_some()
    }

    /// Whether someone has to say it.
    pub fn is_asked(&self) -> bool {
        self.default.is_none() && self.fill.is_none() && self.generate.is_none()
    }
}

/// What a service is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    /// The format it is written in.
    pub format: u32,
    /// Its name (`uptime-kuma`).
    pub name: String,
    /// Its version, that of what it installs.
    pub version: String,
    /// Its name, for people.
    pub title: String,
    /// What it is for (`notes`).
    pub category: String,
    /// What it does.
    pub about: Words,
    /// The site of its authors.
    pub site: String,
    /// Its licence (SPDX).
    pub licence: String,
    /// The databases it needs.
    #[serde(default)]
    pub databases: Vec<Need>,
    /// What may be set.
    #[serde(default)]
    pub settings: Vec<Setting>,
    /// What to do first, once it runs.
    pub first: Words,
}

/// Whether `text` names something: lowercase letters, digits and dashes.
pub fn is_slug(text: &str) -> bool {
    let inside = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    !text.is_empty()
        && text.len() <= 32
        && text.bytes().all(inside)
        && !text.starts_with('-')
        && !text.ends_with('-')
}

fn is_variable(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !text.starts_with(|c: char| c.is_ascii_digit())
}

impl Service {
    fn read(text: &str) -> HostrixResult<Self> {
        let service: Service =
            serde_json::from_str(text).map_err(|e| wrong(format!("{DESCRIPTION}: {e}")))?;
        service.check()?;
        Ok(service)
    }

    fn check(&self) -> HostrixResult<()> {
        if self.format != FORMAT {
            return Err(wrong(format!(
                "its format is {}, this HOSTRIX reads {FORMAT}",
                self.format
            )));
        }
        for (what, text) in [("its name", &self.name), ("its category", &self.category)] {
            if !is_slug(text) {
                return Err(wrong(format!(
                    "{what} is 1 to 32 lowercase letters, digits and dashes"
                )));
            }
        }
        if !hostrix_update::is_version(&self.version) {
            return Err(wrong("its version is written as 1.2.3"));
        }
        for (what, text) in [("its title", &self.title), ("its licence", &self.licence)] {
            if text.is_empty() || text.chars().count() > 60 || text.chars().any(char::is_control) {
                return Err(wrong(format!("{what} is from 1 to 60 characters")));
            }
        }
        let plain = |b: u8| b.is_ascii_graphic() && !b"\"<>\\".contains(&b);
        if !self.site.starts_with("https://")
            || self.site.len() > 200
            || !self.site.bytes().all(plain)
        {
            return Err(wrong("its site is an address in https"));
        }
        self.about.check("`about`")?;
        self.first.check("`first`")?;
        if self.databases.len() > 4 || self.settings.len() > 32 {
            return Err(wrong("4 databases and 32 settings at most"));
        }
        let mut names = BTreeSet::new();
        for need in &self.databases {
            variable(&need.secret, &mut names)?;
        }
        for setting in &self.settings {
            variable(&setting.name, &mut names)?;
            setting.about.check(&setting.name)?;
            let ways = [
                setting.default.is_some(),
                setting.fill.is_some(),
                setting.generate.is_some(),
            ];
            if ways.into_iter().filter(|way| *way).count() > 1 {
                return Err(wrong(format!(
                    "{}: one of `default`, `fill` and `generate`",
                    setting.name
                )));
            }
            if setting.secret && setting.default.is_some() {
                return Err(wrong(format!(
                    "{}: a secret everyone knows is none: no `default`",
                    setting.name
                )));
            }
            if setting.told && setting.generate.is_none() {
                return Err(HostrixError::invalid(format!(
                    "{}: `told` is for what is made",
                    setting.name
                )));
            }
            if setting.generate.is_some_and(|n| !(16..=128).contains(&n)) {
                return Err(wrong(format!(
                    "{}: `generate` is from 16 to 128 characters",
                    setting.name
                )));
            }
        }
        Ok(())
    }
}

fn variable<'a>(name: &'a str, names: &mut BTreeSet<&'a str>) -> HostrixResult<()> {
    if !is_variable(name) || name == "PORT" || name == "HOST" || name.starts_with("HOSTRIX_") {
        return Err(wrong(format!("`{name}` is not a variable it may be given")));
    }
    if !names.insert(name) {
        return Err(wrong(format!("`{name}` is there twice")));
    }
    Ok(())
}

/// The files something is deployed from, without a repository: a version of
/// a service, or a project of [`TEMPLATES`](crate::TEMPLATES).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "BTreeMap<String, String>",
    into = "BTreeMap<String, String>"
)]
pub struct Edition {
    files: BTreeMap<String, String>,
    service: Option<Service>,
}

impl TryFrom<BTreeMap<String, String>> for Edition {
    type Error = HostrixError;

    fn try_from(files: BTreeMap<String, String>) -> HostrixResult<Self> {
        if files.is_empty() || files.len() > MAX_FILES {
            return Err(wrong(format!("from 1 to {MAX_FILES} files")));
        }
        if files.iter().map(|(p, c)| p.len() + c.len()).sum::<usize>() > MAX_BYTES {
            return Err(wrong(format!("{MAX_BYTES} bytes at most")));
        }
        for path in files.keys() {
            // Written in a folder of the server: never beside it.
            let inside = Path::new(path)
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_./".contains(&b);
            if path.is_empty() || path.len() > 200 || !inside || !path.bytes().all(plain) {
                return Err(wrong(format!("{path:?} is not the path of a file of it")));
            }
        }
        let service = files
            .get(DESCRIPTION)
            .map(|text| Service::read(text))
            .transpose()?;
        Ok(Edition { files, service })
    }
}

impl From<Edition> for BTreeMap<String, String> {
    fn from(edition: Edition) -> Self {
        edition.files
    }
}

impl Edition {
    fn of(files: &[(&str, &str)]) -> HostrixResult<Self> {
        let files = files.iter();
        let files: BTreeMap<_, _> = files
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect();
        files.try_into()
    }

    /// That of the project `name` of [`TEMPLATES`](crate::TEMPLATES).
    pub fn of_project(name: &str) -> HostrixResult<Self> {
        Self::of(crate::get(name)?.files)
    }

    /// The service written in the folder `dir`.
    pub fn of_folder(dir: &Path) -> HostrixResult<Self> {
        let mut files = BTreeMap::new();
        gather(dir, dir, &mut files)?;
        let edition: Edition = files.try_into()?;
        edition.service()?;
        Ok(edition)
    }

    /// That kept as `text`.
    pub fn parse(text: &str) -> HostrixResult<Self> {
        serde_json::from_str(text).map_err(wrong)
    }

    /// As it is kept: always the same for the same files.
    pub fn text(&self) -> String {
        serde_json::to_string(&self.files).unwrap_or_default()
    }

    /// What identifies it: the SHA-256 of what it holds.
    pub fn digest(&self) -> String {
        sha256(self.text().as_bytes())
    }

    /// The service it is of; an error for a project.
    pub fn service(&self) -> HostrixResult<&Service> {
        let service = self.service.as_ref();
        service.ok_or_else(|| wrong(format!("it has no {DESCRIPTION}")))
    }

    /// Its files: their path, and what they hold.
    pub fn files(&self) -> &BTreeMap<String, String> {
        &self.files
    }

    /// Its `hostrix.toml`.
    pub fn manifest(&self) -> HostrixResult<Manifest> {
        match self.files.get(hostrix_manifest::FILE_NAME) {
            Some(text) => Manifest::from_bytes(text.as_bytes()),
            None => Ok(Manifest::default()),
        }
    }

    /// Writes it in the new folder `dir`.
    pub fn write(&self, dir: &Path) -> HostrixResult<()> {
        for (path, text) in &self.files {
            let target = dir.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(target, text)?;
        }
        Ok(())
    }

    /// Packs it, signed with `key`: the file a publisher gives.
    pub fn pack(&self, key: &ReleaseKey) -> HostrixResult<Vec<u8>> {
        let edition = self.text();
        let signature = hostrix_update::hex(&key.sign_for(CONTEXT, edition.as_bytes()));
        serde_json::to_vec(&Packed { edition, signature })
            .map_err(|e| HostrixError::other(e.to_string()))
    }

    /// The service packed as `bytes`, signed by one of `keys`, and which.
    pub fn unpack(bytes: &[u8], keys: &Keys) -> HostrixResult<(Self, String)> {
        if bytes.len() > MAX_PACKAGE {
            return Err(wrong(format!("{MAX_PACKAGE} bytes at most")));
        }
        let packed: Packed =
            serde_json::from_slice(bytes).map_err(|_| wrong("this is not a packed service"))?;
        let signature = hostrix_update::unhex(&packed.signature)
            .ok_or_else(|| wrong("its signature does not read"))?;
        let key = keys
            .signer(CONTEXT, packed.edition.as_bytes(), &signature)
            .ok_or_else(|| wrong("nobody trusted signed it as it is"))?;
        let edition = Edition::parse(&packed.edition)?;
        edition.service()?;
        Ok((edition, key))
    }
}

/// A service on its way: its files, as they were signed.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packed {
    edition: String,
    signature: String,
}

fn gather(dir: &Path, root: &Path, out: &mut BTreeMap<String, String>) -> HostrixResult<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let kind = path.symlink_metadata()?.file_type();
        if kind.is_dir() {
            gather(&path, root, out)?;
            continue;
        }
        let named = path.strip_prefix(root).unwrap_or(&path);
        let named = named.to_string_lossy().replace('\\', "/");
        if !kind.is_file() || path.metadata()?.len() > MAX_BYTES as u64 || out.len() >= MAX_FILES {
            return Err(wrong(format!(
                "{named}: {MAX_FILES} files at most, {MAX_BYTES} bytes in all, and no link"
            )));
        }
        let text =
            std::fs::read_to_string(&path).map_err(|_| wrong(format!("{named} is not a text")))?;
        out.insert(named, text);
    }
    Ok(())
}

/// Every service built in, by name.
pub fn services() -> HostrixResult<Vec<Edition>> {
    let all = built::SERVICES.iter();
    all.map(|(_, files)| Edition::of(files)).collect()
}

/// A part of an infrastructure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// What its name ends with.
    pub name: String,
    /// The service it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Or the project of [`TEMPLATES`](crate::TEMPLATES) it starts from, to
    /// be replaced by a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The databases of that project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub databases: Vec<Need>,
}

/// Several things that go together, installed at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Infrastructure {
    /// The format it is written in.
    pub format: u32,
    /// Its name (`web-app`).
    pub name: String,
    /// Its name, for people.
    pub title: Words,
    /// What it is made of.
    pub about: Words,
    /// Each part.
    pub parts: Vec<Part>,
}

/// Every infrastructure built in, by name.
pub fn infrastructures() -> HostrixResult<Vec<Infrastructure>> {
    let all = built::INFRASTRUCTURES.iter();
    all.map(|text| serde_json::from_str(text).map_err(wrong))
        .collect()
}

/// The infrastructure `name`.
pub fn infrastructure(name: &str) -> HostrixResult<Infrastructure> {
    let mut all = infrastructures()?.into_iter();
    all.find(|one| one.name == name)
        .ok_or_else(|| HostrixError::not_found("infrastructure", name))
}
