//! The external plugins of this server, as hostrixd puts them together: in
//! the sandbox of the machine, and seen by the monitor.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use hostrix_config::HostrixConfig;
use hostrix_contracts::prelude::*;
use hostrix_database::stores::Stores;
use hostrix_monitor::{PluginSeen, PluginSource};
use hostrix_plugins::{Bwrap, HttpsWeb, PluginView, Plugins, PluginsView, Status};

/// The plugins of `config`, limited in cgroups under `cgroups`. Opened even
/// when they are off: what is installed is still shown, stopped and revoked.
pub async fn open(
    config: &HostrixConfig,
    cgroups: Option<PathBuf>,
    stores: Stores,
) -> HostrixResult<Arc<Plugins>> {
    let settings = config.plugins.clone();
    let sandbox = Bwrap::new(hostrix_build_isolation::Jail::find(), cgroups);
    let web = HttpsWeb::new(settings.private_hosts.clone())?;
    let plugins = Plugins::open(
        config.paths.plugins(),
        settings,
        Arc::new(sandbox),
        Arc::new(web),
        stores,
    )
    .await
    .context("opening the external plugins")?;
    Ok(Arc::new(plugins))
}

/// The plugins the channels of the alerts go through, each with the first
/// channel that names it.
pub fn used(config: &HostrixConfig) -> BTreeMap<String, String> {
    let mut used = BTreeMap::new();
    for channel in &config.alerts.channels {
        if let Some(plugin) = channel.plugin.as_ref().filter(|_| channel.kind == "plugin") {
            used.entry(plugin.clone())
                .or_insert_with(|| channel.name.clone());
        }
    }
    used
}

/// The plugins, for the monitor.
pub struct Watched {
    plugins: Arc<Plugins>,
    used: BTreeMap<String, String>,
}

impl Watched {
    pub fn new(plugins: Arc<Plugins>, config: &HostrixConfig) -> Self {
        Watched {
            plugins,
            used: used(config),
        }
    }
}

impl PluginSource for Watched {
    fn plugins(&self) -> Vec<PluginSeen> {
        seen(self.plugins.list(), &self.used)
    }
}

fn seen(all: PluginsView, used: &BTreeMap<String, String>) -> Vec<PluginSeen> {
    // None runs: the configuration says so, and that is not a fault.
    let off = !all.enabled;
    let why_not = all.why_not.filter(|_| !off);
    let mut seen: Vec<PluginSeen> = all
        .plugins
        .iter()
        .map(|plugin| match off {
            true => fine(
                &plugin.name,
                format!("{}, off with all of them", plugin.version),
            ),
            false => installed(plugin, why_not.as_deref()),
        })
        .collect();
    for (name, channel) in used {
        if all.plugins.iter().any(|plugin| plugin.name == *name) {
            continue;
        }
        let mut missing = fine(name, "not installed, off with all of them".to_owned());
        if !off {
            // Nothing can be installed before the server is put right.
            missing.failing.clone_from(&why_not);
            if missing.failing.is_none() {
                missing.held = Some(format!(
                    "it is not installed, and the channel `{channel}` of the alerts goes through it"
                ));
            }
        }
        seen.push(missing);
    }
    seen
}

fn fine(name: &str, said: String) -> PluginSeen {
    PluginSeen {
        name: name.to_owned(),
        held: None,
        failing: None,
        said,
    }
}

