//! A container for real, on the Docker of this computer. Only when
//! `HOSTRIX_DOCKER` is `1`.
#![allow(missing_docs, clippy::unwrap_used)]

use std::os::unix::fs::{MetadataExt as _, chown};
use std::sync::Arc;
use std::time::Duration;

use hostrix_container::{
    BuildLimits, ContainerEngine as _, ContainerRuntime, DOCKER_SOCKET, DockerEngine, image,
};
use hostrix_contracts::model::{
    Artifact, ExecutionMode, InstanceSpec, ResourceLimits, VolumeMount,
};
use hostrix_contracts::ports::{NullLogs, Runtime as _};
use hostrix_core::clock::SystemClock;
use hostrix_core::id::{AppId, BuildId, InstanceId, ReleaseId};
use hostrix_storage::Storage;

fn alpine(app: AppId, port: u16, command: &str) -> InstanceSpec {
    InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app,
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: "docker.io/library/alpine:3".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Container,
            start_command: Some(command.into()),
        },
        port,
        env: Default::default(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    }
}

/// A server without any privilege makes the volume, the application writes
/// there, then the server reads it, replaces it and removes it.
#[tokio::test]
async fn an_application_writes_in_its_volume_and_the_server_keeps_it() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1 << 30).owned_by(10001, 10001);
    let app = AppId::new();
    let folder = storage.ensure(app, "data").unwrap();
    if std::fs::metadata(dir.path()).unwrap().uid() == 0 {
        // Root could give it to 10001: as for the service, it is not.
        chown(&folder, Some(4242), Some(4242)).unwrap();
    }
    let mut spec = alpine(
        app,
        32_300,
        "mkdir -p /data/orders && id -u > /data/orders/one && exec sleep 60",
    );
    spec.volumes = vec![VolumeMount {
        name: "data".into(),
        path: "/data".into(),
    }];
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    let runtime =
        ContainerRuntime::new(engine, Arc::new(SystemClock)).with_storage(storage.clone());
    runtime.start(&spec, &NullLogs).await.unwrap();
    let written = folder.join("orders/one");
    for _ in 0..100 {
        if std::fs::read_to_string(&written).is_ok_and(|text| text.ends_with('\n')) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let who = std::fs::read_to_string(&written);
    runtime.stop(spec.instance, 1).await.unwrap();
    let owner = std::fs::metadata(&folder).unwrap().uid();
    assert_eq!(who.unwrap().trim(), owner.to_string());
    let put_back = |new: &std::path::Path| Ok(std::fs::write(new.join("two"), "2")?);
    storage.replace(app, "data", put_back).unwrap();
    assert!(!written.exists() && folder.join("two").exists());
    assert!(storage.remove(app, "data").unwrap());
}

/// As most Dockerfiles are written: root, a port of their own; or a user that
/// has a name.
#[tokio::test]
async fn an_image_made_for_root_runs_without_it() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(SystemClock));
    let serve = "CMD id -u > /srv/www/index.html && exec httpd -f -p 80 -h /srv/www\n";
    let from = "FROM docker.io/library/busybox:stable\nRUN mkdir -p /srv/www && \
                echo no > /srv/www/index.html\nWORKDIR /srv\nEXPOSE 80\n";
    let named = "RUN adduser -D -u 1234 web && chown -R web /srv\nUSER web\n";
    for (port, user, expected) in [(32_302, "", "10001"), (32_303, named, "1234")] {
        let project = tempfile::tempdir().unwrap();
        let text = format!("{from}{user}{serve}");
        std::fs::write(project.path().join("Dockerfile"), text).unwrap();
        let mut plan = hostrix_manifest::plan_for(project.path()).unwrap();
        plan.take_from_image(project.path()).unwrap();
        let mut spec = alpine(AppId::new(), port, "");
        let image = image::tag(spec.app, spec.artifact.build);
        image::build(
            engine.as_ref(),
            project.path(),
            &plan,
            &[],
            &image,
            &hostrix_container::BuildAsked::default(),
            &NullLogs,
        )
        .await
        .unwrap();
        spec.artifact.location = image.clone();
        spec.artifact.start_command = None;
        spec.listens = plan.port;
        runtime.start(&spec, &NullLogs).await.unwrap();
        let mut said = String::new();
        for _ in 0..50 {
            let ran = ["wget", "-qO-", "http://127.0.0.1:80/"].map(str::to_owned);
            let name = format!("hostrix-{}", spec.instance);
            said = (engine.run_in(&name, &ran, &[]).await)
                .map(|ran| String::from_utf8_lossy(&ran.out).into_owned())
                .unwrap_or_default();
            if said.trim() == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let published = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
        runtime.stop(spec.instance, 0).await.unwrap();
        engine.remove_image(&image).await.unwrap();
        assert_eq!((said.trim(), published), (expected, true));
    }
}

