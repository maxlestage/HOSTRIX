//! The accounts this HOSTRIX reads private images with: one for each registry
//! (`ghcr.io`, `registry.gitlab.com`, `docker.io`…).
//!
//! They serve the engine alone, to fetch what a Dockerfile starts from: no
//! command of a build sees them, and no image holds them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};

use crate::ContainerEngine;

/// The file they are kept in, among the keys of the server.
pub const LOGINS_FILE: &str = "registry-logins.json";
/// The registry of an image whose name says none.
pub const DOCKER_HUB: &str = "docker.io";
/// The longest name or password kept.
const LONGEST: usize = 4096;

/// An account of a registry.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    /// Who it is.
    pub user: String,
    /// Its password, or a token.
    password: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl Login {
    /// The account `user`, checked: words, without spaces.
    pub fn new(user: &str, password: &Secret<String>) -> HostrixResult<Self> {
        let (user, password) = (user.trim(), password.expose().trim());
        let word = |text: &str| {
            !text.is_empty() && text.len() <= LONGEST && text.bytes().all(|b| b.is_ascii_graphic())
        };
        if !word(user) || user.contains(':') || !word(password) {
            return Err(HostrixError::invalid(
                "an account is a name and a token of the registry, one word each: copy them again",
            ));
        }
        Ok(Self {
            user: user.to_owned(),
            password: password.to_owned(),
        })
    }

    pub(crate) fn credentials(&self, registry: &str) -> bollard::auth::DockerCredentials {
        bollard::auth::DockerCredentials {
            username: Some(self.user.clone()),
            password: Some(self.password.clone()),
            serveraddress: Some(address(registry).to_owned()),
            ..Default::default()
        }
    }
}

/// How the engine calls `registry` in what it is given.
fn address(registry: &str) -> &str {
    match registry {
        DOCKER_HUB => "https://index.docker.io/v1/",
        other => other,
    }
}

/// The registry `image` comes from: `ghcr.io` for `ghcr.io/acme/shop:1`.
pub fn registry_of(image: &str) -> &str {
    match image.split_once('/') {
        Some(("index.docker.io" | "registry-1.docker.io", _)) => DOCKER_HUB,
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => first,
        _ => DOCKER_HUB,
    }
}