/// A plugin installed, the plugins being on; `why_not`: why none can run.
fn installed(plugin: &PluginView, why_not: Option<&str>) -> PluginSeen {
    let version = &plugin.version;
    let problem = || plugin.problem.clone().unwrap_or_default();
    match plugin.status {
        Status::Enabled => PluginSeen {
            failing: why_not
                .map(str::to_owned)
                .or_else(|| plugin.last_error.clone()),
            ..fine(&plugin.name, format!("{version}, enabled"))
        },
        // As a person wanted it.
        Status::Disabled => fine(&plugin.name, format!("{version}, disabled")),
        Status::Damaged => PluginSeen {
            failing: Some(problem()),
            ..fine(&plugin.name, format!("{version}, damaged"))
        },
        Status::Incomplete | Status::Changed | Status::Revoked => PluginSeen {
            held: Some(problem()),
            ..fine(&plugin.name, format!("{version}, held"))
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use hostrix_core::clock::SystemClock;
    use hostrix_database::{Database, DatabaseOptions};
    use hostrix_plugin_protocol::{Package, Severity, Told};
    use hostrix_plugins::testing::{Act, RecordedWeb, Scripted};
    use hostrix_update::ReleaseKey;

    use super::*;

    /// A server whose alerts go through `pager`, signed with `key`.
    fn config(dir: &std::path::Path, key: &ReleaseKey) -> HostrixConfig {
        HostrixConfig::from_toml_str(&format!(
            r#"
[paths]
data_dir = {:?}
[plugins]
enabled = true
[[plugins.publishers]]
name = "acme"
keys = ["{}"]
plugins = ["pager", "horn"]
[[alerts.channels]]
name = "phone"
kind = "plugin"
plugin = "pager"
"#,
            dir.display().to_string(),
            key.public()
        ))
        .unwrap()
    }

    /// Puts the package of `name` where those to approve wait; its digest.
    fn put(plugins: &Plugins, name: &str, key: &ReleaseKey) -> String {
        let dir = tempfile::tempdir().unwrap();
        let manifest = serde_json::json!({
            "format": 1, "protocol": 1, "name": name, "version": "1.0.0", "kind": "channel",
            "summary": "Alerts somewhere", "run": "main.sh", "permissions": { "alerts": true }
        });
        std::fs::write(dir.path().join("plugin.json"), manifest.to_string()).unwrap();
        std::fs::write(dir.path().join("main.sh"), "#!/bin/sh\n").unwrap();
        let (bytes, digest) = Package::pack(dir.path(), key).unwrap();
        let file = plugins.incoming().join(format!("{digest}.hostrix-plugin"));
        std::fs::write(file, bytes).unwrap();
        digest
    }

    async fn notify(plugins: &Plugins, name: &str) -> HostrixResult<()> {
        let told = Told {
            at: chrono::Utc::now(),
            severity: Severity::Warning,
            title: "Alert".into(),
            message: "the disk is almost full".into(),
            app: None,
            server: "paris".into(),
        };
        plugins.notify(name, told).await
    }

    fn of<'a>(all: &'a [PluginSeen], name: &str) -> &'a PluginSeen {
        let mut found = all.iter().filter(|p| p.name == name);
        let one = found.next().unwrap();
        assert!(found.next().is_none(), "{name} is there twice: {all:?}");
        one
    }

    #[tokio::test]
    async fn what_waits_for_a_person_and_what_fails_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let (key, _) = ReleaseKey::generate().unwrap();
        let mut config = config(dir.path(), &key);
        let options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        let database = Database::open(options).unwrap();
        hostrix_database::migrations::migrate(&database)
            .await
            .unwrap();
        let stores = Stores::new(Arc::new(database), Arc::new(SystemClock));
        let sandbox = Arc::<Scripted>::default();
        let open = async |config: &HostrixConfig| {
            let web = Arc::<RecordedWeb>::default();
            let plugins = Plugins::open(
                config.paths.plugins(),
                config.plugins.clone(),
                sandbox.clone(),
                web,
                stores.clone(),
            );
            Watched::new(Arc::new(plugins.await.unwrap()), config)
        };
        let by = UserId::new();
        let watched = open(&config).await;
        let plugins = &watched.plugins;

        // A channel names it: somebody must install it.
        let all = watched.plugins();
        assert_eq!(all.len(), 1, "{all:?}");
        let held = of(&all, "pager").held.clone().unwrap();
        assert!(held.contains("`phone`"), "{held}");
        // Nothing can be installed: that comes first.
        sandbox.breaks(Some("bubblewrap is missing"));
        let digest = put(plugins, "pager", &key);
        let alerts = ["alerts:read".to_owned()];
        assert!(plugins.install(&digest, &alerts, false, by).await.is_err());
        let all = watched.plugins();
        assert_eq!(of(&all, "pager").held, None);
        assert_eq!(
            of(&all, "pager").failing.as_deref(),
            Some("bubblewrap is missing")
        );
        sandbox.breaks(None);

        for name in ["pager", "horn"] {
            let digest = put(plugins, name, &key);
            plugins.install(&digest, &alerts, false, by).await.unwrap();
        }
        let fine = [
            fine("horn", "1.0.0, enabled".into()),
            fine("pager", "1.0.0, enabled".into()),
        ];
        assert_eq!(watched.plugins(), fine);

        // Its last run says how it is.
        sandbox.on_notify([Act::Complain("no route".into()), Act::Exit(3)]);
        notify(plugins, "pager").await.unwrap_err();
        let all = watched.plugins();
        let failing = of(&all, "pager").failing.clone().unwrap();
        assert!(failing.contains("no route"), "{failing}");
        assert_eq!(of(&all, "horn"), &fine[0]);
        sandbox.on_notify([Act::done()]);
        notify(plugins, "pager").await.unwrap();
        assert_eq!(watched.plugins(), fine);

        // Stopped by a person is as it should be; revoked waits for one.
        plugins.disable("pager", by).await.unwrap();
        plugins.revoke("plugin:horn", "sold", by).await.unwrap();
        let all = watched.plugins();
        let pager = of(&all, "pager");
        assert_eq!((&pager.held, &pager.failing), (&None, &None));
        assert_eq!(pager.said, "1.0.0, disabled");
        assert!(of(&all, "horn").held.as_ref().unwrap().contains("sold"));

        // Its package changed on the disk: it is broken, not waiting.
        plugins.enable("pager", by).await.unwrap();
        let kept = config.paths.plugins().join("installed");
        std::fs::write(kept.join(format!("{digest}.hostrix-plugin")), "rubbish").unwrap();
        let all = watched.plugins();
        assert_eq!(of(&all, "pager").held, None);
        assert!(of(&all, "pager").failing.is_some());

        // Off for all: nobody is woken up for what was decided.
        config.plugins.enabled = false;
        let all = open(&config).await.plugins();
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|p| p.held.is_none() && p.failing.is_none()));
    }
}