/// hostrixd restarts: what the engine says of the container is enough to take
/// it back, and what it wrote is written down once.
#[tokio::test]
async fn a_container_outlives_what_started_it() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    let runtime = || {
        ContainerRuntime::new(engine.clone(), Arc::new(SystemClock))
            .with_logs(dir.path().join("logs"))
            .with_secrets_dir(dir.path().join("secrets"))
    };
    let counting = "i=0; while true; do i=$((i+1)); echo \"line $i\"; sleep 0.2; done";
    let mut spec = alpine(AppId::new(), 32_301, counting);
    spec.env.insert("API_TOKEN".into(), "0123".into());
    spec.secrets.insert("API_TOKEN".into());
    spec.limits.memory_mib = Some(64);

    // The run before, gone with what it was following.
    let before = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (first, given) = (runtime(), spec.clone());
    let started = before.spawn(async move { first.start(&given, &NullLogs).await });
    let started = started.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    before.shutdown_background();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let next = runtime();
    let left = next.left().await.unwrap();
    let left = left.iter().find(|one| one.instance == spec.instance);
    let taken = next.take_back(&spec).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut other = spec.clone();
    other.limits.memory_mib = Some(65);
    let otherwise = next.take_back(&other).await;
    next.stop(spec.instance, 0).await.unwrap();

    let left = left.unwrap();
    assert_eq!(
        (left.app, left.release, left.port),
        (Some(spec.app), Some(spec.release), Some(spec.port))
    );
    assert_eq!(taken.unwrap().unwrap().handle, started.handle);
    assert_eq!(otherwise.unwrap(), None);
    let log = dir.path().join(format!("logs/{}.log", spec.instance));
    let written = std::fs::read_to_string(log).unwrap();
    let lines: Vec<&str> = written.lines().collect();
    let expected: Vec<String> = (1..=lines.len()).map(|i| format!("line {i}")).collect();
    assert!(lines.len() > 12, "{written}");
    assert_eq!(lines, expected, "each line once, those of the gap too");
    assert!(
        next.left()
            .await
            .unwrap()
            .iter()
            .all(|one| one.instance != spec.instance)
    );
}

/// On a new server, the first applications start together: one of them makes
/// the network, the others find it made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn those_that_start_together_share_one_network() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    let name = format!("hostrix-test-{}", InstanceId::new());
    let asked = (0..8).map(|_| {
        let (engine, name) = (Arc::clone(&engine), name.clone());
        tokio::spawn(async move { engine.ensure_network(&name, true).await })
    });
    let asked: Vec<_> = asked.collect();
    let mut answers = Vec::new();
    for one in asked {
        answers.push(one.await.unwrap());
    }
    let removed = std::process::Command::new("docker")
        .args(["network", "rm", &name])
        .output();
    assert!(removed.unwrap().status.success());
    let first = answers[0].as_ref().unwrap();
    for one in &answers {
        assert_eq!(one.as_ref().unwrap(), first);
    }
}

/// What only BuildKit builds, by the client of Docker; one application never
/// finds what another kept in its cache.
#[tokio::test]
async fn an_image_that_needs_buildkit_is_built() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let engine = DockerEngine::connect(DOCKER_SOCKET).unwrap();
    let dockerfile = "# syntax=docker/dockerfile:1\n\
        FROM docker.io/library/alpine:3\n\
        ARG TARGETOS\n\
        RUN --mount=type=cache,target=/kept [ ! -e /kept/one ] && echo mine > /kept/one\n\
        COPY --chmod=755 <<END /hello\n\
        #!/bin/sh\n\
        echo hello from $TARGETOS\n\
        END\n\
        RUN /hello | grep 'hello from linux'\n";
    for app in [AppId::new(), AppId::new()] {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        // Never what an earlier run built.
        let text =
            format!("{dockerfile}LABEL app={app}\n").replace("echo mine", &format!("echo {app}"));
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "Dockerfile", text.as_bytes())
            .unwrap();
        let tag = hostrix_container::image::tag(app, BuildId::new());
        let built = engine.build(tar.into_inner().unwrap(), "Dockerfile", &tag, &NullLogs);
        built.await.unwrap();
        assert!(engine.has_image(&tag).await.unwrap());
        assert!(engine.remove_image(&tag).await.unwrap());
    }
}