/// Whether `image` is written as an image is: `ghost:5`,
/// `ghcr.io/acme/shop@sha256:…`.
pub fn is_image(image: &str) -> bool {
    let (name, digest) = image.split_once('@').unwrap_or((image, "sha256:0"));
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"./:_-".contains(&b);
    let first = name.bytes().next();
    (1..=300).contains(&image.len())
        && first.is_some_and(|b| b.is_ascii_alphanumeric())
        && name.bytes().all(plain)
        && !name.contains("//")
        && !name.ends_with(['/', ':'])
        && digest.strip_prefix("sha256:").is_some_and(|hex| {
            !hex.is_empty() && hex.len() <= 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// The accounts a build is given, by registry.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Logins(BTreeMap<String, Login>);

impl std::fmt::Debug for Logins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

impl Logins {
    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// As the API of the engine reads them; `None` without any.
    pub(crate) fn credentials(
        &self,
    ) -> Option<std::collections::HashMap<String, bollard::auth::DockerCredentials>> {
        let all = self.0.iter();
        let of = all.map(|(name, login)| (address(name).to_owned(), login.credentials(name)));
        (!self.0.is_empty()).then(|| of.collect())
    }

    /// As the client of the engine reads them: its `config.json`.
    pub(crate) fn config(&self) -> String {
        use base64::Engine as _;
        let auth = |login: &Login| {
            base64::engine::general_purpose::STANDARD
                .encode(format!("{}:{}", login.user, login.password))
        };
        let all = self.0.iter();
        let auths: BTreeMap<&str, serde_json::Value> = all
            .map(|(name, login)| (address(name), serde_json::json!({ "auth": auth(login) })))
            .collect();
        serde_json::json!({ "auths": auths }).to_string()
    }
}

/// Those kept on this server.
#[derive(Debug)]
pub struct Registries {
    file: PathBuf,
    logins: Mutex<Logins>,
}

impl Registries {
    /// Those kept in `dir`, the keys of the server.
    pub fn open(dir: &Path) -> HostrixResult<Self> {
        let file = dir.join(LOGINS_FILE);
        let logins = match std::fs::read_to_string(&file) {
            // Not the error: it could repeat what the file holds.
            Ok(text) => serde_json::from_str(&text).map_err(|_| {
                HostrixError::Config(format!(
                    "{} does not hold the accounts of the registries: delete it, then give them \
                     again",
                    file.display()
                ))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            file,
            logins: Mutex::new(Logins(logins)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Logins> {
        self.logins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// All of them, for a build.
    pub fn logins(&self) -> Logins {
        self.lock().clone()
    }

    /// The one that reads `image`, when one is kept for its registry.
    pub fn of(&self, image: &str) -> Option<Login> {
        self.lock().0.get(registry_of(image)).cloned()
    }

    /// The registries one is kept for, with who it is.
    pub fn known(&self) -> Vec<(String, String)> {
        let of = |(name, login): (&String, &Login)| (name.clone(), login.user.clone());
        self.lock().0.iter().map(of).collect()
    }

    /// Keeps `login` for `registry`, in place of the one there was; `None`
    /// forgets it. Whether there was one.
    pub fn keep(&self, registry: &str, login: Option<Login>) -> HostrixResult<bool> {
        let mut logins = self.lock();
        let mut next = logins.0.clone();
        let before = match login {
            Some(login) => next.insert(registry.to_owned(), login),
            None => next.remove(registry),
        };
        let text = serde_json::to_string(&next)
            .map_err(|e| HostrixError::other(format!("writing the accounts: {e}")))?;
        write_private(&self.file, &text)?;
        logins.0 = next;
        Ok(before.is_some())
    }
}

fn write_private(path: &Path, text: &str) -> HostrixResult<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("partial");
    match std::fs::remove_file(&partial) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(partial, path)?;
    Ok(())
}

/// What keeps an account, once the engine read an image with it.
#[derive(Clone)]
pub struct Accounts {
    /// Those kept.
    pub kept: Arc<Registries>,
    /// What fetches the images.
    pub engine: Arc<dyn ContainerEngine>,
}

impl std::fmt::Debug for Accounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.kept.fmt(f)
    }
}

impl Accounts {
    /// Whether the registry of `image` has it, for the account kept there when
    /// it is `given`, otherwise for anybody.
    pub async fn look(&self, image: &str, given: bool) -> HostrixResult<()> {
        if !is_image(image) {
            return Err(HostrixError::invalid(format!(
                "{image:?} is not the name of an image, like ghost:5 or ghcr.io/acme/shop:1"
            )));
        }
        let login = given.then(|| self.kept.of(image)).flatten();
        let looked = self.engine.look(image, login.as_ref()).await;
        looked.map(drop).map_err(|error| {
            let private = match (given, login) {
                (_, Some(login)) => format!("{} does not read it", login.user),
                (true, None) => format!(
                    "if it is private, give an account of {} first, on the page GitHub",
                    registry_of(image)
                ),
                (false, None) => "if it is private, who administers this HOSTRIX chooses it".into(),
            };
            HostrixError::invalid(format!("{error}; {private}"))
        })
    }

    /// Keeps `login` for the registry of `image`, that it reads: the
    /// registry, and whether there was one for it.
    pub async fn keep(&self, image: &str, login: Login) -> HostrixResult<(String, bool)> {
        if !is_image(image) {
            return Err(HostrixError::invalid(
                "the name of an image, as in a Dockerfile: ghcr.io/acme/base:1",
            ));
        }
        let registry = registry_of(image).to_owned();
        let looked = self.engine.look(image, Some(&login)).await;
        looked.map_err(|error| {
            HostrixError::invalid(format!(
                "{} does not read it: {error}. Is its name whole, with its tag? Has the \
                 token expired, or not the right to read the images?",
                login.user
            ))
        })?;
        let replaced = self.kept.keep(&registry, Some(login))?;
        Ok((registry, replaced))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_of_an_image() {
        for (image, registry) in [
            ("node:lts", DOCKER_HUB),
            ("acme/shop", DOCKER_HUB),
            ("docker.io/library/node", DOCKER_HUB),
            ("index.docker.io/acme/shop", DOCKER_HUB),
            ("ghcr.io/acme/shop:1", "ghcr.io"),
            (
                "registry.gitlab.com/acme/web/shop@sha256:ab",
                "registry.gitlab.com",
            ),
            ("localhost:5000/shop", "localhost:5000"),
            ("localhost/shop", "localhost"),
        ] {
            assert_eq!(registry_of(image), registry, "{image}");
        }
    }

    #[test]
    fn what_names_an_image() {
        for image in [
            "ghost:5",
            "ghcr.io/acme/shop",
            "localhost:5000/a/b:1.2-x",
            "node@sha256:0af1",
        ] {
            assert!(is_image(image), "{image}");
        }
        for wrong in [
            "",
            "a b",
            "--rm",
            "a//b",
            "ghost:",
            "node@latest",
            "node@sha256:",
            "a\nRUN x",
            "https://ghcr.io/a",
            "$X",
        ] {
            assert!(!is_image(wrong), "{wrong}");
        }
    }

    #[test]
    fn an_account_is_kept_for_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let password = Secret::new(" token-of-the-trial\n".to_owned());
        for (user, password) in [("", &password), ("a:b", &password), ("a b", &password)] {
            assert!(Login::new(user, password).is_err(), "{user}");
        }
        assert!(Login::new("ada", &Secret::new(String::new())).is_err());
        let login = Login::new("ada", &password).unwrap();
        let kept = Registries::open(dir.path()).unwrap();
        assert!(kept.logins().is_empty() && kept.logins().credentials().is_none());
        assert!(!kept.keep("ghcr.io", Some(login.clone())).unwrap());
        assert!(kept.keep("ghcr.io", Some(login.clone())).unwrap());
        assert!(!kept.keep(DOCKER_HUB, Some(login)).unwrap());
        let file = dir.path().join(LOGINS_FILE);
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let kept = Registries::open(dir.path()).unwrap();
        assert_eq!(
            kept.known(),
            [(DOCKER_HUB, "ada"), ("ghcr.io", "ada")].map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
        let logins = kept.logins();
        assert!(!format!("{kept:?} {logins:?}").contains("token-of"));
        let config: serde_json::Value = serde_json::from_str(&logins.config()).unwrap();
        let auth = "YWRhOnRva2VuLW9mLXRoZS10cmlhbA==";
        assert_eq!(config["auths"]["ghcr.io"]["auth"], auth);
        assert_eq!(config["auths"]["https://index.docker.io/v1/"]["auth"], auth);
        let sent = logins.credentials().unwrap();
        assert_eq!(
            sent["ghcr.io"].password.as_deref(),
            Some("token-of-the-trial")
        );
        assert!(kept.keep("ghcr.io", None).unwrap());
        assert!(!kept.keep("ghcr.io", None).unwrap());

        std::fs::write(&file, "{\"ghcr.io\": \"hidden-one\"}").unwrap();
        let error = Registries::open(dir.path()).unwrap_err().to_string();
        assert!(
            error.contains("delete it") && !error.contains("hidden-one"),
            "{error}"
        );
    }
}
