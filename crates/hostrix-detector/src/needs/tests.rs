#![allow(clippy::unwrap_used)]

use std::path::Path;

use super::*;
use crate::analyze;

fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn env<'a>(needs: &'a Needs, name: &str) -> &'a EnvNeed {
    needs
        .env
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} not found in {:?}", needs.env))
}

#[test]
fn a_node_api_and_what_it_expects() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package.json",
        r#"{"name":"api","scripts":{"start":"node server.js"},
            "dependencies":{"express":"^5.1.0","pg":"^8.16.0","ioredis":"^5.6.1"}}"#,
    );
    write(
        dir.path(),
        ".env.example",
        "# The database\nDATABASE_URL=postgres://localhost/api\nexport LOG_LEVEL=\"info\" # how much\nSTRIPE_SECRET_KEY=\nFEATURE_X=\n",
    );
    write(
        dir.path(),
        "server.js",
        "const port = process.env.PORT || 3000;\n\
         const key = process.env.SESSION_KEY;\n\
         const region = process.env.REGION ?? 'eu';\n\
         const url = process.env[\"REDIS_URL\"];\n\
         const home = process.env.HOME;\n\
         const own = process.env.HOSTRIX_RELEASE;\n",
    );
    write(
        dir.path(),
        "node_modules/pg/index.js",
        "process.env.PGHOST;",
    );
    write(dir.path(), "tests/a.test.js", "process.env.TEST_ONLY;");

    let analysis = analyze(dir.path(), None).unwrap();
    let needs = &analysis.needs;
    let names: Vec<&str> = needs.env.iter().map(|e| e.name.as_str()).collect();
    // Sorted; what HOSTRIX or the system gives is left out, and nothing is
    // read in dependencies or tests.
    assert_eq!(
        names,
        [
            "DATABASE_URL",
            "FEATURE_X",
            "LOG_LEVEL",
            "REDIS_URL",
            "REGION",
            "SESSION_KEY",
            "STRIPE_SECRET_KEY"
        ]
    );

    let database = env(needs, "DATABASE_URL");
    assert!(!database.required, "the example gives it a value");
    assert!(
        database.secret,
        "the address of a database holds a password"
    );
    assert_eq!(database.example, None, "never the value of a secret");
    assert_eq!(database.found_in, [".env.example"]);

    let level = env(needs, "LOG_LEVEL");
    assert!(!level.required && !level.secret);
    assert_eq!(level.example.as_deref(), Some("info"));

    assert!(
        env(needs, "FEATURE_X").required,
        "left empty in the example"
    );
    assert!(env(needs, "STRIPE_SECRET_KEY").secret);
    let session = env(needs, "SESSION_KEY");
    assert!(session.required && session.secret);
    assert_eq!(session.found_in, ["server.js"]);
    assert!(!env(needs, "REGION").required, "?? gives a fallback");
    assert!(env(needs, "REDIS_URL").required);

    let services: Vec<(Service, &str)> = needs
        .services
        .iter()
        .map(|s| (s.service, s.variable.as_str()))
        .collect();
    assert_eq!(
        services,
        [
            (Service::Postgresql, "DATABASE_URL"),
            (Service::Redis, "REDIS_URL")
        ]
    );
    assert_eq!(needs.services[0].reason, "DATABASE_URL in .env.example");
    assert!(needs.storage.is_empty());

    let resources = needs.resources.as_ref().unwrap();
    assert_eq!((resources.memory_mib, resources.cpu_millis), (256, 500));
    assert_eq!(
        resources.reason,
        "a Node.js server usually takes about 256 MiB and 0.5 CPU"
    );
}