/// Under systemd, in a cgroup it is delegated (scripts/test-unit.sh): such a
/// build is held within the limits of the others, whatever the engine does.
#[tokio::test]
async fn a_build_by_buildkit_is_held_in_the_unit() {
    if std::env::var_os("CGROUP_DELEGATED").is_none() {
        return;
    }
    // Once per process: it moves this one.
    let delegated = hostrix_build_isolation::Delegated::detect().unwrap();
    let limits = BuildLimits {
        cpu_millis: Some(1000),
        memory_mib: Some(64),
        timeout: Some(Duration::from_secs(300)),
        cgroups: Some(delegated.root().to_path_buf()),
        offline: true,
        fresh: false,
    };
    let engine = DockerEngine::connect(DOCKER_SOCKET)
        .unwrap()
        .with_build_limits(limits);
    for (mib, fits) in [(20, true), (200, false)] {
        let app = AppId::new();
        let text = format!(
            "FROM docker.io/library/alpine:3\n\
             RUN --mount=type=tmpfs,target=/t echo {app} && head -c {mib}m /dev/zero > /t/x\n"
        );
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "Dockerfile", text.as_bytes())
            .unwrap();
        let tag = hostrix_container::image::tag(app, BuildId::new());
        let logs = Lines::default();
        let built = engine.build(tar.into_inner().unwrap(), "Dockerfile", &tag, &logs);
        let built = built.await;
        let lines = logs.0.into_inner().unwrap();
        assert!(
            !lines.iter().any(|l| l.contains("do not apply")),
            "{lines:?}"
        );
        match built {
            Ok(()) => assert!(
                fits && engine.remove_image(&tag).await.unwrap(),
                "{lines:?}"
            ),
            Err(error) => {
                let error = error.to_string();
                assert!(!fits, "{error} {lines:?}");
                assert!(error.contains("more than its 64 MiB"), "{error} {lines:?}");
            }
        }
    }
    // Nothing of them is left.
    let images = delegated.root().join("images");
    let left = || {
        let all = std::fs::read_dir(&images).unwrap().map(Result::unwrap);
        all.filter(|e| e.file_type().unwrap().is_dir()).count()
    };
    for _ in 0..100 {
        if left() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("a cgroup stays in {}", images.display());
}

#[derive(Default)]
struct Lines(std::sync::Mutex<Vec<String>>);

impl hostrix_contracts::ports::LogSink for Lines {
    fn line(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_owned());
    }
}

/// The secret of a build is there while the command that asks for it runs, and
/// nowhere in the image.
#[tokio::test]
async fn an_image_is_built_with_a_secret_it_does_not_hold() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let engine = DockerEngine::connect(DOCKER_SOCKET).unwrap();
    let asked = hostrix_container::BuildAsked {
        fresh: true,
        secrets: hostrix_container::BuildSecrets(
            [(
                "NPM_TOKEN".to_owned(),
                "npm_0123456789_of_a_trial".to_owned(),
            )]
            .into(),
        ),
        ..hostrix_container::BuildAsked::default()
    };
    let own = "FROM docker.io/library/busybox:stable\n\
               RUN --mount=type=secret,id=NPM_TOKEN test $(wc -c < /run/secrets/NPM_TOKEN) = 25 && \
               echo built > /made\nCMD [\"cat\", \"/made\"]\n";
    let ours = |build: &str| {
        format!(
            "[app]\nstack = \"python\"\n[build]\ncommand = \"{build}\"\n\
             [run]\ncommand = \"python3 -m http.server $PORT\"\n"
        )
    };
    let good = ours("test ${#NPM_TOKEN} = 25 && echo built > made");
    let bad = ours("echo $NPM_TOKEN > made");
    for (file, text, fine) in [
        ("Dockerfile", own.to_owned(), true),
        ("hostrix.toml", good, true),
        ("hostrix.toml", bad, false),
    ] {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join(file), text).unwrap();
        let plan = hostrix_manifest::plan_for(project.path()).unwrap();
        let requests = hostrix_dependency::requests(project.path(), plan.stack).unwrap();
        let image = image::tag(AppId::new(), hostrix_core::id::BuildId::new());
        let built = image::build(
            &engine,
            project.path(),
            &plan,
            &requests,
            &image,
            &asked,
            &NullLogs,
        );
        let built = built.await;
        assert_eq!(built.is_ok(), fine, "{built:?}");
        if !fine {
            continue;
        }
        let docker = |args: &[&str]| {
            let ran = std::process::Command::new("docker").args(args).output();
            let ran = ran.unwrap();
            assert!(ran.status.success(), "{args:?}: {ran:?}");
            String::from_utf8_lossy(&ran.stdout).into_owned()
        };
        let history = docker(&["history", "--no-trunc", &image]);
        assert!(!history.contains("npm_0123456789"), "{history}");
        let look = "test ! -s /run/secrets/NPM_TOKEN; grep -rsF npm_0123456789 /made /app /root \
                    /tmp /etc /home /var || echo nothing";
        let run = ["run", "--rm", "--entrypoint", "sh", &image, "-c", look];
        assert_eq!(docker(&run).trim(), "nothing");
        assert!(engine.remove_image(&image).await.unwrap());
    }
}

