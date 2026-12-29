use super::*;

mod folders;

const FULL: &str = r#"
[app]
stack = "rust"
mode = "native"
root = "services/api"

[build]
command = "cargo build --release --locked"
output = "target/release/api"
memory_mib = 4096
timeout_secs = 1800
env = { RUSTFLAGS = "-C target-cpu=native" }

[run]
command = "./target/release/api --port $PORT"
port = 8080
instances = 2
memory_mib = 512
cpu_millis = 500

[health]
path = "/health"
interval_secs = 10
timeout_secs = 3
grace_secs = 30

[deploy]
branch = "release/2.0"
auto = true

[env]
RUST_LOG = "info"
"#;

fn problems_of(text: &str) -> String {
    Manifest::parse(text).unwrap_err().to_string()
}

#[test]
fn a_complete_manifest_is_read() {
    let manifest = Manifest::parse(FULL).unwrap();
    assert_eq!(manifest.app.stack, Some(Stack::Rust));
    assert_eq!(manifest.app.mode, Some(ExecutionMode::Native));
    assert_eq!(manifest.app.root.as_deref(), Some("services/api"));
    assert_eq!(
        manifest.build.command.as_deref(),
        Some("cargo build --release --locked")
    );
    assert_eq!(manifest.build.env["RUSTFLAGS"], "-C target-cpu=native");
    assert_eq!(manifest.run.port, Some(8080));
    assert_eq!(manifest.run.instances, Some(2));
    assert_eq!(manifest.health.path.as_deref(), Some("/health"));
    assert_eq!(manifest.deploy.branch.as_deref(), Some("release/2.0"));
    assert_eq!(manifest.deploy.auto, Some(true));
    assert_eq!(manifest.env["RUST_LOG"], "info");
}

#[test]
fn everything_is_optional() {
    assert_eq!(Manifest::parse("").unwrap(), Manifest::default());
    let manifest = Manifest::parse("[run]\nport = 3000\n").unwrap();
    assert_eq!(manifest.run.port, Some(3000));
    assert_eq!(manifest.build, BuildSection::default());
}

#[test]
fn a_typo_is_an_error_that_says_where() {
    let text = problems_of("[run]\nport = 3000\ncomand = \"x\"\n");
    assert!(text.contains("comand"), "{text}");
    assert!(text.contains("line 3") || text.contains("3 |"), "{text}");
    let text = problems_of("[biuld]\ncommand = \"x\"\n");
    assert!(text.contains("biuld"), "{text}");
    let text = problems_of("[app]\nstack = \"cobol\"\n");
    assert!(text.contains("cobol"), "{text}");
    let text = problems_of("[run]\nport = 70000\n");
    assert!(text.contains("port") || text.contains("70000"), "{text}");
}

#[test]
fn every_problem_is_reported_at_once() {
    let text = problems_of(
        r#"
[app]
root = "../outside"
[build]
command = "   "
output = "/abs"
memory_mib = 1
dockerfile = "../Dockerfile"
target = "web\nRUN id"
[run]
port = 80
instances = 0
[health]
path = "health"
interval_secs = 2
timeout_secs = 5
[deploy]
branch = "bad..name"
[env]
PORT = "1"
HOSTRIX_TOKEN = "x"
"1BAD" = "x"
DATABASE_URL = "postgres://shop:s3cr3t-pass@db.internal/shop"
"#,
    );
    assert!(
        !text.contains("s3cr3t"),
        "the value is never repeated: {text}"
    );
    for expected in [
        "app.root",
        "build.command is empty",
        "build.output",
        "build.dockerfile",
        "build.target",
        "build.memory_mib",
        "run.port (80)",
        "run.instances (0)",
        "health.path",
        "health.timeout_secs (5)",
        "deploy.branch",
        "env.PORT is set by HOSTRIX",
        "env.HOSTRIX_TOKEN is set by HOSTRIX",
        "env.1BAD is not a valid variable name",
        "env.DATABASE_URL holds an address with its password: a secret never goes in hostrix.toml",
    ] {
        assert!(text.contains(expected), "{expected} missing in:\n{text}");
    }
}

