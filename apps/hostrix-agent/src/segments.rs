//! What applications reach of each other, applied for hostrixd when
//! `[network] between_apps = "restricted"`.
//!
//! hostrixd says which ports each application listens on and may reach
//! (`hostrix_native::broker::Reach`); the agent writes the rules itself
//! (`hostrix_firewall::apps`), for the ports it keeps and no other:
//!
//! - a change is checked by the kernel, applied in one transaction, proved
//!   (the table holds what it must; what answered before still answers),
//!   and taken back when the proof fails (`hostrix_firewall::safe`);
//! - what was last asked is kept in a file, and applied again when the
//!   agent starts: after a reboot the applications are kept apart before
//!   hostrixd is there to say it again;
//! - the user of an application is put in its set as its instances start
//!   (by systemd itself where it can, `NFTSet=`, and by the agent in every
//!   case), and found again from the services that run.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use hostrix_config::HostrixConfig;
use hostrix_contracts::model::InstanceSpec;
use hostrix_contracts::ports::Left;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId};
use hostrix_firewall::Nft;
use hostrix_firewall::apps::{
    APPS_TABLE, Segment, Segments, ensure_script, join_script, valid_key,
};
use hostrix_firewall::safe::{self, All, Dialer, InPlace, Outcome, Proof, StillReached};
use hostrix_native::broker::{Reach, Segmenter};
use hostrix_native::systemd::{UnitHost, instance_of, key_of, uid_of};

/// The file keeping what was last asked, in the state of the agent.
pub const STATE_FILE: &str = "apps-network.json";

/// Whether the agent keeps the applications apart.
pub fn wanted(config: &HostrixConfig) -> bool {
    config.firewall.enabled && config.network.between_apps == "restricted"
}

/// The rules between applications, and what changes them.
#[derive(Debug)]
pub struct Apps {
    nft: Arc<dyn Nft>,
    dialer: Arc<dyn Dialer>,
    /// The ports kept, who reaches all of them, where containers come from.
    base: Segments,
    /// Where what was last asked is kept.
    state: PathBuf,
    /// Where the units of the instances are, and how their users are named.
    units: PathBuf,
    user_prefix: String,
    /// What was last asked; held while the rules change.
    asked: tokio::sync::Mutex<Vec<Reach>>,
}

impl Apps {
    /// The rules for `config`, hostrixd running as the user `hostrixd`.
    pub fn new(
        config: &HostrixConfig,
        hostrixd: u32,
        nft: Arc<dyn Nft>,
        dialer: Arc<dyn Dialer>,
        state_dir: &Path,
        units: impl Into<PathBuf>,
        user_prefix: &str,
    ) -> Self {
        let guarded = vec![
            config.proxy.app_port_start..=config.proxy.app_port_end,
            config.network.service_port_start..=config.network.service_port_end,
            // The databases: reached through the internal network only. Always:
            // they may be turned on without the agent.
            config.databases.port_start..=config.databases.port_end,
        ];
        let base = Segments {
            guarded,
            trusted_users: BTreeSet::from([hostrixd]),
            // Where containers come from: the bridge of the engine, and
            // those of its networks.
            bridges: vec!["docker0".to_owned(), "br-*".to_owned()],
            apps: Vec::new(),
        };
        Apps {
            nft,
            dialer,
            base,
            state: state_dir.join(STATE_FILE),
            units: units.into(),
            user_prefix: user_prefix.to_owned(),
            asked: tokio::sync::Mutex::default(),
        }
    }

