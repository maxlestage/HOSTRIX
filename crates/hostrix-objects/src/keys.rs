//! The keys programs use. The secret of one is made from its identifier and
//! a key only the server has: it is shown once, and kept nowhere.

use base64::Engine as _;
use hmac::{Hmac, KeyInit as _, Mac as _};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::models::ObjectKey;
use sha2::Sha256;

use crate::{Bucket, Objects, blob};

/// What encrypts the secrets of the keys, in the vault.
const SEED: &str = "object-keys";
/// The most keys of an organisation.
const MAX_KEYS: usize = 100;

/// A key to make.
#[derive(Debug, Clone)]
pub struct NewKey {
    /// The organisation whose buckets it reaches.
    pub organization: OrganizationId,
    /// What it is for.
    pub name: String,
    /// The one bucket it reaches; none: all of them.
    pub bucket: Option<String>,
    /// Whether it may write and delete.
    pub write: bool,
}

/// An address that is a permission by itself, for a while.
#[derive(Debug, Clone)]
pub struct Signed {
    /// What is after the address of the server: `/bucket/key?X-Amz-…`.
    pub path: String,
    /// For how many seconds.
    pub seconds: u64,
}

pub(crate) fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    // HMAC takes keys of any length.
    let Ok(mut mac) = <Hmac<Sha256>>::new_from_slice(key) else {
        unreachable!()
    };
    mac.update(data);
    mac.finalize().into_bytes().into()
}

impl Objects {
    /// Makes a key: it, and its secret.
    pub async fn add_key(
        &self,
        by: Option<UserId>,
        new: NewKey,
    ) -> HostrixResult<(ObjectKey, Secret<String>)> {
        let name = new.name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err(HostrixError::invalid(
                "a key says what it is for, in 80 characters at most",
            ));
        }
        if let Some(bucket) = &new.bucket
            && self.bucket(bucket).await?.organization != new.organization
        {
            return Err(HostrixError::not_found("bucket", bucket));
        }
        if self.keys(new.organization).await?.len() >= MAX_KEYS {
            return Err(HostrixError::LimitExceeded(format!(
                "an organisation has {MAX_KEYS} keys at most: revoke one"
            )));
        }
        const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let random: [u8; 17] = blob::random()?;
        let id = random.iter().fold(String::from("HXK"), |id, byte| {
            id + char::from(LETTERS[usize::from(byte % 32)]).encode_utf8(&mut [0; 4])
        });
        let key = ObjectKey {
            id,
            organization: new.organization,
            name: name.to_owned(),
            bucket: new.bucket,
            write: new.write,
            created_by: by,
            created_at: self.0.stores.now(),
        };
        let key = self.0.stores.objects().add_key(key).await?;
        let secret = self.secret_of(&key.id).await?;
        Ok((key, secret))
    }

    /// The keys of an organisation.
    pub async fn keys(&self, of: OrganizationId) -> HostrixResult<Vec<ObjectKey>> {
        self.0.stores.objects().keys(of).await
    }

    /// Revokes a key: nothing it signed is taken any more.
    pub async fn revoke_key(&self, of: OrganizationId, id: &str) -> HostrixResult<()> {
        self.0.stores.objects().revoke_key(of, id).await
    }

    /// The key of this identifier, and its secret.
    pub(crate) async fn known(
        &self,
        id: &str,
    ) -> HostrixResult<Option<(ObjectKey, Secret<String>)>> {
        match self.0.stores.objects().key(id).await? {
            Some(key) => Ok(Some((key, self.secret_of(id).await?))),
            None => Ok(None),
        }
    }

    /// The secret of an identifier, whether or not it is that of a key.
    pub(crate) async fn secret_of(&self, id: &str) -> HostrixResult<Secret<String>> {
        let seed = self.0.vault.data_key(SEED).await?;
        let secret = hmac(seed.expose(), id.as_bytes());
        let text = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret);
        Ok(Secret::new(text))
    }

    /// An address that does `method` on one object for `seconds`, whoever
    /// has it: signed by the server itself, for this bucket alone.
    pub async fn sign(
        &self,
        bucket: &Bucket,
        method: &str,
        key: &str,
        host: &str,
        seconds: u64,
    ) -> HostrixResult<Signed> {
        crate::check_key(key)?;
        let id = format!("{SERVER}{}", bucket.resource.id);
        let secret = self.secret_of(&id).await?;
        let path = format!("/{}/{key}", bucket.name());
        let now = self.0.stores.now();
        let query = crate::s3::sign::presign(method, &path, host, seconds, now, &id, &secret);
        Ok(Signed {
            path: format!("{}?{query}", crate::s3::sign::encode(&path, true)),
            seconds,
        })
    }
}

/// How the identifiers the server signs with begin: `HOSTRIX` and the
/// bucket. No key of a program does.
pub(crate) const SERVER: &str = "HOSTRIX-";