#[test]
fn the_file_is_read_from_the_checkout() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        Manifest::read(dir.path()).unwrap(),
        None,
        "no file, no manifest"
    );

    std::fs::write(dir.path().join(FILE_NAME), FULL).unwrap();
    let manifest = Manifest::read(dir.path()).unwrap().unwrap();
    assert_eq!(manifest.run.port, Some(8080));

    std::fs::write(dir.path().join(FILE_NAME), [0xff, 0xfe]).unwrap();
    assert!(Manifest::read(dir.path()).is_err(), "not UTF-8");

    std::fs::write(dir.path().join(FILE_NAME), "#".repeat(MAX_BYTES + 1)).unwrap();
    let error = Manifest::read(dir.path()).unwrap_err().to_string();
    assert!(error.contains("larger"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("secret.toml"), "[run]\nport = 9000\n").unwrap();
    std::os::unix::fs::symlink(
        elsewhere.path().join("secret.toml"),
        dir.path().join(FILE_NAME),
    )
    .unwrap();
    let error = Manifest::read(dir.path()).unwrap_err().to_string();
    assert!(error.contains("plain file"), "{error}");
}

#[test]
fn a_manifest_round_trips() {
    let manifest = Manifest::parse(FULL).unwrap();
    let text = toml::to_string(&manifest).unwrap();
    assert_eq!(Manifest::parse(&text).unwrap(), manifest);
}

mod plan {
    use hostrix_contracts::model::HealthCheck;

    use super::*;
    use crate::plan::{DEFAULT_GRACE_SECS, plan};

    fn checkout(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    const AXUM: (&str, &str) = (
        "Cargo.toml",
        "[package]\nname = \"api\"\n[dependencies]\naxum = \"0.8\"\n",
    );
    const MAIN: (&str, &str) = ("src/main.rs", "fn main() {}\n");

    #[test]
    fn detection_alone_makes_a_plan() {
        let dir = checkout(&[AXUM, MAIN, ("Cargo.lock", "")]);
        let plan = plan_for(dir.path()).unwrap();
        assert_eq!(plan.stack, Stack::Rust);
        assert_eq!(plan.framework.as_deref(), Some("axum"));
        assert_eq!(plan.mode, ExecutionMode::Native);
        assert_eq!(plan.root, ".");
        assert_eq!(
            plan.build.as_deref(),
            Some("cargo build --release --locked --bin api")
        );
        assert_eq!(plan.run.as_deref(), Some("./target/release/api"));
        assert!(!plan.serve_static);
        assert_eq!(plan.port, None, "HOSTRIX chooses the port");
        assert_eq!(plan.instances, 1);
        let health = plan.health.as_ref().unwrap();
        assert_eq!(health.check, HealthCheck::Tcp);
        assert_eq!(health.grace_secs, DEFAULT_GRACE_SECS);
        assert_eq!(plan.origins["run"], Origin::Detected);
        assert_eq!(plan.origins["health"], Origin::Default);
        assert_eq!(plan.confidence, 95);
        assert!(plan.warnings[0].contains("health.path"));
        let text = plan.explain();
        for expected in [
            "Rust (axum), 95 % sure.",
            "Runs as a native process (default).",
            "Start: ./target/release/api (detected).",
            "Port: chosen by HOSTRIX, given in $PORT.",
            "Health: the port opens, every 10 s (default).",
        ] {
            assert!(text.contains(expected), "{expected} in:\n{text}");
        }
    }

    #[test]
    fn the_manifest_overrides_the_detection() {
        let dir = checkout(&[
            AXUM,
            MAIN,
            (
                "hostrix.toml",
                "[run]\ncommand = \"./target/release/api --serve\"\nport = 8080\ninstances = 3\nmemory_mib = 256\n\
                 [health]\npath = \"/ready\"\ninterval_secs = 2\n\
                 [deploy]\nbranch = \"prod\"\nauto = false\n[env]\nRUST_LOG = \"debug\"\n",
            ),
        ]);
        let plan = plan_for(dir.path()).unwrap();
        assert_eq!(plan.run.as_deref(), Some("./target/release/api --serve"));
        assert_eq!(plan.origins["run"], Origin::Manifest);
        assert_eq!(
            plan.build.as_deref(),
            Some("cargo build --release --bin api")
        );
        assert_eq!(plan.origins["build"], Origin::Detected);
        assert_eq!(plan.port, Some(8080));
        assert_eq!(plan.instances, 3);
        assert_eq!(plan.run_limits.memory_mib, Some(256));
        let health = plan.health.unwrap();
        assert_eq!(
            health.check,
            HealthCheck::Http {
                path: "/ready".into()
            }
        );
        assert_eq!(health.timeout_secs, 2, "never longer than the interval");
        assert_eq!(plan.deploy_branch.as_deref(), Some("prod"));
        assert_eq!(plan.auto_deploy, Some(false));
        assert_eq!(plan.env["RUST_LOG"], "debug");
        assert!(plan.warnings.is_empty());
    }

    #[test]
    fn a_fully_described_application_is_certain() {
        let dir = checkout(&[(
            "hostrix.toml",
            "[app]\nstack = \"go\"\n[build]\ncommand = \"make\"\n[run]\ncommand = \"./server\"\n",
        )]);
        let plan = plan_for(dir.path()).unwrap();
        assert_eq!(plan.stack, Stack::Go);
        assert_eq!(plan.confidence, 100);
        assert_eq!(plan.origins["stack"], Origin::Manifest);
    }

    #[test]
    fn static_sites_and_containers() {
        let dir = checkout(&[(
            "package.json",
            r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"7"}}"#,
        )]);
        let plan = plan_for(dir.path()).unwrap();
        assert!(plan.serve_static);
        assert_eq!(plan.run, None);
        assert_eq!(plan.output.as_deref(), Some("dist"));
        assert_eq!(plan.health, None);
        assert!(
            plan.explain()
                .contains("Serves the files of dist/ as they are.")
        );