/// A private image is read with the account of its registry, by what builds
/// with BuildKit and without, and by nobody else.
#[tokio::test]
async fn a_private_image_is_read_with_an_account() {
    use hostrix_container::registries::{Accounts, Login, Registries};
    use hostrix_core::secret::Secret;

    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let ran = |args: &[&str]| {
        let ran = std::process::Command::new("docker").args(args).output();
        ran.unwrap()
    };
    let docker = |args: &[&str]| {
        let ran = ran(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8_lossy(&ran.stdout).trim().to_owned()
    };
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    engine.pull("docker.io/library/registry:3").await.unwrap();
    engine
        .pull("docker.io/library/busybox:stable")
        .await
        .unwrap();
    let people = tempfile::tempdir().unwrap();
    // Of a trial: the password is written below.
    let hash = "ada:$2b$05$abcdefghijklmnopqrstuuDE9CZ3XvEBpJnNalXS9IVQbqB4vgMFy\n"; // pragma: allowlist secret (bcrypt of a trial)
    std::fs::write(people.path().join("people"), hash).unwrap();
    let name = format!("hostrix-registry-{}", std::process::id());
    ran(&["rm", "-f", &name]);
    let shared = format!("{}:/people:ro", people.path().display());
    docker(&[
        "run",
        "-d",
        "--name",
        &name,
        "-p",
        "127.0.0.1:0:5000",
        "-v",
        &shared,
        "-e",
        "REGISTRY_AUTH=htpasswd",
        "-e",
        "REGISTRY_AUTH_HTPASSWD_REALM=trial",
        "-e",
        "REGISTRY_AUTH_HTPASSWD_PATH=/people/people",
        "docker.io/library/registry:3",
    ]);
    let port = docker(&["port", &name, "5000/tcp"]);
    let registry = format!("localhost:{}", port.rsplit(':').next().unwrap());
    let base = format!("{registry}/acme/base:1");
    let settings = tempfile::tempdir().unwrap();
    let config = settings.path().display().to_string();
    docker(&["tag", "busybox:stable", &base]);
    let word = "ghp_of_the_trial";
    let sign_in = [
        "--config", &config, "login", "-u", "ada", "-p", word, &registry,
    ];
    let mut signed = false;
    for _ in 0..50 {
        signed = ran(&sign_in).status.success();
        if signed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(signed, "{:?}", ran(&["logs", &name]));
    docker(&["--config", &config, "push", &base]);
    docker(&["rmi", &base]);

    let keys = tempfile::tempdir().unwrap();
    let accounts = Accounts {
        kept: Arc::new(Registries::open(keys.path()).unwrap()),
        engine: engine.clone(),
    };
    let login = |password: &str| Login::new("ada", &Secret::new(password.to_owned())).unwrap();
    assert!(engine.look(&base, None).await.is_err());
    let refused = accounts.keep(&base, login("another")).await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("does not read"), "{refused}");
    assert!(accounts.kept.known().is_empty());
    let kept = accounts.keep(&base, login(word)).await;
    assert_eq!(kept.unwrap(), (registry.clone(), false));

    let plain = format!("FROM {base}\nRUN echo built > /made\n");
    let mounts = format!("FROM {base}\nRUN --mount=type=cache,target=/kept echo built > /made\n");
    for text in [plain, mounts] {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("Dockerfile"), &text).unwrap();
        let plan = hostrix_manifest::plan_for(project.path()).unwrap();
        let image = image::tag(AppId::new(), BuildId::new());
        for logins in [Default::default(), accounts.kept.logins()] {
            let reads = !logins.is_empty();
            let asked = hostrix_container::BuildAsked {
                logins,
                ..Default::default()
            };
            let dir = project.path();
            let built = image::build(engine.as_ref(), dir, &plan, &[], &image, &asked, &NullLogs);
            let built = built.await;
            assert_eq!(built.is_ok(), reads, "{text}: {built:?}");
        }
        assert!(engine.remove_image(&image).await.unwrap());
        let _ = engine.remove_image(&base).await;
    }
    docker(&["rm", "-fv", &name]);
}
