//! # Hostrix hostrix-update
//!
//! The releases of HOSTRIX itself, for the programs that install them:
//! `hostrix-agent` on the server, `hostrix-node` on each machine of the
//! cluster, `hostrixd` which updates the nodes first.
//!
//! A release is a folder, or an address, holding:
//!
//! - `hostrix-linux-x86_64.tar.gz` and `hostrix-linux-aarch64.tar.gz`, the
//!   programs, for each architecture ([`ARCHIVES`]);
//! - `RELEASE` ([`Release`]): its version, the SHA-256 of each archive and of
//!   its program of the nodes, the versions of the protocol of the nodes it
//!   speaks, the oldest version that goes to it directly;
//! - `RELEASE.sig`: the Ed25519 signature of `RELEASE`, made with the
//!   [`ReleaseKey`] of who publishes. Everything else is checked against
//!   `RELEASE`, so one signature holds it all;
//! - `VERSION` and `SHA256SUMS`, for the installer and to know that
//!   something newer is out.
//!
//! What is signed says its version: an old release, though signed, is never
//! taken for a new one, for only a newer one is installed.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

pub mod listing;

use async_trait::async_trait;
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The architecture of this machine, as `uname -m` names it.
pub const ARCH: &str = std::env::consts::ARCH;
/// The archives of a release (`.tar.gz`, and the name of their folder), for
/// each architecture HOSTRIX is built for.
pub const ARCHIVES: [(&str, &str); 2] = [
    ("x86_64", "hostrix-linux-x86_64"),
    ("aarch64", "hostrix-linux-aarch64"),
];
/// That of this machine.
pub const ARCHIVE: &str = if cfg!(target_arch = "aarch64") {
    ARCHIVES[1].1
} else {
    ARCHIVES[0].1
};
/// The file that says what a release is.
pub const MANIFEST: &str = "RELEASE";
/// The file of its signature.
pub const SIGNATURE: &str = "RELEASE.sig";
/// The program of the nodes, in the archive.
pub const NODE_PROGRAM: &str = "hostrix-node";
/// The oldest version that goes to this one directly: raised when a
/// migration that an older version needs is taken out.
pub const UPDATES_FROM: &str = "0.1.0";
/// The file of the data folder where `hostrixd` writes, at each start, what
/// `hostrix-agent` signs its requests with: who may read it is root.
pub const AGENT_TOKEN: &str = "agent.token";
/// What a program of a release may weigh.
pub const MAX_PROGRAM: u64 = 512 * 1024 * 1024;

/// What is signed starts with this: a signature made for something else is
/// never one of a release.
const CONTEXT: &[u8] = b"hostrix release\n";

/// `1.2.3` as numbers (what follows `-` or `+` left out).
pub fn numbers(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// Whether `candidate` comes after `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    numbers(candidate) > numbers(current)
}

/// Whether `text` is a version: a number that is not zero, and nothing but
/// what versions are written with (it names folders).
pub fn is_version(text: &str) -> bool {
    text.len() <= 64
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        && numbers(text).iter().any(|n| *n > 0)
}

/// Bytes in hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes written in hexadecimal; none when they are not.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// The SHA-256 of `bytes`, in hexadecimal.
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// What a release holds for one architecture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Programs {
    /// The SHA-256 of the archive.
    pub archive_sha256: String,
    /// The SHA-256 of the program of the nodes, `hostrix-node`.
    pub node_sha256: String,
}

/// What a release is (`RELEASE`, in JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// Its version.
    pub version: String,
    /// What it holds for each architecture (`x86_64`, `aarch64`).
    pub programs: BTreeMap<String, Programs>,
    /// The versions of the protocol of the nodes it speaks.
    pub protocols: Vec<u16>,
    /// The oldest version that goes to it directly.
    pub updates_from: String,
}

impl Release {
    /// What the release of `version` is, that has these `archives` (each
    /// with its architecture) and speaks `protocols`.
    pub fn describe(
        version: &str,
        archives: &[(&str, &[u8])],
        protocols: &[u16],
    ) -> HostrixResult<Self> {
        let programs = archives
            .iter()
            .map(|(arch, archive)| {
                let programs = Programs {
                    archive_sha256: sha256(archive),
                    node_sha256: sha256(&program(archive, NODE_PROGRAM)?),
                };
                Ok(((*arch).to_owned(), programs))
            })
            .collect::<HostrixResult<_>>()?;
        Ok(Release {
            version: version.to_owned(),
            programs,
            protocols: protocols.to_vec(),
            updates_from: UPDATES_FROM.to_owned(),
        })
    }