        let dir = checkout(&[(
            "Dockerfile",
            "FROM nginx\nEXPOSE 80\nHEALTHCHECK CMD wget -qO- http://localhost/up\n",
        )]);
        let plan = plan_for(dir.path()).unwrap();
        assert_eq!(plan.mode, ExecutionMode::Container);
        assert_eq!(plan.origins["mode"], Origin::Detected);
        assert_eq!(plan.port, Some(80));
        assert_eq!(
            plan.health.unwrap().check,
            HealthCheck::Http { path: "/up".into() }
        );
    }

    #[test]
    fn the_manifest_can_choose_the_stack_and_the_project() {
        let dir = checkout(&[
            ("api/Cargo.toml", AXUM.1),
            ("api/src/main.rs", MAIN.1),
            (
                "web/package.json",
                r#"{"scripts":{"start":"node server.js"}}"#,
            ),
            ("Dockerfile", "FROM scratch\n"),
        ]);
        let manifest = Manifest::parse("[app]\nroot = \"web\"\n").unwrap();
        let analysis = hostrix_detector::analyze(dir.path(), Some("web")).unwrap();
        let chosen = plan(Some(&manifest), &analysis).unwrap();
        assert_eq!(chosen.stack, Stack::Node);
        assert_eq!(chosen.root, "web");
        assert_eq!(chosen.origins["root"], Origin::Manifest);
        assert_eq!(chosen.run.as_deref(), Some("npm run start"));

        let manifest = Manifest::parse("[app]\nstack = \"docker\"\n").unwrap();
        let analysis = hostrix_detector::analyze(dir.path(), None).unwrap();
        let chosen = plan(Some(&manifest), &analysis).unwrap();
        assert_eq!(chosen.stack, Stack::Docker);
        assert_eq!(chosen.mode, ExecutionMode::Container);
    }

    #[test]
    fn what_cannot_be_started_is_refused_with_the_reason() {
        let dir = checkout(&[("README.md", "")]);
        let error = plan_for(dir.path()).unwrap_err().to_string();
        assert!(error.contains("nothing was recognized"), "{error}");

        let dir = checkout(&[
            ("Cargo.toml", "[package]\nname = \"lib\"\n"),
            ("src/lib.rs", ""),
        ]);
        let error = plan_for(dir.path()).unwrap_err().to_string();
        assert!(error.contains("run.command"), "{error}");
        assert!(error.contains("library"), "{error}");

        let dir = checkout(&[
            ("Cargo.toml", "[package]\nname = \"lib\"\n"),
            ("src/lib.rs", ""),
            ("hostrix.toml", "[run]\ncommand = \"./serve.sh\"\n"),
        ]);
        assert_eq!(
            plan_for(dir.path()).unwrap().run.as_deref(),
            Some("./serve.sh")
        );
    }

    #[test]
    fn hostrix_plans_its_own_deployment() {
        // Its hostrix.toml: the site in site/, not the Rust workspace
        // around it.
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let plan = plan_for(&repo).unwrap();
        assert_eq!(plan.root, "site");
        assert_eq!(plan.stack, Stack::Rythme);
        assert_eq!(plan.mode, ExecutionMode::Native);
        assert_eq!(plan.build.as_deref(), Some("facile check"));
        assert_eq!(plan.run.as_deref(), Some("facile serve"));
        assert_eq!(plan.run_limits.memory_mib, Some(256));
        assert_eq!(plan.deploy_branch.as_deref(), Some("master"));
    }
}

