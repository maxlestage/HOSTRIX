#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::*;
use crate::plan::plan_for;

fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A Node.js API with what it needs, and its plan and proposal.
fn project(manifest: Option<&str>) -> (tempfile::TempDir, Plan, Proposal) {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package.json",
        r#"{"scripts":{"start":"node server.js"},"dependencies":{"express":"^5.1.0","pg":"^8.16.0"}}"#,
    );
    write(
        dir.path(),
        ".env.example",
        "LOG_LEVEL=info\nSESSION_SECRET=\nWELCOME=\n",
    );
    write(
        dir.path(),
        "server.js",
        "process.env.DATABASE_URL; process.env.WELCOME;",
    );
    write(dir.path(), "uploads/.gitkeep", "");
    if let Some(manifest) = manifest {
        write(dir.path(), "hostrix.toml", manifest);
    }
    let analysis = hostrix_detector::analyze(dir.path(), None).unwrap();
    let plan = plan_for(dir.path()).unwrap();
    let proposal = propose(&plan, &analysis.needs);
    (dir, plan, proposal)
}

fn keys(proposal: &Proposal) -> Vec<&str> {
    proposal.items.iter().map(|i| i.key.as_str()).collect()
}

#[test]
fn what_is_proposed_and_what_the_manifest_already_settled() {
    let (_dir, _, proposal) = project(None);
    assert_eq!(
        keys(&proposal),
        [
            "env.DATABASE_URL",
            "env.LOG_LEVEL",
            "env.SESSION_SECRET",
            "env.WELCOME",
            "storage.uploads",
            "service.postgresql",
            "resources.memory_mib",
            "resources.cpu_millis"
        ]
    );
    let database = proposal.item("env.DATABASE_URL").unwrap();
    assert_eq!(database.area, Area::Secret);
    assert!(database.required);
    assert_eq!(
        database.reason,
        "read in server.js; the application needs it"
    );
    let level = proposal.item("env.LOG_LEVEL").unwrap();
    assert_eq!((level.area, level.value.as_str()), (Area::Env, "info"));
    assert_eq!(
        proposal.item("storage.uploads").unwrap().value,
        "/app/uploads"
    );
    assert_eq!(
        proposal.item("service.postgresql").unwrap().reason,
        "pg in package.json: DATABASE_URL gives its address"
    );
    assert_eq!(proposal.item("resources.memory_mib").unwrap().value, "256");

    // What hostrix.toml says is not proposed again.
    let (_dir, _, proposal) = project(Some(
        "[run]\nmemory_mib = 512\nvolumes = { files = \"/app/uploads\" }\n\n[env]\nLOG_LEVEL = \"warn\"\n",
    ));
    assert_eq!(
        keys(&proposal),
        [
            "env.DATABASE_URL",
            "env.SESSION_SECRET",
            "env.WELCOME",
            "service.postgresql",
            "resources.cpu_millis"
        ]
    );
}

#[test]
fn decisions_shape_the_plan() {
    let (_dir, mut plan, proposal) = project(None);
    let decisions: BTreeMap<String, Decision> = [
        ("env.DATABASE_URL", Decision::Accepted),
        ("env.LOG_LEVEL", Decision::Accepted),
        (
            "env.WELCOME",
            Decision::Modified {
                value: "bonjour".into(),
            },
        ),
        ("env.SESSION_SECRET", Decision::Refused),
        (
            "storage.uploads",
            Decision::Modified {
                value: "/var/lib/uploads".into(),
            },
        ),
        ("service.postgresql", Decision::Accepted),
        (
            "resources.memory_mib",
            Decision::Modified {
                value: "384".into(),
            },
        ),
        // No longer proposed: left aside.
        ("env.GONE", Decision::Accepted),
    ]
    .into_iter()
    .map(|(k, d)| (k.to_owned(), d))
    .collect();
    let applied = proposal.apply(&mut plan, &decisions).unwrap();
    assert_eq!(
        applied.applied,
        [
            "env.DATABASE_URL",
            "env.LOG_LEVEL",
            "env.WELCOME",
            "storage.uploads",
            "service.postgresql",
            "resources.memory_mib"
        ]
    );
    assert_eq!(applied.refused, ["env.SESSION_SECRET"]);
    assert_eq!(applied.pending, ["resources.cpu_millis"]);

    assert_eq!(plan.env.get("LOG_LEVEL").map(String::as_str), Some("info"));
    assert_eq!(plan.env.get("WELCOME").map(String::as_str), Some("bonjour"));
    assert_eq!(
        plan.expected_env
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["DATABASE_URL"]
    );
    assert_eq!(plan.volumes.len(), 1);
    assert_eq!(
        (plan.volumes[0].name.as_str(), plan.volumes[0].path.as_str()),
        ("uploads", "/var/lib/uploads")
    );
    assert_eq!(plan.run_limits.memory_mib, Some(384));
    assert_eq!(plan.run_limits.cpu_millis, None);
    assert_eq!(plan.origins.get("memory"), Some(&Origin::Accepted));
    assert!(
        plan.warnings
            .iter()
            .any(|w| w == "1 need proposed and not decided yet: resources.cpu_millis (accept, modify or refuse them)"),
        "{:?}",
        plan.warnings
    );

    let explained = plan.explain();
    assert!(
        explained.contains("Memory: 384 MiB (proposed, then accepted).")
            && explained.contains("Expects: DATABASE_URL."),
        "{explained}"
    );

    // The secret is not given yet: the deployment would stop.
    assert_eq!(plan.missing_env(&BTreeSet::new()), ["DATABASE_URL"]);
    let secrets: BTreeSet<String> = ["DATABASE_URL".to_owned()].into();
    assert!(plan.missing_env(&secrets).is_empty());
}

