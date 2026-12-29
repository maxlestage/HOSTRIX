use std::collections::BTreeSet;
use std::sync::Arc;

use hostrix_alerts::Notification;
use hostrix_config::{CHANNEL_KINDS, HostrixConfig};
use hostrix_contracts::events::Severity;
use hostrix_core::error::ErrorKind;

use super::Bench;
use crate::testing::Act;
use crate::{CERTIFICATES, CHANNELS, Context, DESTINATIONS, adapters};

fn config(text: &str) -> HostrixConfig {
    HostrixConfig::from_toml_str(text).unwrap()
}

#[test]
fn the_adapters_are_those_the_configuration_knows() {
    let names: Vec<&str> = CHANNELS.adapters.iter().map(|a| a.name).collect();
    assert_eq!(names, CHANNEL_KINDS);
    let all = adapters();
    let apart: BTreeSet<_> = all.iter().map(|a| (a.kind, a.name)).collect();
    assert_eq!(apart.len(), all.len(), "no name is there twice");
    assert_eq!(all.len(), 11);
    assert!(all.iter().all(|a| !a.about.is_empty()));
}

#[test]
fn a_name_that_is_not_there_is_refused() {
    let config = config(
        "[[alerts.channels]]\nname = \"a\"\nkind = \"webhook\"\nurl = \"https://example.org\"",
    );
    let context = Context {
        config: &config,
        plugins: None,
    };
    let channel = &config.alerts.channels[0];
    for name in ["sms", "", "Webhook"] {
        let error = CHANNELS.build(name, channel, &context).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Config);
        assert!(
            error
                .to_string()
                .contains("(email, webhook, slack, discord, ntfy, telegram, plugin)"),
            "{error}"
        );
    }
    let error = CERTIFICATES.build("self", &config.proxy, &context).err();
    assert_eq!(error.unwrap().kind(), ErrorKind::Config);
}

#[test]
fn each_channel_is_made_from_its_settings() {
    let config = config(
        "[alerts.smtp]\nhost = \"smtp.example.org\"\nfrom = \"a@example.org\"\n\
         [[alerts.channels]]\nname = \"mail\"\nkind = \"email\"\nto = [\"b@example.org\"]\n\
         [[alerts.channels]]\nname = \"hook\"\nkind = \"webhook\"\nurl = \"https://example.org/h\"\nsecret = \"abcdef\"\n\
         [[alerts.channels]]\nname = \"team\"\nkind = \"slack\"\nurl = \"https://example.org/s\"\n\
         [[alerts.channels]]\nname = \"game\"\nkind = \"discord\"\nurl = \"https://example.org/d\"\n",
    );
    let context = Context {
        config: &config,
        plugins: None,
    };
    let made: Vec<String> = config
        .alerts
        .channels
        .iter()
        .map(|c| {
            let channel = CHANNELS.build(&c.kind, c, &context).unwrap();
            assert_eq!(channel.name(), c.name);
            format!("{channel:?}")
        })
        .collect();
    for (made, what) in made
        .iter()
        .zip(["EmailChannel", "Json", "Slack", "Discord"])
    {
        assert!(made.contains(what), "{made}");
    }
    let mut without = config.clone();
    without.alerts.smtp = None;
    let context = Context {
        config: &without,
        plugins: None,
    };
    let error = CHANNELS
        .build("email", &config.alerts.channels[0], &context)
        .unwrap_err();
    assert!(error.to_string().contains("[alerts.smtp]"), "{error}");
}

#[test]
fn destinations_and_issuers_are_made_from_their_settings() {
    let data = tempfile::tempdir().unwrap();
    let mut config = config(
        "[backups]\ndir = \"/mnt/disk2\"\n[backups.s3]\nendpoint = \"https://s3.example.org\"\nbucket = \"b\"\naccess_key_id = \"id\"\nsecret_access_key = \"abcdef\"\n",
    );
    config.paths.data_dir = data.path().to_path_buf();
    let context = Context {
        config: &config,
        plugins: None,
    };
    let made: Vec<String> = config
        .backups
        .every_destination()
        .iter()
        .map(|said| {
            let target = DESTINATIONS.build(said.kind(), said, &context).unwrap();
            target.describe()
        })
        .collect();
    assert!(made[0].contains("/mnt/disk2"), "{made:?}");
    assert!(made[1].contains("s3.example.org"), "{made:?}");

    // Let's Encrypt needs an address; the local authority makes its files.
    let error = CERTIFICATES.build("acme", &config.proxy, &context).err();
    assert!(error.unwrap().to_string().contains("proxy.acme_email"));
    let local = CERTIFICATES
        .build("local", &config.proxy, &context)
        .unwrap();
    assert_eq!(local.name(), "local");
    assert!(data.path().join("ssl/local-authority.pem").is_file());
    config.proxy.acme_email = Some("a@example.org".into());
    let context = Context {
        config: &config,
        plugins: None,
    };
    let acme = CERTIFICATES.build("acme", &config.proxy, &context).unwrap();
    assert_eq!(acme.name(), "letsencrypt");
}

