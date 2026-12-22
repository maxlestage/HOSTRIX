//! What a plugin says it is: read strictly, for what a person approves is
//! what is written there, and nothing unknown may go unseen.

use std::collections::{BTreeMap, BTreeSet};

use hostrix_core::names::{is_dns_name, is_slug};
use hostrix_core::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use crate::{PROTOCOL, clean, is_hidden};

/// The version of the manifest and of the package.
pub const FORMAT: u32 = 1;
/// What a manifest may weigh.
pub const MAX_MANIFEST: usize = 64 * 1024;
/// The files a plugin may hold.
pub const MAX_FILES: usize = 16;
/// What its files may weigh together.
pub const MAX_FILES_BYTES: u64 = 64 * 1024 * 1024;

const MAX_PATH: usize = 128;
const MAX_TEXT: usize = 200;
const MAX_HOSTS: usize = 8;
const MAX_SECRETS: usize = 8;
const MAX_SETTINGS: usize = 16;
const MAX_NAME: usize = 64;
const MAX_POINTER: usize = 128;
const MAX_SEGMENT: usize = 15;

/// What a plugin is, what it asks for and the files it holds. Taken from
/// outside only by [`Manifest::read`], which checks it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// [`FORMAT`].
    pub format: u32,
    /// The version of the messages it speaks ([`PROTOCOL`]).
    pub protocol: u32,
    /// Its name: lower-case letters, digits and dashes.
    pub name: String,
    /// Its version, `N.N.N`.
    pub version: String,
    /// What it does for HOSTRIX.
    pub kind: Kind,
    /// What it is, in a sentence.
    pub summary: String,
    /// The file to run, one of `files`.
    pub run: String,
    /// What it asks for.
    pub permissions: Permissions,
    /// What the configuration may give it. Never a secret.
    #[serde(default)]
    pub settings: Vec<Setting>,
    /// Its files, in the order they are packed. Missing only from the
    /// description a package is made from.
    #[serde(default)]
    pub files: Vec<File>,
}

/// What a plugin does for HOSTRIX.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// It takes the alerts somewhere.
    Channel,
}

/// What a plugin asks for: it gets nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// Reading the alerts.
    #[serde(default)]
    pub alerts: bool,
    /// The hosts requests are made to for it.
    #[serde(default)]
    pub https: Vec<Host>,
    /// The secrets put into those requests, which it never sees.
    #[serde(default)]
    pub secrets: Vec<Placed>,
    /// Reading the programs and libraries of the server (`/usr`): an
    /// interpreter is there.
    #[serde(default)]
    pub system: bool,
}

/// A host, and what may be sent to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    /// Its name, or `$name`: that the configuration gives under `name`.
    pub host: String,
    /// The methods of the requests.
    pub methods: Vec<Method>,
}

/// The method of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
}

impl Method {
    /// As it is written in a request.
    pub const fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
        }
    }
}

/// A secret, and the one place it is put in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Flat", into = "Flat")]
pub struct Placed {
    /// Its name in the configuration.
    pub name: String,
    /// The host it is sent to, one of those of `https`.
    pub host: String,
    /// Where in the request.
    pub place: Place,
}

/// Where a secret goes in a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The value of a header, after `prefix` (`Bearer `).
    Header {
        /// The header, in lower case.
        header: String,
        /// What comes before the secret.
        prefix: String,
    },
    /// A segment of the path, after `prefix`.
    Path {
        /// Which one, from 0.
        segment: usize,
        /// What comes before the secret.
        prefix: String,
    },
    /// A value of the body, in JSON.
    Json {
        /// Its JSON pointer (`/auth/token`).
        at: String,
    },
    /// A field of the body, a form.
    Form {
        /// Its name.
        at: String,
    },
}