#[test]
fn each_language_reads_its_variables_its_own_way() {
    /// A language, a text, and the variables read in it (name, required).
    type Case<'a> = (Language, &'a str, &'a [(&'a str, bool)]);
    let cases: &[Case<'_>] = &[
        (
            Language::Python,
            "import os\nA = os.environ['API_TOKEN']\nB = os.environ.get('B_NAME', 'x')\nC = os.getenv(\"C_NAME\")\nD = os.getenv('D_NAME', '1')\n",
            &[
                ("C_NAME", true),
                ("D_NAME", false),
                ("B_NAME", false),
                ("API_TOKEN", true),
            ],
        ),
        (
            Language::Rust,
            "let a = std::env::var(\"A_URL\")?;\nlet b = env::var(\"B_LEVEL\").unwrap_or_default();\nlet c = env::var_os(\"C_DIR\").expect(\"set\");\nlet d = env::var(\"D_FLAG\").is_ok();\n",
            &[
                ("A_URL", true),
                ("B_LEVEL", false),
                ("D_FLAG", false),
                ("C_DIR", true),
            ],
        ),
        (
            Language::Go,
            "a := os.Getenv(\"A_NAME\")\nb, ok := os.LookupEnv(\"B_NAME\")\n",
            &[("A_NAME", true), ("B_NAME", false)],
        ),
        (
            Language::Php,
            "$a = getenv('A_NAME');\n$b = env('APP_DEBUG', false);\n$c = $_ENV['C_NAME'] ?? 'x';\n$d = env('app.name');\n",
            &[("A_NAME", true), ("APP_DEBUG", false), ("C_NAME", false)],
        ),
        (
            Language::Ruby,
            "a = ENV.fetch('A_NAME')\nb = ENV.fetch(\"B_NAME\", 'x')\nc = ENV['C_NAME'] || 'y'\nd = ENV[\"D_NAME\"]\n",
            &[
                ("A_NAME", true),
                ("B_NAME", false),
                ("C_NAME", false),
                ("D_NAME", true),
            ],
        ),
        (
            Language::Java,
            "String a = System.getenv(\"A_NAME\");",
            &[("A_NAME", true)],
        ),
        (
            Language::CSharp,
            "var a = Environment.GetEnvironmentVariable(\"A_NAME\");",
            &[("A_NAME", true)],
        ),
        (
            Language::Elixir,
            "a = System.get_env(\"A_NAME\") ||\n  raise \"missing\"\n\
             b = System.get_env(\"B_NAME\") || \"10\"\n\
             c = System.get_env(\"C_NAME\", \"4000\")\n\
             if System.get_env(\"D_NAME\") do\n\
             e = System.fetch_env!(\"E_NAME\")\n\
             #   key: System.fetch_env!(\"F_NAME\")\n\
             host = System.get_env(\"PHX_HOST\") || \"example.com\"\n",
            &[
                ("A_NAME", true),
                ("B_NAME", false),
                ("C_NAME", false),
                ("D_NAME", false),
                ("E_NAME", true),
            ],
        ),
    ];
    for (language, text, expected) in cases {
        let found: Vec<(String, bool)> = read_in(text, *language);
        let found: Vec<(&str, bool)> = found
            .iter()
            .map(|(name, optional)| (name.as_str(), !optional))
            .collect();
        for want in *expected {
            assert!(
                found.contains(want),
                "{language:?}: {want:?} not in {found:?}"
            );
        }
        for got in &found {
            assert!(
                expected.iter().any(|(name, _)| *name == got.0),
                "{language:?}: {got:?} not expected"
            );
        }
    }
}

#[test]
fn the_names_of_secrets() {
    for secret in [
        "API_KEY",
        "JWT_SECRET",
        "GITHUB_TOKEN",
        "DB_PASSWORD",
        "DATABASE_URL",
        "REDIS_URL",
        "MONGODB_URI",
        "SENTRY_DSN",
        "PRIVATE_PEM",
    ] {
        assert!(looks_secret(secret), "{secret}");
    }
    for plain in ["LOG_LEVEL", "PUBLIC_URL", "REGION", "WORKERS", "APP_ENV"] {
        assert!(!looks_secret(plain), "{plain}");
    }
}

#[test]
fn data_that_must_outlive_a_release() {
    // SQLite in a Rust service, and a Dockerfile that declares volumes.
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"notes\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\naxum = \"0.8\"\nrusqlite = { version = \"0.37\", features = [\"bundled\"] }\nlettre = \"0.11\"\n",
    );
    write(dir.path(), "src/main.rs", "fn main() {}\n");
    write(
        dir.path(),
        "Dockerfile",
        "FROM rust:1\nVOLUME [\"/var/lib/notes\", \"/\"]\nvolume /cache /etc/../x\n",
    );
    let detection = crate::rust::detect(dir.path()).unwrap().unwrap();
    let needs = detect(
        dir.path(),
        &detection.detection,
        &detection.hints,
        None,
        None,
    )
    .unwrap();
    let storage: Vec<(&str, &str)> = needs
        .storage
        .iter()
        .map(|s| (s.name.as_str(), s.path.as_str()))
        .collect();
    assert_eq!(
        storage,
        [
            ("data", "/app/data"),
            ("cache", "/cache"),
            ("notes", "/var/lib/notes")
        ]
    );
    assert!(needs.storage[0].reason.contains("rusqlite in Cargo.toml"));
    assert_eq!(needs.services[0].service, Service::Smtp);
    assert_eq!(needs.resources.as_ref().unwrap().memory_mib, 128);

    // Laravel, its storage and its MySQL.
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "composer.json",
        r#"{"require":{"laravel/framework":"^12.0","predis/predis":"^3.0"}}"#,
    );
    write(dir.path(), "artisan", "#!/usr/bin/env php\n");
    write(dir.path(), "public/uploads/.gitkeep", "");
    let analysis = analyze(dir.path(), None).unwrap();
    let names: Vec<&str> = analysis
        .needs
        .storage
        .iter()
        .map(|s| s.path.as_str())
        .collect();
    assert_eq!(names, ["/app/storage", "/app/public/uploads"]);
    assert_eq!(analysis.needs.services[0].service, Service::Redis);

    // Django: its SQLite and its media.
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "requirements.txt", "Django==5.2\ngunicorn\n");
    write(
        dir.path(),
        "manage.py",
        "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site_app.settings')\n",
    );
    write(
        dir.path(),
        "site_app/settings.py",
        "SECRET_KEY = os.environ['DJANGO_SECRET_KEY']\nDATABASES = {'default': {'ENGINE': 'django.db.backends.sqlite3'}}\nMEDIA_ROOT = BASE_DIR / 'media'\n",
    );
    write(dir.path(), "site_app/wsgi.py", "application = None\n");
    let analysis = analyze(dir.path(), None).unwrap();
    let needs = &analysis.needs;
    let paths: Vec<&str> = needs.storage.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, ["/app/data", "/app/media"], "{needs:?}");
    assert!(needs.storage[0].reason.contains("Django settings"));
    let secret = env(needs, "DJANGO_SECRET_KEY");
    assert!(secret.required && secret.secret);
    assert_eq!(needs.resources.as_ref().unwrap().memory_mib, 384);
}

