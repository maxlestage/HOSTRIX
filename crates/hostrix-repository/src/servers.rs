//! The tokens this HOSTRIX reads private repositories with, on the servers
//! that are not GitHub: one for each.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::repository::host;
use hostrix_core::secret::Secret;
use hostrix_github::GitHubApp;

use crate::Credentials;

/// The file they are kept in, among the keys of the server.
pub const TOKENS_FILE: &str = "repository-tokens.json";
/// The longest token kept.
const LONGEST: usize = 1024;

/// What reads the private repositories: the GitHub App on GitHub, and a token
/// on each other server.
pub struct Readers {
    github: GitHubApp,
    file: PathBuf,
    tokens: Mutex<BTreeMap<String, String>>,
}

impl std::fmt::Debug for Readers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Readers")
            .field("servers", &self.servers())
            .finish_non_exhaustive()
    }
}

fn write_private(path: &Path, text: &str) -> HostrixResult<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("partial");
    match std::fs::remove_file(&partial) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(partial, path)?;
    Ok(())
}

impl Readers {
    /// Those kept in `dir` (the keys of the server), beside `github`.
    pub fn open(github: GitHubApp, dir: &Path) -> HostrixResult<Self> {
        let file = dir.join(TOKENS_FILE);
        let tokens = match std::fs::read_to_string(&file) {
            // Not the error: it could repeat what the file holds.
            Ok(text) => serde_json::from_str(&text).map_err(|_| {
                HostrixError::Config(format!(
                    "{} does not hold the tokens of the repositories: delete it, then give them again",
                    file.display()
                ))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            github,
            file,
            tokens: Mutex::new(tokens),
        })
    }

    fn tokens(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.tokens.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The servers one is kept for.
    pub fn servers(&self) -> Vec<String> {
        self.tokens().keys().cloned().collect()
    }

    /// Checks that `token` may be one.
    pub fn check(token: &Secret<String>) -> HostrixResult<()> {
        let text = token.expose();
        let good =
            !text.is_empty() && text.len() <= LONGEST && text.bytes().all(|b| b.is_ascii_graphic());
        if good {
            return Ok(());
        }
        Err(HostrixError::invalid(
            "a token is one word, without spaces: copy it again from its server",
        ))
    }

    /// Keeps `token` for the repositories of `server`, in place of the one
    /// there was; `None` forgets it. Whether there was one.
    pub fn keep(&self, server: &str, token: Option<&Secret<String>>) -> HostrixResult<bool> {
        if let Some(token) = token {
            Self::check(token)?;
        }
        let mut tokens = self.tokens();
        let mut next = tokens.clone();
        let before = match token {
            Some(token) => next.insert(server.to_owned(), token.expose().clone()),
            None => next.remove(server),
        };
        let text = serde_json::to_string(&next)
            .map_err(|e| HostrixError::other(format!("writing the tokens: {e}")))?;
        write_private(&self.file, &text)?;
        *tokens = next;
        Ok(before.is_some())
    }
}

#[async_trait::async_trait]
impl Credentials for Readers {
    async fn token_for(&self, repository: &str) -> HostrixResult<Option<Secret<String>>> {
        match host(repository) {
            None => self.github.clone_token(repository).await,
            Some(server) => Ok(self.tokens().get(server).cloned().map(Secret::new)),
        }
    }
}

/// `token`, for whatever is asked: to try it before it is kept.
#[derive(Debug, Clone)]
pub struct Trying(pub Secret<String>);

#[async_trait::async_trait]
impl Credentials for Trying {
    async fn token_for(&self, _repository: &str) -> HostrixResult<Option<Secret<String>>> {
        Ok(Some(self.0.clone()))
    }
}