/// As it is approved: `header:authorization`, `path:0`, `json:/auth/token`,
/// `form:token`.
impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Place::Header { header, .. } => write!(f, "header:{header}"),
            Place::Path { segment, .. } => write!(f, "path:{segment}"),
            Place::Json { at } => write!(f, "json:{at}"),
            Place::Form { at } => write!(f, "form:{at}"),
        }
    }
}

/// [`Placed`] as it is written. serde has no flattened enum that refuses
/// unknown fields, and none may go unseen here.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Flat {
    name: String,
    host: String,
    #[serde(rename = "in")]
    place: Where,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    segment: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Where {
    Header,
    Path,
    Json,
    Form,
}

impl TryFrom<Flat> for Placed {
    type Error = String;

    fn try_from(flat: Flat) -> Result<Self, String> {
        let name = flat.name;
        let place = match (flat.place, flat.at, flat.header, flat.segment, flat.prefix) {
            (Where::Header, None, Some(header), None, prefix) => Place::Header {
                header,
                prefix: prefix.unwrap_or_default(),
            },
            (Where::Path, None, None, Some(segment), prefix) => Place::Path {
                segment,
                prefix: prefix.unwrap_or_default(),
            },
            (Where::Json, Some(at), None, None, None) => Place::Json { at },
            (Where::Form, Some(at), None, None, None) => Place::Form { at },
            (place, ..) => {
                let (place, takes) = match place {
                    Where::Header => ("header", "`header`, and `prefix` if needed"),
                    Where::Path => ("path", "`segment`, and `prefix` if needed"),
                    Where::Json => ("json", "`at`"),
                    Where::Form => ("form", "`at`"),
                };
                return Err(format!(
                    "the secret `{name}`, in `{place}`, takes {takes}, nothing else"
                ));
            }
        };
        Ok(Placed {
            name,
            host: flat.host,
            place,
        })
    }
}

impl From<Placed> for Flat {
    fn from(placed: Placed) -> Self {
        let mut flat = Flat {
            name: placed.name,
            host: placed.host,
            place: Where::Form,
            at: None,
            header: None,
            segment: None,
            prefix: None,
        };
        let given = |prefix: String| (!prefix.is_empty()).then_some(prefix);
        match placed.place {
            Place::Header { header, prefix } => {
                flat.place = Where::Header;
                flat.header = Some(header);
                flat.prefix = given(prefix);
            }
            Place::Path { segment, prefix } => {
                flat.place = Where::Path;
                flat.segment = Some(segment);
                flat.prefix = given(prefix);
            }
            Place::Json { at } => {
                flat.place = Where::Json;
                flat.at = Some(at);
            }
            Place::Form { at } => flat.at = Some(at),
        }
        flat
    }
}

/// Something the configuration may give to a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    /// Its name.
    pub name: String,
    /// What it is for.
    pub about: String,
    /// Whether the plugin does not work without it.
    #[serde(default)]
    pub required: bool,
}

/// A file of a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Its path in the folder of the plugin.
    pub path: String,
    /// Its size.
    pub bytes: u64,
    /// Its SHA-256, in lower-case hexadecimal.
    pub sha256: String,
}

/// `InvalidInput`, whatever is wrong: the text may quote what somebody else
/// wrote, and is shown.
pub(crate) fn wrong(text: impl AsRef<str>) -> HostrixError {
    HostrixError::invalid(clean(text.as_ref(), 400))
}

fn ensure(right: bool, text: impl FnOnce() -> String) -> HostrixResult<()> {
    if right { Ok(()) } else { Err(wrong(text())) }
}

/// The numbers of a version, to compare it; `None` unless it is `N.N.N`,
/// each of 9 digits at most and without a zero in front: one version is
/// written in one way only.
pub fn version_numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<&str> = version.split('.').collect();
    let parts: [&str; 3] = parts.try_into().ok()?;
    let mut numbers = [0; 3];
    for (number, part) in numbers.iter_mut().zip(parts) {
        if !(1..=9).contains(&part.len())
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *number = part.parse().ok()?;
    }
    Some(numbers)
}