#[test]
fn volumes_are_checked() {
    let manifest = Manifest::parse(
        "[run]\nvolumes = { data = \"/var/lib/data\", uploads = \"/srv/uploads\" }\n",
    )
    .unwrap();
    assert_eq!(manifest.run.volumes["data"], "/var/lib/data");
    let text =
        problems_of("[run]\nvolumes = { Data = \"relative\", ok = \"/a/../b\", root = \"/\" }\n");
    for expected in [
        "run.volumes.Data is not a volume name",
        "run.volumes.Data (\"relative\")",
        "run.volumes.ok",
        "run.volumes.root",
    ] {
        assert!(text.contains(expected), "{expected} in {text}");
    }
}

#[test]
fn health_can_be_a_command_or_a_port_with_thresholds() {
    use hostrix_contracts::model::HealthCheck;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(FILE_NAME),
        "[app]\nstack = \"go\"\n[run]\ncommand = \"./server\"\n[health]\ncommand = \"./healthcheck --port $PORT\"\nhealthy_threshold = 2\nunhealthy_threshold = 5\n",
    )
    .unwrap();
    let plan = plan_for(dir.path()).unwrap();
    let health = plan.health.unwrap();
    assert_eq!(
        health.check,
        HealthCheck::Command {
            command: "./healthcheck --port $PORT".into()
        }
    );
    assert_eq!(
        (health.healthy_threshold, health.unhealthy_threshold),
        (2, 5)
    );

    std::fs::write(
        dir.path().join(FILE_NAME),
        "[app]\nstack = \"go\"\n[run]\ncommand = \"./server\"\n[health]\ntcp = true\n",
    )
    .unwrap();
    let health = plan_for(dir.path()).unwrap().health.unwrap();
    assert_eq!(health.check, HealthCheck::Tcp);
    assert_eq!(
        (health.healthy_threshold, health.unhealthy_threshold),
        (1, 3),
        "the defaults"
    );

    let text = problems_of("[health]\npath = \"/up\"\ntcp = true\nunhealthy_threshold = 0\n");
    assert!(
        text.contains("choose one of path, command, tcp and running"),
        "{text}"
    );
    assert!(text.contains("health.unhealthy_threshold (0)"), "{text}");
}

#[test]
fn the_strategy_is_one_of_four() {
    use hostrix_contracts::model::Strategy;

    let manifest = Manifest::parse("[deploy]\nstrategy = \"standard\"\n").unwrap();
    assert_eq!(manifest.deploy.strategy, Some(Strategy::Standard));
    let manifest = Manifest::parse("[deploy]\nstrategy = \"blue_green\"\n").unwrap();
    assert_eq!(manifest.deploy.strategy, Some(Strategy::BlueGreen));
    assert_eq!(Manifest::parse("").unwrap().deploy.strategy, None);
    let error = Manifest::parse("[deploy]\nstrategy = \"yolo\"\n")
        .unwrap_err()
        .to_string();
    assert!(error.contains("unknown variant `yolo`"), "{error}");
}

#[test]
fn the_routing_says_how_requests_spread() {
    use hostrix_contracts::model::{Balance, Routing};

    let manifest =
        Manifest::parse("[routing]\nbalance = \"least_connections\"\nsticky = true\n").unwrap();
    assert_eq!(
        manifest.routing,
        Routing {
            balance: Balance::LeastConnections,
            sticky: true
        }
    );
    assert_eq!(Manifest::parse("").unwrap().routing, Routing::default());
    assert!(Manifest::parse("[routing]\nbalance = \"random\"\n").is_err());
    assert!(Manifest::parse("[routing]\nweights = [1]\n").is_err());
}

#[test]
fn what_is_done_before_the_instances_is_checked() {
    let manifest = Manifest::parse(
        "[placement]\nnodes = true\ncountries = [\"FR\"]\n[routing]\nbalance = \"latency\"\n\
         [edge]\ncache = true\nnodes = true\nlimit = { per_second = 20, burst = 100 }\n\
         block = [\"203.0.113.0/24\"]\n\
         [[edge.rules]]\npath = \"/assets/*\"\nseconds = 86400\nstale_seconds = 600\n",
    )
    .unwrap();
    assert_eq!(manifest.edge.rule("/assets/a.css").unwrap().seconds, 86400);
    assert_eq!(manifest.edge.limit.unwrap().burst, 100);
    let error = Manifest::parse(
        "[edge]\nblock = [\"here\"]\n[[edge.rules]]\npath = \"assets\"\nseconds = 1\n",
    )
    .unwrap_err()
    .to_string();
    for said in ["edge.block", "is not a path", "edge.cache = true"] {
        assert!(error.contains(said), "{error}");
    }
    assert!(Manifest::parse("[edge]\nttl = 3\n").is_err());
}

