use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostrix_contracts::model::{Artifact, ExecutionMode, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::ManualClock;
use hostrix_core::id::{AppId, BuildId, ReleaseId};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use super::*;

fn spec(image: &str, port: u16) -> InstanceSpec {
    InstanceSpec {
        instance: InstanceId::new(),
        app: AppId::new(),
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: image.to_owned(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Container,
            start_command: Some("./server".into()),
        },
        port,
        env: BTreeMap::from([("GREETING".to_owned(), "bonjour".to_owned())]),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
    }
}

#[test]
fn image_references_are_split() {
    assert_eq!(split_image("nginx:1.29"), ("nginx", "1.29"));
    assert_eq!(split_image("nginx"), ("nginx", "latest"));
    assert_eq!(
        split_image("registry.example.com:5000/team/app"),
        ("registry.example.com:5000/team/app", "latest")
    );
    assert_eq!(
        split_image("registry.example.com:5000/team/app:v2"),
        ("registry.example.com:5000/team/app", "v2")
    );
    assert_eq!(split_image("ghcr.io/a/b@sha256:abc").1, "");
}

#[tokio::test]
async fn an_instance_runs_as_a_container() {
    let engine = MemoryEngine::new();
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let spec = spec("ghcr.io/acme/shop:v3", 41060);

    let status = runtime.start(&spec, &NullLogs).await.unwrap();
    assert_eq!(status.state, InstanceState::Starting);
    assert_eq!(
        engine.pulls(),
        ["ghcr.io/acme/shop:v3"],
        "missing images are pulled"
    );
    let id = status.handle.clone().unwrap();
    let created = engine.spec_of(&id).unwrap();
    assert_eq!(created.name, container_name(spec.instance));
    assert_eq!(created.port, Some(41060));
    assert_eq!(created.env["PORT"], "41060");
    assert_eq!(created.env["GREETING"], "bonjour");
    assert_eq!(
        created.env["HOST"], "0.0.0.0",
        "inside the container; only 127.0.0.1 is published"
    );
    assert_eq!(
        created.command.as_deref(),
        Some(&["/bin/sh".to_owned(), "-c".to_owned(), "./server".to_owned()][..])
    );
    assert_eq!(created.labels[LABEL_APP], spec.app.to_string());
    assert_eq!(created.labels[LABEL_RELEASE], spec.release.to_string());
    assert_eq!(created.network.as_deref(), Some(NETWORK));
    assert!(created.restart_on_failure);

    let listed = engine.list(LABEL_APP, &spec.app.to_string()).await.unwrap();
    assert_eq!(listed.len(), 1);

    let stopped = runtime.stop(spec.instance, 10).await.unwrap();
    assert_eq!(stopped.state, InstanceState::Stopped);
    assert_eq!(engine.containers(), 0, "removed once stopped");
    assert_eq!(
        runtime.status(spec.instance).await.unwrap().state,
        InstanceState::Stopped
    );

    // The image is there now: no second pull.
    runtime.start(&spec, &NullLogs).await.unwrap();
    assert_eq!(engine.pulls().len(), 1);
}

#[tokio::test]
async fn a_failed_container_is_a_crash() {
    let engine = MemoryEngine::new();
    engine.add_image("app:1");
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let spec = spec("app:1", 41061);
    let id = runtime
        .start(&spec, &NullLogs)
        .await
        .unwrap()
        .handle
        .unwrap();
    engine.exit(&id, 137);
    assert_eq!(
        runtime.status(spec.instance).await.unwrap().state,
        InstanceState::Crashed
    );
    let stopped = runtime.stop(spec.instance, 1).await.unwrap();
    assert_eq!(stopped.state, InstanceState::Crashed);
}

#[tokio::test]
async fn it_works_behind_the_common_layer() {
    use hostrix_contracts::events::NoEvents;
    use hostrix_runtime::Instances;
    let engine = MemoryEngine::new();
    let containers = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let natives = hostrix_runtime::MemoryRuntime::new();
    let instances = Instances::new(
        natives,
        Arc::new(NoEvents),
        Arc::new(ManualClock::default()),
    )
    .with_containers(Arc::new(containers));
    let spec = spec("app:2", 41062);
    instances.start(&spec, &NullLogs).await.unwrap();
    instances.health(spec.instance, true).unwrap();
    assert_eq!(
        instances.refresh(spec.instance).await.unwrap().status.state,
        InstanceState::Running
    );
    let stopped = instances
        .stop(spec.instance, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(stopped.status.state, InstanceState::Stopped);
}

/// What the fake Docker API was asked.
#[derive(Debug, Default)]
struct Api {
    requests: Vec<String>,
    images: Vec<String>,
    networks: Vec<String>,
    created: Vec<Value>,
    running: bool,
    built: Vec<(String, Vec<String>)>,
}

/// One HTTP/1.1 response.
fn response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nApi-Version: 1.51\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn answer(api: &Mutex<Api>, method: &str, target: &str, body: &[u8]) -> String {
    let mut api = api.lock().unwrap();
    // Paths come as `/v1.xx/containers/…`.
    let path = target.split('?').next().unwrap_or(target);
    let path = match path.strip_prefix("/v") {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => {
            rest.split_once('/').map_or("/", |(_, p)| p)
        }
        _ => path.trim_start_matches('/'),
    };
    let query = target.split_once('?').map_or("", |(_, q)| q);
    api.requests.push(format!("{method} /{path}"));
    match (method, path) {
        ("GET", "version") => response(
            "200 OK",
            &json!({"Version": "28.1.1", "ApiVersion": "1.51", "Os": "linux", "Arch": "amd64"}).to_string(),
        ),
        ("POST", "images/create") => {
            let from = query.split('&').find_map(|p| p.strip_prefix("fromImage=")).unwrap_or_default();
            let tag = query.split('&').find_map(|p| p.strip_prefix("tag=")).unwrap_or("latest");
            api.images.push(format!("{}:{tag}", from.replace("%2F", "/")));
            response("200 OK", "{\"status\":\"Pulling from library\"}\n{\"status\":\"Download complete\"}\n")
        }
        ("GET", p) if p.starts_with("images/") && p.ends_with("/json") => {
            let name = p.trim_start_matches("images/").trim_end_matches("/json").replace("%2F", "/");
            if api.images.contains(&name) {
                response("200 OK", &json!({"Id": "sha256:abc", "RepoTags": [name]}).to_string())
            } else {
                response("404 Not Found", "{\"message\":\"No such image\"}")
            }
        }
        ("GET", "networks") => {
            let list: Vec<Value> = api.networks.iter().map(|n| json!({"Name": n, "Id": format!("id-{n}")})).collect();
            response("200 OK", &Value::Array(list).to_string())
        }
        ("POST", "networks/create") => {
            let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            api.networks.push(request["Name"].as_str().unwrap_or_default().to_owned());
            response("201 Created", "{\"Id\":\"net-hostrix\",\"Warning\":\"\"}")
        }
        ("POST", "containers/create") => {
            let mut request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            request["__name"] = json!(query.split('&').find_map(|p| p.strip_prefix("name=")).unwrap_or_default());
            api.created.push(request);
            response("201 Created", "{\"Id\":\"c0ffee\",\"Warnings\":[]}")
        }
        ("POST", "containers/c0ffee/start") => {
            api.running = true;
            response("204 No Content", "")
        }
        ("POST", "containers/c0ffee/stop") => {
            api.running = false;
            response("204 No Content", "")
        }
        ("GET", "containers/c0ffee/json") => response(
            "200 OK",
            &json!({
                "Id": "c0ffee",
                "RestartCount": 1,
                "State": {"Running": api.running, "Restarting": false, "ExitCode": 0},
                "Config": {"Labels": {"dev.hostrix.app": "x"}}
            })
            .to_string(),
        ),
        ("POST", "build") => {
            let mut files = Vec::new();
            let mut archive = tar::Archive::new(body);
            for entry in archive.entries().unwrap() {
                files.push(entry.unwrap().path().unwrap().to_string_lossy().into_owned());
            }
            let dockerfile = query.split('&').find_map(|p| p.strip_prefix("dockerfile=")).unwrap_or_default();
            api.built.push((dockerfile.to_owned(), files));
            response(
                "200 OK",
                "{\"stream\":\"Step 1/2 : FROM busybox\\n\"}\n{\"stream\":\"Successfully built 1234\\n\"}\n",
            )
        }
        ("DELETE", "containers/c0ffee") => response("204 No Content", ""),
        ("DELETE", _) => response("404 Not Found", "{\"message\":\"No such container\"}"),
        ("GET", "containers/json") => response(
            "200 OK",
            &json!([{"Id": "c0ffee", "State": if api.running { "running" } else { "exited" }, "Labels": {"dev.hostrix.app": "x"}}]).to_string(),
        ),
        _ => response("404 Not Found", "{\"message\":\"page not found\"}"),
    }
}

/// Serves the fake API on a Unix socket, keeping connections alive.
async fn serve(listener: tokio::net::UnixListener, api: Arc<Mutex<Api>>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let api = Arc::clone(&api);
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut reader = BufReader::new(read);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let mut parts = line.split_whitespace();
                let (method, target) = (
                    parts.next().unwrap_or_default().to_owned(),
                    parts.next().unwrap_or_default().to_owned(),
                );
                let mut length = 0usize;
                let mut chunked = false;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).await.unwrap();
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    let lower = header.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                        chunked = true;
                    }
                }
                let mut body = Vec::new();
                if chunked {
                    loop {
                        let mut size = String::new();
                        reader.read_line(&mut size).await.unwrap();
                        let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
                        let mut chunk = vec![0; size + 2];
                        reader.read_exact(&mut chunk).await.unwrap();
                        if size == 0 {
                            break;
                        }
                        body.extend_from_slice(&chunk[..size]);
                    }
                } else {
                    body.resize(length, 0);
                    reader.read_exact(&mut body).await.unwrap();
                }
                let reply = answer(&api, &method, &target, &body);
                if write.write_all(reply.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
    }
}