#[test]
fn nothing_applies_before_a_decision() {
    let (_dir, mut plan, proposal) = project(None);
    let before = plan.clone();
    let applied = proposal.apply(&mut plan, &BTreeMap::new()).unwrap();
    assert!(applied.applied.is_empty());
    assert_eq!(applied.pending.len(), proposal.items.len());
    assert_eq!(plan.env, before.env);
    assert_eq!(plan.volumes, before.volumes);
    assert_eq!(plan.run_limits, before.run_limits);
    assert!(plan.expected_env.is_empty());
    assert_eq!(plan.warnings.len(), before.warnings.len() + 1);
}

#[test]
fn a_modification_must_fit_its_item() {
    let (_dir, _, proposal) = project(None);
    let modified = |value: &str| Decision::Modified {
        value: value.to_owned(),
    };
    for (key, value) in [
        ("env.DATABASE_URL", "postgres://x"),
        ("storage.uploads", "relative/path"),
        ("storage.uploads", "/app/../etc"),
        ("service.postgresql", "NOT A NAME"),
        ("service.postgresql", "PORT"),
        ("resources.memory_mib", "8"),
        ("resources.memory_mib", "lots"),
        ("resources.cpu_millis", "0"),
    ] {
        assert!(
            proposal.check(key, &modified(value)).is_err(),
            "{key} = {value}"
        );
    }
    for (key, value) in [
        ("env.LOG_LEVEL", "debug"),
        ("storage.uploads", "/srv/files"),
        ("service.postgresql", "PG_URL"),
        ("resources.memory_mib", "2048"),
        ("resources.cpu_millis", "250"),
    ] {
        proposal.check(key, &modified(value)).unwrap();
    }
    assert!(matches!(
        proposal.check("env.UNKNOWN", &Decision::Accepted),
        Err(HostrixError::NotFound { .. })
    ));
    let secret = proposal
        .check("env.SESSION_SECRET", &modified("x"))
        .unwrap_err()
        .to_string();
    assert!(secret.contains("set its value in the secrets"), "{secret}");
}