    /// What was last asked, from the file; nothing when there is none.
    fn kept(&self) -> HostrixResult<Vec<Reach>> {
        match std::fs::read(&self.state) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                HostrixError::other(format!("{} cannot be read: {e}", self.state.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn keep(&self, apps: &[Reach]) -> HostrixResult<()> {
        if let Some(dir) = self.state.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_vec(apps).map_err(|e| HostrixError::other(e.to_string()))?;
        let partial = self.state.with_extension("json.partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(&partial, &self.state)?;
        Ok(())
    }

    /// The users the services that run belong to, by application: read
    /// from the units of the instances (`User=`) and from systemd.
    async fn running(&self, host: &dyn UnitHost) -> BTreeMap<String, BTreeSet<u32>> {
        let mut users: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        let Ok(entries) = std::fs::read_dir(&self.units) else {
            return users;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(instance) = name.to_str().and_then(instance_of) else {
                continue;
            };
            let Ok(unit) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let prefix = format!("User={}-", self.user_prefix);
            let Some(key) = unit
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))
                .filter(|key| valid_key(key))
            else {
                continue;
            };
            if let Ok(show) = host.show(instance).await
                && let Some(uid) = uid_of(&show)
            {
                users.entry(key.to_owned()).or_default().insert(uid);
            }
        }
        users
    }

    /// The rules for `apps`, checked: only ports the agent keeps.
    fn segments(&self, apps: &[Reach]) -> HostrixResult<Segments> {
        let mut segments = self.base.clone();
        segments.apps = apps
            .iter()
            .map(|app| Segment {
                key: key_of(app.app),
                own: app.own.clone(),
                reach: app.reach.clone(),
                // Filled as instances start: never emptied here.
                users: None,
                addresses: app.addresses.clone(),
            })
            .collect();
        let problems = segments.problems();
        if problems.is_empty() {
            Ok(segments)
        } else {
            Err(HostrixError::invalid(format!(
                "these rules between applications are refused: {}",
                problems.join("; ")
            )))
        }
    }

    /// Puts the rules as `apps` says, the users of the services that run
    /// in them. Taken back, and an error, when they do not hold.
    async fn apply(
        &self,
        apps: &[Reach],
        before: &[Reach],
        host: Option<&dyn UnitHost>,
    ) -> HostrixResult<()> {
        let segments = self.segments(apps)?;
        let now: BTreeSet<String> = segments.apps.iter().map(|a| a.key.clone()).collect();
        let gone: BTreeSet<String> = before
            .iter()
            .map(|app| key_of(app.app))
            .filter(|key| !now.contains(key))
            .collect();
        let mut script = segments.script(&gone);
        if let Some(host) = host {
            for (key, users) in self.running(host).await {
                if let Some(joining) = join_script(&key, &users) {
                    script.push_str(&joining);
                }
            }
        }
        // What these rules name and that answers now must answer after.
        let named: Vec<SocketAddr> = apps
            .iter()
            .flat_map(|app| app.own.iter().chain(&app.reach))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|port| SocketAddr::from(([127, 0, 0, 1], *port)))
            .collect();
        let answered = self.dialer.answering(&named).await.unwrap_or_default();
        let in_place = InPlace {
            nft: self.nft.as_ref(),
            table: APPS_TABLE,
            holding: segments.must_hold(),
        };
        let reached = StillReached {
            dialer: self.dialer.as_ref(),
            answered,
        };
        let proofs: Vec<&dyn Proof> = vec![&in_place, &reached];
        match safe::apply(self.nft.as_ref(), APPS_TABLE, &script, &All(proofs)).await? {
            Outcome::Applied(_) => Ok(()),
            Outcome::RolledBack { why } => Err(HostrixError::Unavailable(format!(
                "the rules between applications were taken back, the ones before are in place: \
                 {why}"
            ))),
        }
    }

    /// At the start of the agent: what was last asked is applied again.
    /// Answers how many applications are kept apart.
    pub async fn restore(&self, host: &dyn UnitHost) -> HostrixResult<usize> {
        let mut asked = self.asked.lock().await;
        let kept = self.kept()?;
        self.apply(&kept, &[], Some(host)).await?;
        *asked = kept;
        Ok(asked.len())
    }

    /// Before an instance of `app` starts: the set of its users is there.
    pub async fn ensure(&self, app: AppId) -> HostrixResult<()> {
        let _changing = self.asked.lock().await;
        match ensure_script(&key_of(app)) {
            Some(script) => self.nft.run(&script).await,
            None => Ok(()),
        }
    }

    /// An instance of `app` runs as `user`: from now on it is one of its
    /// users.
    pub async fn joined(&self, app: AppId, user: u32) -> HostrixResult<()> {
        let _changing = self.asked.lock().await;
        match join_script(&key_of(app), &BTreeSet::from([user])) {
            Some(script) => self.nft.run(&script).await,
            None => Ok(()),
        }
    }

    /// No longer kept apart (`between_apps = "open"`): the table is
    /// removed, if it is there. Answers whether it was.
    pub async fn remove(nft: &dyn Nft) -> HostrixResult<bool> {
        if nft.table(APPS_TABLE).await?.is_none() {
            return Ok(false);
        }
        nft.run(&Segments::removal()).await?;
        Ok(true)
    }
}

#[async_trait]
impl Segmenter for Apps {
    async fn segment(&self, apps: &[Reach]) -> HostrixResult<()> {
        let mut asked = self.asked.lock().await;
        self.apply(apps, &asked, None).await?;
        self.keep(apps)?;
        *asked = apps.to_vec();
        tracing::info!(apps = apps.len(), "rules between applications applied");
        Ok(())
    }
}

/// The services of the instances, each application known to the rules: the
/// set of its users is there before an instance starts, and its user in it
/// once it runs.
#[derive(Debug)]
pub struct KeptApart {
    /// What makes the services.
    pub inner: Arc<dyn UnitHost>,
    /// The rules.
    pub apps: Arc<Apps>,
}

#[async_trait]
impl UnitHost for KeptApart {
    async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()> {
        // Without its set the instance still starts: it reaches nothing of
        // the others, which is the safe side.
        if let Err(error) = self.apps.ensure(spec.app).await {
            tracing::warn!(app = %spec.app, %error, "the set of the users of the application could not be made");
        }
        self.inner.start(spec).await?;
        let user = self
            .inner
            .show(spec.instance)
            .await
            .ok()
            .as_deref()
            .and_then(uid_of);
        match user {
            Some(user) => {
                if let Err(error) = self.apps.joined(spec.app, user).await {
                    tracing::warn!(app = %spec.app, user, %error, "the user of the instance is not known to the rules: it reaches nothing of the others");
                }
            }
            None => tracing::warn!(
                app = %spec.app,
                instance = %spec.instance,
                "systemd does not say which user the instance runs as: it reaches what systemd itself allowed (NFTSet, systemd 255 and later)"
            ),
        }
        Ok(())
    }