/// Whether the header `name` is never a plugin's to set: it frames the
/// request, says who makes it or where it goes.
pub fn is_forbidden_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "host",
        "content-length",
        "transfer-encoding",
        "connection",
        "upgrade",
        "te",
        "trailer",
        "expect",
        "cookie",
        "user-agent",
        "forwarded",
    ]
    .contains(&name.as_str())
        || name.starts_with("proxy-")
        || name.starts_with("x-forwarded-")
}

/// Characters seen, without a space, 1 to `max` of them: what is approved is
/// what is read.
fn is_visible(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
}

fn is_text(text: &str) -> bool {
    text.chars().count() <= MAX_TEXT && !text.chars().any(is_hidden)
}

fn is_path(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.split('/').all(|segment| {
            !["", ".", ".."].contains(&segment)
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}

fn is_pointer(at: &str) -> bool {
    is_visible(at, MAX_POINTER)
        && at.starts_with('/')
        && at
            .split('~')
            .skip(1)
            .all(|rest| rest.starts_with(['0', '1']))
}

/// The first of `items` that was already there.
fn twice<T: Ord>(items: impl IntoIterator<Item = T>) -> Option<T> {
    let mut seen = BTreeSet::new();
    for item in items {
        if seen.contains(&item) {
            return Some(item);
        }
        seen.insert(item);
    }
    None
}

impl Manifest {
    /// What `bytes` say, all of it checked.
    pub fn read(bytes: &[u8]) -> HostrixResult<Self> {
        let manifest = Self::parse(bytes)?;
        manifest.check()?;
        Ok(manifest)
    }

    /// What `bytes` say, when they are of this format.
    pub(crate) fn parse(bytes: &[u8]) -> HostrixResult<Self> {
        /// Read alone first: what a later format adds is not a mistake.
        #[derive(Deserialize)]
        struct Versions {
            format: u32,
            protocol: u32,
        }
        ensure(bytes.len() <= MAX_MANIFEST, || {
            format!("the manifest is over {MAX_MANIFEST} bytes")
        })?;
        let unread = |e: serde_json::Error| wrong(format!("the manifest does not read: {e}"));
        let versions: Versions = serde_json::from_slice(bytes).map_err(unread)?;
        ensure(
            versions.format == FORMAT && versions.protocol == PROTOCOL,
            || {
                format!(
                    "the plugin is of format {} and protocol {}: this HOSTRIX takes format \
                     {FORMAT} and protocol {PROTOCOL}",
                    versions.format, versions.protocol
                )
            },
        )?;
        serde_json::from_slice(bytes).map_err(unread)
    }

    fn check(&self) -> HostrixResult<()> {
        ensure(is_slug(&self.name), || {
            format!(
                "`{}` is not the name of a plugin (1 to 32 lower-case letters, digits and dashes)",
                self.name
            )
        })?;
        ensure(version_numbers(&self.version).is_some(), || {
            format!("`{}` is not a version (like 1.0.0)", self.version)
        })?;
        ensure(is_text(&self.summary), || {
            format!("`summary` is over {MAX_TEXT} characters, or some cannot be seen")
        })?;
        self.check_files()?;
        match self.kind {
            Kind::Channel => ensure(self.permissions.alerts, || {
                "a channel takes the alerts: its permissions must say `\"alerts\": true`".into()
            })?,
        }
        self.permissions.check()?;
        ensure(self.settings.len() <= MAX_SETTINGS, || {
            format!("a plugin has {MAX_SETTINGS} settings at most")
        })?;
        for setting in &self.settings {
            ensure(is_slug(&setting.name) && is_text(&setting.about), || {
                format!(
                    "the setting `{}` needs a name of 1 to 32 lower-case letters, digits and \
                     dashes, and an `about` of {MAX_TEXT} characters at most, all seen",
                    setting.name
                )
            })?;
        }
        match twice(self.settings.iter().map(|s| &s.name)) {
            Some(name) => Err(wrong(format!("the setting `{name}` is there twice"))),
            None => Ok(()),
        }
    }

    fn check_files(&self) -> HostrixResult<()> {
        ensure((1..=MAX_FILES).contains(&self.files.len()), || {
            format!(
                "a plugin holds 1 to {MAX_FILES} files, not {}",
                self.files.len()
            )
        })?;
        for file in &self.files {
            ensure(is_path(&file.path), || {
                format!(
                    "`{}` is not a path a plugin may hold (letters without accents, digits, \
                     `.`, `_` and `-`, {MAX_PATH} characters at most)",
                    file.path
                )
            })?;
            ensure(
                file.sha256.len() == 64
                    && file
                        .sha256
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                || format!("the SHA-256 of {} is not one", file.path),
            )?;
        }
        if let Some(path) = twice(self.files.iter().map(|f| &f.path)) {
            return Err(wrong(format!("the file {path} is there twice")));
        }
        for file in &self.files {
            let folder = format!("{}/", file.path);
            ensure(
                !self.files.iter().any(|f| f.path.starts_with(&folder)),
                || format!("{} is a file and a folder", file.path),
            )?;
        }
        // Never added up without a check: the sizes are only announced.
        let total = self
            .files
            .iter()
            .try_fold(0u64, |total, file| total.checked_add(file.bytes));
        ensure(total.is_some_and(|total| total <= MAX_FILES_BYTES), || {
            format!("the files of a plugin weigh {MAX_FILES_BYTES} bytes at most, together")
        })?;
        ensure(self.files.iter().any(|f| f.path == self.run), || {
            format!("`run` is `{}`, which is not one of its files", self.run)
        })
    }

    /// Its permissions as they are shown, approved and kept, sorted, each
    /// `$name` replaced by what `hosts` gives. A plugin that asks for more,
    /// or for another host, gives another list.
    pub fn permissions(&self, hosts: &BTreeMap<String, String>) -> HostrixResult<Vec<String>> {
        let granted = self.permissions.resolve(hosts)?;
        let mut list = Vec::new();
        if granted.alerts {
            list.push("alerts:read".to_owned());
        }
        for host in &granted.https {
            for method in &host.methods {
                list.push(format!("https:{}:{}", method.as_str(), host.host));
            }
        }
        for secret in &granted.secrets {
            list.push(format!(
                "secret:{}:{}:{}",
                secret.name, secret.host, secret.place
            ));
        }
        if granted.system {
            list.push("system:read".to_owned());
        }
        list.sort();
        Ok(list)
    }

    /// The name of the file of its package: `pushover-1.0.0.hostrix-plugin`.
    pub fn file_name(&self) -> String {
        format!("{}-{}.{}", self.name, self.version, crate::EXTENSION)
    }
}

impl Host {
    /// The name under which the configuration gives the host, when it does.
    pub fn given(&self) -> Option<&str> {
        self.host.strip_prefix('$')
    }
}

impl Permissions {
    fn check(&self) -> HostrixResult<()> {
        ensure(self.https.len() <= MAX_HOSTS, || {
            format!("a plugin has {MAX_HOSTS} hosts at most")
        })?;
        for host in &self.https {
            ensure(
                host.given()
                    .map_or_else(|| is_dns_name(&host.host), is_slug),
                || {
                    format!(
                        "`{}` is not a host a plugin may ask for (a full name of the Internet in \
                         lower case, or `$name` for one the configuration gives)",
                        host.host
                    )
                },
            )?;
            ensure(!host.methods.is_empty(), || {
                format!("{} has no method", host.host)
            })?;
            if let Some(method) = twice(&host.methods) {
                return Err(wrong(format!(
                    "{} is there twice for {}",
                    method.as_str(),
                    host.host
                )));
            }
        }
        if let Some(host) = twice(self.https.iter().map(|h| &h.host)) {
            return Err(wrong(format!("the host {host} is there twice")));
        }
        ensure(self.secrets.len() <= MAX_SECRETS, || {
            format!("a plugin has {MAX_SECRETS} secrets at most")
        })?;
        for (index, secret) in self.secrets.iter().enumerate() {
            secret.check()?;
            ensure(self.https.iter().any(|h| h.host == secret.host), || {
                format!(
                    "the secret `{}` goes to {}, which is not one of the hosts",
                    secret.name, secret.host
                )
            })?;
            // One would overwrite the other, silently.
            let taken = self.secrets[..index]
                .iter()
                .find(|other| other.host == secret.host && other.place.overlaps(&secret.place));
            if let Some(other) = taken {
                return Err(wrong(format!(
                    "the secrets `{}` and `{}` go to the same place",
                    other.name, secret.name
                )));
            }
        }
        Ok(())
    }

    /// The same, each `$name` replaced by the host `hosts` gives under
    /// `name`: what a request is checked against.
    pub fn resolve(&self, hosts: &BTreeMap<String, String>) -> HostrixResult<Self> {
        let named = |host: &str| -> HostrixResult<String> {
            let Some(name) = host.strip_prefix('$') else {
                return Ok(host.to_owned());
            };
            let given = hosts.get(name).ok_or_else(|| {
                wrong(format!("the configuration does not give the host `{name}`"))
            })?;
            ensure(is_dns_name(given), || {
                format!(
                    "the host `{name}` of the configuration is `{given}`, not a full name of the Internet"
                )
            })?;
            Ok(given.clone())
        };
        let mut resolved = self.clone();
        for host in &mut resolved.https {
            host.host = named(&host.host)?;
        }
        for secret in &mut resolved.secrets {
            secret.host = named(&secret.host)?;
        }
        // Two names of one host would mix the secrets of one with the
        // requests of the other.
        match twice(resolved.https.iter().map(|h| &h.host)) {
            Some(host) => Err(wrong(format!(
                "two hosts of the plugin are the same one, {host}"
            ))),
            None => Ok(resolved),
        }
    }
}

impl Placed {
    fn check(&self) -> HostrixResult<()> {
        ensure(is_slug(&self.name), || {
            format!(
                "`{}` is not the name of a secret (1 to 32 lower-case letters, digits and dashes)",
                self.name
            )
        })?;
        let right = match &self.place {
            Place::Header { header, prefix } => {
                (1..=MAX_NAME).contains(&header.len())
                    && header
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
                    && !is_forbidden_header(header)
                    && prefix.len() <= MAX_NAME
                    && prefix.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
            }
            Place::Path { segment, prefix } => {
                *segment <= MAX_SEGMENT
                    && prefix.len() <= MAX_NAME
                    && prefix
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._~:-".contains(&b))
            }
            Place::Json { at } => is_pointer(at),
            Place::Form { at } => is_visible(at, MAX_NAME),
        };
        ensure(right, || {
            format!(
                "the secret `{}` cannot be put in `{}`",
                self.name, self.place
            )
        })
    }
}

impl Place {
    /// Whether what is put in one would touch the other.
    fn overlaps(&self, other: &Place) -> bool {
        match (self, other) {
            (Place::Header { header: a, .. }, Place::Header { header: b, .. }) => a == b,
            (Place::Path { segment: a, .. }, Place::Path { segment: b, .. }) => a == b,
            (Place::Form { at: a }, Place::Form { at: b }) => a == b,
            (Place::Json { at: a }, Place::Json { at: b }) => {
                let within = |a: &str, b: &str| {
                    b.strip_prefix(a)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                };
                within(a, b) || within(b, a)
            }
            // The body is a form or JSON, not both.
            (Place::Json { .. }, Place::Form { .. }) | (Place::Form { .. }, Place::Json { .. }) => {
                true
            }
            _ => false,
        }
    }
}