#[tokio::test]
async fn the_docker_api_is_spoken_on_its_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let api = Arc::new(Mutex::new(Api::default()));
    tokio::spawn(serve(listener, Arc::clone(&api)));

    let engine = DockerEngine::connect(socket.to_str().unwrap()).unwrap();
    let info = engine.info().await.unwrap();
    assert_eq!(
        (info.version.as_str(), info.os.as_str()),
        ("28.1.1", "linux")
    );

    let runtime = ContainerRuntime::new(Arc::new(engine.clone()), Arc::new(ManualClock::default()));
    let spec = spec("nginx:1.29", 41070);
    let status = runtime.start(&spec, &NullLogs).await.unwrap();
    assert_eq!(status.state, InstanceState::Starting);
    assert_eq!(status.handle.as_deref(), Some("c0ffee"));
    assert_eq!(status.restarts, 1);

    {
        let api = api.lock().unwrap();
        assert_eq!(api.images, ["nginx:1.29"], "pulled with its tag");
        assert_eq!(api.networks, [NETWORK]);
        let created = &api.created[0];
        assert_eq!(created["__name"], json!(container_name(spec.instance)));
        assert_eq!(created["Image"], "nginx:1.29");
        assert!(
            created["Env"]
                .as_array()
                .unwrap()
                .contains(&json!("PORT=41070"))
        );
        assert_eq!(
            created["HostConfig"]["PortBindings"]["41070/tcp"][0]["HostIp"],
            "127.0.0.1"
        );
        assert_eq!(
            created["HostConfig"]["PortBindings"]["41070/tcp"][0]["HostPort"],
            "41070"
        );
        assert_eq!(created["HostConfig"]["RestartPolicy"]["Name"], "on-failure");
        assert_eq!(created["HostConfig"]["NetworkMode"], NETWORK);
        assert_eq!(
            created["Labels"][LABEL_INSTANCE],
            json!(spec.instance.to_string())
        );
    }

    let listed = engine.list(LABEL_APP, "x").await.unwrap();
    assert!(listed[0].running);

    let stopped = runtime.stop(spec.instance, 5).await.unwrap();
    assert_eq!(stopped.state, InstanceState::Stopped);
    let requests = api.lock().unwrap().requests.clone();
    for expected in [
        "POST /containers/c0ffee/start",
        "POST /containers/c0ffee/stop",
        "DELETE /containers/c0ffee",
    ] {
        assert!(
            requests.iter().any(|r| r == expected),
            "{expected} missing in {requests:?}"
        );
    }
    assert!(!engine.has_image("missing:1").await.unwrap());
    assert!(!engine.remove("gone").await.unwrap());
}