    /// What it holds for this machine.
    pub fn here(&self) -> HostrixResult<&Programs> {
        self.programs.get(ARCH).ok_or_else(|| {
            HostrixError::Unavailable(format!("{} is not built for {ARCH}", self.version))
        })
    }

    /// Why a HOSTRIX at `current` does not go to it, when it does not.
    pub fn refuses(&self, current: &str) -> Option<String> {
        if let Err(error) = self.here() {
            return Some(error.to_string());
        }
        if !is_newer(&self.version, current) {
            return Some(format!("{} is not newer than {current}", self.version));
        }
        is_newer(&self.updates_from, current).then(|| {
            format!(
                "{current} does not go to {} directly: install {} first",
                self.version, self.updates_from
            )
        })
    }

    /// Whether it speaks with who speaks `protocols`.
    pub fn speaks_with(&self, protocols: &[u16]) -> bool {
        self.protocols.iter().any(|p| protocols.contains(p))
    }

    /// Checks `archive`, that of this machine, against it.
    pub fn holds(&self, archive: &[u8]) -> HostrixResult<()> {
        if sha256(archive).eq_ignore_ascii_case(&self.here()?.archive_sha256) {
            Ok(())
        } else {
            Err(HostrixError::invalid(format!(
                "{ARCHIVE}.tar.gz does not match its {MANIFEST}: not installed"
            )))
        }
    }
}

/// The program `name` of `archive`, whatever its architecture.
pub fn program(archive: &[u8], name: &str) -> HostrixResult<Vec<u8>> {
    let wrong =
        |e: std::io::Error| HostrixError::invalid(format!("the archive cannot be unpacked: {e}"));
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let wanted = ARCHIVES.map(|(_, folder)| Path::new(folder).join(name));
    for entry in tar.entries().map_err(wrong)? {
        let entry = entry.map_err(wrong)?;
        if wanted.iter().any(|w| entry.path().is_ok_and(|p| p == *w)) {
            let mut bytes = Vec::new();
            entry
                .take(MAX_PROGRAM)
                .read_to_end(&mut bytes)
                .map_err(wrong)?;
            return Ok(bytes);
        }
    }
    Err(HostrixError::invalid(format!(
        "the archive holds no {name}"
    )))
}

/// A `RELEASE` as it was published, and its signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signed {
    /// The text of `RELEASE`, as signed.
    pub manifest: String,
    /// Its signature, in hexadecimal; empty when there is none.
    pub signature: String,
}

impl Signed {
    /// What it says, whoever signed it.
    pub fn read(&self) -> HostrixResult<Release> {
        let release: Release = serde_json::from_str(&self.manifest)
            .map_err(|e| HostrixError::invalid(format!("{MANIFEST} does not read: {e}")))?;
        if !is_version(&release.version) {
            return Err(HostrixError::invalid(format!(
                "`{}` is not a version",
                release.version
            )));
        }
        Ok(release)
    }

    /// What it says, signed by one of `keys`.
    pub fn verify(&self, keys: &Keys) -> HostrixResult<Release> {
        let refused = |why: &str| HostrixError::Unauthenticated(format!("{MANIFEST}: {why}"));
        if keys.0.is_empty() {
            return Err(refused("no key to check its signature with"));
        }
        if self.signature.trim().is_empty() {
            return Err(refused("it is not signed"));
        }
        let signature =
            unhex(&self.signature).ok_or_else(|| refused("its signature is not hexadecimal"))?;
        if keys
            .signer(CONTEXT, self.manifest.as_bytes(), &signature)
            .is_none()
        {
            return Err(refused("its signature is of no key known here"));
        }
        self.read()
    }
}

/// The public keys a release may be signed with: more than one while the
/// key changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keys(Vec<[u8; 32]>);

