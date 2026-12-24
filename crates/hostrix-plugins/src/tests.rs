#![allow(clippy::unwrap_used)]

mod broker;
mod host;
mod registry;
mod state;
mod web;

use std::path::Path;
use std::sync::Arc;

use hostrix_config::{GivenSettings, PluginsSettings, PublisherSettings};
use hostrix_contracts::prelude::{SystemClock, UserId};
use hostrix_core::secret::Secret;
use hostrix_database::audit::{AuditEntry, AuditQuery};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_plugin_protocol::{Package, Severity, Told};
use hostrix_update::ReleaseKey;
use serde_json::{Value, json};

use crate::testing::{RecordedWeb, Scripted};
use crate::{PackageView, PluginView, Plugins};

/// The secrets given to `pushover`. With characters a form, a path and JSON
/// each write in their own way.
pub(crate) const TOKEN: &str = "tok/one+two=\"three\"";
pub(crate) const USER: &str = "usr-0001";

/// The description of a plugin like the one of the documentation.
pub(crate) fn pushover(version: &str) -> Value {
    json!({
        "format": 1, "protocol": 1, "name": "pushover", "version": version, "kind": "channel",
        "summary": "Alerts on a phone", "run": "main.sh",
        "permissions": {
            "alerts": true,
            "https": [{"host": "api.pushover.net", "methods": ["POST"]},
                      {"host": "$server", "methods": ["GET", "POST"]}],
            "secrets": [{"name": "token", "host": "api.pushover.net", "in": "form", "at": "token"},
                        {"name": "user", "host": "api.pushover.net", "in": "form", "at": "user"}]
        },
        "settings": [{"name": "priority", "about": "From -2 to 2", "required": true}]
    })
}

/// The permissions of [`pushover`], as they are approved.
pub(crate) fn permissions(server: &str) -> Vec<String> {
    let mut all = vec![
        "alerts:read".to_owned(),
        "https:POST:api.pushover.net".to_owned(),
        format!("https:GET:{server}"),
        format!("https:POST:{server}"),
        "secret:token:api.pushover.net:form:token".to_owned(),
        "secret:user:api.pushover.net:form:user".to_owned(),
    ];
    all.sort();
    all
}

/// Packs `manifest` with one file, signed with `key`.
pub(crate) fn pack(manifest: &Value, key: &ReleaseKey, contents: &str) -> (Vec<u8>, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("plugin.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.path().join("main.sh"), contents).unwrap();
    Package::pack(dir.path(), key).unwrap()
}

pub(crate) async fn stores(dir: &Path) -> Stores {
    let db = Database::open(DatabaseOptions::new(dir.join("db"), dir.join("key"))).unwrap();
    migrations::migrate(&db).await.unwrap();
    Stores::new(Arc::new(db), Arc::new(SystemClock))
}

pub(crate) fn told(message: &str) -> Told {
    Told {
        at: "2026-12-22T08:30:00Z".parse().unwrap(),
        severity: Severity::Critical,
        title: "Alert".into(),
        message: message.into(),
        app: Some("shop".into()),
        server: "paris".into(),
    }
}

/// A server with `pushover` trusted and configured, its sandbox and its web
/// simulated.
pub(crate) struct Bench {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) key: ReleaseKey,
    pub(crate) settings: PluginsSettings,
    pub(crate) sandbox: Arc<Scripted>,
    pub(crate) web: Arc<RecordedWeb>,
    pub(crate) stores: Stores,
    pub(crate) plugins: Arc<Plugins>,
    pub(crate) by: UserId,
}

impl Bench {
    pub(crate) async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (key, _) = ReleaseKey::generate().unwrap();
        let secret = |text: &str| Secret::new(text.to_owned());
        let settings = PluginsSettings {
            enabled: true,
            timeout_secs: 5,
            publishers: vec![PublisherSettings {
                name: "acme".into(),
                // As a person may copy it.
                keys: vec![key.public().to_uppercase()],
                plugins: vec!["pushover".into()],
                services: Vec::new(),
                url: None,
            }],
            given: [(
                "pushover".to_owned(),
                GivenSettings {
                    settings: [("priority".to_owned(), "1".to_owned())].into(),
                    secrets: [
                        ("token".to_owned(), secret(TOKEN)),
                        ("user".to_owned(), secret(USER)),
                    ]
                    .into(),
                    hosts: [("server".to_owned(), "ntfy.example.org".to_owned())].into(),
                },
            )]
            .into(),
            ..PluginsSettings::default()
        };
        let stores = stores(dir.path()).await;
        let (sandbox, web) = (Arc::<Scripted>::default(), Arc::<RecordedWeb>::default());
        let plugins = open(&dir, &settings, &sandbox, &web, &stores).await;
        Bench {
            dir,
            key,
            settings,
            sandbox,
            web,
            stores,
            plugins,
            by: UserId::new(),
        }
    }

    /// As after a restart of hostrixd, with the settings as they are now.
    pub(crate) async fn restart(&mut self) {
        self.plugins = open(
            &self.dir,
            &self.settings,
            &self.sandbox,
            &self.web,
            &self.stores,
        )
        .await;
    }

    /// Puts a package in `incoming/`; its digest.
    pub(crate) fn put(&self, manifest: &Value, contents: &str) -> String {
        let (bytes, digest) = pack(manifest, &self.key, contents);
        std::fs::write(
            self.plugins
                .incoming()
                .join(format!("{digest}.hostrix-plugin")),
            bytes,
        )
        .unwrap();
        digest
    }

    /// Installs `pushover` 1.0.0; its digest.
    pub(crate) async fn installed(&self) -> String {
        let digest = self.put(&pushover("1.0.0"), "one");
        let view = self
            .plugins
            .install(&digest, &permissions("ntfy.example.org"), false, self.by)
            .await
            .unwrap();
        assert_eq!(view.status, crate::Status::Enabled);
        digest
    }

    pub(crate) fn plugin(&self) -> PluginView {
        let mut plugins = self.plugins.list().plugins;
        assert_eq!(plugins.len(), 1, "{plugins:?}");
        plugins.remove(0)
    }

    pub(crate) fn package(&self, digest: &str) -> PackageView {
        let packages = self.plugins.list().packages;
        packages
            .into_iter()
            .find(|p| p.digest.as_deref() == Some(digest))
            .unwrap()
    }

    pub(crate) fn state_file(&self) -> std::path::PathBuf {
        self.dir.path().join("plugins/state.json")
    }

    /// The disk refuses to write the state, until the path given back is
    /// removed.
    pub(crate) fn refuse_writes(&self) -> std::path::PathBuf {
        let beside = self.dir.path().join("plugins/state.json.new");
        std::fs::create_dir(&beside).unwrap();
        beside
    }

    /// The entries of the audit log of `action`, the oldest first.
    pub(crate) async fn audited(&self, action: &str) -> Vec<AuditEntry> {
        let query = AuditQuery {
            action: Some(action.to_owned()),
            ..AuditQuery::default()
        };
        let mut entries = self.stores.audit().list(&query).await.unwrap();
        entries.reverse();
        entries
    }
}

async fn open(
    dir: &tempfile::TempDir,
    settings: &PluginsSettings,
    sandbox: &Arc<Scripted>,
    web: &Arc<RecordedWeb>,
    stores: &Stores,
) -> Arc<Plugins> {
    let plugins = Plugins::open(
        dir.path().join("plugins"),
        settings.clone(),
        sandbox.clone(),
        web.clone(),
        stores.clone(),
    )
    .await
    .unwrap();
    Arc::new(plugins)
}