#[test]
fn an_absent_engine_is_said_clearly() {
    let error = DockerEngine::connect("/nonexistent/docker.sock").unwrap_err();
    assert_eq!(error.kind(), hostrix_core::ErrorKind::Unavailable);
    assert!(
        error.to_string().contains("/nonexistent/docker.sock"),
        "{error}"
    );
}

mod images {
    use std::path::Path;

    use hostrix_contracts::model::Stack;
    use hostrix_dependency::{Runtime, RuntimeRequest};
    use hostrix_manifest::plan_for;

    use super::*;
    use crate::image::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    fn requests(dir: &Path, stack: Stack) -> Vec<RuntimeRequest> {
        hostrix_dependency::requests(dir, stack).unwrap()
    }

    #[test]
    fn a_dockerfile_is_written_from_the_plan() {
        let dir = project(&[
            (
                "package.json",
                r#"{"scripts":{"build":"tsc","start":"node dist/index.js"},"engines":{"node":"22.12.0"}}"#,
            ),
            ("package-lock.json", "{}"),
        ]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &requests(dir.path(), plan.stack)).unwrap();
        assert!(
            text.contains("FROM docker.io/library/node:22.12.0-slim\n"),
            "{text}"
        );
        assert!(text.contains("RUN npm ci && npm run build\n"));
        assert!(text.contains("ENV PORT=8080 HOST=0.0.0.0\n"));
        assert!(
            text.contains("CMD [\"/bin/sh\", \"-c\", \"npm run start\"]"),
            "{text}"
        );

        let dir = project(&[(
            "hostrix.toml",
            "[app]\nstack = \"python\"\n[run]\ncommand = \"python app.py --name \\\"x\\\"\"\nport = 5000\n",
        )]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &requests(dir.path(), plan.stack)).unwrap();
        assert!(
            text.contains("FROM docker.io/library/python:slim"),
            "the newest without a pin: {text}"
        );
        assert!(text.contains("ENV PORT=5000 HOST=0.0.0.0 PYTHONUNBUFFERED=1"));
        assert!(
            text.contains(r#""python app.py --name \"x\""]"#),
            "quotes survive: {text}"
        );
    }

    #[test]
    fn static_sites_are_served_by_a_tiny_server() {
        let dir = project(&[("index.html", "<h1>hi</h1>")]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &[]).unwrap();
        assert!(
            text.contains("FROM docker.io/library/busybox:stable\nCOPY . /www"),
            "{text}"
        );
        assert!(text.contains("httpd -f -p"));

        let dir = project(&[(
            "package.json",
            r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"7"}}"#,
        )]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &requests(dir.path(), plan.stack)).unwrap();
        assert!(text.contains("AS build"), "{text}");
        assert!(text.contains("COPY --from=build /app/dist /www"));
    }

    #[test]
    fn what_has_no_image_is_said() {
        let dir = project(&[("app.ry", "")]);
        let plan = plan_for(dir.path()).unwrap();
        let error = generate(&plan, &requests(dir.path(), plan.stack)).unwrap_err();
        assert!(error.to_string().contains("add a Dockerfile"), "{error}");
    }

    #[test]
    fn the_context_leaves_out_git_and_dockerignore() {
        let dir = project(&[
            ("Dockerfile", "FROM scratch"),
            ("src/main.rs", ""),
            ("target/debug/big", "x"),
            (".git/HEAD", ""),
            ("logs/a.log", ""),
            ("logs/keep.log", ""),
            ("secret.env", ""),
            ("docs/notes.md", ""),
            (
                ".dockerignore",
                "# build output\ntarget/\n**/*.log\n!logs/keep.log\n*.env\n",
            ),
        ]);
        let tar = context(dir.path(), Some((GENERATED, "FROM x"))).unwrap();
        let mut archive = tar::Archive::new(tar.as_slice());
        let files: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .collect();
        for kept in [
            "Dockerfile",
            "src/main.rs",
            "logs/keep.log",
            "docs/notes.md",
            ".dockerignore",
            GENERATED,
        ] {
            assert!(
                files.iter().any(|f| f == kept),
                "{kept} missing in {files:?}"
            );
        }
        for left in ["target/debug/big", ".git/HEAD", "logs/a.log", "secret.env"] {
            assert!(
                !files.iter().any(|f| f == left),
                "{left} should be left out"
            );
        }
    }

    #[tokio::test]
    async fn the_project_s_own_dockerfile_wins() {
        let engine = MemoryEngine::new();
        let dir = project(&[("Dockerfile", "FROM busybox"), ("index.html", "")]);
        let plan = plan_for(dir.path()).unwrap();
        build(
            engine.as_ref(),
            dir.path(),
            &plan,
            &[],
            "hostrix/a:1",
            &NullLogs,
        )
        .await
        .unwrap();
        let generated = project(&[
            (
                "hostrix.toml",
                "[app]\nstack = \"go\"\n[build]\ncommand = \"go build -o server .\"\n[run]\ncommand = \"./server\"\n",
            ),
            ("main.go", ""),
        ]);
        let plan = plan_for(generated.path()).unwrap();
        let requests = vec![RuntimeRequest {
            runtime: Runtime::Go,
            requirement: "1.25.3".parse().unwrap(),
            source: "test".into(),
        }];
        build(
            engine.as_ref(),
            generated.path(),
            &plan,
            &requests,
            "hostrix/b:1",
            &NullLogs,
        )
        .await
        .unwrap();
        let builds = engine.builds();
        assert_eq!(builds[0].1, "Dockerfile");
        assert_eq!(builds[1].1, GENERATED);
        assert!(builds[1].2.contains(&"main.go".to_owned()));
        assert!(
            engine.has_image("hostrix/b:1").await.unwrap(),
            "the image exists once built"
        );
    }

    #[tokio::test]
    async fn an_image_is_built_through_the_docker_api() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("docker.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let api = Arc::new(Mutex::new(Api::default()));
        tokio::spawn(serve(listener, Arc::clone(&api)));
        let engine = DockerEngine::connect(socket.to_str().unwrap()).unwrap();

        let app = project(&[("index.html", "<h1>hi</h1>")]);
        let plan = plan_for(app.path()).unwrap();
        let logs = Lines::default();
        let tag = tag(AppId::new(), BuildId::new());
        build(&engine, app.path(), &plan, &[], &tag, &logs)
            .await
            .unwrap();
        let built = api.lock().unwrap().built.clone();
        assert_eq!(built[0].0, GENERATED);
        assert!(
            built[0].1.contains(&"index.html".to_owned())
                && built[0].1.contains(&GENERATED.to_owned())
        );
        let lines = logs.0.lock().unwrap().clone();
        assert!(
            lines.contains(&"Successfully built 1234".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("FROM docker.io/library/busybox:stable"))
        );
    }

    #[derive(Debug, Default)]
    struct Lines(Mutex<Vec<String>>);

    impl LogSink for Lines {
        fn line(&self, line: &str) {
            self.0.lock().unwrap().push(line.to_owned());
        }
    }
}

