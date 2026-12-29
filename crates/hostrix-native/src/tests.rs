use std::collections::BTreeMap;
use std::sync::Arc;

use hostrix_contracts::model::{Artifact, ExecutionMode, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::ManualClock;
use hostrix_core::id::{AppId, BuildId, ReleaseId};

use super::*;

struct World {
    _dir: tempfile::TempDir,
    artifact: PathBuf,
    runtime: NativeRuntime,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let artifact = dir.path().join("artifact");
    std::fs::create_dir_all(&artifact).unwrap();
    std::fs::write(artifact.join("hello.txt"), "from the artifact").unwrap();
    let runtime = NativeRuntime::new(dir.path().join("logs"), Arc::new(ManualClock::default()));
    World {
        _dir: dir,
        artifact,
        runtime,
    }
}

fn spec(world: &World, command: &str, port: u16) -> InstanceSpec {
    InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app: AppId::new(),
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: world.artifact.display().to_string(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some(command.to_owned()),
        },
        port,
        env: BTreeMap::from([
            ("GREETING".to_owned(), "bonjour".to_owned()),
            ("PORT".to_owned(), "1".to_owned()),
        ]),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    }
}

async fn log_contains(runtime: &NativeRuntime, instance: InstanceId, text: &str) -> String {
    for _ in 0..200 {
        let log = std::fs::read_to_string(runtime.log_file(instance)).unwrap_or_default();
        if log.contains(text) {
            return log;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{text:?} never reached the log");
}

async fn state_becomes(runtime: &NativeRuntime, instance: InstanceId, state: InstanceState) {
    for _ in 0..300 {
        if runtime.status(instance).await.unwrap().state == state {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the instance never became {state:?}");
}

#[tokio::test]
async fn the_command_runs_with_its_variables_in_the_artifact() {
    let world = world();
    let spec = spec(
        &world,
        "echo \"$GREETING $PORT $HOST core=$(ulimit -c)\"; cat hello.txt; echo; echo oops >&2; \
         exec sleep 30",
        41005,
    );
    let status = world.runtime.start(&spec, &NullLogs).await.unwrap();
    assert_eq!(status.state, InstanceState::Starting);
    let pid: u32 = status.handle.unwrap().parse().unwrap();
    assert!(pid > 1);
    let log = log_contains(&world.runtime, spec.instance, "oops").await;
    assert!(
        log.contains("bonjour 41005 127.0.0.1 core=0"),
        "PORT is the one given, and no core dump is written: {log}"
    );
    assert!(log.contains("from the artifact"));

    let stopped = world.runtime.stop(spec.instance, 5).await.unwrap();
    assert_eq!(stopped.state, InstanceState::Stopped);
    assert!(
        world.runtime.start(&spec, &NullLogs).await.is_ok(),
        "it can start again once stopped"
    );
    world.runtime.stop(spec.instance, 5).await.unwrap();
}

#[tokio::test]
async fn an_end_without_an_error_is_no_crash() {
    let world = world();
    let spec = spec(&world, "exit 0", 41016);
    world.runtime.start(&spec, &NullLogs).await.unwrap();
    state_becomes(&world.runtime, spec.instance, InstanceState::Stopped).await;
}

#[tokio::test]
async fn an_unexpected_exit_is_a_crash_with_its_code() {
    let world = world();
    let spec = spec(&world, "echo starting; exit 3", 41006);
    world.runtime.start(&spec, &NullLogs).await.unwrap();
    state_becomes(&world.runtime, spec.instance, InstanceState::Crashed).await;
    assert_eq!(world.runtime.exit_code(spec.instance), Some(3));
    let status = world.runtime.stop(spec.instance, 1).await.unwrap();
    assert_eq!(
        status.state,
        InstanceState::Crashed,
        "stopping a crashed instance changes nothing"
    );
}

#[tokio::test]
async fn a_graceful_stop_lets_the_application_finish() {
    let world = world();
    let spec = spec(
        &world,
        "trap 'echo bye; exit 0' TERM; echo ready; while true; do sleep 0.05; done",
        41007,
    );
    world.runtime.start(&spec, &NullLogs).await.unwrap();
    log_contains(&world.runtime, spec.instance, "ready").await;
    let status = world.runtime.stop(spec.instance, 5).await.unwrap();
    assert_eq!(status.state, InstanceState::Stopped);
    log_contains(&world.runtime, spec.instance, "bye").await;
}

#[tokio::test]
async fn an_application_ignoring_sigterm_is_killed_after_the_grace_period() {
    let world = world();
    let spec = spec(&world, "trap '' TERM; echo stubborn; sleep 30", 41008);
    world.runtime.start(&spec, &NullLogs).await.unwrap();
    log_contains(&world.runtime, spec.instance, "stubborn").await;
    let started = std::time::Instant::now();
    let status = world.runtime.stop(spec.instance, 1).await.unwrap();
    assert_eq!(status.state, InstanceState::Stopped);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_secs(8),
        "{waited:?}"
    );
}

#[tokio::test]
async fn what_cannot_start_is_refused() {
    let world = world();
    let mut no_command = spec(&world, "true", 41009);
    no_command.artifact.start_command = None;
    assert!(world.runtime.start(&no_command, &NullLogs).await.is_err());
    let mut no_folder = spec(&world, "true", 41009);
    no_folder.artifact.location = "/nonexistent/artifact".into();
    assert!(world.runtime.start(&no_folder, &NullLogs).await.is_err());
    let running = spec(&world, "sleep 30", 41009);
    world.runtime.start(&running, &NullLogs).await.unwrap();
    assert!(
        world.runtime.start(&running, &NullLogs).await.is_err(),
        "already running"
    );
    world.runtime.stop(running.instance, 1).await.unwrap();
}

#[tokio::test]
async fn it_works_behind_the_common_layer() {
    use hostrix_contracts::events::NoEvents;
    use hostrix_runtime::Instances;
    let world = world();
    let instances = Instances::new(
        Arc::new(world.runtime.clone()),
        Arc::new(NoEvents),
        Arc::new(ManualClock::default()),
    );
    let spec = spec(&world, "exec sleep 30", 41020);
    instances.start(&spec, &NullLogs).await.unwrap();
    instances.health(spec.instance, true).unwrap();
    let stopped = instances
        .stop(spec.instance, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(stopped.status.state, InstanceState::Stopped);
}

mod systemd {
    use super::*;
    use crate::systemd::*;

    fn settings(root: &Path) -> UnitSettings {
        UnitSettings {
            user_prefix: "hostrix-app".into(),
            logs: root.join("logs"),
            logs_for: None,
            env_dir: root.join("run"),
            stop_timeout_secs: 30,
            hidden: vec![root.join("db"), "/etc/hostrix".into()],
            nft_table: None,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_logs_are_made_for_hostrixd_to_read_and_go_with_their_instances() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        let world = world();
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let group = std::fs::metadata(&logs).unwrap().gid();
        let units = LocalUnits::new(
            root.path().join("units"),
            UnitSettings {
                logs_for: Some(group),
                ..settings(root.path())
            },
            Arc::new(FakeSystemctl::default()),
        );
        let first = limited(&world, "./server");
        units.start(&first).await.unwrap();
        let file = |spec: &InstanceSpec| logs.join(format!("{}.log", spec.instance));
        let made = std::fs::metadata(file(&first)).unwrap();
        // hostrixd reads it, and empties it once it is long.
        assert_eq!((made.mode() & 0o777, made.gid()), (0o660, group));
        assert_eq!(made.permissions().mode() & 0o007, 0, "nobody else reads it");

        // Gone, its last line still to be read; then for long enough.
        units.stop(first.instance).await.unwrap();
        let second = limited(&world, "./server");
        units.start(&second).await.unwrap();
        assert!(file(&first).exists());
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        for spec in [&first, &second] {
            std::fs::File::options()
                .append(true)
                .open(file(spec))
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        units.start(&limited(&world, "./server")).await.unwrap();
        assert!(!file(&first).exists(), "the instance is gone for a while");
        assert!(file(&second).exists(), "it runs, and says nothing");
    }

    fn limited(world: &World, command: &str) -> InstanceSpec {
        let mut spec = spec(world, command, 41050);
        spec.limits = ResourceLimits {
            cpu_millis: Some(1500),
            memory_mib: Some(512),
            timeout_secs: None,
        };
        spec.env
            .insert("DATABASE_URL".into(), "postgres://u:p@db/shop".into());
        spec.env
            .insert("QUOTED".into(), "say \"hi\" $HOME\nnext".into());
        spec
    }

    #[test]
    fn a_command_run_once_is_not_run_again() {
        let world = world();
        let mut spec = limited(&world, "./migrate");
        let process = hostrix_contracts::model::PROCESS_VARIABLE.to_owned();
        let once = hostrix_contracts::model::BEFORE_RELEASE.to_owned();
        spec.env.insert(process, once);
        let unit = unit(&spec, &settings(Path::new("/var/lib/hostrix"))).unwrap();
        assert!(unit.contains("Restart=no\n"), "{unit}");
    }

    #[test]
    fn the_unit_carries_the_command_the_limits_and_the_hardening() {
        let world = world();
        let spec = limited(&world, "./server --port $PORT --pct 50%");
        let unit = unit(&spec, &settings(Path::new("/var/lib/hostrix"))).unwrap();
        for expected in [
            "[Service]",
            "DynamicUser=yes",
            &format!("User={}", user_of("hostrix-app", spec.app)),
            &format!("BindReadOnlyPaths={}:/app", world.artifact.display()),
            "WorkingDirectory=/app",
            &format!(
                "StateDirectory=hostrix-apps/{}",
                user_of("hostrix-app", spec.app)
            ),
            &format!("EnvironmentFile=/var/lib/hostrix/run/{}.env", spec.instance),
            "ExecStart=/bin/sh -c \"./server --port $$PORT --pct 50%%\"",
            "Restart=on-failure",
            "KillMode=control-group",
            "TimeoutStopSec=30",
            &format!(
                "StandardOutput=append:/var/lib/hostrix/logs/{}.log",
                spec.instance
            ),
            "CPUQuota=150%",
            "MemoryMax=512M",
            "MemorySwapMax=0",
            "LimitCORE=0",
            "NoNewPrivileges=yes",
            "CapabilityBoundingSet=",
            "PrivateTmp=yes",
            "ProtectSystem=strict",
            "ProtectProc=invisible",
            "SystemCallFilter=@system-service",
            "RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX",
            "InaccessiblePaths=-/var/lib/hostrix/db",
            "InaccessiblePaths=-/etc/hostrix",
            "WantedBy=hostrix-apps.target",
        ] {
            assert!(
                unit.lines().any(|l| l == expected),
                "{expected:?} missing in:\n{unit}"
            );
        }
        // Its user is not put in a set of the firewall unless asked.
        assert!(!unit.contains("NFTSet="), "{unit}");
        let kept_apart = UnitSettings {
            nft_table: Some("hostrix_apps".into()),
            ..settings(Path::new("/var/lib/hostrix"))
        };
        let with_set = crate::systemd::unit(&spec, &kept_apart).unwrap();
        let key = key_of(spec.app);
        assert_eq!(key.len(), 16);
        assert!(
            key.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(
            with_set
                .lines()
                .any(|l| l == format!("NFTSet=user:inet:hostrix_apps:u_{key}")),
            "{with_set}"
        );
        assert!(user_of("hostrix-app", spec.app).ends_with(&key));
        assert!(
            !unit.contains("postgres://"),
            "no secret in the unit, anyone can read it"
        );
        assert!(
            !unit.contains("ReadWritePaths"),
            "the artifact is read-only: an application writes in its state folder or /tmp"
        );
        // A user per application: the same for its instances, another for
        // another application, a valid Linux name.
        let user = user_of("hostrix-app", spec.app);
        assert_eq!(user, user_of("hostrix-app", spec.app));
        assert_ne!(user, user_of("hostrix-app", hostrix_core::id::AppId::new()));
        assert!(
            user.len() <= 32 && user.starts_with("hostrix-app-"),
            "{user}"
        );
        assert_eq!(
            unit_name(spec.instance),
            format!("hostrix-{}.service", spec.instance)
        );
    }

    #[test]
    fn variables_go_to_their_own_file_escaped() {
        let world = world();
        let spec = limited(&world, "./server");
        let env = env_file(&spec).unwrap();
        assert!(
            env.contains("PORT=\"41050\"\n"),
            "the port given wins: {env}"
        );
        assert!(env.contains("HOST=\"127.0.0.1\"\n"));
        assert!(env.contains("DATABASE_URL=\"postgres://u:p@db/shop\"\n"));
        assert!(
            env.contains("QUOTED=\"say \\\"hi\\\" \\$HOME\\nnext\"\n"),
            "{env}"
        );
        assert!(!env.contains("PATH="), "{env}");
        // The programs the project installed for itself, where the unit has it.
        std::fs::create_dir_all(world.artifact.join(".python/bin")).unwrap();
        let env = env_file(&spec).unwrap();
        assert!(
            env.contains("PATH=\"/app/.python/bin:/app/node_modules/.bin:/"),
            "{env}"
        );
        assert!(env.contains("PYTHONUSERBASE=\"/app/.python\"\n"), "{env}");
        let mut bad = spec.clone();
        bad.env.insert("BAD NAME".into(), "x".into());
        assert!(env_file(&bad).is_err());
    }

    #[test]
    fn line_breaks_cannot_inject_directives() {
        let world = world();
        let spec = spec(&world, "./server\nExecStartPre=/bin/rm -rf /", 41051);
        assert!(unit(&spec, &settings(Path::new("/x"))).is_err());
    }

    #[test]
    fn states_are_read_from_systemctl_show() {
        assert_eq!(
            state_of("ActiveState=active\nSubState=running\nMainPID=812\nNRestarts=2\n"),
            (InstanceState::Starting, Some(812), 2)
        );
        assert_eq!(
            state_of("ActiveState=failed\nMainPID=0\n").0,
            InstanceState::Crashed
        );
        assert_eq!(
            state_of("ActiveState=deactivating\n").0,
            InstanceState::Stopping
        );
        assert_eq!(state_of("ActiveState=inactive\nMainPID=0").1, None);
    }

    #[tokio::test]
    async fn instances_run_as_services() {
        use hostrix_contracts::events::NoEvents;
        use hostrix_runtime::Instances;

        let world = world();
        let root = tempfile::tempdir().unwrap();
        let systemctl = Arc::new(FakeSystemctl::default());
        let runtime = SystemdRuntime::new(
            Arc::new(LocalUnits::new(
                root.path().join("units"),
                settings(root.path()),
                systemctl.clone(),
            )),
            Arc::new(ManualClock::default()),
        );
        let instances = Instances::new(
            Arc::new(runtime),
            Arc::new(NoEvents),
            Arc::new(ManualClock::default()),
        );
        let spec = limited(&world, "./server");
        let name = unit_name(spec.instance);

        let started = instances.start(&spec, &NullLogs).await.unwrap();
        assert_eq!(started.status.state, InstanceState::Starting);
        assert_eq!(started.status.handle.as_deref(), Some("4242"));
        let unit_path = root.path().join("units").join(&name);
        assert!(
            std::fs::read_to_string(&unit_path)
                .unwrap()
                .contains("ExecStart=/bin/sh -c \"./server\"")
        );
        let env_path = root
            .path()
            .join("run")
            .join(format!("{}.env", spec.instance));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&env_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the variables are private");
        }
        assert_eq!(
            systemctl.calls()[..3],
            [
                "daemon-reload".to_owned(),
                format!("enable {name}"),
                format!("start {name}")
            ]
        );

        instances.health(spec.instance, true).unwrap();
        assert_eq!(
            instances.refresh(spec.instance).await.unwrap().status.state,
            InstanceState::Running
        );
        systemctl.crash(&name);
        let crashed = instances.refresh(spec.instance).await.unwrap();
        assert_eq!(crashed.status.state, InstanceState::Crashed);
        assert_eq!(crashed.status.restarts, 1);

        let restarted = instances.start(&spec, &NullLogs).await.unwrap();
        let stopped = instances
            .stop(restarted.id, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(stopped.status.state, InstanceState::Stopped);
        assert!(
            !unit_path.exists() && !env_path.exists(),
            "nothing left behind"
        );
        assert!(systemctl.calls().contains(&format!("disable {name}")));
    }

    #[tokio::test]
    async fn hostrixd_asks_the_agent_which_writes_the_unit_itself() {
        use crate::broker::{AgentUnits, Reach, Segmenter, bind, serve};

        /// Keeps what it was asked.
        #[derive(Debug, Default)]
        struct Asked(std::sync::Mutex<Vec<Vec<Reach>>>);

        #[async_trait::async_trait]
        impl Segmenter for Asked {
            async fn segment(&self, apps: &[Reach]) -> HostrixResult<()> {
                self.0.lock().unwrap().push(apps.to_vec());
                Ok(())
            }
        }

        let world = world();
        let root = tempfile::tempdir().unwrap();
        let systemctl = Arc::new(FakeSystemctl::default());
        let host = Arc::new(LocalUnits::new(
            root.path().join("units"),
            settings(root.path()),
            systemctl.clone(),
        ));
        let socket = root.path().join("run/units.sock");
        let listener = bind(&socket).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o660);
        }
        let me = my_uid(root.path());
        let segmenter = Arc::new(Asked::default());
        let serving = tokio::spawn(serve(
            listener,
            host.clone(),
            Some(segmenter.clone()),
            Some(me),
        ));
        let logs = root.path().join("logs");
        let agent = AgentUnits::new(&socket).with_logs(&logs);
        let mut spec = limited(&world, "./server");
        let process = hostrix_contracts::model::PROCESS_VARIABLE.to_owned();
        spec.env.insert(process, "queue".into());
        let name = unit_name(spec.instance);

        agent.start(&spec).await.unwrap();
        let written = std::fs::read_to_string(root.path().join("units").join(&name)).unwrap();
        assert!(written.contains("DynamicUser=yes"), "{written}");
        // What it says goes to a file made here, not by root: readable.
        assert!(logs.join(format!("{}.log", spec.instance)).is_file());
        assert!(
            agent
                .show(spec.instance)
                .await
                .unwrap()
                .contains("ActiveState=active")
        );
        // The next hostrixd finds it, and knows it for its own: not one that
        // would be written otherwise, nor one that does not run.
        let left = hostrix_contracts::ports::Left {
            instance: spec.instance,
            mode: hostrix_contracts::model::ExecutionMode::Native,
            app: Some(spec.app),
            release: Some(spec.release),
            port: Some(spec.port),
            process: Some("queue".into()),
        };
        assert_eq!(agent.left().await.unwrap(), [left]);
        let mut same = spec.clone();
        same.env.insert("SINCE".into(), "then".into());
        assert!(
            agent.runs(&same).await.unwrap(),
            "its variables are its own"
        );
        let mut other = spec.clone();
        other.limits.memory_mib = Some(7);
        assert!(!agent.runs(&other).await.unwrap());
        systemctl.crash(&name);
        assert!(!agent.runs(&spec).await.unwrap());
        // One written by a version that said nothing of it.
        let old = hostrix_core::id::InstanceId::new();
        std::fs::write(root.path().join("units").join(unit_name(old)), "[Unit]\n").unwrap();
        std::fs::write(root.path().join("units/hostrix-agent.service"), "").unwrap();
        let found = agent.left().await.unwrap();
        let unknown = found.iter().find(|one| one.instance == old).unwrap();
        assert_eq!((found.len(), unknown.app, unknown.port), (2, None, None));
        agent.stop(old).await.unwrap();
        agent.stop(spec.instance).await.unwrap();
        assert!(agent.left().await.unwrap().is_empty());
        assert!(
            agent
                .show(spec.instance)
                .await
                .unwrap()
                .contains("ActiveState=inactive")
        );

        // The user of a service is known while it runs.
        assert_eq!(uid_of("ActiveState=active\nUID=61500\n"), Some(FAKE_UID));
        assert_eq!(uid_of("ActiveState=inactive\nUID=[not set]\n"), None);
        assert_eq!(uid_of("UID=4294967295\n"), None);
        assert_eq!(uid_of("ActiveState=active\n"), None);

        // Who reaches what is asked the same way: ports, never a rule.
        let reach = Reach {
            app: spec.app,
            own: [41050].into(),
            reach: [40001].into(),
            addresses: ["172.18.0.7".parse().unwrap()].into(),
        };
        agent.segment(std::slice::from_ref(&reach)).await.unwrap();
        assert_eq!(*segmenter.0.lock().unwrap(), [vec![reach.clone()]]);
        let mut raw = tokio::net::UnixStream::connect(&socket).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(
            &mut raw,
            format!(
                "{{\"op\":\"network\",\"apps\":[{{\"app\":\"{}\",\"rule\":\"accept\"}}]}}\n",
                spec.app
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::shutdown(&mut raw).await.unwrap();
        let mut answer = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut raw, &mut answer)
            .await
            .unwrap();
        assert!(answer.contains("not a request"), "{answer}");

        // What the agent refuses: a unit that would break, or anything but a request.
        let mut broken = spec.clone();
        broken.artifact.start_command = Some("./x\nUser=root".into());
        let error = agent.start(&broken).await.unwrap_err().to_string();
        assert!(error.contains("line break"), "{error}");
        let mut raw = tokio::net::UnixStream::connect(&socket).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(
            &mut raw,
            b"{\"op\":\"write_unit\",\"text\":\"[Service]\"}\n",
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::shutdown(&mut raw).await.unwrap();
        let mut answer = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut raw, &mut answer)
            .await
            .unwrap();
        assert!(answer.contains("not a request"), "{answer}");
        serving.abort();

        // Another user: refused, whatever it asks.
        let listener = bind(&socket).unwrap();
        let serving = tokio::spawn(serve(
            listener,
            Arc::new(LocalUnits::new(
                root.path().join("units"),
                settings(root.path()),
                systemctl,
            )),
            Some(segmenter.clone()),
            Some(me.wrapping_add(1)),
        ));
        let error = agent.show(spec.instance).await.unwrap_err().to_string();
        assert!(error.contains("may not ask for services"), "{error}");
        let error = agent.segment(&[]).await.unwrap_err().to_string();
        assert!(error.contains("may not ask for services"), "{error}");
        serving.abort();

        // An agent that does not keep applications apart says so.
        let listener = bind(&socket).unwrap();
        let serving = tokio::spawn(serve(listener, host, None, Some(me)));
        let error = agent.segment(&[reach]).await.unwrap_err().to_string();
        assert!(error.contains("not kept apart on this server"), "{error}");
        assert_eq!(
            segmenter.0.lock().unwrap().len(),
            1,
            "nothing more was asked"
        );
        serving.abort();

        // No agent: said so.
        let error = AgentUnits::new(root.path().join("none.sock"))
            .show(spec.instance)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("hostrix-agent does not answer"), "{error}");
    }

    /// The uid of this process, read from a file it made.
    fn my_uid(dir: &Path) -> u32 {
        use std::os::unix::fs::MetadataExt as _;
        let probe = dir.join("uid-probe");
        std::fs::write(&probe, b"").unwrap();
        std::fs::metadata(&probe).unwrap().uid()
    }
}