#[test]
fn rails_is_asked_for_its_key() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "Gemfile", "gem \"rails\"\ngem \"puma\"\n");
    write(dir.path(), "config/application.rb", "");
    let key = |name: &str| {
        let analysis = analyze(dir.path(), None).unwrap();
        let key = env(&analysis.needs, name);
        key.required && key.secret
    };
    assert!(key("SECRET_KEY_BASE"));
    write(dir.path(), "config/credentials.yml.enc", "x");
    assert!(key("RAILS_MASTER_KEY"));
    // Named already, as one to do without.
    write(dir.path(), ".env.example", "RAILS_MASTER_KEY=abc\n");
    assert!(key("RAILS_MASTER_KEY"));
}

#[test]
fn static_files_take_no_resources() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "index.html", "<!doctype html><title>x</title>");
    let analysis = analyze(dir.path(), None).unwrap();
    assert!(analysis.needs.resources.is_none());
    assert!(analysis.needs.is_empty());

    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package.json",
        r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"^7.0.0"}}"#,
    );
    write(dir.path(), "src/main.js", "import.meta.env.VITE_TITLE;");
    let analysis = analyze(dir.path(), None).unwrap();
    assert!(analysis.needs.resources.is_none(), "{analysis:?}");
}

#[test]
fn heavier_frameworks_take_more() {
    let detection = |stack, framework: Option<&str>| Detection {
        stack,
        framework: framework.map(str::to_owned),
        confidence: 90,
        reasons: Vec::new(),
    };
    let run = Hints {
        run: Some("x".into()),
        ..Hints::default()
    };
    let of = |stack, framework| {
        let need = resources(&detection(stack, framework), &run).unwrap();
        (need.memory_mib, need.cpu_millis)
    };
    assert_eq!(of(Stack::Java, Some("spring-boot")), (1024, 1000));
    assert_eq!(of(Stack::Java, Some("quarkus")), (512, 1000));
    assert_eq!(of(Stack::Node, Some("next")), (512, 1000));
    assert_eq!(of(Stack::Ruby, Some("rails")), (512, 1000));
    assert_eq!(of(Stack::Go, None), (128, 500));
    assert_eq!(of(Stack::Docker, None), (256, 500));
    assert!(resources(&detection(Stack::Static, None), &run).is_none());
}

#[test]
fn reading_stays_bounded() {
    let dir = tempfile::tempdir().unwrap();
    // Too deep.
    let deep: String = (0..=MAX_DEPTH).map(|i| format!("d{i}/")).collect();
    write(dir.path(), &format!("{deep}a.js"), "process.env.TOO_DEEP;");
    // Too large.
    write(
        dir.path(),
        "big.js",
        &format!("process.env.TOO_BIG;{}", " ".repeat(300 * 1024)),
    );
    // Hidden.
    write(dir.path(), ".cache/a.js", "process.env.HIDDEN;");
    write(dir.path(), "ok.js", "process.env.FOUND;");
    let files = sources(dir.path());
    assert_eq!(files, ["ok.js"]);
}

#[test]
fn example_files_and_dockerfiles_are_read_as_they_are_written() {
    assert_eq!(example_line("A=1"), Some(("A", "1")));
    assert_eq!(example_line("  export B = 'two' "), Some(("B", "two")));
    assert_eq!(example_line("C=\"x y\" # note"), Some(("C", "x y")));
    assert_eq!(example_line("# D=1"), None);
    assert_eq!(example_line("nothing"), None);
    assert_eq!(
        dockerfile_volumes(
            "VOLUME [\"/a\", \"/b\"]\nVOLUME /c\nVOLUME [broken\nRUN x\nVOLUME relative c:/x"
        ),
        ["/a", "/b", "/c"]
    );
}