#[test]
fn who_enters_is_checked() {
    let manifest = Manifest::parse(
        "[access]\npeople = \"members\"\npublic = [\"/health\", \"/hooks/*\"]\nsession_hours = 8\n",
    )
    .unwrap();
    assert!(manifest.access.asks("/orders").is_some());
    assert!(manifest.access.asks("/hooks/pay").is_none());
    let error = Manifest::parse("[access]\npublic = [\"health\"]\nsession_hours = 0\n")
        .unwrap_err()
        .to_string();
    for said in ["say who enters", "is not a path", "between 1 and"] {
        assert!(error.contains(said), "{error}");
    }
    assert!(Manifest::parse("[access]\npeople = \"everybody\"\n").is_err());
}

#[test]
fn a_canary_is_checked_before_it_is_deployed() {
    let manifest =
        Manifest::parse("[canary]\ninitial_percent = 5\nsteps = [20, 60]\nmax_p95_ms = 500\n")
            .unwrap();
    assert_eq!(manifest.canary.shares(), [5, 20, 60, 100]);
    assert_eq!(
        Manifest::parse("").unwrap().canary.shares(),
        [10, 25, 50, 100]
    );
    for (text, wrong) in [
        ("initial_percent = 0", "canary.initial_percent"),
        ("initial_percent = 100", "canary.initial_percent"),
        ("steps = [50, 20]", "canary.steps"),
        ("observe_secs = 0", "canary.observe_secs"),
        ("max_error_percent = 101", "canary.max_error_percent"),
        ("max_p95_ms = 1234", "canary.max_p95_ms"),
    ] {
        let error = Manifest::parse(&format!("[canary]\n{text}\n"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(wrong), "{text}: {error}");
    }
}

#[test]
fn migrations_are_told_where_hostrix_does_not_look() {
    let manifest =
        Manifest::parse("[migrations]\npaths = [\"sql/changes\"]\ndestructive = true\n").unwrap();
    assert_eq!(manifest.migrations.paths, ["sql/changes"]);
    assert!(manifest.migrations.destructive);
    assert!(!Manifest::parse("").unwrap().migrations.destructive);
    let error = Manifest::parse("[migrations]\npaths = [\"../elsewhere\"]\n")
        .unwrap_err()
        .to_string();
    assert!(error.contains("migrations.paths"), "{error}");
}

#[test]
fn an_application_asks_for_the_nodes_of_a_cluster() {
    let analysis = hostrix_detector::analyze(tempfile::tempdir().unwrap().path(), None).unwrap();
    let asks = |mode: &str| {
        let manifest = Manifest::parse(&format!(
            "[app]\nstack = \"python\"\nmode = \"{mode}\"\n[run]\ncommand = \"python3 app.py\"\n\
             [placement]\nnodes = true\nlabels = {{ region = \"eu\" }}\n"
        ))
        .unwrap();
        crate::plan::plan(Some(&manifest), &analysis).unwrap()
    };
    let native = asks("native");
    assert!(native.placement.nodes);
    assert_eq!(native.placement.labels["region"], "eu");
    let warned = |plan: &Plan| plan.warnings.iter().any(|w| w.contains("placement.nodes"));
    assert!(!warned(&native));
    assert!(warned(&asks("container")));

    let asked = Manifest::parse(
        "[placement]\nnodes = true\nregions = [\"paris\", \"lyon\"]\ncountries = [\"FR\"]\n\
         spread = \"region\"\n",
    )
    .unwrap()
    .placement;
    assert_eq!(asked.regions, ["paris", "lyon"]);
    assert_eq!(asked.countries, ["FR"]);
    assert_eq!(asked.spread, hostrix_contracts::model::Spread::Region);
    // The countries alone are for this server too; the rest chooses nodes.
    Manifest::parse("[placement]\ncountries = [\"FR\"]\n").unwrap();
    for (bad, why) in [
        ("spread = \"zone\"", "placement.nodes = true"),
        ("regions = [\"paris\"]", "placement.nodes = true"),
        ("countries = [\"France\"]", "two capital letters"),
        ("spread = \"galaxy\"", "galaxy"),
    ] {
        let error = Manifest::parse(&format!("[placement]\n{bad}\n")).unwrap_err();
        assert!(error.to_string().contains(why), "{error}");
    }

    assert!(!Manifest::default().placement.nodes, "only when asked");
    let error = Manifest::parse("[placement]\nlabels = { region = \"eu\" }\n").unwrap_err();
    assert!(
        error.to_string().contains("placement.nodes = true"),
        "{error}"
    );
}

/// The image of the project is what runs, not what its language does usually.
#[test]
fn its_dockerfile_says_the_port_and_the_page() {
    use hostrix_contracts::model::HealthCheck;
    let of = |manifest: &str| {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write(
            "package.json",
            r#"{"scripts":{"start":"node ."},"dependencies":{"express":"^5"}}"#,
        );
        write("hostrix.toml", manifest);
        write(
            "Dockerfile",
            "FROM node AS build\nEXPOSE 9229\nFROM nginx\nEXPOSE 80 443\n\
             HEALTHCHECK CMD curl -f http://localhost/up || exit 1\n",
        );
        let mut plan = plan_for(dir.path()).unwrap();
        assert_eq!(plan.stack, hostrix_contracts::model::Stack::Node);
        plan.take_from_image(dir.path()).unwrap();
        (plan.port, plan.health.unwrap().check)
    };
    let page = |path: &str| HealthCheck::Http { path: path.into() };
    assert_eq!(of(""), (Some(80), page("/up")));
    let said = of("[run]\nport = 8080\n[health]\npath = \"/ok\"\n");
    assert_eq!(said, (Some(8080), page("/ok")));
}

mod workers {
    use super::*;

    fn planned(files: &[(&str, &[u8])]) -> HostrixResult<Plan> {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        plan_for(dir.path())
    }

    const PROJECT: (&str, &[u8]) = ("requirements.txt", b"flask\ngunicorn\n");
    const PROCFILE: (&str, &[u8]) = (
        "Procfile",
        b"web: gunicorn app:app\nCeleryBeat: celery beat\nworker: celery worker\n\
          release: ./migrate\nconsole: python\n",
    );

    #[test]
    fn those_of_the_procfile_run_when_their_name_says_so() {
        let plan = planned(&[PROJECT, PROCFILE]).unwrap();
        let names: Vec<&String> = plan.workers.keys().collect();
        assert_eq!(names, ["CeleryBeat", "worker"]);
        let worker = &plan.workers["worker"];
        assert_eq!(worker.command, "celery worker");
        assert_eq!(worker.instances, 1);
        let said = plan.warnings.join("\n");
        assert!(said.contains("[workers.console]"), "{said}");
        assert!(plan.explain().contains("worker, celery worker (1)"));
    }

    #[test]
    fn the_manifest_has_the_last_word() {
        let manifest = b"[run]\nmemory_mib = 512\n[workers.console]\n\
            [workers.worker]\ncommand = \"celery worker -c 2\"\ninstances = 3\nmemory_mib = 128\n\
            [workers.CeleryBeat]\ninstances = 0\n";
        let plan = planned(&[PROJECT, PROCFILE, ("hostrix.toml", manifest)]).unwrap();
        let names: Vec<&String> = plan.workers.keys().collect();
        assert_eq!(names, ["console", "worker"]);
        let worker = &plan.workers["worker"];
        assert_eq!(worker.command, "celery worker -c 2");
        assert_eq!((worker.instances, worker.limits.memory_mib), (3, Some(128)));
        assert_eq!(plan.workers["console"].limits.memory_mib, Some(512));
    }

    /// What answers nobody: a bot, or a project of background processes alone.
    #[test]
    fn a_bot_only_has_to_run() {
        use hostrix_contracts::model::{HealthCheck, Strategy};
        let check = |files: &[(&str, &[u8])]| {
            let plan = planned(files).unwrap();
            let check = plan.health.map(|health| health.check).unwrap();
            (check, plan.strategy, plan.run.unwrap_or_default())
        };
        const BOT: (&str, &[u8]) = (
            "package.json",
            br#"{"scripts":{"start":"node bot.js"},"dependencies":{"discord.js":"^14"}}"#,
        );
        let (health, strategy, run) = check(&[BOT]);
        assert_eq!(
            (health, strategy),
            (HealthCheck::Running, Strategy::Standard)
        );
        assert!(run.contains("start") || run.contains("bot.js"), "{run}");
        // It serves pages too.
        let both = br#"{"scripts":{"start":"node bot.js"},
            "dependencies":{"discord.js":"^14","express":"^5"}}"#;
        assert_eq!(check(&[("package.json", both)]).0, HealthCheck::Tcp);
        let web: (&str, &[u8]) = ("Procfile", b"web: node bot.js\n");
        assert_eq!(check(&[BOT, web]).0, HealthCheck::Tcp);
        let said: (&str, &[u8]) = ("hostrix.toml", b"[health]\nrunning = false\n");
        assert_eq!(check(&[BOT, said]).0, HealthCheck::Tcp);

        // Nothing but a process: it is the application, once.
        let alone: (&str, &[u8]) = ("Procfile", b"worker: python bot.py\n");
        let files: &[(&str, &[u8])] = &[("requirements.txt", b"aiogram\n"), alone];
        let (health, strategy, run) = check(files);
        assert_eq!(
            (health, strategy),
            (HealthCheck::Running, Strategy::Standard)
        );
        assert_eq!(run, "python bot.py");
        assert!(planned(files).unwrap().workers.is_empty());
        let manifest: (&str, &[u8]) = (
            "hostrix.toml",
            b"[workers.jobs]\ncommand = \"python jobs.py\"\ninstances = 2\nmemory_mib = 99\n",
        );
        let plan = planned(&[("requirements.txt", b"celery\n"), manifest]).unwrap();
        assert_eq!(plan.run.as_deref(), Some("python jobs.py"));
        assert_eq!((plan.instances, plan.run_limits.memory_mib), (2, Some(99)));

        let settled =
            b"[app]\nstack = \"python\"\n[run]\ncommand = \"./x\"\n[health]\nrunning = true\n";
        assert_eq!(check(&[("hostrix.toml", settled)]).0, HealthCheck::Running);
        // Nothing would wake it up.
        let sleepy: (&str, &[u8]) = ("hostrix.toml", b"[run]\nsleep_after_secs = 600\n");
        let plan = planned(&[BOT, sleepy]).unwrap();
        assert_eq!(plan.sleep_after_secs, None);
        let said = plan.warnings.join("\n");
        assert!(
            said.contains("discord.js") && said.contains("wake it up"),
            "{said}"
        );
        let twice = problems_of("[health]\nrunning = true\npath = \"/\"\n");
        assert!(twice.contains("choose one"), "{twice}");
    }

    #[test]
    fn one_command_runs_before_a_release() {
        let command = |manifest: &'static [u8]| {
            let plan = planned(&[PROJECT, PROCFILE, ("hostrix.toml", manifest)]).unwrap();
            let before = plan.before.as_ref();
            before.map(|before| (before.command.clone(), before.limits.timeout_secs))
        };
        assert_eq!(command(b""), Some(("./migrate".into(), Some(900))));
        assert_eq!(command(b"[deploy]\ncommand = \"\"\n"), None);
        assert_eq!(
            command(b"[deploy]\ncommand = \"flask db upgrade\"\ncommand_timeout_secs = 60\n"),
            Some(("flask db upgrade".into(), Some(60)))
        );
        let plan = planned(&[PROJECT, PROCFILE]).unwrap();
        assert!(!plan.in_previews);
        assert!(plan.explain().contains("Before each release: ./migrate"));
        assert!(!plan.warnings.join(" ").contains("release"));
    }

    #[test]
    fn what_cannot_run_is_said() {
        let error = planned(&[
            PROJECT,
            (
                "hostrix.toml",
                b"[run]\ncommand = \"./web\"\n[workers.queue]\n",
            ),
        ])
        .unwrap_err();
        let error = error.to_string();
        assert!(error.contains("workers.queue.command"), "{error}");
        for (text, said) in [
            ("[workers.web]\ncommand = \"a\"", "not a name"),
            ("[workers.\"a b\"]\ncommand = \"a\"", "not a name"),
            ("[workers.a]\ncommand = \" \"", "workers.a.command"),
            ("[workers.a]\ninstances = 33", "at most 32"),
            ("[workers.a]\nmemory_mib = 4", "at least 16"),
            ("[function]\nmemory_mib = 64\n[workers.a]", "a function"),
        ] {
            let problems = problems_of(text);
            assert!(problems.contains(said), "{text}: {problems}");
        }
    }
}