#[tokio::test]
async fn a_plugin_is_a_channel_like_any_other() {
    let bench = Bench::new().await;
    bench.installed().await;
    let config = config(&format!(
        "[[plugins.publishers]]\nname = \"acme\"\nkeys = [\"{}\"]\nplugins = [\"pushover\"]\n\
         [[alerts.channels]]\nname = \"phone\"\nkind = \"plugin\"\nplugin = \"pushover\"\n",
        bench.key.public()
    ));
    let settings = &config.alerts.channels[0];
    // On the command line, there is none.
    let without = Context {
        config: &config,
        plugins: None,
    };
    assert!(CHANNELS.build("plugin", settings, &without).is_err());
    let context = Context {
        config: &config,
        plugins: Some(Arc::clone(&bench.plugins)),
    };
    let channel = CHANNELS.build("plugin", settings, &context).unwrap();
    assert_eq!(channel.name(), "phone");
    let mut notification = Notification {
        at: "2026-12-22T08:30:00Z".parse().unwrap(),
        severity: Severity::Critical,
        title: "Alert".into(),
        message: "the disk is full".into(),
        app: None,
        app_name: Some("shop".into()),
        server: "paris".into(),
    };
    channel.send(&notification).await.unwrap();
    let heard: serde_json::Value = serde_json::from_str(&bench.sandbox.heard()[1]).unwrap();
    assert_eq!(
        heard,
        serde_json::json!({
            "hostrix": 1, "op": "notify", "settings": {"priority": "1"},
            "notification": {
                "at": "2026-12-22T08:30:00Z", "severity": "critical", "title": "Alert",
                "message": "the disk is full", "app": "shop", "server": "paris"
            }
        })
    );
    // A message without end is cut.
    notification.message = "é".repeat(100_000);
    channel.send(&notification).await.unwrap();
    assert!(bench.sandbox.heard()[2].len() < 20_000);
    // What the plugin says is what the channel says.
    bench.sandbox.on_notify([Act::Say(
        r#"{"op":"failed","message":"the token was refused"}"#.into(),
    )]);
    let error = channel.send(&notification).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "unavailable: the plugin pushover failed: the token was refused"
    );
}

#[test]
fn a_channel_added_leads_to_the_internet_only() {
    let config = config("[alerts.smtp]\nhost = \"smtp.example.org\"\nfrom = \"a@example.org\"\n");
    let one = |kind: &str, url: &str| hostrix_config::ChannelSettings {
        name: "a".into(),
        kind: kind.into(),
        to: vec!["me@example.org".into()],
        url: Some(url.into()),
        secret: None,
        plugin: None,
    };
    for kind in ["webhook", "slack", "discord", "ntfy", "email"] {
        let made = crate::channel_added(&one(kind, "https://hooks.example.org/x"), &config);
        assert!(made.is_ok(), "{kind}: {made:?}");
    }
    for url in [
        "http://hooks.example.org/x",
        "https://127.0.0.1/x",
        "https://[::1]/x",
        "https://localhost/x",
        "https://me@hooks.example.org/x",
        "file:///etc/passwd",
        "",
    ] {
        assert!(
            crate::channel_added(&one("webhook", url), &config).is_err(),
            "{url}"
        );
    }
    for kind in ["plugin", "sms", "telegram"] {
        let url = "https://hooks.example.org/x";
        assert!(
            crate::channel_added(&one(kind, url), &config).is_err(),
            "{kind}"
        );
    }
    let mut bot = one("telegram", "");
    bot.secret = Some(hostrix_core::secret::Secret::new("123:abc_D-e".into()));
    crate::channel_added(&bot, &config).unwrap();
    bot.secret = Some(hostrix_core::secret::Secret::new("123/../x".into()));
    assert!(crate::channel_added(&bot, &config).is_err());
}

#[tokio::test]
async fn a_name_that_leads_to_this_server_is_refused_when_it_is_told() {
    // `localhost.` has a dot, and is this very server.
    let config = config("");
    let one = hostrix_config::ChannelSettings {
        name: "a".into(),
        kind: "webhook".into(),
        to: Vec::new(),
        url: Some("https://localhost./x".into()),
        secret: None,
        plugin: None,
    };
    let Ok(made) = crate::channel_added(&one, &config) else {
        return;
    };
    let told = hostrix_alerts::Notification {
        at: chrono::Utc::now(),
        severity: Severity::Info,
        title: "Test".into(),
        message: "test".into(),
        app: None,
        app_name: None,
        server: "vps-1".into(),
    };
    assert!(made.send(&told).await.is_err());
}
