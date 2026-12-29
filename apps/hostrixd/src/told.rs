//! Who is told what happens, decided from the dashboard: channels beside
//! those of the configuration, each tried before it is kept.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_alerts::{Alerter, Channel};
use hostrix_api::alerts::{Added, Channels, NewChannel, NewSmtp};
use hostrix_config::{AddedChannel, ChannelSettings, HostrixConfig, SmtpSettings};
use hostrix_contracts::prelude::*;

/// The most of them.
const MOST: usize = 20;
/// The ports servers of e-mails listen on.
const SMTP_PORTS: [u16; 4] = [25, 465, 587, 2525];

/// The channels added.
pub struct Told {
    /// The configuration of the server.
    pub config: HostrixConfig,
    /// What tells.
    pub alerter: Arc<Alerter>,
    /// Those there are.
    pub all: Mutex<Vec<AddedChannel>>,
}

/// The channel as it tells.
fn made(config: &HostrixConfig, one: &AddedChannel) -> HostrixResult<Arc<dyn Channel>> {
    let mut config = config.clone();
    if one.smtp.is_some() {
        config.alerts.smtp.clone_from(&one.smtp);
    }
    hostrix_plugins::channel_added(&one.channel, &config)
}

/// How it is shown: nothing of it that opens a door.
fn shown(one: &AddedChannel) -> Added {
    let to = match one.channel.kind.as_str() {
        "email" => one.channel.to.join(", "),
        "telegram" => "api.telegram.org".to_owned(),
        _ => {
            let url = one.channel.url.as_deref().unwrap_or_default();
            let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            host.to_owned()
        }
    };
    Added {
        name: one.channel.name.clone(),
        kind: one.channel.kind.clone(),
        to,
    }
}

/// What `error` says, without its kind.
fn why(error: HostrixError) -> String {
    match error {
        HostrixError::Config(why)
        | HostrixError::InvalidInput(why)
        | HostrixError::Timeout(why)
        | HostrixError::Unavailable(why) => why,
        other => other.to_string(),
    }
}

fn invalid(why: &str) -> HostrixError {
    HostrixError::InvalidInput(why.to_owned())
}

/// The server of e-mails as it was typed: always reached with TLS.
fn smtp(new: NewSmtp) -> HostrixResult<SmtpSettings> {
    if !SMTP_PORTS.contains(&new.port) {
        return Err(invalid(
            "the port of a server of e-mails is 465, 587, 2525 or 25",
        ));
    }
    let host = new.host.trim();
    if !host.contains('.') || host.parse::<std::net::IpAddr>().is_ok() {
        return Err(invalid(
            "give the full name of the server of e-mails, like smtp.example.com",
        ));
    }
    let security = if new.port == 465 { "tls" } else { "starttls" };
    Ok(SmtpSettings {
        host: host.to_owned(),
        port: new.port,
        security: security.to_owned(),
        username: Some(new.username.trim().to_owned()),
        password: Some(new.password),
        from: new.from.trim().to_owned(),
    })
}

impl Told {
    /// Those kept in the data of the server, told through from now on. One
    /// that cannot be made is left aside, and said.
    pub fn read(config: HostrixConfig, alerter: Arc<Alerter>) -> HostrixResult<Self> {
        let all = AddedChannel::read_all(&config.paths.data_dir)?;
        let told = Self {
            config,
            alerter,
            all: Mutex::new(all.clone()),
        };
        told.follow(&all);
        Ok(told)
    }

    fn follow(&self, all: &[AddedChannel]) {
        let made = all.iter().filter_map(|one| {
            made(&self.config, one)
                .inspect_err(|error| {
                    tracing::warn!(channel = %one.channel.name, %error, "nobody is told through it");
                })
                .ok()
        });
        self.alerter.add(made.collect());
    }

    fn now(&self) -> std::sync::MutexGuard<'_, Vec<AddedChannel>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps what `change` makes of them, then tells through them.
    fn change(&self, change: impl FnOnce(&mut Vec<AddedChannel>)) -> HostrixResult<()> {
        let mut now = self.now();
        let mut all = now.clone();
        change(&mut all);
        if all.len() > MOST {
            return Err(HostrixError::Conflict(format!(
                "{MOST} channels at most: remove one first"
            )));
        }
        AddedChannel::keep_all(&self.config.paths.data_dir, &all)?;
        self.follow(&all);
        *now = all;
        Ok(())
    }
}

#[async_trait]
impl Channels for Told {
    fn added(&self) -> Vec<Added> {
        self.now().iter().map(shown).collect()
    }