mod functions {
    use super::*;
    use hostrix_contracts::function::FunctionSpec;
    use hostrix_contracts::model::HealthCheck;

    fn planned(files: &[(&str, &[u8])]) -> HostrixResult<Plan> {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        plan_for(dir.path())
    }

    const COMPONENT: &[u8] = b"\0asm\x0d\0\x01\0";
    const CARGO: &[u8] =
        b"[package]\nname = \"greet\"\nversion = \"0.1.0\"\n[dependencies]\nwstd = \"0.7\"\n";

    #[test]
    fn a_function_is_started_by_hostrix() {
        let plan = planned(&[
            ("Cargo.toml", CARGO),
            ("src/main.rs", b"fn main() {}"),
            (
                "hostrix.toml",
                b"[function]\nmemory_mib = 64\noutbound = [\"api.example.com\"]\n",
            ),
        ])
        .unwrap();
        let function = plan.function.clone().unwrap();
        assert_eq!(
            function,
            FunctionSpec {
                memory_mib: 64,
                outbound: vec!["api.example.com".into()],
                ..FunctionSpec::new("target/wasm32-wasip2/release/greet.wasm")
            }
        );
        assert_eq!(plan.run, Some(function.command()));
        assert!(!plan.serve_static);
        // Its host opens the port: enough to be healthy, nothing to warn of.
        assert_eq!(plan.health.as_ref().unwrap().check, HealthCheck::Tcp);
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        let said = plan.explain();
        assert!(said.contains("64 MiB and 30 s a request"), "{said}");
        assert!(said.contains("Calls api.example.com."), "{said}");
        assert!(!said.contains("Start:"), "{said}");
    }

