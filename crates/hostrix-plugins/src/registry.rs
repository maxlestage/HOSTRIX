//! The adapters, by kind and by name: one place says what the names of the
//! configuration mean.

use std::sync::Arc;

use async_trait::async_trait;
use hostrix_alerts::{
    Channel, EmailChannel, Notification, Smtp, SmtpSecurity, WebhookChannel, WebhookFormat,
};
use hostrix_backup::{BackupTarget, DirectoryTarget, S3Target};
use hostrix_config::{ChannelSettings, DestinationSettings, HostrixConfig, ProxySettings};
use hostrix_contracts::events::Severity;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use hostrix_plugin_protocol::Told;
use hostrix_ssl::{AcmeIssuer, Issuer, LETS_ENCRYPT, LocalIssuer};
use serde::Serialize;

use crate::Plugins;

/// What an adapter may need beyond its own settings.
#[derive(Debug, Clone)]
pub struct Context<'a> {
    /// The whole configuration.
    pub config: &'a HostrixConfig,
    /// The external plugins. None on the command line: restoring a backup
    /// never depends on a plugin.
    pub plugins: Option<Arc<Plugins>>,
}

/// Builds an adapter `T` from its settings `S`.
type Build<S, T> = fn(&S, &Context<'_>) -> HostrixResult<Arc<T>>;

/// An adapter: how `T` is made from its settings `S`.
pub struct Adapter<S: 'static, T: ?Sized + 'static> {
    /// Its name, as the configuration writes it.
    pub name: &'static str,
    /// What it is, in a few words.
    pub about: &'static str,
    /// Makes it.
    pub build: Build<S, T>,
}

/// The adapters of one kind.
pub struct Registry<S: 'static, T: ?Sized + 'static> {
    /// What they are (`channel`).
    pub kind: &'static str,
    /// Each of them.
    pub adapters: &'static [Adapter<S, T>],
}

impl<S, T: ?Sized> Registry<S, T> {
    /// The adapter `name`, made from `settings`. A name that is not there is
    /// refused: another adapter in its place would send who knows what who
    /// knows where.
    pub fn build(&self, name: &str, settings: &S, context: &Context<'_>) -> HostrixResult<Arc<T>> {
        let adapter = self.adapters.iter().find(|a| a.name == name);
        let adapter = adapter.ok_or_else(|| {
            let known: Vec<&str> = self.adapters.iter().map(|a| a.name).collect();
            HostrixError::Config(format!(
                "`{name}` is not a {} ({})",
                self.kind,
                known.join(", ")
            ))
        })?;
        (adapter.build)(settings, context)
    }

    fn views(&self) -> impl Iterator<Item = AdapterView> {
        let kind = self.kind;
        self.adapters.iter().map(move |adapter| AdapterView {
            kind,
            name: adapter.name,
            about: adapter.about,
        })
    }
}

/// An adapter, as it is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdapterView {
    /// Its kind.
    pub kind: &'static str,
    /// Its name.
    pub name: &'static str,
    /// What it is.
    pub about: &'static str,
}

/// Every adapter HOSTRIX holds, of every kind.
pub fn adapters() -> Vec<AdapterView> {
    CHANNELS
        .views()
        .chain(DESTINATIONS.views())
        .chain(CERTIFICATES.views())
        .collect()
}

/// Where the alerts go: the `kind` of `[[alerts.channels]]`.
pub static CHANNELS: Registry<ChannelSettings, dyn Channel> = Registry {
    kind: "channel",
    adapters: &[
        Adapter {
            name: "email",
            about: "E-mails, through an SMTP server",
            build: email,
        },
        Adapter {
            name: "webhook",
            about: "JSON sent to an address, signed when there is a secret",
            build: |channel, _| {
                webhook(channel, WebhookFormat::Json, |c| {
                    // The others have no signature to put it in.
                    c.secret.clone()
                })
            },
        },
        Adapter {
            name: "slack",
            about: "Messages in Slack, through an incoming webhook",
            build: |channel, _| webhook(channel, WebhookFormat::Slack, |_| None),
        },
        Adapter {
            name: "discord",
            about: "Messages in Discord, through a webhook",
            build: |channel, _| webhook(channel, WebhookFormat::Discord, |_| None),
        },
        Adapter {
            name: "ntfy",
            about: "Notifications on a phone, through a topic of ntfy",
            build: |channel, _| webhook(channel, WebhookFormat::Ntfy, |c| c.secret.clone()),
        },
        Adapter {
            name: "telegram",
            about: "Messages in Telegram, by a bot",
            build: |channel, _| telegram(channel).map(|one| Arc::new(one) as _),
        },
        Adapter {
            name: "plugin",
            about: "An external plugin: signed, approved, isolated",
            build: plugin,
        },
    ],
};