    async fn add(&self, name: &str, new: NewChannel) -> HostrixResult<Added> {
        let good = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if name.is_empty() || name.len() > 40 || !name.bytes().all(good) {
            return Err(invalid(
                "the name of a channel is 1 to 40 lowercase letters, digits and `-`",
            ));
        }
        if self.config.alerts.channels.iter().any(|c| c.name == name) {
            return Err(HostrixError::Conflict(format!(
                "the channel {name} is in the configuration of this server: it is changed there"
            )));
        }
        let trimmed = |text: String| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let one = AddedChannel {
            smtp: new
                .smtp
                .filter(|_| new.kind == "email")
                .map(smtp)
                .transpose()?,
            channel: ChannelSettings {
                name: name.to_owned(),
                url: new.url.and_then(trimmed),
                secret: new
                    .secret
                    .and_then(|secret| trimmed(secret.expose().clone()))
                    .map(Secret::new),
                to: new.to.into_iter().filter_map(trimmed).collect(),
                kind: new.kind,
                plugin: None,
            },
        };
        if one.channel.kind == "email" && one.smtp.is_none() && self.config.alerts.smtp.is_none() {
            return Err(invalid("give the server that sends the e-mails"));
        }
        let channel =
            made(&self.config, &one).map_err(|error| HostrixError::InvalidInput(why(error)))?;
        self.alerter
            .try_on(channel.as_ref())
            .await
            .map_err(|error| {
                HostrixError::InvalidInput(format!("the test did not reach it: {}", why(error)))
            })?;
        let added = shown(&one);
        self.change(|all| {
            all.retain(|other| other.channel.name != name);
            all.push(one);
        })?;
        Ok(added)
    }

    async fn remove(&self, name: &str) -> HostrixResult<bool> {
        if !self.now().iter().any(|one| one.channel.name == name) {
            return Ok(false);
        }
        self.change(|all| all.retain(|one| one.channel.name != name))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn told(dir: &std::path::Path) -> Told {
        let mut config = HostrixConfig::from_toml_str(
            "[[alerts.channels]]\nname = \"ops\"\nkind = \"slack\"\nurl = \"https://hooks.slack.com/x\"",
        )
        .unwrap();
        config.paths.data_dir = dir.to_owned();
        let none = std::time::Duration::ZERO;
        let alerter = Alerter::new("vps-1", Vec::new(), Vec::new(), none).unwrap();
        Told::read(config, Arc::new(alerter)).unwrap()
    }

    fn new(kind: &str, url: &str) -> NewChannel {
        NewChannel {
            kind: kind.into(),
            url: Some(url.into()),
            secret: None,
            to: vec!["me@example.com".into()],
            smtp: None,
        }
    }

    #[tokio::test]
    async fn a_channel_is_kept_once_a_test_reached_it_and_comes_back_after_a_start() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("secrets")).unwrap();
        let one = told(dir.path());
        for (name, asked, said) in [
            ("Phone!", new("ntfy", "https://ntfy.sh/a"), "the name"),
            ("ops", new("ntfy", "https://ntfy.sh/a"), "configuration"),
            ("a", new("ntfy", "http://ntfy.sh/a"), "https://"),
            ("a", new("ntfy", "https://192.168.1.4/a"), "https://"),
            ("a", new("email", ""), "the server that sends"),
            (
                "a",
                new("ntfy", "https://nobody.invalid/a"),
                "did not reach",
            ),
        ] {
            let error = one.add(name, asked).await.unwrap_err().to_string();
            assert!(error.contains(said), "{error}");
        }
        assert!(one.added().is_empty());

        // As if a test had reached it.
        let kept = AddedChannel {
            channel: ChannelSettings {
                name: "phone".into(),
                kind: "ntfy".into(),
                to: Vec::new(),
                url: Some("https://ntfy.sh/hard-to-guess".into()),
                secret: None,
                plugin: None,
            },
            smtp: None,
        };
        one.change(|all| all.push(kept)).unwrap();
        assert_eq!(one.alerter.channels(), ["phone"]);
        let again = told(dir.path());
        assert_eq!(again.alerter.channels(), ["phone"]);
        // Its topic is what opens it: not shown.
        assert_eq!(again.added()[0].to, "ntfy.sh");
        assert!(again.remove("phone").await.unwrap());
        assert!(!again.remove("phone").await.unwrap());
        assert!(again.alerter.channels().is_empty());
        assert!(told(dir.path()).added().is_empty());
    }

    #[test]
    fn e_mails_are_always_sent_with_tls() {
        let typed = |host: &str, port| NewSmtp {
            host: host.into(),
            port,
            username: "me@example.com".into(),
            password: Secret::new("pa55".into()),
            from: "me@example.com".into(),
        };
        assert_eq!(
            smtp(typed("smtp.example.com", 465)).unwrap().security,
            "tls"
        );
        let starttls = smtp(typed(" smtp.example.com ", 587)).unwrap();
        assert_eq!(
            (starttls.host.as_str(), starttls.security.as_str()),
            ("smtp.example.com", "starttls")
        );
        for (host, port) in [
            ("smtp.example.com", 22),
            ("localhost", 25),
            ("127.0.0.1", 25),
        ] {
            assert!(smtp(typed(host, port)).is_err(), "{host}:{port}");
        }
    }
}