    #[test]
    fn a_component_is_named_or_found() {
        let found = planned(&[("app.wasm", COMPONENT)]).unwrap();
        assert_eq!(found.stack, Stack::Wasm);
        assert_eq!(found.function.unwrap().file, "app.wasm");
        // Made by a build HOSTRIX knows nothing of.
        let named = planned(&[(
            "hostrix.toml",
            b"[build]\ncommand = \"make\"\n[function]\nfile = \"./out/app.wasm\"\n",
        )])
        .unwrap();
        assert_eq!(named.stack, Stack::Wasm);
        assert_eq!(named.output.as_deref(), Some("out/app.wasm"));
        assert_eq!(named.build.as_deref(), Some("make"));
        // A command of its own wins.
        let own = planned(&[
            ("app.wasm", COMPONENT),
            ("hostrix.toml", b"[run]\ncommand = \"wasmtime app.wasm\"\n"),
        ])
        .unwrap();
        assert_eq!(own.function, None);
        assert_eq!(own.run.as_deref(), Some("wasmtime app.wasm"));
    }

    #[test]
    fn what_makes_no_function_is_refused() {
        for (text, why) in [
            (
                "[function]\nfile = \"../app.wasm\"\n",
                "not a file of the project",
            ),
            ("[function]\nmemory_mib = 9000\n", "memory_mib goes from 1"),
            (
                "[function]\noutbound = [\"https://a.example\"]\n",
                "is not a host",
            ),
            (
                "[app]\nmode = \"container\"\n[function]\nfile = \"a.wasm\"\n",
                "needs no container",
            ),
            (
                "[run]\ncommand = \"x\"\n[function]\nfile = \"a.wasm\"\n",
                "started by HOSTRIX",
            ),
        ] {
            let error = Manifest::parse(text).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        let error = planned(&[
            ("index.html", b""),
            ("hostrix.toml", b"[function]\nmemory_mib = 64\n"),
        ])
        .unwrap_err()
        .to_string();
        assert!(error.contains("function.file"), "{error}");
    }
}

/// What the manifest says of a member of a workspace is said from its folder.
#[test]
fn a_member_of_a_workspace_is_planned_from_its_root() {
    let planned = |manifest: &str| {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in [
            ("package.json", r#"{"workspaces":["apps/*"]}"#),
            (
                "apps/api/package.json",
                r#"{"name":"api","scripts":{"start":"node x.js"},"dependencies":{"express":"5"}}"#,
            ),
            ("hostrix.toml", manifest),
        ] {
            let file = dir.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        crate::plan::plan_for(dir.path()).unwrap()
    };
    for manifest in ["", "[app]\nroot = \"apps/api\"\n"] {
        let plan = planned(manifest);
        assert_eq!(
            (plan.root.as_str(), plan.member.as_deref()),
            (".", Some("apps/api"))
        );
        assert_eq!(plan.build.as_deref(), Some("npm install"));
        assert_eq!(
            plan.run.as_deref(),
            Some("cd apps/api && exec npm run start")
        );
        assert!(
            plan.explain().contains("Project: apps/api/ ("),
            "{}",
            plan.explain()
        );
    }
    let own = "[app]\nroot = \"apps/api\"\n[run]\ncommand = \"node y.js\"\n";
    assert_eq!(
        planned(own).run.as_deref(),
        Some("cd apps/api && exec node y.js")
    );
    // Its build is written: all is as before, in its folder.
    let plan = planned(&format!("{own}[build]\ncommand = \"make\"\n"));
    assert_eq!((plan.root.as_str(), plan.member), ("apps/api", None));
    assert_eq!(plan.run.as_deref(), Some("node y.js"));
}
