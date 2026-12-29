//! The provider people sign in with, chosen from the dashboard instead of
//! `[oidc]`: in a file of `secrets/`, for it holds its secret.

use std::path::Path;

use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};

use crate::OidcSettings;
use crate::chosen::keep_private;

/// Where it is, in the data of hostrixd.
pub const CHOSEN_PROVIDER: &str = "secrets/sign-in.toml";

/// The same, as it is written: its secret too.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    issuer: String,
    name: String,
    client_id: String,
    client_secret: Option<String>,
    trust_unverified_email: bool,
}

impl OidcSettings {
    /// The one chosen on the server whose data is in `data`.
    pub fn chosen(data: &Path) -> HostrixResult<Option<Self>> {
        let file = data.join(CHOSEN_PROVIDER);
        let text = match std::fs::read_to_string(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            read => read?,
        };
        // Without its content.
        let one: Written = toml::from_str(&text)
            .map_err(|e| HostrixError::Config(format!("{}: {}", file.display(), e.message())))?;
        Ok(Some(Self {
            issuer: Some(one.issuer),
            name: one.name,
            client_id: one.client_id,
            client_secret: one.client_secret.map(Secret::new),
            trust_unverified_email: one.trust_unverified_email,
        }))
    }

    /// Keeps `one` there, in place of the one before; `None`: no longer any.
    pub fn choose(data: &Path, one: Option<&Self>) -> HostrixResult<()> {
        let file = data.join(CHOSEN_PROVIDER);
        let Some(one) = one else {
            return match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        };
        let written = Written {
            issuer: one.issuer.clone().unwrap_or_default(),
            name: one.name.clone(),
            client_id: one.client_id.clone(),
            client_secret: one.client_secret.as_ref().map(|s| s.expose().clone()),
            trust_unverified_email: one.trust_unverified_email,
        };
        let text = toml::to_string(&written).map_err(|e| HostrixError::other(e.to_string()))?;
        keep_private(&file, &text)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_provider_chosen_is_kept_for_hostrixd_alone_until_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("secrets")).unwrap();
        assert_eq!(OidcSettings::chosen(dir.path()).unwrap(), None);
        let one = OidcSettings {
            issuer: Some("https://accounts.google.com".into()),
            name: "Google".into(),
            client_id: "hostrix".into(),
            client_secret: Some(Secret::new("s3cr3t".into())),
            trust_unverified_email: false,
        };
        OidcSettings::choose(dir.path(), Some(&one)).unwrap();
        assert_eq!(OidcSettings::chosen(dir.path()).unwrap(), Some(one));
        let file = std::fs::metadata(dir.path().join(CHOSEN_PROVIDER)).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&file.permissions());
        assert_eq!(mode & 0o777, 0o600);
        for _ in 0..2 {
            OidcSettings::choose(dir.path(), None).unwrap();
            assert_eq!(OidcSettings::chosen(dir.path()).unwrap(), None);
        }
    }
}