fn email(channel: &ChannelSettings, context: &Context<'_>) -> HostrixResult<Arc<dyn Channel>> {
    let smtp = context.config.alerts.smtp.as_ref();
    let smtp = smtp.ok_or_else(|| HostrixError::Config("e-mails need [alerts.smtp]".into()))?;
    let smtp = Smtp {
        host: smtp.host.clone(),
        port: smtp.port,
        security: match smtp.security.as_str() {
            "tls" => SmtpSecurity::Tls,
            "none" => SmtpSecurity::None,
            _ => SmtpSecurity::Starttls,
        },
        login: smtp.username.clone().zip(smtp.password.clone()),
        from: smtp.from.clone(),
    };
    Ok(Arc::new(EmailChannel::new(
        &channel.name,
        &smtp,
        &channel.to,
    )?))
}

type SecretOf = fn(&ChannelSettings) -> Option<Secret<String>>;

fn webhook(
    channel: &ChannelSettings,
    format: WebhookFormat,
    secret: SecretOf,
) -> HostrixResult<Arc<dyn Channel>> {
    let url = channel.url.clone().unwrap_or_default();
    Ok(Arc::new(WebhookChannel::new(
        &channel.name,
        &url,
        format,
        secret(channel),
    )?))
}

fn telegram(channel: &ChannelSettings) -> HostrixResult<WebhookChannel> {
    let token = channel.secret.as_ref().map(Secret::expose);
    let token = token.map(|token| token.trim()).filter(|token| {
        // It goes in the address.
        token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
    });
    let (Some(token), Some(chat)) = (token, channel.to.first()) else {
        return Err(HostrixError::Config(format!(
            "alerts channel {}: give the token of the bot and the id of the chat",
            channel.name
        )));
    };
    WebhookChannel::new(
        &channel.name,
        &format!("https://api.telegram.org/bot{token}/sendMessage"),
        WebhookFormat::Telegram,
        Some(Secret::new(chat.trim().to_owned())),
    )
}

/// The channel `said`, added from the dashboard: its address leads to the
/// Internet only, but for the names of `[plugins] private_hosts`.
pub fn channel_added(
    said: &ChannelSettings,
    config: &HostrixConfig,
) -> HostrixResult<Arc<dyn Channel>> {
    let format = match said.kind.as_str() {
        "email" => {
            return email(
                said,
                &Context {
                    config,
                    plugins: None,
                },
            );
        }
        "webhook" => WebhookFormat::Json,
        "slack" => WebhookFormat::Slack,
        "discord" => WebhookFormat::Discord,
        "ntfy" => WebhookFormat::Ntfy,
        "telegram" => {
            let client = crate::broker::guarded(config.plugins.private_hosts.clone())?;
            return Ok(Arc::new(telegram(said)?.through(client)));
        }
        other => {
            return Err(HostrixError::InvalidInput(format!(
                "`{other}` is not a kind of channel added from the dashboard"
            )));
        }
    };
    let url = said.url.as_deref().unwrap_or_default().trim();
    let host = reqwest::Url::parse(url)
        .ok()
        .filter(|url| url.scheme() == "https" && url.username().is_empty())
        .and_then(|url| url.domain().map(str::to_owned));
    if !host.is_some_and(|host| host.contains('.')) {
        return Err(HostrixError::InvalidInput(
            "the address must begin with https:// and name a host".into(),
        ));
    }
    let secret = said.secret.clone();
    let secret = secret.filter(|_| matches!(format, WebhookFormat::Json | WebhookFormat::Ntfy));
    let one = WebhookChannel::new(&said.name, url, format, secret)?;
    let client = crate::broker::guarded(config.plugins.private_hosts.clone())?;
    Ok(Arc::new(one.through(client)))
}

