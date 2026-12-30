use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostrix_contracts::model::{Artifact, ExecutionMode, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::ManualClock;
use hostrix_core::id::{AppId, BuildId, ReleaseId};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};

use super::*;

fn spec(image: &str, port: u16) -> InstanceSpec {
    InstanceSpec {
        listens: None,
        placement: Default::default(),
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
        secrets: Default::default(),
    }
}

#[test]
fn a_container_printed_never_shows_the_values_of_its_variables() {
    let container = ContainerSpec {
        name: "hostrix-shop".into(),
        image: "shop:1".into(),
        env: BTreeMap::from([("API_TOKEN".to_owned(), "tok-0001-secret".to_owned())]),
        ..ContainerSpec::default()
    };
    let printed = format!("{container:?}");
    assert!(printed.contains("API_TOKEN") && printed.contains("hostrix-shop"));
    assert!(!printed.contains("tok-0001"), "{printed}");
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
async fn kept_apart_containers_join_a_network_where_they_do_not_reach_each_other() {
    let engine = MemoryEngine::new();
    let clock = Arc::new(ManualClock::default());
    let together = ContainerRuntime::new(engine.clone(), clock.clone());
    let apart = ContainerRuntime::new(engine.clone(), clock).kept_apart(true);
    assert_eq!(together.network(), NETWORK);
    assert_eq!(apart.network(), NETWORK_APART);

    let first = spec("ghcr.io/acme/shop:v3", 41061);
    let second = spec("ghcr.io/acme/shop:v3", 41062);
    together.start(&first, &NullLogs).await.unwrap();
    let status = apart.start(&second, &NullLogs).await.unwrap();
    let created = engine.spec_of(&status.handle.unwrap()).unwrap();
    assert_eq!(created.network.as_deref(), Some(NETWORK_APART));
    // A network of its own: the one that exists is left as it is, its
    // containers go on reaching each other until they are started again.
    assert!(engine.is_apart(NETWORK_APART));
    assert!(!engine.is_apart(NETWORK));

    // Each container has an address the server knows it by.
    let listed = engine
        .list(LABEL_APP, &second.app.to_string())
        .await
        .unwrap();
    let address = listed[0].address.unwrap();
    assert!(address.is_private(), "{address}");
    let other = engine
        .list(LABEL_APP, &first.app.to_string())
        .await
        .unwrap();
    assert_ne!(other[0].address, Some(address));
    assert_eq!(
        engine.inspect(&listed[0].id).await.unwrap().address,
        Some(address)
    );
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
    build_queries: Vec<String>,
    health: Option<String>,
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
        ("GET", "images/json") => {
            let list: Vec<Value> = api
                .images
                .iter()
                .map(|i| json!({"Id": format!("sha256:{i}"), "ParentId": "", "RepoTags": [i], "RepoDigests": [], "Created": 1, "Size": 10, "SharedSize": 0, "Labels": {}, "Containers": 0}))
                .collect();
            response("200 OK", &Value::Array(list).to_string())
        }
        ("POST", "images/prune") => response("200 OK", "{\"ImagesDeleted\":[],\"SpaceReclaimed\":4096}"),
        ("DELETE", p) if p.starts_with("images/") => {
            let name = p.trim_start_matches("images/").replace("%2F", "/").replace("%3A", ":");
            if api.images.contains(&name) {
                api.images.retain(|i| *i != name);
                response("200 OK", &json!([{"Untagged": name}]).to_string())
            } else {
                response("404 Not Found", "{\"message\":\"No such image\"}")
            }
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
                "State": {"Running": api.running, "Restarting": false, "ExitCode": 0, "Health": {"Status": api.health.clone().unwrap_or_else(|| "none".to_owned())}},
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
            api.build_queries.push(query.to_owned());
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
    fn the_packages_of_the_system_are_in_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write(
            "package.json",
            r#"{"dependencies": {"puppeteer": "^24"}, "scripts": {"start": "node ."}}"#,
        );
        let text = || {
            let plan = hostrix_manifest::plan_for(dir.path()).unwrap();
            generate(&plan, &requests(dir.path(), plan.stack)).unwrap()
        };
        let made = text();
        assert!(
            made.contains("set -- ; for one in chromium fonts-liberation; do"),
            "{made}"
        );
        assert!(
            made.contains("apt-get install -y --no-install-recommends \"$@\""),
            "{made}"
        );
        // Before its packages, that would fetch another one.
        let browser = made.find("PUPPETEER_SKIP_DOWNLOAD=true").unwrap();
        assert!(browser < made.find("COPY --chown").unwrap(), "{made}");

        write("hostrix.toml", "[app]\npackages = [\"jq\", \"curl\"]\n");
        let made = text();
        assert!(
            made.contains("apt-get install -y --no-install-recommends jq curl &&"),
            "{made}"
        );
        assert!(!made.contains("chromium"), "{made}");

        write("hostrix.toml", "[app]\npackages = []\n");
        assert!(!text().contains("apt-get"));

        write("hostrix.toml", "[app]\npackages = [\"jq; reboot\"]\n");
        assert!(hostrix_manifest::plan_for(dir.path()).is_err());
    }

    #[test]
    fn a_build_is_given_its_secrets_and_leaves_none() {
        let dir = project(&[
            (
                "package.json",
                r#"{"scripts":{"build":"tsc","start":"node ."}}"#,
            ),
            ("package-lock.json", "{}"),
        ]);
        let plan = plan_for(dir.path()).unwrap();
        let requests = requests(dir.path(), plan.stack);
        let without = generate(&plan, &requests).unwrap();
        assert!(!without.contains("--mount"), "{without}");
        let text = crate::image::generate_with(&plan, &requests, &[("NPM_TOKEN", 3)]).unwrap();
        let run = text.lines().find(|line| line.contains("npm ci")).unwrap();
        assert!(
            run.starts_with("RUN --mount=type=secret,id=NPM_TOKEN,mode=0444 trap "),
            "{run}"
        );
        assert!(run.contains(": NPM_TOKEN 3; "), "{run}");

        // Its commands, as a shell runs them.
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path().display().to_string();
        std::fs::write(
            folder.path().join("KEY"),
            "-----BEGIN-----\nabcdefghijklmnopqrst\n-----\n",
        )
        .unwrap();
        std::fs::create_dir(folder.path().join("made")).unwrap();
        let shell = |build: &str| {
            let (_, command) = crate::image::given(build, &[("KEY", 1)], &format!("{at}/made"));
            let command = command.replace("/run/secrets", &at);
            let mut shell = std::process::Command::new("sh");
            shell.args(["-c", &command]).current_dir(&at);
            let done = shell.output().unwrap();
            let said = String::from_utf8(done.stderr).unwrap();
            (done.status.code(), said)
        };
        assert_eq!(
            shell("test -n \"$KEY\" && echo '-----BEGIN-----' > made/a"),
            (Some(0), String::new())
        );
        assert_eq!(shell("exit 7").0, Some(7));
        assert_eq!(shell("false").0, Some(1));
        assert_eq!(shell("true;").0, Some(0));
        for writes in ["echo \"$KEY\" > made/b", "echo \"$KEY\" > made/b; exit 0"] {
            let (code, said) = shell(writes);
            assert!(
                code == Some(1) && said.contains("the secret KEY into"),
                "{said}"
            );
            assert!(!said.contains("abcdefghijkl"), "{said}");
        }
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
        // The application owns its folder, and does not run as root.
        assert!(text.contains("\nCOPY --chown=10001:10001 . .\n"), "{text}");
        let build = text.find("EXIT; npm ci && npm run build\nUSER 10001:10001\n");
        assert!(build > text.find("COPY --chown"), "{text}");
        assert!(
            text.contains("ENV PORT=8080 HOST=0.0.0.0 NODE_ENV=production AUTH_TRUST_HOST=true\n"),
            "after its build, that needs its development packages: {text}"
        );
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
            text.contains("FROM docker.io/library/python:latest"),
            "the newest without a pin: {text}"
        );
        assert!(text.contains("ENV PORT=5000 HOST=0.0.0.0 PYTHONUNBUFFERED=1"));
        assert!(
            text.contains(r#""python app.py --name \"x\""]"#),
            "quotes survive: {text}"
        );
    }

    #[test]
    fn what_the_image_of_the_language_does_not_have_is_added() {
        let dir = project(&[
            (
                "composer.json",
                r#"{"require":{"laravel/framework":"^13"}}"#,
            ),
            ("artisan", ""),
            ("public/index.php", ""),
            ("package.json", r#"{"scripts":{"build":"vite build"}}"#),
        ]);
        let plan = plan_for(dir.path()).unwrap();
        assert_eq!(plan.stack, Stack::Php, "not a site made with Vite");
        let text = generate(&plan, &requests(dir.path(), plan.stack)).unwrap();
        for expected in [
            "FROM docker.io/dunglas/frankenphp:1-php8\n",
            "COPY --from=docker.io/library/node:lts-slim /usr/local/bin/node ",
            "COPY --from=docker.io/library/composer:2 ",
            " pdo_mysql pdo_pgsql ",
            " && npm install && npm run build\n",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
        let at = |what: &str| text.find(what).unwrap();
        assert!(at("composer:2") < at("COPY --chown="), "{text}");

        let dir = project(&[("pom.xml", "<project/>")]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &requests(dir.path(), plan.stack)).unwrap();
        assert!(
            text.contains("COPY --from=docker.io/library/maven:3 "),
            "{text}"
        );
        let dir = project(&[("pom.xml", "<project/>"), ("mvnw", "")]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &requests(dir.path(), plan.stack)).unwrap();
        assert!(!text.contains("--from"), "{text}");
    }

    #[test]
    fn elixir_keeps_its_tools_beside_the_project() {
        let dir = project(&[
            (
                "mix.exs",
                "[elixir: \"~> 1.17.2\", deps: [{:phoenix, \"~> 1.8\"}]]\n",
            ),
            (
                "assets/package.json",
                r#"{"scripts":{"deploy":"webpack"},"devDependencies":{"node-sass":"^4.13.1"}}"#,
            ),
        ]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &requests(dir.path(), plan.stack)).unwrap();
        for expected in [
            "FROM docker.io/library/elixir:1.17\n",
            "COPY --from=docker.io/library/node:14-slim ",
            "ENV npm_config_unsafe_perm=true\n",
            "ENV MIX_HOME=/app/.mix\n",
            "ENV MIX_ENV=prod\nRUN ",
            "mix compile && npm install --prefix assets && ",
            "ENV PORT=8080 HOST=0.0.0.0 PHX_SERVER=true\n",
            "CMD [\"/bin/sh\", \"-c\", \"mix phx.server\"]",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
    }

    #[test]
    fn php_is_served_by_a_real_server() {
        let image = |files: &[(&str, &str)]| {
            let dir = project(files);
            let plan = plan_for(dir.path()).unwrap();
            generate(&plan, &requests(dir.path(), plan.stack)).unwrap()
        };
        let symfony = image(&[
            ("composer.json", r#"{"require":{"php":">=8.2.1 <8.5"}}"#),
            ("public/index.php", ""),
        ]);
        for expected in [
            "FROM docker.io/dunglas/frankenphp:1-php8.4\n",
            // Without it, it does not start without any privilege.
            "RUN setcap -r /usr/local/bin/frankenphp\n",
            "php.ini-production",
            " ':{$PORT} {' '\troot /app/public' '\t@hidden {' ",
            "exec frankenphp run",
        ] {
            assert!(symfony.contains(expected), "{expected} in {symfony}");
        }
        let plain = image(&[("index.php", "")]);
        assert!(plain.contains(" '\troot /app' "), "{plain}");
        // A command of the project stays its own.
        let own = image(&[
            ("index.php", ""),
            (
                "hostrix.toml",
                "[run]\ncommand = \"php -S 0.0.0.0:$PORT -t . router.php\"\n",
            ),
        ]);
        assert!(own.contains("-t . router.php"), "{own}");
        assert!(!own.contains("Caddyfile"), "{own}");
        // What its packages ask of PHP, read before the rest is copied.
        let at = |what: &str| symfony.find(what).unwrap();
        assert!(at("COPY Dockerfile.hostrix composer.* ") < at("WORKDIR /app"));
        assert!(!plain.contains("composer.*"), "{plain}");
        // Too old for it.
        let old = image(&[
            ("composer.json", r#"{"require":{"php":"~7.4.0"}}"#),
            ("index.php", ""),
        ]);
        assert!(old.contains("library/php:7.4-cli\n"), "{old}");
        assert!(old.contains("php -S ") && !old.contains("setcap"), "{old}");
    }

    #[test]
    fn static_sites_are_served_by_a_tiny_server() {
        let dir = project(&[("index.html", "<h1>hi</h1>")]);
        let plan = plan_for(dir.path()).unwrap();
        let text = generate(&plan, &[]).unwrap();
        assert!(
            text.contains("FROM docker.io/library/caddy:2-alpine\nCOPY . /www"),
            "{text}"
        );
        assert!(text.contains("exec caddy run ") && text.contains("setcap -r /usr/bin/caddy"));
        let at = |what: &str| text.find(what).unwrap();
        assert!(at("COPY . /www") < at("rm -f /www/hostrix.toml"));
        assert!(at("if [ -f /www/404.html ]; then ") < at("CMD "), "{text}");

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
                "# build output\ntarget/\n**/*.log\n!logs/keep.log\n*.env\nDockerfile\n.dockerignore\n",
            ),
        ]);
        let tar = context(dir.path(), Some("Dockerfile"), Some((GENERATED, "FROM x"))).unwrap();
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
    async fn a_dockerfile_is_anywhere_in_the_project() {
        const FILE: &str = "FROM node AS web\nEXPOSE 3000\nFROM web AS dev\nEXPOSE 9229\n";
        let built = async |files: &[(&str, &str)]| {
            let engine = MemoryEngine::new();
            let dir = project(files);
            let mut plan = plan_for(dir.path())?;
            plan.take_from_image(dir.path())?;
            let engine_ref = engine.as_ref();
            build(
                engine_ref,
                dir.path(),
                &plan,
                &[],
                "hostrix/a:1",
                &BuildAsked::default(),
                &NullLogs,
            )
            .await?;
            let (_, file, sent) = engine.builds().remove(0);
            HostrixResult::Ok((file, sent, plan.port, plan.mode))
        };
        let toml = "[build]\ndockerfile = \"docker/Dockerfile\"\ntarget = \"web\"\n";
        // Even left out of the context, and beside a project that is
        // recognized.
        let (file, sent, port, mode) = built(&[
            ("docker/Dockerfile", FILE),
            (".dockerignore", "docker\n"),
            ("package.json", r#"{"scripts":{"start":"node ."}}"#),
            ("hostrix.toml", toml),
        ])
        .await
        .unwrap();
        assert_eq!((file.as_str(), port), ("docker/Dockerfile", Some(3000)));
        assert_eq!(mode, hostrix_contracts::model::ExecutionMode::Container);
        assert!(sent.contains(&"docker/Dockerfile".to_owned()), "{sent:?}");

        let dir = project(&[("docker/Dockerfile", FILE)]);
        let tar = crate::image::own_context(dir.path(), "docker/Dockerfile", Some("web")).unwrap();
        let text = crate::buildkit::text_of(&tar, "docker/Dockerfile").unwrap();
        assert_eq!(text.unwrap(), format!("{FILE}\nFROM web\n"));

        // Named by the compose file: nothing else is recognized here.
        let compose = "services: { web: { build: { context: ., dockerfile: docker/Dockerfile, target: web } } }";
        let files = [("docker/Dockerfile", FILE), ("compose.yaml", compose)];
        let (file, _, port, _) = built(&files).await.unwrap();
        assert_eq!((file.as_str(), port), ("docker/Dockerfile", Some(3000)));

        let missing = built(&[("hostrix.toml", toml)]).await.unwrap_err();
        assert!(missing.to_string().contains("no file docker/"), "{missing}");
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
            &BuildAsked::default(),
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
            &BuildAsked::default(),
            &NullLogs,
        )
        .await
        .unwrap();
        let builds = engine.builds();
        assert_eq!(builds[0].1, "Dockerfile");
        assert_eq!(builds[1].1, GENERATED);
        // Its own image would run as root: it does not.
        let user = engine.user_of("hostrix/a:1").await.unwrap();
        assert_eq!(user.as_deref(), Some(crate::DEFAULT_USER));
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
        build(
            &engine,
            app.path(),
            &plan,
            &[],
            &tag,
            &BuildAsked::default(),
            &logs,
        )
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
                .any(|l| l.contains("FROM docker.io/library/caddy:2-alpine"))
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
    // Of the user of its folder, or it could not write there; never root.
    {
        use std::os::unix::fs::{MetadataExt as _, chown};
        let user = |id: &str| engine.spec_of(id).unwrap().user;
        let of = std::fs::metadata(&folder).unwrap();
        if of.uid() == 0 {
            assert_eq!(user(&id).as_deref(), Some(DEFAULT_USER));
            chown(&folder, Some(4242), Some(4343)).unwrap();
        }
        let of = std::fs::metadata(&folder).unwrap();
        let again = InstanceSpec {
            instance: InstanceId::new(),
            port: spec.port + 2,
            ..spec.clone()
        };
        let started = stored.start(&again, &NullLogs).await.unwrap();
        let expected = format!("{}:{}", of.uid(), of.gid());
        let handle = started.handle.unwrap();
        assert_eq!(user(&handle), Some(expected));
        // What its image has written for the usual one is still its own.
        let group = engine.spec_of(&handle).unwrap().group;
        assert_eq!(group.as_deref(), Some("10001"));
    }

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

/// Many images listen on their own port, as their own user.
#[tokio::test]
async fn an_image_keeps_its_port_and_its_user() {
    let engine = MemoryEngine::new();
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    engine.runs_as("app:3", "1000:1000");
    let mut spec = spec("app:3", 41_066);
    spec.listens = Some(80);
    let started = runtime.start(&spec, &NullLogs).await.unwrap();
    let created = engine.spec_of(&started.handle.unwrap()).unwrap();
    assert_eq!((created.port, created.inside), (Some(41_066), Some(80)));
    assert_eq!(created.env["PORT"], "80");
    assert_eq!(created.user.as_deref(), Some("1000:1000"));
    assert_eq!(created.group, None);
    assert!(runtime.take_back(&spec).await.unwrap().is_some());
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

#[tokio::test]
async fn an_image_is_built_within_the_limits_of_builds() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let api = Arc::new(Mutex::new(Api::default()));
    tokio::spawn(serve(listener, Arc::clone(&api)));
    let limits = BuildLimits {
        cpu_millis: Some(1500),
        memory_mib: Some(512),
        timeout: Some(Duration::from_secs(60)),
        cgroups: None,
        offline: true,
        fresh: false,
    };
    let engine = DockerEngine::connect(socket.to_str().unwrap()).unwrap();
    let engine = engine.with_build_limits(limits);
    let context = tar::Builder::new(Vec::new()).into_inner().unwrap();
    let built = engine.build(context, "Dockerfile", "shop:1", &NullLogs);
    built.await.unwrap();
    let asked = api.lock().unwrap().build_queries[0].clone();
    for wanted in [
        "memory=536870912",
        "memswap=536870912",
        "cpuperiod=100000",
        "cpuquota=150000",
        "networkmode=none",
    ] {
        assert!(asked.contains(wanted), "{wanted}: {asked}");
    }

    // The project may ask for less, not for more.
    for (memory_mib, wanted) in [(256, "memory=268435456"), (4096, "memory=536870912")] {
        let context = tar::Builder::new(Vec::new()).into_inner().unwrap();
        let limits = hostrix_contracts::model::ResourceLimits {
            memory_mib: Some(memory_mib),
            ..Default::default()
        };
        let asked = BuildAsked {
            limits,
            ..BuildAsked::default()
        };
        let built = engine.build_within(context, "Dockerfile", "shop:1", &asked, &NullLogs);
        built.await.unwrap();
        let asked = api.lock().unwrap().build_queries.last().unwrap().clone();
        assert!(asked.contains(wanted), "{wanted}: {asked}");
    }
}

#[tokio::test]
async fn the_healthcheck_of_the_image_is_heard() {
    let engine = MemoryEngine::new();
    engine.add_image("shop:1");
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let spec = spec("shop:1", 41_100);
    let started = runtime.start(&spec, &NullLogs).await.unwrap();
    let id = started.handle.unwrap();
    assert_eq!(started.state, InstanceState::Starting);
    engine.set_health(&id, "healthy");
    assert_eq!(
        runtime.status(spec.instance).await.unwrap().state,
        InstanceState::Starting,
        "running; HOSTRIX says when it is healthy"
    );
    engine.set_health(&id, "unhealthy");
    assert_eq!(
        runtime.status(spec.instance).await.unwrap().state,
        InstanceState::Unhealthy
    );
}

#[tokio::test]
async fn secrets_reach_the_container_as_files_never_the_image() {
    let engine = MemoryEngine::new();
    engine.add_image("shop:1");
    let dir = tempfile::tempdir().unwrap();
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()))
        .with_secrets_dir(dir.path().join("secrets"));
    let mut spec = spec("shop:1", 41_101);
    spec.env.insert("API_KEY".into(), "s3cr3t".into());
    spec.secrets.insert("API_KEY".into());
    let started = runtime.start(&spec, &NullLogs).await.unwrap();
    let created = engine.spec_of(&started.handle.unwrap()).unwrap();
    let folder = dir.path().join("secrets").join(spec.instance.to_string());
    assert!(
        created
            .volumes
            .contains(&(folder.display().to_string(), "/run/secrets:ro".to_owned())),
        "{:?}",
        created.volumes
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("API_KEY")).unwrap(),
        "s3cr3t"
    );
    assert!(
        !folder.join("GREETING").exists(),
        "plain variables stay variables"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode(&dir.path().join("secrets")),
            0o700,
            "HOSTRIX alone on the server"
        );
        assert_eq!(mode(&folder.join("API_KEY")), 0o444);
    }
    assert!(
        engine.builds().is_empty(),
        "nothing built: no image holds it"
    );
    runtime.stop(spec.instance, 1).await.unwrap();
    assert!(!folder.exists(), "gone with the container");

    // Without a folder for secrets: variables only, as before.
    let plain = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let other = spec.clone();
    let started = plain.start(&other, &NullLogs).await.unwrap();
    assert!(
        engine
            .spec_of(&started.handle.unwrap())
            .unwrap()
            .volumes
            .is_empty()
    );
}

#[tokio::test]
async fn old_images_go_but_those_kept_and_those_in_use() {
    let engine = MemoryEngine::new();
    let app = AppId::new();
    let tags: Vec<String> = (0..4).map(|_| image::tag(app, BuildId::new())).collect();
    for tag in &tags {
        engine.add_image(tag);
    }
    let other_app = image::tag(AppId::new(), BuildId::new());
    engine.add_image(&other_app);
    engine.add_image("nginx:1.29");
    // The oldest runs (a container uses it); the newest is kept.
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    runtime
        .start(&spec(&tags[0], 41_102), &NullLogs)
        .await
        .unwrap();
    engine.leave_dangling(4096);

    let removed = clean_images(engine.as_ref(), app, &[tags[3].clone()])
        .await
        .unwrap();
    assert_eq!(removed, {
        let mut r = vec![tags[1].clone(), tags[2].clone()];
        r.sort();
        r
    });
    let left = engine.all_images();
    for kept in [&tags[0], &tags[3], &other_app, &"nginx:1.29".to_owned()] {
        assert!(left.contains(kept), "{kept}");
    }
    assert_eq!(engine.prune_images().await.unwrap(), 0, "pruned already");
}

#[tokio::test]
async fn images_and_health_reach_the_docker_api() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let api = Arc::new(Mutex::new(Api::default()));
    tokio::spawn(serve(listener, api.clone()));
    let engine = DockerEngine::connect(socket.to_str().unwrap()).unwrap();
    let app = AppId::new();
    let old = image::tag(app, BuildId::new());
    let new = image::tag(app, BuildId::new());
    api.lock().unwrap().images = vec![old.clone(), new.clone(), "nginx:1.29".into()];

    let mut listed = engine.images(&format!("hostrix/{app}")).await.unwrap();
    listed.sort();
    let mut expected = vec![old.clone(), new.clone()];
    expected.sort();
    assert_eq!(listed, expected);
    assert!(engine.remove_image(&old).await.unwrap());
    assert!(!engine.remove_image(&old).await.unwrap());
    // Not while another image arrives, for this engine or another client of it.
    let other = DockerEngine::connect(socket.to_str().unwrap()).unwrap();
    let arriving = other.arriving.read().await;
    assert_eq!(engine.prune_images().await.unwrap(), 0);
    drop(arriving);
    assert_eq!(engine.prune_images().await.unwrap(), 4096);

    // A build pulls its base images again.
    let mut context = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(12);
    header.set_cksum();
    context
        .append_data(&mut header, "Dockerfile", &b"FROM busybox"[..])
        .unwrap();
    engine
        .build(context.into_inner().unwrap(), "Dockerfile", &new, &NullLogs)
        .await
        .unwrap();
    let query = api.lock().unwrap().build_queries[0].clone();
    assert!(query.contains("pull=true"), "{query}");

    // What its HEALTHCHECK says.
    api.lock().unwrap().health = Some("unhealthy".into());
    let info = engine.inspect("c0ffee").await.unwrap();
    assert_eq!(info.health.as_deref(), Some("unhealthy"));
    api.lock().unwrap().health = None;
    assert_eq!(engine.inspect("c0ffee").await.unwrap().health, None);
}

#[tokio::test]
async fn what_a_container_writes_is_kept_until_it_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let engine = MemoryEngine::new();
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()))
        .with_logs(dir.path());
    let spec = spec("app:1", 41071);
    let name = container_name(spec.instance);
    let read = async |lines: &str| {
        let file = dir.path().join(format!("{}.log", spec.instance));
        for _ in 0..100 {
            if std::fs::read_to_string(&file).unwrap_or_default() == lines {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{:?}", std::fs::read_to_string(&file));
    };
    engine.says(&name, "it starts");
    runtime.start(&spec, &NullLogs).await.unwrap();
    read("it starts\n").await;
    engine.says(&name, "a visit");
    read("it starts\na visit\n").await;
    runtime.stop(spec.instance, 1).await.unwrap();
}

#[tokio::test]
async fn a_command_run_once_is_not_run_again() {
    let engine = MemoryEngine::new();
    let runtime = ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let mut spec = spec("ghcr.io/acme/shop:v3", 41064);
    let name = hostrix_contracts::model::PROCESS_VARIABLE.to_owned();
    let once = hostrix_contracts::model::BEFORE_RELEASE.to_owned();
    spec.env.insert(name, once);
    let started = runtime.start(&spec, &NullLogs).await.unwrap();
    let created = engine.spec_of(&started.handle.unwrap()).unwrap();
    assert!(!created.restart_on_failure);
}

/// hostrixd restarts: a container that never stopped is tracked again, unless
/// it would not be made the same now.
#[tokio::test]
async fn a_container_that_never_stopped_is_taken_back() {
    let engine = MemoryEngine::new();
    let runtime = || ContainerRuntime::new(engine.clone(), Arc::new(ManualClock::default()));
    let mut spec = spec("ghcr.io/acme/shop:v3", 41063);
    let name = hostrix_contracts::model::PROCESS_VARIABLE.to_owned();
    spec.env.insert(name, "queue".into());
    let first = runtime().start(&spec, &NullLogs).await.unwrap();

    let next = runtime();
    let left = Left {
        instance: spec.instance,
        mode: ExecutionMode::Container,
        app: Some(spec.app),
        release: Some(spec.release),
        port: Some(41063),
        process: Some("queue".into()),
    };
    assert_eq!(next.left().await.unwrap(), [left]);
    // Its variables are those it started with, and none is in its labels.
    let mut same = spec.clone();
    same.env.insert("SINCE".into(), "then".into());
    let status = next.take_back(&same).await.unwrap().unwrap();
    assert_eq!(status.handle, first.handle);
    let created = engine.spec_of(&first.handle.unwrap()).unwrap();
    assert!(!created.labels.values().any(|said| said.contains("bonjour")));

    let mut other = spec.clone();
    other.limits.memory_mib = Some(7);
    assert_eq!(next.take_back(&other).await.unwrap(), None);
    assert_eq!(
        next.kept_apart(true).take_back(&spec).await.unwrap(),
        None,
        "not on the network it would join now"
    );
    // Whoever does not track it stops it all the same.
    runtime().stop(spec.instance, 1).await.unwrap();
    assert!(runtime().left().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_image_that_no_longer_arrives_is_not_waited_for() {
    let short = Duration::from_millis(20);
    let said = heard("postgres:18", short, async { 7 }).await;
    assert_eq!(said.unwrap(), 7);
    let silent = heard("postgres:18", short, std::future::pending::<()>()).await;
    let error = silent.unwrap_err();
    assert!(matches!(error, HostrixError::Unavailable(_)), "{error:?}");
    assert!(error.to_string().contains("pulling postgres:18"), "{error}");
}