#[test]
fn a_compose_file_completes_what_the_code_shows() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package.json",
        r#"{"scripts":{"start":"node a.js"},"dependencies":{"pg":"^8.16.0"}}"#,
    );
    write(dir.path(), "a.js", "process.env.STORE; process.env.MODE;");
    write(
        dir.path(),
        "compose.yaml",
        "services:\n  app:\n    build: .\n    environment:\n      \
         STORE: postgres://a:b@db/shop\n      MODE: fast\n      PORT: 3000\n      \
         MAIL_PASSWORD: secret\n      \
         SEARCH: https://me:pw@search.example.com\n    volumes: ['files:/data']\n  \
         db: { image: 'postgres:17' }\n  jobs: { image: rabbitmq }\n",
    );
    let needs = analyze(dir.path(), None).unwrap().needs;
    let names: Vec<&str> = needs.env.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        ["MAIL_PASSWORD", "MODE", "SEARCH", "STORE"],
        "not PORT"
    );
    assert_eq!(env(&needs, "MODE").example.as_deref(), Some("fast"));
    assert_eq!(env(&needs, "MODE").found_in, ["a.js", "compose.yaml"]);
    let password = env(&needs, "MAIL_PASSWORD");
    assert!(password.secret && password.example.is_none());
    let search = env(&needs, "SEARCH");
    assert!(search.secret && search.example.is_none());
    // Its address is not the one of the file: that of a database here.
    let store = env(&needs, "STORE");
    assert!(store.secret && store.required && store.example.is_none());
    let services: Vec<_> = needs
        .services
        .iter()
        .map(|s| (s.service, s.variable.as_str(), s.reason.as_str()))
        .collect();
    assert_eq!(
        services,
        [
            (
                Service::Postgresql,
                "STORE",
                "pg in package.json, db (postgres:17) in compose.yaml"
            ),
            (
                Service::Rabbitmq,
                "AMQP_URL",
                "jobs (rabbitmq) in compose.yaml"
            ),
        ]
    );
    assert_eq!(needs.storage.len(), 1);
    assert_eq!(needs.storage[0].path, "/data");
}

#[test]
fn a_folder_is_found_in_the_compose_file_above() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "api/Dockerfile", "FROM scratch\nCMD [\"/a\"]\n");
    write(
        dir.path(),
        "docker-compose.yml",
        "services:\n  api: { build: ./api, environment: ['MODE=fast'] }\n  \
         front: { build: ./front }\n",
    );
    let analysis = analyze(dir.path(), Some("api")).unwrap();
    assert_eq!(
        env(&analysis.needs, "MODE").found_in,
        ["docker-compose.yml"]
    );
}

#[test]
fn the_keys_of_the_application_alone_are_told_from_those_given() {
    for own in [
        "APP_KEYS",
        "ADMIN_JWT_SECRET",
        "API_TOKEN_SALT",
        "SECRET_KEY_BASE",
        "NEXTAUTH_SECRET",
        "ENCRYPTION_KEY",
    ] {
        assert!(own_key(own) && looks_secret(own), "{own}");
    }
    for given in [
        "STRIPE_SECRET_KEY",
        "GITHUB_CLIENT_SECRET",
        "GOOGLE_OAUTH_SECRET",
        "RAILS_MASTER_KEY",
        "OPENAI_API_KEY",
        "WEBHOOK_SECRET",
        "DATABASE_PASSWORD",
        "FACEBOOK_APP_SECRET",
    ] {
        assert!(!own_key(given), "{given}");
    }
}

#[test]
fn strapi_asks_for_its_keys_and_keeps_its_data() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package.json",
        r#"{"name":"cms","scripts":{"build":"strapi build","start":"strapi start"},
            "dependencies":{"@strapi/strapi":"5.68.0","better-sqlite3":"12.11.1"}}"#,
    );
    let example = "HOST=0.0.0.0\nPORT=1337\nAPP_KEYS=\"toBeModified1,toBeModified2\"\n\
                   JWT_SECRET=tobemodified\nTITLE=changeme\nLANGUAGE=fr\n";
    write(dir.path(), ".env.example", example);
    let needs = analyze(dir.path(), None).unwrap().needs;
    for name in ["APP_KEYS", "JWT_SECRET"] {
        let key = env(&needs, name);
        assert!(key.required && key.secret && key.own, "{key:?}");
    }
    let title = env(&needs, "TITLE");
    assert!(title.required && !title.own && title.example.is_none());
    assert_eq!(env(&needs, "LANGUAGE").example.as_deref(), Some("fr"));
    let kept: Vec<&str> = needs.storage.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(kept, ["/app/public/uploads", "/app/.tmp"]);
}