#[tokio::test]
async fn limits_volumes_and_a_non_root_user() {
    use hostrix_contracts::model::VolumeMount;
    let engine = MemoryEngine::new();
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let mut spec = spec("app:3", 41063);
    spec.limits = ResourceLimits {
        cpu_millis: Some(500),
        memory_mib: Some(256),
        timeout_secs: None,
    };
    spec.volumes = vec![VolumeMount {
        name: "data".into(),
        path: "/var/lib/data".into(),
    }];
    let id = runtime
        .start(&spec, &NullLogs)
        .await
        .unwrap()
        .handle
        .unwrap();
    let created = engine.spec_of(&id).unwrap();
    assert_eq!(created.user.as_deref(), Some(DEFAULT_USER));
    assert_eq!(
        (created.memory_mib, created.cpu_millis, created.pids),
        (Some(256), Some(500), Some(DEFAULT_PIDS))
    );
    assert_eq!(
        created.volumes,
        [(volume_name(spec.app, "data"), "/var/lib/data".to_owned())]
    );
    assert!(created.hardened);
    assert_eq!(created.extra_hosts, ["host.docker.internal:host-gateway"]);

    // A redeployment mounts the same volume: the data stays.
    runtime.stop(spec.instance, 1).await.unwrap();
    let next = InstanceSpec {
        instance: InstanceId::new(),
        ..spec.clone()
    };
    let id = runtime
        .start(&next, &NullLogs)
        .await
        .unwrap()
        .handle
        .unwrap();
    assert_eq!(
        engine.spec_of(&id).unwrap().volumes[0].0,
        volume_name(spec.app, "data")
    );

    // With the storage of the server: a folder of it, that stays.
    let dir = tempfile::tempdir().unwrap();
    let storage = hostrix_storage::Storage::new(dir.path().join("volumes"), 1 << 30);
    let stored = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()))
        .with_storage(storage.clone());
    let third = InstanceSpec {
        instance: InstanceId::new(),
        port: spec.port + 1,
        ..spec.clone()
    };
    let id = stored
        .start(&third, &NullLogs)
        .await
        .unwrap()
        .handle
        .unwrap();
    let folder = storage.path(spec.app, "data").unwrap();
    assert!(folder.is_dir());
    assert_eq!(
        engine.spec_of(&id).unwrap().volumes,
        [(folder.display().to_string(), "/var/lib/data".to_owned())]
    );

    // The image's own user, when asked.
    let root =
        ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default())).as_user(None);
    let other = InstanceSpec {
        instance: InstanceId::new(),
        port: 41064,
        ..spec.clone()
    };
    let id = root.start(&other, &NullLogs).await.unwrap().handle.unwrap();
    assert_eq!(engine.spec_of(&id).unwrap().user, None);
}