impl Keys {
    /// Those written in `texts`, 64 hexadecimal digits each.
    pub fn parse<S: AsRef<str>>(texts: &[S]) -> HostrixResult<Self> {
        texts
            .iter()
            .map(|text| {
                unhex(text.as_ref())
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or_else(|| {
                        HostrixError::Config(format!(
                            "`{}` is not the public key of a release (64 hexadecimal digits)",
                            text.as_ref()
                        ))
                    })
            })
            .collect::<HostrixResult<_>>()
            .map(Keys)
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Which of them signed `message`, as it is written; `None`: none did.
    /// `context` says what is signed ([`ReleaseKey::sign_for`]).
    pub fn signer(&self, context: &[u8], message: &[u8], signature: &[u8]) -> Option<String> {
        let message = [context, message].concat();
        self.0
            .iter()
            .find(|key| {
                UnparsedPublicKey::new(&ED25519, key)
                    .verify(&message, signature)
                    .is_ok()
            })
            .map(|key| hex(key))
    }

    /// As they are written.
    pub fn texts(&self) -> Vec<String> {
        self.0.iter().map(|key| hex(key)).collect()
    }
}

/// The key who publishes signs with. Kept away from the servers, which
/// only know the public one.
pub struct ReleaseKey(Ed25519KeyPair);

impl std::fmt::Debug for ReleaseKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ReleaseKey({})", self.public())
    }
}

impl ReleaseKey {
    /// A new one, and what to keep of it (64 hexadecimal digits, secret).
    pub fn generate() -> HostrixResult<(Self, String)> {
        let mut seed = [0u8; 32];
        aws_lc_rs::rand::fill(&mut seed)
            .map_err(|_| HostrixError::other("no randomness for a key"))?;
        let secret = hex(&seed);
        Ok((Self::parse(&secret)?, secret))
    }

    /// That kept as `secret`.
    pub fn parse(secret: &str) -> HostrixResult<Self> {
        unhex(secret)
            .and_then(|seed| Ed25519KeyPair::from_seed_unchecked(&seed).ok())
            .map(ReleaseKey)
            .ok_or_else(|| {
                // Never what was given: it may be the key, badly copied.
                HostrixError::Config("the key of the releases is not 64 hexadecimal digits".into())
            })
    }

    /// Its public key, for `[updates] public_keys`.
    pub fn public(&self) -> String {
        hex(self.0.public_key().as_ref())
    }

    /// Signs `manifest`.
    pub fn sign(&self, manifest: &str) -> Signed {
        Signed {
            manifest: manifest.to_owned(),
            signature: hex(&self.sign_for(CONTEXT, manifest.as_bytes())),
        }
    }

    /// Signs `message`, being a `context`: what is signed as one thing is
    /// never taken for another. 64 bytes.
    pub fn sign_for(&self, context: &[u8], message: &[u8]) -> Vec<u8> {
        self.0.sign(&[context, message].concat()).as_ref().to_vec()
    }
}

/// Where the releases are.
#[async_trait]
pub trait Releases: Send + Sync + std::fmt::Debug {
    /// The file `name` of the latest release.
    async fn fetch(&self, name: &str) -> HostrixResult<Vec<u8>>;

    /// The same, refused over `max` bytes.
    async fn fetch_at_most(&self, name: &str, max: u64) -> HostrixResult<Vec<u8>> {
        let bytes = self.fetch(name).await?;
        within(name, bytes.len() as u64, max)?;
        Ok(bytes)
    }
}

fn within(name: &str, bytes: u64, max: u64) -> HostrixResult<()> {
    if bytes > max {
        return Err(HostrixError::invalid(format!("{name}: over {max} bytes")));
    }
    Ok(())
}

/// Releases on the web (`https://…/releases/latest/download`).
#[derive(Debug)]
pub struct HttpReleases {
    base: String,
    client: reqwest::Client,
}

impl HttpReleases {
    /// The releases at `base`.
    pub fn new(base: &str) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("hostrix/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(600))
            .build()
            .map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(HttpReleases {
            base: base.trim_end_matches('/').to_owned(),
            client,
        })
    }
}