fn plugin(channel: &ChannelSettings, context: &Context<'_>) -> HostrixResult<Arc<dyn Channel>> {
    let plugin = channel.plugin.clone().ok_or_else(|| {
        HostrixError::Config(format!(
            "alerts channel {}: `plugin` must say which plugin",
            channel.name
        ))
    })?;
    let plugins = context.plugins.clone().ok_or_else(|| {
        HostrixError::Config(format!(
            "alerts channel {}: plugins run in hostrixd only",
            channel.name
        ))
    })?;
    Ok(Arc::new(PluginChannel {
        name: channel.name.clone(),
        plugin,
        plugins,
    }))
}

/// Where the backups go: a folder or a bucket
/// ([`DestinationSettings::kind`]).
pub static DESTINATIONS: Registry<DestinationSettings, dyn BackupTarget> = Registry {
    kind: "destination",
    adapters: &[
        Adapter {
            name: "folder",
            about: "A folder of the server: another disk, a network share",
            build: |said, _| {
                let dir = said.dir.as_ref().ok_or_else(|| missing(said, "dir"))?;
                Ok(Arc::new(DirectoryTarget::new(dir)))
            },
        },
        Adapter {
            name: "s3",
            about: "An S3-compatible bucket",
            build: |said, _| {
                let s3 = said.s3.as_ref().ok_or_else(|| missing(said, "s3"))?;
                Ok(Arc::new(S3Target::new(
                    &s3.endpoint,
                    &s3.bucket,
                    &s3.prefix,
                    &s3.region,
                    &s3.access_key_id,
                    s3.secret_access_key.clone(),
                )?))
            },
        },
    ],
};

fn missing(said: &DestinationSettings, what: &str) -> HostrixError {
    HostrixError::Config(format!(
        "the destination `{}` of the backups has no `{what}`",
        said.name
    ))
}

/// Who issues the certificates: `proxy.certificates`.
pub static CERTIFICATES: Registry<ProxySettings, dyn Issuer> = Registry {
    kind: "issuer of certificates",
    adapters: &[
        Adapter {
            name: "acme",
            about: "Let's Encrypt, once an e-mail address is given for it",
            build: |proxy, context| {
                let email = proxy.acme_email.clone().ok_or_else(|| {
                    HostrixError::Config("Let's Encrypt needs proxy.acme_email".into())
                })?;
                let account = context.config.paths.data_dir.join("ssl/account.json");
                Ok(Arc::new(AcmeIssuer::new(
                    LETS_ENCRYPT,
                    Some(email),
                    account,
                )))
            },
        },
        Adapter {
            name: "local",
            about: "An authority of the server, whose root is to be trusted by hand",
            build: |_, context| {
                let ssl = context.config.paths.data_dir.join("ssl");
                Ok(Arc::new(LocalIssuer::open(&ssl)?))
            },
        },
    ],
};

/// A channel of the alerts whose messages an external plugin sends.
#[derive(Debug)]
pub struct PluginChannel {
    name: String,
    plugin: String,
    plugins: Arc<Plugins>,
}

/// What a plugin is told of an alert, at most. More would not fit in the
/// request it makes of it.
const MAX_MESSAGE: usize = 16 * 1024;

#[async_trait]
impl Channel for PluginChannel {
    fn name(&self) -> &str {
        &self.name
    }

    async fn send(&self, notification: &Notification) -> HostrixResult<()> {
        let mut message = notification.message.clone();
        if message.len() > MAX_MESSAGE {
            message.truncate(message.floor_char_boundary(MAX_MESSAGE));
            message.push('…');
        }
        let told = Told {
            at: notification.at,
            severity: match notification.severity {
                Severity::Info => hostrix_plugin_protocol::Severity::Info,
                Severity::Warning => hostrix_plugin_protocol::Severity::Warning,
                Severity::Critical => hostrix_plugin_protocol::Severity::Critical,
            },
            title: notification.title.clone(),
            message,
            app: notification.app_name.clone(),
            server: notification.server.clone(),
        };
        self.plugins.notify(&self.plugin, told).await
    }
}