#[tokio::test]
async fn limits_reach_the_docker_api() {
    use hostrix_contracts::model::VolumeMount;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let api = Arc::new(Mutex::new(Api::default()));
    tokio::spawn(serve(listener, Arc::clone(&api)));
    let engine = DockerEngine::connect(socket.to_str().unwrap()).unwrap();
    let runtime = ContainerRuntime::new(Arc::new(engine), Arc::new(ManualClock::default()));
    let mut spec = spec("nginx:1.29", 41071);
    spec.limits = ResourceLimits {
        cpu_millis: Some(1500),
        memory_mib: Some(512),
        timeout_secs: None,
    };
    spec.volumes = vec![VolumeMount {
        name: "uploads".into(),
        path: "/srv/uploads".into(),
    }];
    runtime.start(&spec, &NullLogs).await.unwrap();
    let created = api.lock().unwrap().created[0].clone();
    let host = &created["HostConfig"];
    assert_eq!(host["Memory"], 536_870_912_i64);
    assert_eq!(host["MemorySwap"], 536_870_912_i64, "no swap");
    assert_eq!(host["NanoCpus"], 1_500_000_000_i64);
    assert_eq!(
        host["Binds"],
        json!([format!("{}:/srv/uploads", volume_name(spec.app, "uploads"))])
    );
}
