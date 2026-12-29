//! The channels of the notifications added from the dashboard, beside those
//! of the configuration: in a file of `secrets/`, for they hold their keys.

use std::path::Path;

use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};

use crate::chosen::keep_private;
use crate::{ChannelSettings, SmtpSettings};

/// Where they are, in the data of hostrixd.
pub const ADDED_CHANNELS: &str = "secrets/alerts.toml";

/// A channel added from the dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedChannel {
    /// What a channel of the configuration says.
    pub channel: ChannelSettings,
    /// The SMTP server of its e-mails; that of the configuration without it.
    pub smtp: Option<SmtpSettings>,
}

/// The same, as they are written: their secrets too.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    #[serde(default)]
    channels: Vec<WrittenChannel>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenChannel {
    name: String,
    kind: String,
    #[serde(default)]
    to: Vec<String>,
    url: Option<String>,
    secret: Option<String>,
    smtp: Option<WrittenSmtp>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenSmtp {
    host: String,
    port: u16,
    security: String,
    username: Option<String>,
    password: Option<String>,
    from: String,
}

impl AddedChannel {
    /// Those of the server whose data is in `data`.
    pub fn read_all(data: &Path) -> HostrixResult<Vec<Self>> {
        let file = data.join(ADDED_CHANNELS);
        let text = match std::fs::read_to_string(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            read => read?,
        };
        // Without its content.
        let written: Written = toml::from_str(&text)
            .map_err(|e| HostrixError::Config(format!("{}: {}", file.display(), e.message())))?;
        let read = written.channels.into_iter().map(|one| Self {
            channel: ChannelSettings {
                name: one.name,
                kind: one.kind,
                to: one.to,
                url: one.url,
                secret: one.secret.map(Secret::new),
                plugin: None,
            },
            smtp: one.smtp.map(|smtp| SmtpSettings {
                host: smtp.host,
                port: smtp.port,
                security: smtp.security,
                username: smtp.username,
                password: smtp.password.map(Secret::new),
                from: smtp.from,
            }),
        });
        Ok(read.collect())
    }

    /// Keeps `all` there, in place of those before.
    pub fn keep_all(data: &Path, all: &[Self]) -> HostrixResult<()> {
        let open = |secret: &Option<Secret<String>>| secret.as_ref().map(|s| s.expose().clone());
        let channels = all.iter().map(|one| WrittenChannel {
            name: one.channel.name.clone(),
            kind: one.channel.kind.clone(),
            to: one.channel.to.clone(),
            url: one.channel.url.clone(),
            secret: open(&one.channel.secret),
            smtp: one.smtp.as_ref().map(|smtp| WrittenSmtp {
                host: smtp.host.clone(),
                port: smtp.port,
                security: smtp.security.clone(),
                username: smtp.username.clone(),
                password: open(&smtp.password),
                from: smtp.from.clone(),
            }),
        });
        let written = Written {
            channels: channels.collect(),
        };
        let text = toml::to_string(&written).map_err(|e| HostrixError::other(e.to_string()))?;
        keep_private(&data.join(ADDED_CHANNELS), &text)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_channels_added_are_kept_whole_for_hostrixd_alone() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("secrets")).unwrap();
        assert_eq!(AddedChannel::read_all(dir.path()).unwrap(), []);
        let one = |name: &str, smtp| AddedChannel {
            channel: ChannelSettings {
                name: name.into(),
                kind: "email".into(),
                to: vec!["me@example.com".into()],
                url: Some("https://hooks.example.com/t0k3n".into()),
                secret: Some(Secret::new("s3cr3t".into())),
                plugin: None,
            },
            smtp,
        };
        let smtp = SmtpSettings {
            host: "smtp.example.com".into(),
            port: 587,
            security: "starttls".into(),
            username: Some("me".into()),
            password: Some(Secret::new("pa55".into())),
            from: "me@example.com".into(),
        };
        let all = [one("a", Some(smtp)), one("b", None)];
        AddedChannel::keep_all(dir.path(), &all).unwrap();
        assert_eq!(AddedChannel::read_all(dir.path()).unwrap(), all);
        let file = std::fs::metadata(dir.path().join(ADDED_CHANNELS)).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&file.permissions());
        assert_eq!(mode & 0o777, 0o600);
        let shown = format!("{all:?}");
        assert!(!shown.contains("s3cr3t") && !shown.contains("pa55"));
    }
}