#[test]
fn decisions_read_and_written() {
    assert_eq!(
        Decision::from_parts("accepted", None).unwrap(),
        Decision::Accepted
    );
    assert_eq!(
        Decision::from_parts("modified", Some("1")).unwrap(),
        Decision::Modified { value: "1".into() }
    );
    assert_eq!(
        Decision::from_parts("refused", None).unwrap().choice(),
        "refused"
    );
    assert!(Decision::from_parts("modified", None).is_err());
    assert!(Decision::from_parts("accepted", Some("1")).is_err());
    assert!(Decision::from_parts("maybe", None).is_err());
    let json = serde_json::to_string(&Decision::Modified { value: "2".into() }).unwrap();
    assert_eq!(json, r#"{"choice":"modified","value":"2"}"#);
    let proposal = Proposal {
        apart: false,
        items: vec![Proposed {
            key: "env.A".into(),
            area: Area::Env,
            value: String::new(),
            required: true,
            reason: "read in a.js".into(),
            own: false,
            choices: Vec::new(),
        }],
    };
    let back: Proposal = serde_json::from_str(&serde_json::to_string(&proposal).unwrap()).unwrap();
    assert_eq!(back, proposal);
}

#[test]
fn what_nothing_runs_is_proposed_and_runs_once_accepted() {
    let made = |more: &[(&str, &str)]| {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            (
                "manage.py",
                "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'shop.settings')\n",
            ),
            ("requirements.txt", "Django==5.2\ncelery==5.5\ngunicorn\n"),
            ("shop/wsgi.py", "application = get_wsgi_application()\n"),
            ("shop/celery.py", "app = Celery('shop')\n"),
            ("shop/migrations/0001_initial.py", ""),
        ];
        for (name, text) in files.iter().chain(more) {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let analysis = hostrix_detector::analyze(dir.path(), None).unwrap();
        let manifest = crate::Manifest::read(dir.path()).unwrap();
        let plan = crate::plan::plan(manifest.as_ref(), &analysis).unwrap();
        let proposal = propose(&plan, &analysis.needs);
        (plan, proposal)
    };
    let (mut plan, proposal) = made(&[]);
    let migration = proposal.item("deploy.command").unwrap();
    assert_eq!(migration.reason, "1 migration of Django, that nothing runs");
    // Nothing runs before it is decided.
    assert!(plan.before.is_none() && plan.workers.is_empty());
    let bad = Decision::Modified {
        value: "a\nb".to_owned(),
    };
    assert!(proposal.check("workers.jobs", &bad).is_err());
    let decisions = BTreeMap::from([
        ("deploy.command".to_owned(), Decision::Accepted),
        (
            "workers.jobs".to_owned(),
            Decision::Modified {
                value: "celery -A shop worker -c 2".to_owned(),
            },
        ),
        (
            "resources.memory_mib".to_owned(),
            Decision::Modified {
                value: "300".to_owned(),
            },
        ),
    ]);
    proposal.apply(&mut plan, &decisions).unwrap();
    let before = plan.before.unwrap();
    assert_eq!(before.command, "python manage.py migrate --noinput");
    assert_eq!(before.limits.timeout_secs, Some(900));
    let worker = &plan.workers["jobs"];
    assert_eq!(worker.command, "celery -A shop worker -c 2");
    assert_eq!((worker.instances, worker.limits.memory_mib), (1, Some(300)));

    // Its compose.yaml knows better.
    let compose = "services: { web: { build: ., ports: [80] }, \
                   beat: { build: ., command: celery -A shop beat }, \
                   init: { build: ., command: python manage.py migrate shop } }";
    let (_, proposal) = made(&[("compose.yaml", compose)]);
    let value = |key: &str| proposal.item(key).map(|item| item.value.as_str());
    assert_eq!(value("workers.beat"), Some("celery -A shop beat"));
    assert_eq!(value("workers.jobs"), None);
    assert_eq!(
        value("deploy.command"),
        Some("python manage.py migrate shop")
    );

    // What is said is not proposed, even when it is nothing.
    let said = "[deploy]\ncommand = \"\"\n[workers.jobs]\ncommand = \"x\"\ninstances = 0\n";
    let (_, proposal) = made(&[("hostrix.toml", said)]);
    assert!(proposal.item("deploy.command").is_none());
    assert!(proposal.item("workers.jobs").is_none());
}

#[test]
fn an_hour_is_a_line_of_cron() {
    let dir = tempfile::tempdir().unwrap();
    let render = "services:\n  - { type: web, startCommand: python app.py }\n  \
                  - { type: cron, name: clean, schedule: '0  3 * * *', startCommand: python clean.py --all }\n  \
                  - { type: cron, name: wrong, schedule: 'at noon', startCommand: python x.py }\n";
    std::fs::write(dir.path().join("render.yaml"), render).unwrap();
    std::fs::write(dir.path().join("requirements.txt"), "flask\n").unwrap();
    let analysis = hostrix_detector::analyze(dir.path(), None).unwrap();
    let mut plan = crate::plan::plan(None, &analysis).unwrap();
    let proposal = propose(&plan, &analysis.needs);
    let clean = proposal.item("hours.clean").unwrap();
    assert_eq!(clean.value, "0  3 * * * python clean.py --all");
    assert!(proposal.item("hours.wrong").is_none());
    let line = |value: &str| {
        let decision = Decision::Modified {
            value: value.to_owned(),
        };
        proposal.check("hours.clean", &decision)
    };
    line("@hourly python clean.py").unwrap();
    for wrong in [
        "* * * *",
        "0 3 * * *",
        "0 99 * * * x",
        "@hourly",
        "every day x",
    ] {
        assert!(line(wrong).is_err(), "{wrong}");
    }
    let decisions = BTreeMap::from([("hours.clean".to_owned(), Decision::Accepted)]);
    proposal.apply(&mut plan, &decisions).unwrap();
    let trigger = &plan.triggers.triggers[0];
    assert_eq!(trigger.schedule.as_deref(), Some("0  3 * * *"));
    assert_eq!(trigger.command.as_deref(), Some("python clean.py --all"));
}