    async fn stop(&self, instance: InstanceId) -> HostrixResult<()> {
        self.inner.stop(instance).await
    }

    async fn show(&self, instance: InstanceId) -> HostrixResult<String> {
        self.inner.show(instance).await
    }

    async fn left(&self) -> HostrixResult<Vec<Left>> {
        self.inner.left().await
    }

    // Its user is still in its set: nothing here empties one.
    async fn runs(&self, spec: &InstanceSpec) -> HostrixResult<bool> {
        self.inner.runs(spec).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex;

    use hostrix_contracts::model::{Artifact, ExecutionMode, ResourceLimits};
    use hostrix_core::id::{BuildId, ReleaseId};
    use hostrix_firewall::Recorder;
    use hostrix_native::systemd::{FAKE_UID, FakeSystemctl, LocalUnits, UnitSettings};

    use super::*;

    /// Answers what it is told to; counts what it was asked.
    #[derive(Debug, Default)]
    struct Answers {
        open: Mutex<BTreeSet<u16>>,
        asked: Mutex<Vec<Vec<u16>>>,
    }

    #[async_trait]
    impl Dialer for Answers {
        async fn answering(&self, to: &[SocketAddr]) -> HostrixResult<Vec<SocketAddr>> {
            self.asked
                .lock()
                .unwrap()
                .push(to.iter().map(SocketAddr::port).collect());
            let open = self.open.lock().unwrap();
            Ok(to
                .iter()
                .filter(|address| open.contains(&address.port()))
                .copied()
                .collect())
        }
    }

    struct World {
        dir: tempfile::TempDir,
        kernel: Arc<Recorder>,
        dialer: Arc<Answers>,
        host: Arc<LocalUnits>,
        apps: Arc<Apps>,
    }

    fn world_in(dir: tempfile::TempDir, kernel: Arc<Recorder>) -> World {
        let config = HostrixConfig::default();
        let dialer = Arc::new(Answers::default());
        let settings = UnitSettings {
            user_prefix: "hostrix-app".into(),
            logs: dir.path().join("logs"),
            logs_for: None,
            env_dir: dir.path().join("env"),
            stop_timeout_secs: 30,
            hidden: Vec::new(),
            nft_table: Some(APPS_TABLE.to_owned()),
        };
        let host = Arc::new(LocalUnits::new(
            dir.path().join("units"),
            settings,
            Arc::new(FakeSystemctl::default()),
        ));
        let apps = Arc::new(Apps::new(
            &config,
            997,
            kernel.clone(),
            dialer.clone(),
            &dir.path().join("state"),
            dir.path().join("units"),
            "hostrix-app",
        ));
        World {
            dir,
            kernel,
            dialer,
            host,
            apps,
        }
    }

    fn world() -> World {
        world_in(tempfile::tempdir().unwrap(), Arc::new(Recorder::default()))
    }

    fn reach(app: AppId, own: &[u16], reach: &[u16]) -> Reach {
        Reach {
            app,
            own: own.iter().copied().collect(),
            reach: reach.iter().copied().collect(),
            addresses: BTreeSet::new(),
        }
    }

    fn spec(dir: &Path, app: AppId, port: u16) -> InstanceSpec {
        InstanceSpec {
            listens: None,
            placement: Default::default(),
            instance: InstanceId::new(),
            app,
            release: ReleaseId::new(),
            artifact: Artifact {
                build: BuildId::new(),
                location: dir.display().to_string(),
                sha256: "ab".repeat(32),
                mode: ExecutionMode::Native,
                start_command: Some("./server".into()),
            },
            port,
            env: BTreeMap::new(),
            limits: ResourceLimits::default(),
            volumes: Vec::new(),
            secrets: BTreeSet::new(),
        }
    }

    #[test]
    fn only_asked_with_the_firewall_and_the_setting() {
        let mut config = HostrixConfig::default();
        assert!(!wanted(&config), "open by default");
        config.network.between_apps = "restricted".into();
        assert!(!wanted(&config), "the firewall is off");
        config.firewall.enabled = true;
        assert!(wanted(&config));
    }

    #[tokio::test]
    async fn what_hostrixd_asks_becomes_rules_for_the_ports_kept_only() {
        let w = world();
        let (shop, api) = (AppId::new(), AppId::new());
        let asked = [reach(shop, &[41007], &[40002]), reach(api, &[41008], &[])];
        w.apps.segment(&asked).await.unwrap();
        let table = w.kernel.table(APPS_TABLE).await.unwrap().unwrap();
        let key = key_of(shop);
        for line in [
            "add element inet hostrix_apps guarded { 41000-41999, 40000-40999, 43000-43099 }"
                .to_owned(),
            "add rule inet hostrix_apps out meta skuid { 0, 997 } accept".to_owned(),
            format!("add element inet hostrix_apps own_{key} {{ 41007 }}"),
            format!("add element inet hostrix_apps reach_{key} {{ 40002 }}"),
            format!(
                "add rule inet hostrix_apps out meta skuid @u_{key} th dport @reach_{key} accept"
            ),
            "add rule inet hostrix_apps out reject".to_owned(),
        ] {
            assert!(table.contains(&line), "{line}\n{table}");
        }
        // The sets systemd fills are never emptied.
        assert!(!table.contains(&format!("flush set inet hostrix_apps u_{key}")));
        // What comes from the containers goes through their own chain.
        assert!(
            table.contains("add rule inet hostrix_apps in iifname \"br-*\" jump containers"),
            "{table}"
        );
        // Kept for the next start of the agent.
        let kept: Vec<Reach> = serde_json::from_slice(
            &std::fs::read(w.dir.path().join("state").join(STATE_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(kept, asked);

        // A port the agent does not keep (SSH, the database of someone) is
        // refused, and nothing changes.
        let scripts = w.kernel.scripts().len();
        for wrong in [reach(shop, &[22], &[]), reach(shop, &[], &[5432])] {
            let error = w.apps.segment(&[wrong]).await.unwrap_err();
            assert_eq!(error.kind(), hostrix_core::ErrorKind::InvalidInput);
            assert!(
                error.to_string().contains("is not one of the ports kept"),
                "{error}"
            );
        }
        assert_eq!(w.kernel.scripts().len(), scripts);

        // An application no longer named: its sets go.
        w.apps.segment(&asked[..1]).await.unwrap();
        let last = w.kernel.scripts().pop().unwrap();
        assert!(last.contains(&format!("delete set inet hostrix_apps u_{}", key_of(api))));
        assert!(!last.contains(&format!("delete set inet hostrix_apps u_{key}")));
    }

    #[tokio::test]
    async fn rules_that_do_not_hold_are_taken_back_and_said() {
        let w = world();
        let shop = AppId::new();
        w.dialer.open.lock().unwrap().extend([41007, 40002]);
        w.apps.segment(&[reach(shop, &[41007], &[])]).await.unwrap();
        let before = w.kernel.table(APPS_TABLE).await.unwrap();
        // Only what the new rules name is tried.
        assert_eq!(w.dialer.asked.lock().unwrap().last().unwrap(), &[41007]);

        // The kernel does not take them: nothing changes, nothing is kept.
        w.kernel.refuse_holding("{ 40002 }");
        let refused = w.apps.segment(&[reach(shop, &[41007], &[40002])]).await;
        let said = refused.unwrap_err().to_string();
        assert!(said.contains("refused before anything changed"), "{said}");
        assert_eq!(w.kernel.table(APPS_TABLE).await.unwrap(), before);
        let kept: Vec<Reach> = serde_json::from_slice(
            &std::fs::read(w.dir.path().join("state").join(STATE_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(kept, [reach(shop, &[41007], &[])]);
    }

    /// Answers once, then no more: as an instance the new rules cut.
    #[derive(Debug, Default)]
    struct OnlyBefore(Mutex<u32>);

    #[async_trait]
    impl Dialer for OnlyBefore {
        async fn answering(&self, to: &[SocketAddr]) -> HostrixResult<Vec<SocketAddr>> {
            let mut times = self.0.lock().unwrap();
            *times += 1;
            Ok(if *times % 2 == 1 {
                to.to_vec()
            } else {
                Vec::new()
            })
        }
    }

    #[tokio::test]
    async fn what_answered_before_must_answer_after() {
        let dir = tempfile::tempdir().unwrap();
        let kernel = Arc::new(Recorder::default());
        let shop = AppId::new();
        // Rules already in place.
        let first = world_in(tempfile::tempdir().unwrap(), kernel.clone());
        first
            .apps
            .segment(&[reach(shop, &[41001], &[])])
            .await
            .unwrap();
        let before = kernel.table(APPS_TABLE).await.unwrap().unwrap();

        let apps = Apps::new(
            &HostrixConfig::default(),
            997,
            kernel.clone(),
            Arc::new(OnlyBefore::default()),
            dir.path(),
            dir.path().join("units"),
            "hostrix-app",
        );
        let error = apps
            .segment(&[reach(shop, &[41007], &[])])
            .await
            .unwrap_err();
        assert_eq!(error.kind(), hostrix_core::ErrorKind::Unavailable);
        let said = error.to_string();
        assert!(said.contains("were taken back"), "{said}");
        assert!(said.contains("127.0.0.1:41007 no longer answers"), "{said}");
        // The rules before, as they were; nothing kept of the new ones.
        assert_eq!(kernel.table(APPS_TABLE).await.unwrap().unwrap(), before);
        assert!(!dir.path().join(STATE_FILE).exists());
    }

    #[tokio::test]
    async fn the_user_of_an_instance_joins_its_application_and_is_found_again() {
        let w = world();
        let shop = AppId::new();
        let key = key_of(shop);
        let kept_apart = KeptApart {
            inner: w.host.clone(),
            apps: w.apps.clone(),
        };
        let spec = spec(w.dir.path(), shop, 41007);
        kept_apart.start(&spec).await.unwrap();
        let scripts = w.kernel.scripts();
        // The set first (before the unit starts), then its user.
        assert_eq!(
            scripts[0],
            format!(
                "table inet hostrix_apps\nadd set inet hostrix_apps u_{key} {{ typeof meta skuid; }}\n"
            )
        );
        assert!(scripts[1].ends_with(&format!(
            "add element inet hostrix_apps u_{key} {{ {FAKE_UID} }}\n"
        )));
        // The unit names the set for systemd to fill it too.
        let unit = std::fs::read_dir(w.dir.path().join("units"))
            .unwrap()
            .flatten()
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .next()
            .unwrap();
        assert!(
            unit.contains(&format!("NFTSet=user:inet:hostrix_apps:u_{key}")),
            "{unit}"
        );

        // hostrixd says who reaches what; then the agent starts again (a
        // reboot: the kernel holds nothing).
        w.apps
            .segment(&[reach(shop, &[41007], &[40002])])
            .await
            .unwrap();
        let World { dir, host, .. } = w;
        let again = world_in(dir, Arc::new(Recorder::default()));
        assert_eq!(again.apps.restore(host.as_ref()).await.unwrap(), 1);
        let table = again.kernel.table(APPS_TABLE).await.unwrap().unwrap();
        assert!(table.contains(&format!(
            "add element inet hostrix_apps reach_{key} {{ 40002 }}"
        )));
        // The user of the service that runs is found again.
        assert!(
            table.contains(&format!(
                "add element inet hostrix_apps u_{key} {{ {FAKE_UID} }}"
            )),
            "{table}"
        );

        // Stopped: not found any more.
        kept_apart.stop(spec.instance).await.unwrap();
        assert!(again.apps.running(host.as_ref()).await.is_empty());

        // Open again: the table goes.
        assert!(Apps::remove(again.kernel.as_ref()).await.unwrap());
        assert_eq!(again.kernel.table(APPS_TABLE).await.unwrap(), None);
        assert!(!Apps::remove(again.kernel.as_ref()).await.unwrap());
    }
}
