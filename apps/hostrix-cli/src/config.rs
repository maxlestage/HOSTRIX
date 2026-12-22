//! The servers `hostrix` knows, kept in one file of the user:
//! `$XDG_CONFIG_HOME/hostrix/config.toml`, or `~/.config/hostrix/config.toml`.
//!
//! The file holds a token per server: it is written readable by its owner
//! alone, in a folder of its owner alone.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A server signed in to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    /// Its address.
    pub url: String,
    /// The token to call it with.
    pub token: String,
    /// The identifier of that token, when `hostrix login` made it: signing
    /// out revokes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    /// Whether it is reached without TLS, on purpose.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub insecure: bool,
}

/// What the file holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The server the commands go to, when none is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The servers, by the name given to each.
    #[serde(default)]
    pub servers: BTreeMap<String, Server>,
}

/// Where the file is: `asked`, or the one of the user. `None`: this user
/// has no home to keep it in.
pub fn path(asked: Option<&Path>) -> Option<PathBuf> {
    if let Some(asked) = asked {
        return Some(asked.to_owned());
    }
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            PathBuf::from(std::env::var_os("HOME").filter(|home| !home.is_empty())?).join(".config")
        }
    };
    Some(base.join("hostrix").join("config.toml"))
}

/// Reads the file; one that does not exist yet holds nothing.
pub fn load(path: &Path) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Writes the file, whole or not at all, for its owner alone.
pub fn save(path: &Path, config: &Config) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let said = |e: std::io::Error| format!("{}: {e}", path.display());
    let text = toml::to_string_pretty(config).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(said)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let beside = path.with_file_name(name);
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&beside)?;
        // One left by an earlier run may have been opened wider.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&beside, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written.map_err(said)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn the_servers_are_kept_for_their_owner_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hostrix").join("config.toml");
        assert_eq!(load(&file).unwrap(), Config::default(), "none yet");
        let mut config = Config::default();
        config.servers.insert(
            "prod".into(),
            Server {
                url: "https://hostrix.example.com/".into(),
                token: "tok_abc".into(),
                token_id: Some("tok_1".into()),
                insecure: false,
            },
        );
        config.servers.insert(
            "lab".into(),
            Server {
                url: "http://10.0.0.5:7070/".into(),
                token: "tok_def".into(),
                token_id: None,
                insecure: true,
            },
        );
        config.current = Some("prod".into());
        save(&file, &config).unwrap();
        assert_eq!(load(&file).unwrap(), config);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        // Written again over one that was opened wider: closed again.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        config.current = Some("lab".into());
        save(&file, &config).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(load(&file).unwrap().current.as_deref(), Some("lab"));
        assert_eq!(
            std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1,
            "nothing is left beside it"
        );
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("[servers.prod]") && !text.contains("insecure = false"),
            "{text}"
        );

        // A file that is not one is said, with where it is.
        std::fs::write(&file, "servers = 3").unwrap();
        assert!(load(&file).unwrap_err().contains("config.toml"));
        std::fs::write(
            &file,
            "[servers.prod]\nurl = \"x\"\ntoken = \"y\"\nextra = 1",
        )
        .unwrap();
        assert!(load(&file).unwrap_err().contains("extra"));
        // Asked for by name, or the one of the user.
        assert_eq!(path(Some(&file)).unwrap(), file);
    }
}