#[async_trait]
impl Releases for HttpReleases {
    async fn fetch(&self, name: &str) -> HostrixResult<Vec<u8>> {
        let url = format!("{}/{name}", self.base);
        let failed = |e: reqwest::Error| HostrixError::Unavailable(format!("{url}: {e}"));
        let response = self
            .client
            .get(&url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(failed)?;
        Ok(response.bytes().await.map_err(failed)?.to_vec())
    }

    async fn fetch_at_most(&self, name: &str, max: u64) -> HostrixResult<Vec<u8>> {
        let url = format!("{}/{name}", self.base);
        let failed = |e: reqwest::Error| HostrixError::Unavailable(format!("{url}: {e}"));
        let answer = self.client.get(&url).send().await;
        let answer = answer.and_then(reqwest::Response::error_for_status);
        let mut answer = answer.map_err(failed)?;
        let mut bytes = Vec::new();
        // Stopped as it comes: what it says it weighs may be wrong.
        while let Some(more) = answer.chunk().await.map_err(failed)? {
            bytes.extend_from_slice(&more);
            within(name, bytes.len() as u64, max)?;
        }
        Ok(bytes)
    }
}

/// Releases in a folder (`file:///srv/hostrix-releases`, or a path): a
/// server without the web, the tests.
#[derive(Debug)]
pub struct DirReleases(pub PathBuf);

#[async_trait]
impl Releases for DirReleases {
    async fn fetch(&self, name: &str) -> HostrixResult<Vec<u8>> {
        let file = self.0.join(name);
        tokio::fs::read(&file)
            .await
            .map_err(|e| HostrixError::Unavailable(format!("{}: {e}", file.display())))
    }

    async fn fetch_at_most(&self, name: &str, max: u64) -> HostrixResult<Vec<u8>> {
        let file = self.0.join(name);
        if let Ok(there) = tokio::fs::metadata(&file).await {
            within(name, there.len(), max)?;
        }
        self.fetch(name).await
    }
}

/// The releases at `url`: on the web, or in a folder.
pub fn releases(url: &str) -> HostrixResult<Arc<dyn Releases>> {
    if url.starts_with("https://") || url.starts_with("http://") {
        Ok(Arc::new(HttpReleases::new(url)?))
    } else {
        let dir = url.strip_prefix("file://").unwrap_or(url);
        Ok(Arc::new(DirReleases(PathBuf::from(dir))))
    }
}

/// The `RELEASE` of `releases`, its signature by one of `keys` checked
/// unless `unsigned` is allowed.
pub async fn latest(
    releases: &dyn Releases,
    keys: &Keys,
    unsigned: bool,
) -> HostrixResult<(Release, Signed)> {
    let text = |bytes: Vec<u8>, name: &str| {
        String::from_utf8(bytes).map_err(|_| HostrixError::invalid(format!("{name} does not read")))
    };
    let manifest = text(releases.fetch(MANIFEST).await?, MANIFEST)?;
    let signature = match releases.fetch(SIGNATURE).await {
        Ok(bytes) => text(bytes, SIGNATURE)?,
        Err(_) if unsigned => String::new(),
        Err(error) => return Err(error),
    };
    let signed = Signed {
        manifest,
        signature,
    };
    let release = if unsigned {
        signed.read()?
    } else {
        signed.verify(keys)?
    };
    Ok((release, signed))
}

/// The archive of `release`, checked against it.
pub async fn archive(releases: &dyn Releases, release: &Release) -> HostrixResult<Vec<u8>> {
    let archive = releases.fetch(&format!("{ARCHIVE}.tar.gz")).await?;
    release.holds(&archive)?;
    Ok(archive)
}

/// Runs `program`, just written, with `args`. Another thread forking while
/// it was being written may still hold it open for a moment (`ETXTBSY`):
/// tried again, a little later, a few times.
pub async fn run_fresh(
    program: &Path,
    args: &[&std::ffi::OsStr],
) -> std::io::Result<std::process::Output> {
    let mut attempt = 0u64;
    loop {
        match tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .await
        {
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 =>
            {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(25 * attempt)).await;
            }
            other => return other,
        }
    }
}

/// Checks that `program` runs here and says it is `version`.
pub async fn tried(program: &Path, name: &str, version: &str) -> HostrixResult<()> {
    let output = run_fresh(program, &["--version".as_ref()])
        .await
        .map_err(|e| HostrixError::other(format!("the new {name} cannot run: {e}")))?;
    let said = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && said.split_whitespace().any(|word| word == version) {
        return Ok(());
    }
    Err(HostrixError::other(format!(
        "the new {name} is not version {version}: {}",
        said.trim()
    )))
}

#[cfg(test)]
mod tests;
