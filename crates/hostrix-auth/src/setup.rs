//! The first account, made in a browser with a link that works once.
//!
//! Whoever is on the server asks for the link (`hostrixd --setup-link`): it
//! holds a token, of which only the hash is kept, in a file that `hostrixd`
//! reads when someone comes with it. It works while there is no account, for
//! a day; asked again, the one before works no more.

use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::User;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::{Auth, looks_like, new_token, token_hash};

/// What the token of a link starts with.
pub const SETUP_PREFIX: &str = "hxf_";

/// For how many hours a link works.
pub const SETUP_HOURS: i64 = 24;

/// What is kept of a link.
#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    hash: String,
    expires_at: DateTime<Utc>,
}

/// The link that makes the first account.
#[derive(Debug)]
pub struct FirstAccount {
    /// Where its hash is.
    kept: PathBuf,
    /// One at a time: two people with the link make one account.
    making: Mutex<()>,
}

fn no_such_link() -> HostrixError {
    HostrixError::not_found(
        "link",
        "for the first account (used, replaced or expired?): `hostrixd --setup-link` makes one",
    )
}

impl FirstAccount {
    /// The link whose hash is kept at `kept`.
    pub fn new(kept: PathBuf) -> Self {
        Self {
            kept,
            making: Mutex::default(),
        }
    }

    /// Makes a link; the one before works no more. Returns its token, which
    /// is not kept.
    pub fn make(&self, now: DateTime<Utc>) -> HostrixResult<String> {
        let token = new_token(SETUP_PREFIX)?;
        let kept = Kept {
            hash: token_hash(&token),
            expires_at: now + chrono::Duration::hours(SETUP_HOURS),
        };
        let folder = self.kept.parent().unwrap_or(&self.kept);
        std::fs::create_dir_all(folder)?;
        // Whole or not at all, and read by nobody else.
        let writing = self.kept.with_extension("new");
        let _ = std::fs::remove_file(&writing);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&writing)?;
        let kept = serde_json::to_vec(&kept)
            .map_err(|e| HostrixError::other(format!("writing a link: {e}")))?;
        file.write_all(&kept)?;
        file.sync_all()?;
        // Asked as root, it is read by the user of hostrixd all the same.
        let owner = std::fs::metadata(folder)?;
        if owner.uid() != file.metadata()?.uid() {
            std::os::unix::fs::chown(&writing, Some(owner.uid()), Some(owner.gid()))?;
        }
        std::fs::rename(&writing, &self.kept)?;
        Ok(token)
    }

    /// Until when the link of `token` works.
    fn until(&self, token: &str, now: DateTime<Utc>) -> HostrixResult<DateTime<Utc>> {
        let token = token.trim();
        let kept = std::fs::read(&self.kept).map_err(|_| no_such_link())?;
        let kept: Kept = serde_json::from_slice(&kept).map_err(|_| no_such_link())?;
        if !looks_like(token, SETUP_PREFIX)
            || token_hash(token) != kept.hash
            || kept.expires_at <= now
        {
            return Err(no_such_link());
        }
        Ok(kept.expires_at)
    }

    fn forget(&self) {
        if let Err(error) = std::fs::remove_file(&self.kept)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            // It works no more all the same: there is an account.
            tracing::warn!(%error, "the link of the first account was not removed");
        }
    }
}

impl Auth {
    /// Until when the link of `token` makes the first account.
    pub async fn first_account(
        &self,
        link: &FirstAccount,
        token: &str,
    ) -> HostrixResult<DateTime<Utc>> {
        let until = link.until(token, self.now())?;
        if !self.stores.users().list().await?.is_empty() {
            link.forget();
            return Err(no_such_link());
        }
        Ok(until)
    }

    /// Whoever holds `token` makes the first account, the owner. A password
    /// that does not do leaves the link as it was.
    pub async fn make_first_account(
        &self,
        link: &FirstAccount,
        token: &str,
        email: &str,
        name: &str,
        password: &str,
    ) -> HostrixResult<User> {
        let _one = link.making.lock().await;
        self.first_account(link, token).await?;
        let user = self.bootstrap_owner(email, name, password).await?;
        link.forget();
        Ok(user)
    }
}
