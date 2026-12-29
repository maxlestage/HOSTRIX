use std::path::Path;

use hostrix_contracts::model::Stack;

use super::*;

/// Writes `files` (path, content) under a new temporary project directory
/// named `name`.
fn project(name: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(name);
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    (tmp, dir)
}

fn rust(dir: &Path) -> Finding {
    rust::detect(dir).unwrap().unwrap()
}

const MAIN: &str = "fn main() {}\n";

#[test]
fn a_single_binary_is_launched() {
    let (_tmp, dir) = project(
        "shop",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\nrust-version = \"1.90\"\n\n[dependencies]\naxum = \"0.8\"\ntokio = \"1\"\n",
            ),
            ("Cargo.lock", ""),
            ("src/main.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.detection.stack, Stack::Rust);
    assert_eq!(found.detection.framework.as_deref(), Some("axum"));
    assert_eq!(found.detection.confidence, 95);
    assert_eq!(
        found.hints.build.as_deref(),
        Some("cargo build --release --locked --bin shop")
    );
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/shop"));
    assert_eq!(found.hints.output.as_deref(), Some("target/release/shop"));
    assert_eq!(found.hints.runtime_version.as_deref(), Some("1.90"));
    let reasons = found.detection.reasons.join(" | ");
    for expected in [
        "Cargo.toml",
        "binary `shop`: the only binary",
        "Cargo.lock",
        "depends on axum",
    ] {
        assert!(reasons.contains(expected), "{expected} in {reasons}");
    }
}

#[test]
fn a_workspace_member_is_found_and_built_alone() {
    let (_tmp, dir) = project(
        "platform",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/*\", \"apps/web\"]\nexclude = [\"crates/old\"]\nresolver = \"3\"\n",
            ),
            ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
            ("crates/core/src/lib.rs", ""),
            ("crates/old/Cargo.toml", "[package]\nname = \"old\"\n"),
            ("crates/old/src/main.rs", MAIN),
            (
                "apps/web/Cargo.toml",
                "[package]\nname = \"web\"\n[dependencies]\nhttp = { package = \"actix-web\", version = \"4\" }\n",
            ),
            ("apps/web/src/main.rs", MAIN),
            (
                "rust-toolchain.toml",
                "[toolchain]\nchannel = \"1.100.1\"\n",
            ),
        ],
    );
    let found = rust(&dir);
    assert_eq!(
        found.hints.build.as_deref(),
        Some("cargo build --release -p web --bin web")
    );
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/web"));
    assert_eq!(
        found.detection.framework.as_deref(),
        Some("actix-web"),
        "renamed crates count"
    );
    assert_eq!(found.hints.runtime_version.as_deref(), Some("1.100.1"));
    assert!(
        found
            .detection
            .reasons
            .iter()
            .any(|r| r == "a workspace of 2 members")
    );
}

#[test]
fn several_binaries_need_a_choice() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"tools\"\n"),
        ("src/bin/server.rs", MAIN),
        ("src/bin/worker/main.rs", MAIN),
    ];
    let (_tmp, dir) = project("tools", &files);
    let found = rust(&dir);
    assert_eq!(found.hints.run, None);
    assert_eq!(found.detection.confidence, 50);
    let reasons = found.detection.reasons.join(" | ");
    assert!(reasons.contains("`server`, `worker`"), "{reasons}");

    // What started it elsewhere decides, as it did there.
    let with = |web: &str| {
        let web = format!("release: ./migrate\nweb: {web}\n");
        let files = [files[0], files[1], files[2], ("Procfile", web.as_str())];
        let (_tmp, dir) = project("tools", &files);
        rust(&dir)
    };
    let command = "LOG=info exec ./target/release/server --port $PORT";
    let found = with(command);
    assert_eq!(found.hints.run.as_deref(), Some(command));
    assert_eq!(found.detection.confidence, 95);
    let build = found.hints.build.unwrap();
    assert!(build.ends_with(" --bin server"), "{build}");
    // Built otherwise: what cargo makes here is not what serves.
    let found = with("cd site && exec target/release/site");
    assert_eq!(found.hints.run, None);
    let reasons = found.detection.reasons.join(" | ");
    assert!(
        reasons.contains("Procfile is not a binary of this"),
        "{reasons}"
    );
    // A Dockerfile makes it then, rather than the command line tool beside it.
    let tool = [
        ("Cargo.toml", "[package]\nname = \"tool\"\n"),
        ("src/main.rs", MAIN),
        ("Dockerfile", "FROM debian\nEXPOSE 8080\n"),
        ("Procfile", "web: exec bin/tool serve site\n"),
    ];
    let stack = |files: &[(&str, &str)]| {
        let (_tmp, dir) = project("tool", files);
        let chosen = analyze(&dir, None).unwrap().chosen.unwrap();
        chosen.finding.detection.stack
    };
    assert_eq!(stack(&tool), Stack::Docker);
    assert_eq!(stack(&tool[..3]), Stack::Rust);

    // default-run decides.
    let (_tmp, dir) = project(
        "tools",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"tools\"\ndefault-run = \"worker\"\n",
            ),
            files[1],
            files[2],
        ],
    );
    assert_eq!(
        rust(&dir).hints.run.as_deref(),
        Some("./target/release/worker")
    );

    // So does the metadata of HOSTRIX, over default-run.
    let (_tmp, dir) = project(
        "tools",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"tools\"\ndefault-run = \"worker\"\n[package.metadata.hostrix]\nbin = \"server\"\n",
            ),
            files[1],
            files[2],
        ],
    );
    assert_eq!(
        rust(&dir).hints.run.as_deref(),
        Some("./target/release/server")
    );
}

#[test]
fn the_binary_named_like_the_package_or_directory_wins() {
    let (_tmp, dir) = project(
        "api",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"api\"\n[[bin]]\nname = \"migrate\"\npath = \"src/migrate.rs\"\n",
            ),
            ("src/main.rs", MAIN),
            ("src/migrate.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/api"));
    assert_eq!(found.detection.confidence, 75);

    let (_tmp, dir) = project(
        "gateway",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"gateway\", \"cli\"]\n",
            ),
            ("gateway/Cargo.toml", "[package]\nname = \"gateway\"\n"),
            ("gateway/src/main.rs", MAIN),
            ("cli/Cargo.toml", "[package]\nname = \"cli\"\n"),
            ("cli/src/main.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/gateway"));
    assert_eq!(found.detection.confidence, 70);
}

#[test]
fn a_library_has_nothing_to_run() {
    let (_tmp, dir) = project(
        "lib",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"lib\"\nautobins = false\n",
            ),
            ("src/lib.rs", ""),
            ("src/main.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.hints, Hints::default());
    assert_eq!(found.detection.confidence, 30);
    assert!(
        found
            .detection
            .reasons
            .iter()
            .any(|r| r.contains("library"))
    );
}

#[test]
fn a_function_is_compiled_to_webassembly() {
    let (_tmp, dir) = project(
        "greet",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"greet\"\nversion = \"0.1.0\"\n\n[dependencies]\nwstd = \"0.7\"\n",
            ),
            ("Cargo.lock", ""),
            ("src/main.rs", MAIN),
        ],
    );
    let hints = rust(&dir).hints;
    assert_eq!(
        hints.build.as_deref(),
        Some("cargo build --release --locked --bin greet --target wasm32-wasip2")
    );
    let file = "target/wasm32-wasip2/release/greet.wasm";
    assert_eq!(hints.function.as_deref(), Some(file));
    assert_eq!(hints.output.as_deref(), Some(file));
    assert_eq!(hints.run, None, "HOSTRIX hosts it");

    // A library that says it is one, in a workspace.
    let (_tmp, dir) = project(
        "tools",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            ("a/src/lib.rs", ""),
            (
                "b/Cargo.toml",
                "[package]\nname = \"send-mail\"\nversion = \"0.1.0\"\n[package.metadata.hostrix]\nfunction = true\n[lib]\ncrate-type = [\"cdylib\"]\n",
            ),
            ("b/src/lib.rs", ""),
        ],
    );
    let hints = rust(&dir).hints;
    assert_eq!(
        hints.build.as_deref(),
        Some("cargo build --release -p send-mail --lib --target wasm32-wasip2")
    );
    assert_eq!(
        hints.function.as_deref(),
        Some("target/wasm32-wasip2/release/send_mail.wasm")
    );

    // One that uses the crate for something else says so.
    let (_tmp, dir) = project(
        "server",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"server\"\nversion = \"0.1.0\"\n[package.metadata.hostrix]\nfunction = false\n[dependencies]\nwstd = \"0.7\"\n",
            ),
            ("src/main.rs", MAIN),
        ],
    );
    assert_eq!(rust(&dir).hints.function, None);
}

#[test]
fn a_component_is_a_function_a_module_is_not() {
    let (_tmp, dir) = project("app", &[("index.html", "")]);
    std::fs::write(dir.join("page.wasm"), b"\0asm\x01\0\0\0").unwrap();
    assert!(wasm::detect(&dir).unwrap().is_none());
    std::fs::write(dir.join("app.wasm"), b"\0asm\x0d\0\x01\0rest").unwrap();
    let found = analyze(&dir, None).unwrap().chosen.unwrap().finding;
    assert_eq!(found.detection.stack, Stack::Wasm);
    assert_eq!(found.hints.function.as_deref(), Some("app.wasm"));
    std::fs::write(dir.join("other.wasm"), b"\0asm\x0d\0\x01\0rest").unwrap();
    let found = wasm::detect(&dir).unwrap().unwrap();
    assert_eq!(found.hints.function, None);
    assert!(found.detection.reasons[0].contains("app.wasm, other.wasm"));
}

#[test]
fn other_projects_are_not_rust() {
    let (_tmp, dir) = project("site", &[("package.json", "{}")]);
    assert!(rust::detect(&dir).unwrap().is_none());
    assert!(RustDetector.detect(&dir).unwrap().is_none());

    let (_tmp, dir) = project("broken", &[("Cargo.toml", "[package\nname = ")]);
    let found = rust(&dir);
    assert_eq!(found.detection.confidence, 40);
    assert!(found.detection.reasons[1].starts_with("Cargo.toml cannot be read"));
    assert_eq!(
        RustDetector.detect(&dir).unwrap().unwrap().stack,
        Stack::Rust,
        "through the port of the core"
    );
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let (_tmp, dir) = project("linked", &[]);
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(
        elsewhere.path().join("Cargo.toml"),
        "[package]\nname = \"x\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("Cargo.toml"), dir.join("Cargo.toml"))
        .unwrap();
    assert!(rust::detect(&dir).unwrap().is_none());
}

mod node {
    use super::*;

    fn node(dir: &Path) -> Finding {
        crate::node::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn pnpm_is_the_one_that_reads_the_lock_file() {
        for (lock, pnpm) in [
            ("lockfileVersion: 5.4\n", "pnpm@7 "),
            ("lockfileVersion: '6.0'\n", "pnpm@8 "),
            ("lockfileVersion: '9.0'\n", "pnpm@latest "),
            ("", "pnpm@latest "),
        ] {
            let (_tmp, dir) = project(
                "web",
                &[
                    ("package.json", r#"{"scripts":{"start":"node a.js"}}"#),
                    ("pnpm-lock.yaml", lock),
                ],
            );
            let build = node(&dir).hints.build.unwrap();
            assert!(build.contains(pnpm), "{lock}: {build}");
        }
    }

    #[test]
    fn a_next_application_with_pnpm() {
        let (_tmp, dir) = project(
            "web",
            &[
                (
                    "package.json",
                    r#"{"name":"web","packageManager":"pnpm@9.12.0+sha512.abc","engines":{"node":">=22"},
                       "scripts":{"build":"next build","start":"next start"},
                       "dependencies":{"next":"16.0.0","react":"19.2.0"}}"#,
                ),
                ("pnpm-lock.yaml", ""),
            ],
        );
        let found = node(&dir);
        assert_eq!(found.detection.stack, Stack::Node);
        assert_eq!(found.detection.framework.as_deref(), Some("next"));
        assert_eq!(found.detection.confidence, 90);
        assert_eq!(
            found.hints.build.as_deref(),
            Some(
                "npx --yes pnpm@9.12.0 install --frozen-lockfile && npx --yes pnpm@9.12.0 run build"
            )
        );
        assert_eq!(found.hints.run.as_deref(), Some("npm run start"));
        assert_eq!(found.hints.output.as_deref(), Some(".next"));
        assert_eq!(found.hints.runtime_version.as_deref(), Some(">=22"));
        let reasons = found.detection.reasons.join(" | ");
        assert!(
            reasons.contains("pnpm: packageManager pnpm@9.12.0"),
            "{reasons}"
        );
    }

    #[test]
    fn a_site_is_found_where_its_tool_puts_it() {
        let found = |files: &[(&str, &str)]| {
            let (_tmp, dir) = project("web", files);
            let hints = node(&dir).hints;
            (hints.output.unwrap_or_default(), hints.run)
        };
        let angular = |build: &str| {
            let config = format!(
                r#"{{"projects":{{"kit":{{"projectType":"library"}},"shop":{{"projectType":"application","architect":{{"build":{build}}}}}}}}}"#
            );
            found(&[
                (
                    "package.json",
                    r#"{"scripts":{"start":"ng serve","build":"ng build"},"dependencies":{"@angular/core":"22"}}"#,
                ),
                ("angular.json", &config),
            ])
        };
        let new = "@angular/build:application";
        for (build, site, run) in [
            (format!(r#"{{"builder":"{new}"}}"#), "dist/shop/browser", None),
            (
                format!(r#"{{"builder":"{new}","options":{{"outputPath":{{"base":"out/","browser":""}}}}}}"#),
                "out",
                None,
            ),
            (
                r#"{"builder":"@angular-devkit/build-angular:browser","options":{"outputPath":"dist/old"}}"#.to_owned(),
                "dist/old",
                None,
            ),
            (
                format!(r#"{{"builder":"{new}","options":{{"ssr":{{"entry":"src/server.ts"}}}}}}"#),
                "dist/shop/browser",
                Some("node dist/shop/server/server.mjs"),
            ),
        ] {
            assert_eq!(
                angular(&build),
                (site.to_owned(), run.map(str::to_owned)),
                "{build}"
            );
        }

        let package = |of: &str, scripts: &str| {
            format!(r#"{{"scripts":{{{scripts}}},"dependencies":{{"{of}":"1"}}}}"#)
        };
        // Their `start` is for the developer alone.
        let docusaurus = package(
            "@docusaurus/core",
            r#""start":"docusaurus start","build":"x""#,
        );
        assert_eq!(
            found(&[("package.json", &docusaurus)]),
            ("build".to_owned(), None)
        );
        let next = package("next", r#""start":"next start","build":"next build""#);
        let exported = "const nextConfig = {\n  output: 'export', // plain files\n}\n";
        assert_eq!(
            found(&[("package.json", &next), ("next.config.mjs", exported)]),
            ("out".to_owned(), None)
        );
        let not = "const nextConfig: NextConfig = {\n  // output: 'export',\n  output: \"standalone\",\n};\n";
        assert!(
            found(&[("package.json", &next), ("next.config.ts", not)])
                .1
                .is_some()
        );
        let router = package("@react-router/node", r#""start":"react-router-serve x""#);
        let single = "export default {\n  ssr: false,\n} satisfies Config;\n";
        assert_eq!(
            found(&[
                ("package.json", &router),
                ("react-router.config.ts", single)
            ]),
            ("build/client".to_owned(), None)
        );
        let nuxt = package("nuxt", r#""build":"nuxt generate""#).replace(":\"1\"", ":\"4\"");
        assert_eq!(
            found(&[("package.json", &nuxt)]),
            (".output/public".to_owned(), None)
        );
    }

    #[test]
    fn a_site_is_built_without_a_build_script() {
        let (_tmp, dir) = project(
            "docs",
            &[
                (
                    "package.json",
                    r#"{"scripts":{"docs:build":"vitepress build docs"},"devDependencies":{"vitepress":"1"}}"#,
                ),
                ("docs/index.md", "# Hello"),
            ],
        );
        let hints = node(&dir).hints;
        assert_eq!(hints.output.as_deref(), Some("docs/.vitepress/dist"));
        assert_eq!(
            hints.build.as_deref(),
            Some("npm install && npx vitepress build docs")
        );
        assert_eq!(hints.run, None);
    }

    #[test]
    fn a_server_that_gives_the_pages_is_what_starts() {
        let found = |start: &str| {
            let package = format!(
                r#"{{"scripts":{{"start":"{start}","build":"vite build"}},"dependencies":{{"express":"5"}},"devDependencies":{{"vite":"8"}}}}"#
            );
            let (_tmp, dir) = project("shop", &[("package.json", &package)]);
            let found = node(&dir);
            (found.detection.framework.unwrap(), found.hints.run)
        };
        assert_eq!(
            found("node server.js"),
            ("express".to_owned(), Some("npm run start".to_owned()))
        );
        assert_eq!(found("vite preview"), ("vite".to_owned(), None));
    }

    #[test]
    fn the_lockfile_names_the_package_manager() {
        for (lock, extra, install) in [
            ("package-lock.json", None, "npm ci"),
            (
                "yarn.lock",
                None,
                "npx --yes yarn@1 install --frozen-lockfile",
            ),
            (
                "yarn.lock",
                Some(".yarnrc.yml"),
                "npx --yes --package=@yarnpkg/cli-dist yarn install --immutable",
            ),
            ("bun.lock", None, "bun install --frozen-lockfile"),
            ("bun.lockb", None, "bun install --frozen-lockfile"),
        ] {
            let mut files = vec![
                ("package.json", r#"{"dependencies":{"express":"5"}}"#),
                (lock, ""),
            ];
            if let Some(extra) = extra {
                files.push((extra, ""));
            }
            let (_tmp, dir) = project("api", &files);
            assert_eq!(node(&dir).hints.build.as_deref(), Some(install), "{lock}");
        }
        let (_tmp, dir) = project("api", &[("package.json", "{}")]);
        assert_eq!(node(&dir).hints.build.as_deref(), Some("npm install"));
    }

    #[test]
    fn sveltekit_goes_where_its_adapter_says() {
        for (adapter, build, run) in [
            (
                "adapter-auto",
                "npm install && GCP_BUILDPACKS=1 npm run build",
                Some("node build"),
            ),
            (
                "adapter-node",
                "npm install && npm run build",
                Some("node build"),
            ),
            ("adapter-static", "npm install && npm run build", None),
        ] {
            let package = format!(
                r#"{{"scripts":{{"build":"vite build"}},"devDependencies":{{"@sveltejs/kit":"3","@sveltejs/{adapter}":"8","vite":"8"}}}}"#
            );
            let (_tmp, dir) = project("web", &[("package.json", package.as_str())]);
            let hints = node(&dir).hints;
            assert_eq!(hints.build.as_deref(), Some(build), "{adapter}");
            assert_eq!(hints.run.as_deref(), run, "{adapter}");
            assert_eq!(hints.output.as_deref(), Some("build"), "{adapter}");
        }
    }

    #[test]
    fn static_sites_have_nothing_to_start() {
        let (_tmp, dir) = project(
            "site",
            &[
                (
                    "package.json",
                    r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"7","react":"19"}}"#,
                ),
                ("package-lock.json", ""),
                (".nvmrc", "v24.11.0\n"),
            ],
        );
        let found = node(&dir);
        assert_eq!(found.detection.framework.as_deref(), Some("vite"));
        assert_eq!(found.hints.run, None);
        assert_eq!(found.hints.output.as_deref(), Some("dist"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some("npm ci && npm run build")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("24.11.0"));

        // Astro with the Node adapter is a server.
        let (_tmp, dir) = project(
            "blog",
            &[(
                "package.json",
                r#"{"scripts":{"build":"astro build"},"dependencies":{"astro":"5","@astrojs/node":"9"}}"#,
            )],
        );
        assert_eq!(
            node(&dir).hints.run.as_deref(),
            Some("node ./dist/server/entry.mjs")
        );
    }

    #[test]
    fn frameworks_start_the_way_they_do_in_production() {
        let cases = [
            (
                r#"{"dependencies":{"nuxt":"4","vue":"3"}}"#,
                "nuxt",
                Some("node .output/server/index.mjs"),
            ),
            (
                r#"{"dependencies":{"@nestjs/core":"11"}}"#,
                "nest",
                Some("node dist/main.js"),
            ),
            (
                r#"{"devDependencies":{"@sveltejs/kit":"2","@sveltejs/adapter-node":"5"}}"#,
                "sveltekit",
                Some("node build"),
            ),
            (r#"{"dependencies":{"gatsby":"5"}}"#, "gatsby", None),
        ];
        for (json, framework, run) in cases {
            let (_tmp, dir) = project("app", &[("package.json", json)]);
            let found = node(&dir);
            assert_eq!(found.detection.framework.as_deref(), Some(framework));
            assert_eq!(found.hints.run.as_deref(), run, "{framework}");
        }
    }

    #[test]
    fn a_plain_server_starts_from_main_or_an_entry_file() {
        let (_tmp, dir) = project(
            "api",
            &[
                (
                    "package.json",
                    r#"{"main":"src/server.js","dependencies":{"express":"5"}}"#,
                ),
                ("src/server.js", ""),
            ],
        );
        let found = node(&dir);
        assert_eq!(found.hints.run.as_deref(), Some("node src/server.js"));
        assert_eq!(found.detection.framework.as_deref(), Some("express"));

        let (_tmp, dir) = project("bot", &[("package.json", "{}"), ("index.js", "")]);
        let found = node(&dir);
        assert_eq!(found.hints.run.as_deref(), Some("node index.js"));
        assert_eq!(found.detection.confidence, 80);

        let (_tmp, dir) = project("empty", &[("package.json", r#"{"main":"missing.js"}"#)]);
        let found = node(&dir);
        assert_eq!(found.hints.run, None);
        assert_eq!(found.detection.confidence, 55);
        assert!(
            found
                .detection
                .reasons
                .iter()
                .any(|r| r.contains("run.command"))
        );
    }

    #[test]
    fn other_projects_are_not_node() {
        let (_tmp, dir) = project("crate", &[("Cargo.toml", "[package]\nname = \"x\"\n")]);
        assert!(crate::node::detect(&dir).unwrap().is_none());
        assert!(NodeDetector.detect(&dir).unwrap().is_none());
        let (_tmp, dir) = project("broken", &[("package.json", "[1, 2")]);
        assert_eq!(node(&dir).detection.confidence, 40);
        let (_tmp, dir) = project("array", &[("package.json", "[]")]);
        assert_eq!(node(&dir).detection.confidence, 40);
    }

    #[test]
    fn workspaces_are_noticed() {
        let (_tmp, dir) = project(
            "mono",
            &[(
                "package.json",
                r#"{"private":true,"workspaces":["apps/*"]}"#,
            )],
        );
        assert!(
            node(&dir)
                .detection
                .reasons
                .iter()
                .any(|r| r.contains("workspace"))
        );
    }
}

mod python {
    use super::*;

    fn python(dir: &Path) -> Finding {
        crate::python::detect(dir).unwrap().unwrap()
    }

    const MANAGE: &str =
        "import os\nos.environ.setdefault('DJANGO_SETTINGS_MODULE', 'mysite.settings')\n";

    #[test]
    fn what_a_library_needs_beside_it() {
        let build = |list: &str| {
            let files = [
                ("requirements.txt", list),
                ("app.py", "from flask import Flask\napp = Flask(__name__)\n"),
            ];
            let (_tmp, dir) = project("sounds", &files);
            python(&dir).hints.build.unwrap()
        };
        assert!(
            build("flask\npydub\n")
                .ends_with(" && pip install --user 'audioop-lts; python_version >= \"3.13\"'")
        );
        assert!(
            build("flask\nplaywright\n")
                .ends_with(" && PLAYWRIGHT_BROWSERS_PATH=0 playwright install chromium")
        );
    }

    #[test]
    fn a_django_site_with_pip_and_gunicorn() {
        let (_tmp, dir) = project(
            "site",
            &[
                (
                    "requirements.txt",
                    "# web\nDjango>=5.2\ngunicorn>=23\n-e ./local\npsycopg[binary]\n",
                ),
                ("manage.py", MANAGE),
                ("runtime.txt", "python-3.13.1\n"),
            ],
        );
        let found = python(&dir);
        assert_eq!(found.detection.stack, Stack::Python);
        assert_eq!(found.detection.framework.as_deref(), Some("django"));
        assert_eq!(found.detection.confidence, 90);
        assert_eq!(
            found.hints.build.as_deref(),
            Some(
                "pip install --user -r requirements.txt && python manage.py collectstatic --noinput"
            )
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("gunicorn mysite.wsgi --bind 0.0.0.0:$PORT")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("3.13.1"));
    }

    #[test]
    fn a_fastapi_service_with_uv() {
        let (_tmp, dir) = project(
            "api",
            &[
                (
                    "pyproject.toml",
                    "[project]\nname = \"api\"\nrequires-python = \">=3.12\"\ndependencies = [\"fastapi[standard]>=0.120\", \"uvicorn\"]\n",
                ),
                ("uv.lock", ""),
                (
                    "app/main.py",
                    "from fastapi import FastAPI\n\napi: FastAPI = FastAPI(title=\"x\")\n",
                ),
            ],
        );
        let found = python(&dir);
        assert_eq!(found.detection.framework.as_deref(), Some("fastapi"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some(
                "python3 -m venv .hostrix-tools && .hostrix-tools/bin/pip install --quiet uv && \
                 .hostrix-tools/bin/uv export --quiet --frozen --no-dev --no-editable \
                 -o .hostrix-tools/requirements.txt && \
                 .hostrix-tools/bin/uv pip install --python \"$(command -v python3)\" \
                 --prefix \"$PYTHONUSERBASE\" -r .hostrix-tools/requirements.txt"
            )
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("uvicorn app.main:api --host 0.0.0.0 --port $PORT")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some(">=3.12"));
    }

    #[test]
    fn a_flask_app_with_poetry() {
        let (_tmp, dir) = project(
            "shop",
            &[
                (
                    "pyproject.toml",
                    "[tool.poetry.dependencies]\npython = \"^3.12\"\nFlask = \"^3.1\"\n",
                ),
                ("poetry.lock", ""),
                ("app.py", "import flask\napp = flask.Flask(__name__)\n"),
                (".python-version", "3.12.8\n"),
            ],
        );
        let found = python(&dir);
        assert_eq!(found.detection.framework.as_deref(), Some("flask"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some(
                "python3 -m venv .hostrix-tools && .hostrix-tools/bin/pip install --quiet poetry \
                 poetry-plugin-export && .hostrix-tools/bin/poetry export --only main \
                 -o .hostrix-tools/requirements.txt && pip install --user \
                 -r .hostrix-tools/requirements.txt && pip install --user gunicorn && \
                 { python3 -c 'import pkg_resources' 2>/dev/null || \
                 ! grep -rqE --include='*.py' '^(import|from) pkg_resources' . || \
                 pip install --user 'setuptools<81'; }"
            )
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("gunicorn app:app --bind 0.0.0.0:$PORT")
        );
        assert!(
            found
                .detection
                .reasons
                .iter()
                .any(|r| r.contains("gunicorn"))
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("3.12.8"));
    }

    #[test]
    fn what_comes_with_an_older_project_is_brought() {
        let settings = "INSTALLED_APPS = [\"rest_framework\"]\nSTATIC_ROOT = \"s\"\n";
        for (list, brought) in [("django==3.2.16\n", true), ("django>=5,<6\n", false)] {
            let (_tmp, dir) = project(
                "site",
                &[
                    ("requirements.txt", list),
                    ("manage.py", MANAGE),
                    ("mysite/settings.py", settings),
                    ("mysite/wsgi.py", ""),
                ],
            );
            let build = python(&dir).hints.build.unwrap();
            assert_eq!(build.contains("pkg_resources"), brought, "{build}");
            // Not one of its applications.
            assert!(!build.contains("collectstatic"), "{build}");
        }
    }

    #[test]
    fn a_django_site_as_it_is_made() {
        let settings = "DEBUG = True\nALLOWED_HOSTS = []\nINSTALLED_APPS = []\n";
        let files = [
            ("requirements.txt", "Django>=6.0\n"),
            ("manage.py", MANAGE),
            ("mysite/settings.py", settings),
        ];
        let (_tmp, dir) = project("site", &files);
        let found = python(&dir);
        // Nowhere to collect its files, and a server is added.
        assert_eq!(
            found.hints.build.as_deref(),
            Some("pip install --user -r requirements.txt gunicorn")
        );
        assert!(found.hints.run.unwrap().starts_with("gunicorn mysite.wsgi"));
        let reasons = found.detection.reasons.join(" | ");
        assert!(reasons.contains("ALLOWED_HOSTS is empty"), "{reasons}");
        assert!(reasons.contains("gunicorn is added"), "{reasons}");

        let more = format!("{settings}STATIC_ROOT = 'static'\n")
            .replace("[]", "['django.contrib.staticfiles']");
        std::fs::write(dir.join("mysite/settings.py"), more).unwrap();
        let found = python(&dir);
        assert!(
            found
                .hints
                .build
                .unwrap()
                .ends_with("collectstatic --noinput")
        );
        let reasons = found.detection.reasons.join(" | ");
        assert!(!reasons.contains("ALLOWED_HOSTS"), "{reasons}");
    }

    #[test]
    fn a_server_that_can_serve_it() {
        for (deps, app, added, run) in [
            ("flask\nuvicorn\n", "Flask", " gunicorn", "gunicorn app:app"),
            ("fastapi\n", "FastAPI", " uvicorn", "uvicorn app:app"),
            (
                "fastapi\ngunicorn\n",
                "FastAPI",
                " uvicorn",
                "uvicorn app:app",
            ),
            (
                "fastapi\ngunicorn\nuvicorn-worker\n",
                "FastAPI",
                "",
                "gunicorn app:app -k uvicorn_worker",
            ),
        ] {
            let text = format!("app = {app}(__name__)\n");
            let files = [("requirements.txt", deps), ("app.py", text.as_str())];
            let (_tmp, dir) = project("api", &files);
            let hints = python(&dir).hints;
            let build = format!("pip install --user -r requirements.txt{added}");
            assert_eq!(hints.build.as_deref(), Some(build.as_str()), "{deps}");
            let started = hints.run.unwrap();
            assert!(started.starts_with(run), "{deps}: {started}");
        }
    }

    #[test]
    fn the_procfile_wins() {
        let (_tmp, dir) = project(
            "app",
            &[
                (
                    "Pipfile",
                    "[packages]\nflask = \"*\"\ngunicorn = \"*\"\n[requires]\npython_version = \"3.11\"\n",
                ),
                (
                    "Procfile",
                    "release: ./migrate\nweb: gunicorn wsgi:application --workers 4\n",
                ),
            ],
        );
        let found = python(&dir);
        assert_eq!(
            found.hints.build.as_deref(),
            Some(
                "python3 -m venv .hostrix-tools && .hostrix-tools/bin/pip install --quiet pipenv \
                 && .hostrix-tools/bin/pipenv lock && .hostrix-tools/bin/pipenv requirements \
                 --hash > .hostrix-tools/requirements.txt && pip install --user \
                 -r .hostrix-tools/requirements.txt"
            )
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("gunicorn wsgi:application --workers 4")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("3.11"));
    }

    #[test]
    fn a_script_or_nothing() {
        let (_tmp, dir) = project(
            "bot",
            &[("requirements.txt", "requests\n"), ("main.py", "")],
        );
        let found = python(&dir);
        assert_eq!(found.detection.framework, None);
        assert_eq!(found.hints.run.as_deref(), Some("python main.py"));
        assert_eq!(found.detection.confidence, 75);

        let (_tmp, dir) = project("lib", &[("setup.py", "")]);
        let found = python(&dir);
        assert_eq!(found.hints.build.as_deref(), Some("pip install --user ."));
        assert_eq!(found.hints.run, None);
        assert_eq!(found.detection.confidence, 50);
    }

    #[test]
    fn other_projects_are_not_python() {
        let (_tmp, dir) = project("web", &[("package.json", "{}")]);
        assert!(crate::python::detect(&dir).unwrap().is_none());
        assert!(PythonDetector.detect(&dir).unwrap().is_none());
    }
}

mod go {
    use super::*;

    fn go(dir: &Path) -> Finding {
        crate::go::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn a_program_at_the_root() {
        let (_tmp, dir) = project(
            "svc",
            &[
                (
                    "go.mod",
                    "module github.com/acme/shop\n\ngo 1.24\n\ntoolchain go1.25.3\n\nrequire github.com/gin-gonic/gin v1.11.0\n",
                ),
                (
                    "main.go",
                    "// Package main.\npackage main\n\nfunc main() {}\n",
                ),
                ("main_test.go", "package main_test\n"),
            ],
        );
        let found = go(&dir);
        assert_eq!(found.detection.stack, Stack::Go);
        assert_eq!(found.detection.framework.as_deref(), Some("gin"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some("CGO_ENABLED=0 go build -trimpath -ldflags=\"-s -w\" -o bin/shop .")
        );
        assert_eq!(found.hints.run.as_deref(), Some("./bin/shop"));
        assert_eq!(found.hints.runtime_version.as_deref(), Some("1.25.3"));
    }

    #[test]
    fn a_program_under_cmd() {
        let main = "package main\nfunc main() {}\n";
        let (_tmp, dir) = project(
            "api",
            &[
                ("go.mod", "module example.com/api\n\ngo 1.23\n"),
                ("cmd/api/main.go", main),
                ("cmd/migrate/main.go", main),
                ("internal/db/db.go", "package db\n"),
            ],
        );
        let found = go(&dir);
        assert_eq!(found.hints.run.as_deref(), Some("./bin/api"));
        assert!(
            found
                .hints
                .build
                .as_deref()
                .unwrap()
                .ends_with("-o bin/api ./cmd/api")
        );
        assert_eq!(found.detection.confidence, 75);
        assert_eq!(found.hints.runtime_version.as_deref(), Some("1.23"));

        let (_tmp, dir) = project(
            "tools",
            &[
                ("go.mod", "module example.com/x\n"),
                ("cmd/a/main.go", main),
                ("cmd/b/main.go", main),
            ],
        );
        let found = go(&dir);
        assert_eq!(found.hints.run, None);
        assert!(
            found
                .detection
                .reasons
                .iter()
                .any(|r| r.contains("cmd/a, cmd/b"))
        );

        let (_tmp, dir) = project(
            "lib",
            &[
                ("go.mod", "module example.com/lib\n"),
                ("lib.go", "package lib\n"),
            ],
        );
        assert_eq!(go(&dir).detection.confidence, 40);
    }
}

mod php {
    use super::*;

    fn php(dir: &Path) -> Finding {
        crate::php::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn a_laravel_application() {
        let (_tmp, dir) = project(
            "shop",
            &[
                (
                    "composer.json",
                    r#"{"require":{"php":"^8.3","laravel/framework":"^12.0","laravel/octane":"^2.6"}}"#,
                ),
                ("composer.lock", "{}"),
                ("artisan", ""),
                ("package.json", r#"{"scripts":{"build":"vite build"}}"#),
                ("package-lock.json", "{}"),
                ("public/index.php", ""),
            ],
        );
        let found = php(&dir);
        assert_eq!(found.detection.stack, Stack::Php);
        assert_eq!(found.detection.framework.as_deref(), Some("laravel"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some(
                "composer install --no-dev --optimize-autoloader --no-interaction && npm ci && npm run build"
            )
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("php artisan octane:start --host=0.0.0.0 --port=$PORT")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("^8.3"));
    }

    #[test]
    fn plain_php_is_served_from_its_public_directory() {
        let (_tmp, dir) = project(
            "site",
            &[
                (
                    "composer.json",
                    r#"{"require":{"slim/slim":"^4"},"config":{"platform":{"php":"8.4.1"}}}"#,
                ),
                ("public/index.php", ""),
            ],
        );
        let found = php(&dir);
        assert_eq!(found.detection.framework.as_deref(), Some("slim"));
        assert_eq!(
            found.hints.run.as_deref(),
            Some("php -S 0.0.0.0:$PORT -t public")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("8.4.1"));

        let (_tmp, dir) = project("old", &[("index.php", "<?php echo 1;")]);
        let found = php(&dir);
        assert_eq!(
            found.hints.run.as_deref(),
            Some("php -S 0.0.0.0:$PORT -t . .hostrix-guard.php")
        );
        assert_eq!(found.detection.confidence, 60);
    }

    /// With the PHP of this machine, when it has one.
    #[test]
    fn the_private_files_of_a_project_served_whole_are_not_shown() {
        use std::io::{Read as _, Write as _};
        use std::process::Command;

        if Command::new("php").arg("-v").output().is_err() {
            return;
        }
        let (_tmp, dir) = project(
            "old",
            &[
                ("index.php", "<?php echo 'home';"),
                (".env", "SECRET=1"),
                (".well-known/x", "known"),
                ("hostrix.toml", "[app]"),
            ],
        );
        let hints = php(&dir).hints;
        let shell = |command: &str, port: u16| {
            let mut shell = Command::new("sh");
            shell
                .args(["-c", &format!("exec {command}")])
                .env("PORT", port.to_string())
                .current_dir(&dir);
            shell
        };
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(
            Command::new("sh")
                .args(["-c", &hints.build.unwrap()])
                .current_dir(&dir)
                .status()
                .unwrap()
                .success()
        );
        let mut server = shell(&hints.run.unwrap(), port)
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let get = |path: &str| {
            for _ in 0..100 {
                if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                    // At once: PHP 8.3 answers nothing to an address in parts.
                    let asked = format!("GET {path} HTTP/1.0\r\n\r\n");
                    stream.write_all(asked.as_bytes()).unwrap();
                    let mut answer = String::new();
                    stream.read_to_string(&mut answer).unwrap();
                    return answer;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            String::new()
        };
        let answers: Vec<(&str, String)> = [
            "/",
            "/pretty/address",
            "/.well-known/x",
            "/.env",
            "/%2eenv",
            "/a/..%2f.env",
            "/.env/x",
            "/hostrix.toml",
            "/hostrix.toml/",
        ]
        .into_iter()
        .map(|path| (path, get(path)))
        .collect();
        server.kill().unwrap();
        server.wait().unwrap();
        for (at, (path, answer)) in answers.iter().enumerate() {
            let expected = ["home", "home", "known"].get(at).unwrap_or(&"Not Found");
            assert!(answer.ends_with(expected), "{path}: {answer}");
        }
    }
}

mod ruby {
    use super::*;

    fn ruby(dir: &Path) -> Finding {
        crate::ruby::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn a_rails_application_with_puma() {
        let (_tmp, dir) = project(
            "blog",
            &[
                (
                    "Gemfile",
                    "source \"https://rubygems.org\"\nruby \"3.4.1\"\ngem \"rails\", \"~> 8.0\"\ngem 'puma', '>= 6'\n",
                ),
                ("Gemfile.lock", ""),
                ("config/application.rb", ""),
                ("config/puma.rb", ""),
            ],
        );
        let found = ruby(&dir);
        assert_eq!(found.detection.stack, Stack::Ruby);
        assert_eq!(found.detection.framework.as_deref(), Some("rails"));
        assert!(
            found
                .hints
                .build
                .as_deref()
                .unwrap()
                .ends_with("rails assets:precompile")
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("bundle exec puma -C config/puma.rb")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("3.4.1"));
    }

    #[test]
    fn a_rack_application_or_a_procfile() {
        let (_tmp, dir) = project(
            "api",
            &[
                ("Gemfile", "gem 'sinatra'\n"),
                ("config.ru", ""),
                (".ruby-version", "ruby-3.3.6\n"),
            ],
        );
        let found = ruby(&dir);
        assert_eq!(found.detection.framework.as_deref(), Some("sinatra"));
        assert_eq!(
            found.hints.run.as_deref(),
            Some("bundle exec rackup -o 0.0.0.0 -p $PORT")
        );
        assert!(
            !found.hints.build.unwrap().contains("deployment"),
            "refused by Bundler without a lock file"
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("3.3.6"));

        let (_tmp, dir) = project(
            "worker",
            &[
                ("Gemfile", "gem 'sidekiq'\n"),
                ("Procfile", "web: bundle exec ruby server.rb\n"),
            ],
        );
        assert_eq!(
            ruby(&dir).hints.run.as_deref(),
            Some("bundle exec ruby server.rb")
        );
    }
}

mod elixir {
    use super::*;

    const PHOENIX: &str = r#"defmodule Shop.MixProject do
  def project do
    [app: :shop, elixir: "~> 1.17", deps: deps(), aliases: aliases()]
  end

  def application do
    [mod: {Shop.Application, []}, extra_applications: [:logger]]
  end

  # {:raxx, "~> 1.0"}
  defp deps do
    [{:phoenix, "~> 1.8"}, {:postgrex, ">= 0.0.0"}, {:bandit, "~> 1.5"}]
  end

  defp aliases do
    ["assets.deploy": ["esbuild shop --minify", "phx.digest"]]
  end
end
"#;
    const BASE: &str = "mix local.hex --force && mix local.rebar --force && mix deps.get --only prod && mix compile";

    fn elixir(dir: &Path) -> Finding {
        crate::elixir::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn a_phoenix_application() {
        let (_tmp, dir) = project("shop", &[("mix.exs", PHOENIX)]);
        let found = elixir(&dir);
        assert_eq!(found.detection.stack, Stack::Elixir);
        assert_eq!(found.detection.framework.as_deref(), Some("phoenix"));
        assert_eq!(
            found.hints.build,
            Some(format!("{BASE} && mix assets.deploy"))
        );
        assert_eq!(found.hints.run.as_deref(), Some("mix phx.server"));
        assert_eq!(found.hints.runtime_version.as_deref(), Some("~> 1.17"));
    }

    /// Before Phoenix 1.6, webpack makes the assets.
    #[test]
    fn a_phoenix_application_with_npm() {
        let old = PHOENIX.replace("assets.deploy", "test");
        let (_tmp, dir) = project(
            "shop",
            &[
                ("mix.exs", old.as_str()),
                (
                    "assets/package.json",
                    r#"{"scripts": {"deploy": "webpack"}}"#,
                ),
                ("assets/package-lock.json", "{}"),
            ],
        );
        assert_eq!(
            elixir(&dir).hints.build,
            Some(format!(
                "{BASE} && npm ci --prefix assets && npm run deploy --prefix assets && mix phx.digest"
            ))
        );
    }

    /// Before Phoenix 1.6, the build stops without its secrets.
    #[test]
    fn what_is_read_while_it_is_built_has_a_value() {
        let (_tmp, dir) = project(
            "shop",
            &[
                ("mix.exs", PHOENIX),
                (
                    "config/prod.secret.exs",
                    "url = System.get_env(\"DATABASE_URL\") ||\n  raise \"missing\"\n\
                     key = System.fetch_env!(\"SECRET_KEY_BASE\")\n\
                     size = System.get_env(\"POOL_SIZE\") || \"10\"\n",
                ),
                (
                    "config/runtime.exs",
                    "System.fetch_env!(\"READ_AT_ITS_START\")\n",
                ),
            ],
        );
        let build = elixir(&dir).hints.build.unwrap();
        let key = "0".repeat(64);
        let early = format!(
            "export DATABASE_URL=\"${{DATABASE_URL:-ecto://build:build@localhost/build}}\" \
             SECRET_KEY_BASE=\"${{SECRET_KEY_BASE:-{key}}}\" && mix local.hex"
        );
        assert!(build.starts_with(&early), "{build}");
    }

    #[test]
    fn an_umbrella_is_built_from_its_root() {
        let (_tmp, dir) = project(
            "shop",
            &[
                (
                    "mix.exs",
                    "def project do\n[apps_path: \"apps\", deps: []]\nend\n",
                ),
                (
                    "apps/shop/mix.exs",
                    "[app: :shop, mod: {Shop.Application, []}, deps: [{:myxql, \"~> 0.7\"}]]\n",
                ),
                ("apps/shop_web/mix.exs", PHOENIX),
                ("apps/notes/README.md", ""),
            ],
        );
        assert_eq!(
            crate::elixir::members(&dir).unwrap(),
            ["apps/shop", "apps/shop_web"]
        );
        let analysis = crate::analyze(&dir, None).unwrap();
        assert!(!analysis.ambiguous, "{analysis:?}");
        let chosen = analysis.chosen.unwrap();
        assert_eq!(chosen.root, ".");
        assert_eq!(
            chosen.finding.hints.build,
            Some(format!("{BASE} && (cd apps/shop_web && mix assets.deploy)"))
        );
        let services: Vec<_> = analysis.needs.services.iter().map(|s| s.service).collect();
        assert_eq!(
            services,
            [
                crate::needs::Service::Postgresql,
                crate::needs::Service::Mysql
            ]
        );
    }

    #[test]
    fn a_program_is_started_and_a_library_is_not() {
        let program = "[app: :bot, mod: {Bot.Application, []}, deps: [{:plug_cowboy, \"~> 2.0\"}]]";
        let (_tmp, dir) = project("bot", &[("mix.exs", program)]);
        let found = elixir(&dir);
        assert_eq!(found.hints.run.as_deref(), Some("mix run --no-halt"));
        assert_eq!(found.hints.build.as_deref(), Some(BASE));
        assert_eq!(found.detection.framework, None);

        for library in [
            "[app: :words, deps: []]",
            "[app: :words, package: package(), mod: {Words.Application, []}]",
        ] {
            let (_tmp, dir) = project("words", &[("mix.exs", library)]);
            assert_eq!(elixir(&dir).hints.run, None);
        }

        // What it names outside the project is not read.
        let (_tmp, dir) = project("shop", &[("mix.exs", "[apps_path: \"../apps\"]")]);
        assert!(crate::elixir::members(&dir).unwrap().is_empty());
    }
}

mod java {
    use super::*;

    fn java(dir: &Path) -> Finding {
        crate::java::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn a_spring_boot_application_with_maven() {
        let (_tmp, dir) = project(
            "api",
            &[
                (
                    "pom.xml",
                    "<project><parent><groupId>org.springframework.boot</groupId></parent>\n<properties><java.version>21</java.version></properties></project>",
                ),
                ("mvnw", ""),
            ],
        );
        let found = java(&dir);
        assert_eq!(found.detection.stack, Stack::Java);
        assert_eq!(found.detection.framework.as_deref(), Some("spring-boot"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some("./mvnw -B -DskipTests package")
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("java -jar target/*.jar --server.port=$PORT")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("21"));
    }

    #[test]
    fn gradle_projects() {
        let (_tmp, dir) = project(
            "svc",
            &[
                (
                    "build.gradle.kts",
                    "plugins { id(\"org.springframework.boot\") version \"3.5.0\" }\njava { toolchain { languageVersion = JavaLanguageVersion.of(25) } }\n",
                ),
                ("gradlew", ""),
            ],
        );
        let found = java(&dir);
        assert_eq!(
            found.hints.build.as_deref(),
            Some("./gradlew --no-daemon bootJar")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("25"));

        let (_tmp, dir) = project(
            "q",
            &[(
                "build.gradle",
                "dependencies { implementation 'io.quarkus:quarkus-rest' }\nsourceCompatibility = '17'\n",
            )],
        );
        let found = java(&dir);
        assert_eq!(found.detection.framework.as_deref(), Some("quarkus"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some("gradle --no-daemon build -x test")
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("java -Dquarkus.http.port=$PORT -jar build/quarkus-app/quarkus-run.jar")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("17"));
    }
}

mod dotnet {
    use super::*;

    fn dotnet(dir: &Path) -> Finding {
        crate::dotnet::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn the_web_project_is_published_and_started() {
        let (_tmp, dir) = project(
            "shop",
            &[
                ("Shop.sln", ""),
                (
                    "src/Shop.Api/Shop.Api.csproj",
                    "<Project Sdk=\"Microsoft.NET.Sdk.Web\"><PropertyGroup><TargetFramework>net10.0</TargetFramework><AssemblyName>ShopApi</AssemblyName></PropertyGroup></Project>",
                ),
                (
                    "src/Shop.Core/Shop.Core.csproj",
                    "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup></Project>",
                ),
            ],
        );
        let found = dotnet(&dir);
        assert_eq!(found.detection.stack, Stack::Dotnet);
        assert_eq!(found.detection.framework.as_deref(), Some("aspnetcore"));
        assert_eq!(
            found.hints.build.as_deref(),
            Some("dotnet publish \"src/Shop.Api/Shop.Api.csproj\" -c Release -o out")
        );
        assert_eq!(
            found.hints.run.as_deref(),
            Some("dotnet out/ShopApi.dll --urls http://0.0.0.0:$PORT")
        );
        assert_eq!(found.hints.runtime_version.as_deref(), Some("10.0"));
    }

    #[test]
    fn a_single_console_project_and_global_json() {
        let (_tmp, dir) = project(
            "worker",
            &[
                (
                    "Worker.fsproj",
                    "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net9.0</TargetFramework></PropertyGroup></Project>",
                ),
                ("global.json", r#"{"sdk":{"version":"9.0.300"}}"#),
            ],
        );
        let found = dotnet(&dir);
        assert_eq!(found.detection.framework, None);
        assert_eq!(found.hints.run.as_deref(), Some("dotnet out/Worker.dll"));
        assert_eq!(found.hints.runtime_version.as_deref(), Some("9.0.300"));
        assert_eq!(found.detection.confidence, 75);
    }
}

#[test]
fn each_detector_keeps_to_its_own_files() {
    let (_tmp, dir) = project("readme", &[("README.md", "# hello")]);
    let detectors: [&dyn Detector; 11] = [
        &RustDetector,
        &NodeDetector,
        &PythonDetector,
        &GoDetector,
        &PhpDetector,
        &RubyDetector,
        &JavaDetector,
        &DotnetDetector,
        &RythmeDetector,
        &DockerDetector,
        &StaticDetector,
    ];
    for (n, detector) in detectors.into_iter().enumerate() {
        assert!(detector.detect(&dir).unwrap().is_none(), "detector {n}");
    }
}

mod rythme {
    use super::*;

    fn rythme(dir: &Path) -> Finding {
        crate::rythme::detect(dir).unwrap().unwrap()
    }

    #[test]
    fn a_facile_application() {
        let (_tmp, dir) = project(
            "site",
            &[
                (
                    "app.ry",
                    "app() |> health() |> on_get(\"/\" fn(req) = \"hi\")\n",
                ),
                ("pages.ry", ""),
                (
                    "rythme.toml",
                    "[project]\nname = \"site\"\n[dependencies]\ncouleurs = \"1\"\n",
                ),
            ],
        );
        let found = rythme(&dir);
        assert_eq!(found.detection.stack, Stack::Rythme);
        assert_eq!(found.detection.framework.as_deref(), Some("facile"));
        assert_eq!(found.detection.confidence, 95);
        assert_eq!(
            found.hints.build.as_deref(),
            Some("rythme install && facile check")
        );
        assert_eq!(found.hints.run.as_deref(), Some("facile serve"));
        assert_eq!(found.hints.health.as_deref(), Some("/health"));
    }

    #[test]
    fn the_presentation_site_of_hostrix_is_a_facile_application() {
        let site = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site");
        let found = rythme(&site);
        assert_eq!(found.detection.framework.as_deref(), Some("facile"));
        assert_eq!(found.hints.run.as_deref(), Some("facile serve"));
    }

    #[test]
    fn rythme_programs() {
        let (_tmp, dir) = project(
            "tool",
            &[
                ("rythme.toml", "[project]\nname = \"tool\"\n"),
                ("src/main.ry", ""),
            ],
        );
        let found = rythme(&dir);
        assert_eq!(found.detection.framework, None);
        assert_eq!(found.hints.build.as_deref(), Some("rythme check"));
        assert_eq!(found.hints.run.as_deref(), Some("rythme run"));

        let (_tmp, dir) = project("bot", &[("bot.ry", "print(1)\n")]);
        assert_eq!(rythme(&dir).hints.run.as_deref(), Some("rythme bot.ry"));

        let (_tmp, dir) = project("many", &[("a.ry", ""), ("b.ry", "")]);
        let found = rythme(&dir);
        assert_eq!(found.hints.run, None);
        assert_eq!(found.detection.confidence, 50);
    }
}

mod docker {
    use super::*;

    #[test]
    fn the_port_and_health_check_of_the_last_stage() {
        let (_tmp, dir) = project(
            "app",
            &[(
                "Dockerfile",
                "# build\nFROM rust:1.100 AS build\nEXPOSE 9999\nRUN cargo build --release\n\nFROM debian:trixie-slim\nEXPOSE 8080/tcp 9090\nHEALTHCHECK --interval=30s CMD curl -f \\\n    http://localhost:8080/healthz || exit 1\nCMD [\"/app\"]\n",
            )],
        );
        let found = crate::docker::detect(&dir).unwrap().unwrap();
        assert_eq!(found.detection.stack, Stack::Docker);
        assert_eq!(found.hints.port, Some(8080));
        assert_eq!(found.hints.health.as_deref(), Some("/healthz"));
        assert!(
            found
                .detection
                .reasons
                .contains(&"2 stages, the last one from debian:trixie-slim".to_owned())
        );
        assert_eq!(found.detection.confidence, 90);
    }

    #[test]
    fn a_containerfile_counts_too() {
        let (_tmp, dir) = project("app", &[("Containerfile", "FROM alpine:3.22\n")]);
        let found = crate::docker::detect(&dir).unwrap().unwrap();
        assert_eq!(found.hints.port, None);
        assert_eq!(found.detection.reasons[0], "Containerfile");
        let (_tmp, dir) = project("empty", &[("Dockerfile", "# nothing\n")]);
        assert_eq!(
            crate::docker::detect(&dir)
                .unwrap()
                .unwrap()
                .detection
                .confidence,
            40
        );
    }
}

mod static_site {
    use super::*;

    fn site(dir: &Path) -> Option<Finding> {
        crate::static_site::detect(dir).unwrap()
    }

    #[test]
    fn plain_files_are_served_as_they_are() {
        let (_tmp, dir) = project("page", &[("index.html", "<h1>hi</h1>"), ("style.css", "")]);
        let found = site(&dir).unwrap();
        assert_eq!(found.detection.stack, Stack::Static);
        assert_eq!(found.hints.output.as_deref(), Some("."));
        assert_eq!(found.hints.build, None);
        assert_eq!(found.hints.run, None);

        let (_tmp, dir) = project("built", &[("public/index.html", "")]);
        assert_eq!(site(&dir).unwrap().hints.output.as_deref(), Some("public"));
        let (_tmp, dir) = project("nothing", &[("notes.txt", "")]);
        assert!(site(&dir).is_none());
    }

    #[test]
    fn generators_build_first() {
        /// Files, generator, build command, output directory.
        type Case<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a str, &'a str);
        let cases: [Case; 4] = [
            (
                &[("hugo.toml", "baseURL = '/'")],
                "hugo",
                "{ command -v hugo >/dev/null || pip install --user \
                 \"hugo${HUGO_VERSION:+==$HUGO_VERSION}\"; } && hugo --minify",
                "public",
            ),
            (
                &[
                    ("config.toml", "base_url = \"https://x\"\n"),
                    ("templates/index.html", ""),
                ],
                "zola",
                "zola build",
                "public",
            ),
            (
                &[("mkdocs.yml", "site_name: Docs\n")],
                "mkdocs",
                "pip install --user mkdocs && mkdocs build",
                "site",
            ),
            (
                &[
                    ("_config.yml", "title: Blog\n"),
                    ("Gemfile", "gem 'jekyll'\n"),
                ],
                "jekyll",
                "bundle config set --local path vendor/bundle && bundle install && \
                 bundle exec jekyll build",
                "_site",
            ),
        ];
        for (files, name, build, output) in cases {
            let (_tmp, dir) = project("docs", files);
            let found = site(&dir).unwrap();
            assert_eq!(found.detection.framework.as_deref(), Some(name));
            assert_eq!(found.hints.build.as_deref(), Some(build), "{name}");
            assert_eq!(found.hints.output.as_deref(), Some(output), "{name}");
        }
    }
}

mod analysis {
    use super::*;

    const AXUM: &str = "[package]\nname = \"api\"\n[dependencies]\naxum = \"0.8\"\n";

    #[test]
    fn the_language_wins_over_its_dockerfile() {
        let (_tmp, dir) = project(
            "api",
            &[
                ("Cargo.toml", AXUM),
                ("src/main.rs", MAIN),
                ("Dockerfile", "FROM debian\nEXPOSE 8080\n"),
            ],
        );
        let analysis = analyze(&dir, None).unwrap();
        let chosen = analysis.chosen.as_ref().unwrap();
        assert_eq!(chosen.finding.detection.stack, Stack::Rust);
        assert_eq!(chosen.root, ".");
        assert_eq!(analysis.confidence, 95);
        assert!(!analysis.monorepo && !analysis.ambiguous);
        assert_eq!(
            analysis.alternatives[0].finding.detection.stack,
            Stack::Docker
        );
        let text = analysis.explain();
        for expected in [
            "Rust (axum), 95 % sure.",
            "- binary `api`: the only binary",
            "Start: ./target/release/api",
            "Also possible: Docker 90 %.",
        ] {
            assert!(text.contains(expected), "{expected} in:\n{text}");
        }
    }

    #[test]
    fn the_assets_of_an_application_are_not_a_site() {
        let package = (
            "package.json",
            r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"8"}}"#,
        );
        for (files, stack, build) in [
            (
                vec![
                    (
                        "composer.json",
                        r#"{"require":{"laravel/framework":"^13"}}"#,
                    ),
                    ("artisan", ""),
                    ("public/index.php", ""),
                ],
                Stack::Php,
                "composer install --no-dev --optimize-autoloader --no-interaction && npm install && npm run build",
            ),
            (
                vec![
                    ("requirements.txt", "flask\n"),
                    ("app.py", "app = Flask(__name__)\n"),
                ],
                Stack::Python,
                "npm install && npm run build && pip install --user -r requirements.txt gunicorn",
            ),
        ] {
            let (_tmp, dir) = project("shop", &[files, vec![package]].concat());
            let analysis = analyze(&dir, None).unwrap();
            let chosen = analysis.chosen.unwrap().finding;
            assert_eq!(chosen.detection.stack, stack);
            assert_eq!(chosen.hints.build.as_deref(), Some(build));
        }
        // Without an application beside it, it is one.
        let files = [package, ("requirements.txt", "requests\n")];
        let (_tmp, dir) = project("site", &files);
        let analysis = analyze(&dir, None).unwrap();
        assert_eq!(
            analysis.chosen.unwrap().finding.detection.stack,
            Stack::Node
        );
    }

    #[test]
    fn a_monorepo_is_looked_into() {
        let (_tmp, dir) = project(
            "mono",
            &[
                (
                    "package.json",
                    r#"{"private":true,"workspaces":["apps/*"]}"#,
                ),
                ("turbo.json", "{}"),
                (
                    "apps/web/package.json",
                    r#"{"scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"16"}}"#,
                ),
                ("apps/docs/index.html", ""),
                ("packages/ui/package.json", r#"{"name":"ui"}"#),
            ],
        );
        let analysis = analyze(&dir, None).unwrap();
        assert!(analysis.monorepo);
        let chosen = analysis.chosen.as_ref().unwrap();
        assert_eq!(chosen.root, "apps/web");
        assert_eq!(chosen.finding.detection.framework.as_deref(), Some("next"));
        // On a server, Next.js would take the root for the home of who builds.
        let build = chosen.workspace.as_ref().unwrap().build.as_deref().unwrap();
        let (install, rest) = build.split_once(" && ").unwrap();
        assert_eq!(install, "npm install");
        assert!(rest.contains("export HOME="), "{build}");
        assert!(!analysis.ambiguous, "the docs are much less likely");
        assert!(
            analysis.alternatives.iter().all(|c| c.root != "."),
            "the workspace root runs nothing"
        );
        let text = analysis.explain();
        assert!(
            text.starts_with("Node.js (next) in apps/web/, 90 % sure."),
            "{text}"
        );
        assert!(text.contains("several projects"), "{text}");
    }

    #[test]
    fn two_likely_projects_are_ambiguous_until_the_root_is_given() {
        let (_tmp, dir) = project(
            "two",
            &[
                ("api/Cargo.toml", AXUM),
                ("api/src/main.rs", MAIN),
                ("worker/go.mod", "module example.com/worker\n"),
                ("worker/main.go", "package main\n"),
                ("README.md", ""),
            ],
        );
        let analysis = analyze(&dir, None).unwrap();
        assert!(analysis.monorepo);
        assert!(analysis.ambiguous);
        assert_eq!(analysis.confidence, 75, "95 minus the ambiguity");
        assert!(analysis.explain().contains("app.root"));

        let analysis = analyze(&dir, Some("worker")).unwrap();
        let chosen = analysis.chosen.unwrap();
        assert_eq!(chosen.finding.detection.stack, Stack::Go);
        assert_eq!(chosen.root, "worker");
        assert!(!analysis.ambiguous);

        assert!(analyze(&dir, Some("../etc")).is_err());
        assert!(analyze(&dir, Some("missing")).is_err());
    }

    #[test]
    fn nothing_recognized_is_said_plainly() {
        let (_tmp, dir) = project(
            "notes",
            &[
                ("README.md", "# notes"),
                ("node_modules/x/package.json", "{}"),
            ],
        );
        let analysis = analyze(&dir, None).unwrap();
        assert_eq!(analysis.chosen, None);
        assert_eq!(analysis.confidence, 0);
        assert!(analysis.explain().contains("Nothing was recognized"));
    }

    #[test]
    fn the_presentation_site_of_hostrix_is_analyzed() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let analysis = analyze(&repo, Some("site")).unwrap();
        let chosen = analysis.chosen.unwrap();
        assert_eq!(
            chosen.finding.detection.framework.as_deref(),
            Some("facile")
        );
        // The repository itself is a Rust workspace built from its root,
        // whose daemon (hostrixd) is named in [workspace.metadata.hostrix].
        let analysis = analyze(&repo, None).unwrap();
        assert!(!analysis.monorepo);
        let chosen = analysis.chosen.unwrap();
        assert_eq!(chosen.root, ".");
        assert_eq!(chosen.finding.detection.stack, Stack::Rust);
        assert_eq!(
            chosen.finding.hints.build.as_deref(),
            Some("cargo build --release --locked -p hostrixd --bin hostrixd")
        );
        assert_eq!(
            chosen.finding.hints.run.as_deref(),
            Some("./target/release/hostrixd")
        );
    }
}

#[test]
fn a_rust_workspace_with_several_binaries_stays_at_its_root() {
    let (_tmp, dir) = project(
        "platform",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"apps/*\"]\n"),
            ("apps/server/Cargo.toml", "[package]\nname = \"server\"\n"),
            ("apps/server/src/main.rs", MAIN),
            ("apps/agent/Cargo.toml", "[package]\nname = \"agent\"\n"),
            ("apps/agent/src/main.rs", MAIN),
        ],
    );
    let analysis = analyze(&dir, None).unwrap();
    let chosen = analysis.chosen.unwrap();
    assert_eq!(
        chosen.root, ".",
        "a member alone would build into the wrong target/"
    );
    assert_eq!(chosen.finding.hints.run, None);
    assert!(
        chosen
            .finding
            .detection
            .reasons
            .iter()
            .any(|r| r.contains("[workspace.metadata.hostrix] bin"))
    );
}

/// What Heroku starts, without what is only there.
#[test]
fn a_procfile_says_what_starts() {
    let run = |files: &[(&str, &str)]| {
        let (_tmp, dir) = project("app", files);
        let chosen = analyze(&dir, None).unwrap().chosen.unwrap();
        chosen.finding.hints.run.unwrap()
    };
    let package = r#"{"scripts":{"start":"nodemon"},"dependencies":{"express":"5"}}"#;
    let node = |web: &str| run(&[("package.json", package), ("Procfile", web)]);
    assert_eq!(node("web: node dist/server.js\n"), "node dist/server.js");
    assert_eq!(node("web: bin/boot\n"), "npm run start");
    assert_eq!(node("worker: node queue.js\n"), "npm run start");

    let php = |web: &str| {
        let files = [
            ("composer.json", "{}"),
            ("web/index.php", ""),
            ("Procfile", web),
        ];
        run(&files)
    };
    let served = php("web: vendor/bin/heroku-php-nginx -C nginx.conf web/\n");
    assert_eq!(served, "php -S 0.0.0.0:$PORT -t web");
    let refused = php("web: vendor/bin/heroku-php-apache2 ../$(id)\n");
    assert_eq!(refused, served);
    assert_eq!(php("web: frankenphp run\n"), "frankenphp run");
}

#[test]
fn the_port_of_an_image_is_that_of_the_web() {
    let port = |text: &str| {
        let (_tmp, dir) = project("app", &[("Dockerfile", text)]);
        crate::docker::detect(&dir).unwrap().unwrap().hints.port
    };
    assert_eq!(port("FROM a\nEXPOSE 443/tcp 80\n"), Some(80));
    assert_eq!(port("FROM a\nEXPOSE 5432\nEXPOSE 8080\n"), Some(8080));
    assert_eq!(port("FROM a\nEXPOSE 9000 9001\n"), Some(9000));
    assert_eq!(
        port("FROM a\nENV X=1 PORT=\"7000\"\nEXPOSE 80\n"),
        Some(7000)
    );
    assert_eq!(port("FROM a\nENV PORT 7000\n"), Some(7000));
    assert_eq!(port("FROM a\nENV PORT=7000\nFROM b\n"), None);
}

/// Found in projects written by others.
#[test]
fn what_a_site_is_made_with_is_known() {
    let made = |files: &[(&str, &str)]| {
        let (_tmp, dir) = project("site", files);
        let found = analyze(&dir, None).unwrap().chosen.unwrap().finding;
        let hints = found.hints;
        assert_eq!(hints.run, None, "{files:?}");
        (hints.build.unwrap(), hints.output.unwrap())
    };
    let ruby = "bundle config set --local path vendor/bundle && bundle install && bundle exec ";
    let gems = |name: &str| format!("source 'https://rubygems.org'\ngem '{name}'\n");
    let middleman = gems("middleman");
    assert_eq!(
        made(&[
            ("Gemfile", middleman.as_str()),
            (
                "config.rb",
                "# set :build_dir, 'x'\nset :build_dir, 'public'\n"
            ),
        ]),
        (format!("{ruby}middleman build"), "public".to_owned())
    );
    let nanoc = gems("nanoc");
    let configured = [
        ("Gemfile", nanoc.as_str()),
        ("nanoc.yaml", "output_dir: public\n"),
    ];
    assert_eq!(
        made(&configured),
        (format!("{ruby}nanoc compile"), "public".to_owned())
    );
    let (build, output) = made(&[
        ("pelicanconf.py", ""),
        ("publishconf.py", ""),
        ("requirements.txt", "pelican ~= 4.7\n"),
    ]);
    assert!(build.starts_with("pip install --user 'pelican[markdown]' -r requirements.txt && "));
    assert!(build.ends_with(" -s publishconf.py -o output"), "{build}");
    assert_eq!(output, "output");
    let (build, output) = made(&[("conf.py", "project = 'x'\n"), ("index.rst", "x\n")]);
    assert!(
        build.starts_with("pip install --user sphinx && "),
        "{build}"
    );
    assert_eq!(output, "_build/html");

    // Their `start` serves the developer alone.
    let vuepress = r#"{"scripts":{"start":"vuepress dev docs","build":"vuepress build docs"},"devDependencies":{"vuepress":"1"}}"#;
    assert_eq!(made(&[("package.json", vuepress)]).1, "docs/.vuepress/dist");
    // By another name.
    let named = r#"{"scripts":{"dev":"webpack serve","build":"webpack"},"devDependencies":{"webpack":"5"}}"#;
    let (_tmp, dir) = project("web", &[("package.json", named)]);
    let found = crate::node::detect(&dir).unwrap().unwrap();
    assert_eq!(found.hints.output.as_deref(), Some("dist"));
    assert_eq!(found.hints.run, None);
    let webpack = r#"{"scripts":{"start":"webpack-dev-server","build":"webpack"},"devDependencies":{"webpack":"5"}}"#;
    assert_eq!(made(&[("package.json", webpack)]).1, "dist");
    let config =
        "export default {\n  output: {\n    path: path.resolve(__dirname, './build'),\n  },\n};\n";
    let configured = [("package.json", webpack), ("webpack.config.js", config)];
    assert_eq!(made(&configured).1, "build");
}

#[test]
fn the_program_of_a_rust_workspace_is_told_from_its_tools() {
    let run = |workspace: &str| {
        let toml = format!("[workspace]\nmembers = [\"*\", \"server\", \"xtask\"]\n{workspace}");
        let (_tmp, dir) = project(
            "platform",
            &[
                ("Cargo.toml", toml.as_str()),
                ("server/Cargo.toml", "[package]\nname = \"server\"\n"),
                ("server/src/main.rs", MAIN),
                ("xtask/Cargo.toml", "[package]\nname = \"xtask\"\n"),
                ("xtask/src/main.rs", MAIN),
            ],
        );
        analyze(&dir, None)
            .unwrap()
            .chosen
            .unwrap()
            .finding
            .hints
            .run
    };
    assert_eq!(run("").as_deref(), Some("./target/release/server"));
    let named = run("default-members = [\"xtask\"]\n");
    assert_eq!(named.as_deref(), Some("./target/release/xtask"));
}

/// What real projects do that the examples of the frameworks do not.
#[test]
fn projects_are_started_as_they_are_made() {
    let hints = |files: &[(&str, &str)]| {
        let (_tmp, dir) = project("app", files);
        analyze(&dir, None).unwrap().chosen.unwrap().finding.hints
    };
    let run = |files: &[(&str, &str)]| hints(files).run;

    // Nuxt 2 has its own server, and its own folders.
    let nuxt = |version: &str, build: &str| {
        let package =
            format!(r#"{{"scripts":{{"build":"{build}"}},"dependencies":{{"nuxt":"{version}"}}}}"#);
        hints(&[("package.json", &package)])
    };
    let second = nuxt("^2.15.8", "nuxt build");
    assert_eq!(second.run.unwrap(), "HOST=0.0.0.0 npx nuxt start");
    let files = nuxt("~2.12", "nuxt generate");
    assert_eq!(
        (files.output.unwrap(), files.run),
        ("dist".to_owned(), None)
    );
    for version in ["^3.12.0", "4", "latest"] {
        let started = nuxt(version, "nuxt build").run.unwrap();
        assert_eq!(started, "node .output/server/index.mjs");
    }

    // The folder that PHP projects serve.
    for folder in ["web", "webroot", "htdocs"] {
        let index = format!("{folder}/index.php");
        let started = run(&[("composer.json", "{}"), (&index, "")]).unwrap();
        assert_eq!(started, format!("php -S 0.0.0.0:$PORT -t {folder}"));
    }
    let drupal = r#"{"extra":{"drupal-scaffold":{"locations":{"web-root":"web/"}}}}"#;
    let started = run(&[("composer.json", drupal)]).unwrap();
    assert!(started.contains("-t web"), "{started}");
    let elsewhere = drupal.replace("web/", "../x");
    let started = run(&[("composer.json", &elsewhere)]).unwrap();
    assert!(started.contains("-t . "), "{started}");

    // Laravel Mix is built as Vite is.
    let mix =
        r#"{"scripts":{"production":"mix --production"},"devDependencies":{"laravel-mix":"6"}}"#;
    let laravel = hints(&[
        ("composer.json", r#"{"require":{"laravel/framework":"^8"}}"#),
        ("artisan", ""),
        ("public/index.php", ""),
        ("package.json", mix),
    ]);
    let build = laravel.build.unwrap();
    assert!(
        build.contains("npm install && npm run production"),
        "{build}"
    );

    // The dependencies, and the application, where Python projects have them.
    let django = hints(&[
        (
            "manage.py",
            "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'shop.settings')",
        ),
        ("shop/settings.py", ""),
        ("requirements/base.txt", "django\n"),
        ("requirements/production.txt", "-r base.txt\ngunicorn\n"),
    ]);
    let build = django.build.unwrap();
    assert!(
        build.starts_with("pip install --user -r requirements/production.txt"),
        "{build}"
    );
    let flask = |wsgi: &str| run(&[("requirements.txt", "flask\n"), ("wsgi.py", wsgi)]);
    let served = |name: &str| Some(format!("gunicorn wsgi:{name} --bind 0.0.0.0:$PORT"));
    assert_eq!(flask("from shop import app\n"), served("app"));
    assert_eq!(
        flask("from shop import create, web as app\n"),
        served("app")
    );
    assert_eq!(flask("application = create()\n"), served("application"));
    assert_eq!(flask("from shop import apples\n"), None);
    let run_py = [
        ("requirements.txt", "flask\n"),
        ("run.py", "from shop import app\n"),
    ];
    assert_eq!(
        run(&run_py).unwrap(),
        "gunicorn run:app --bind 0.0.0.0:$PORT"
    );

    // Vite is there for the tests of a program too.
    let tested = r#"{"scripts":{"start":"node x.js"},"devDependencies":{"vite":"7","vitest":"3"}}"#;
    let started = run(&[("package.json", tested), ("vitest.config.ts", "")]);
    assert_eq!(started.unwrap(), "npm run start");
}

/// The tests and the libraries of a .NET solution are not what starts.
#[test]
fn the_program_of_a_dotnet_solution_is_told_from_its_tests() {
    let exe = "<Project Sdk=\"Microsoft.NET.Sdk\"><OutputType>WinExe</OutputType></Project>";
    let library = "<Project Sdk=\"Microsoft.NET.Sdk\"></Project>";
    let tests = "<PackageReference Include=\"Microsoft.NET.Test.Sdk\" />";
    let found = |files: &[(&str, &str)]| {
        let (_tmp, dir) = project("app", files);
        let chosen = analyze(&dir, None).unwrap().chosen.unwrap();
        (
            chosen.finding.hints.run,
            chosen.finding.detection.reasons.join("; "),
        )
    };
    let app = ("Portal/Portal.csproj", exe);
    let two = [
        app,
        ("Checks/Checks.csproj", tests),
        ("Lib/Lib.csproj", library),
    ];
    assert_eq!(found(&two).0.unwrap(), "dotnet out/Portal.dll");
    let (run, why) = found(&[app, ("Other/Other.csproj", exe)]);
    assert!(run.is_none() && why.contains("several projects"), "{why}");
    let (run, why) = found(&[("App.sln", "")]);
    assert!(
        run.is_none() && why.contains("no project to start"),
        "{why}"
    );
}

/// The module that makes the application, among those of a Java project.
#[test]
fn the_application_of_a_java_project_is_found_among_its_modules() {
    let found = |files: &[(&str, &str)]| {
        let (_tmp, dir) = project("app", files);
        let chosen = analyze(&dir, None).unwrap().chosen.unwrap().finding;
        let why = chosen.detection.reasons.join("; ");
        let hints = chosen.hints;
        (
            hints.build.unwrap(),
            hints.run,
            hints.output.unwrap_or_default(),
            why,
        )
    };
    let pom = "<packaging>pom</packaging><java.version>21</java.version>
        <groupId>org.springframework.boot</groupId>
        <module>core</module><module>./services</module><module>../out</module>";
    let services = "<module>api</module>";
    let plugin = "<artifactId>spring-boot-maven-plugin</artifactId>";
    let maven = [
        ("pom.xml", pom),
        ("core/pom.xml", ""),
        ("services/pom.xml", services),
        ("services/api/pom.xml", plugin),
    ];
    let (build, run, output, why) = found(&maven);
    assert_eq!(build, "mvn -B -DskipTests -pl services/api -am package");
    let started = "java -jar services/api/target/*.jar --server.port=$PORT";
    assert_eq!(
        (run.unwrap().as_str(), output.as_str()),
        (started, "services/api/target/*.jar")
    );
    assert!(why.contains("Java 21"), "{why}");
    let (_, run, _, why) = found(&[&maven[..], &[("core/pom.xml", plugin)]].concat());
    assert!(
        run.is_none() && why.contains("(core, services/api)"),
        "{why}"
    );
    let (_, run, output, why) = found(&maven[..3]);
    assert!(
        run.is_none() && output.is_empty() && why.contains("none known"),
        "{why}"
    );

    let settings = "rootProject.name = \"shop\"\ninclude(\n    \":lib\",\n    \":web:api\",\n)\n";
    let root = "plugins {\n    id(\"org.springframework.boot\") version \"4.0.0\" apply false\n}\n";
    let api = "plugins {\n    id(\"org.springframework.boot\")\n}\n";
    let gradle = [
        ("settings.gradle.kts", settings),
        ("build.gradle.kts", root),
        ("lib/build.gradle.kts", ""),
        ("web/api/build.gradle.kts", api),
    ];
    let (build, run, ..) = found(&gradle);
    assert_eq!(build, "gradle --no-daemon :web:api:bootJar");
    assert_eq!(
        run.unwrap(),
        "java -jar web/api/build/libs/*.jar --server.port=$PORT"
    );
    let quarkus = (
        "web/api/build.gradle",
        "plugins {\n    id 'io.quarkus'\n}\n",
    );
    let (build, run, output, _) = found(&[gradle[0], quarkus]);
    assert_eq!(build, "gradle --no-daemon :web:api:build -x test");
    assert_eq!(output, "web/api/build/quarkus-app");
    assert!(
        run.unwrap()
            .ends_with(" -jar web/api/build/quarkus-app/quarkus-run.jar")
    );
}

/// A member of a workspace is built from its root, after those it uses, and
/// the others are not taken for the application.
#[test]
fn a_member_of_a_workspace_is_built_from_its_root() {
    let root = r#"{"private":true,"workspaces":["apps/*","libs/**"]}"#;
    let api = r#"{"name":"@shop/api","scripts":{"build":"tsc","start":"node dist/main.js"},
        "dependencies":{"express":"5","@shop/words":"*","@shop/types":"*"}}"#;
    let words = r#"{"name":"@shop/words","main":"index.js","scripts":{"build":"tsc"},"dependencies":{"@shop/base":"*"}}"#;
    let base = r#"{"name":"@shop/base","scripts":{"build":"tsc"}}"#;
    let docs = r#"{"name":"book","scripts":{"build":"astro build"},"dependencies":{"astro":"6"}}"#;
    let files = [
        ("package.json", root),
        ("package-lock.json", "{}"),
        ("apps/api/package.json", api),
        ("apps/shop-docs/package.json", docs),
        ("libs/deep/words/package.json", words),
        ("libs/deep/words/index.js", ""),
        ("libs/base/package.json", base),
        ("libs/types/package.json", r#"{"name":"@shop/types"}"#),
    ];
    let found = |more: &[(&str, &str)], root: Option<&str>| {
        let (_tmp, dir) = project("app", &[&files[..], more].concat());
        analyze(&dir, root).unwrap()
    };
    let check = |analysis: &crate::analysis::Analysis| {
        let chosen = analysis.chosen.as_ref().unwrap();
        assert_eq!(chosen.root, "apps/api");
        let hints = chosen.workspace.as_ref().unwrap();
        assert_eq!(
            hints.build.as_deref().unwrap(),
            "npm ci && (cd libs/base && npm run build) && (cd libs/deep/words && npm run build) \
             && (cd apps/api && npm run build)"
        );
        assert_eq!(
            hints.run.as_deref(),
            Some("cd apps/api && exec npm run start")
        );
        assert!(!analysis.ambiguous, "{}", analysis.explain());
    };
    check(&found(&[], None));
    check(&found(&[], Some("apps/api")));

    // A site, with pnpm and Turborepo.
    let site = found(
        &[
            ("apps/shop-docs/astro.config.mjs", ""),
            (
                "package.json",
                r#"{"packageManager":"pnpm@10.1.0","devDependencies":{"turbo":"2"}}"#,
            ),
            ("pnpm-workspace.yaml", "packages:\n  - 'apps/*'\n"),
            ("pnpm-lock.yaml", ""),
            (
                "turbo.json",
                r#"{"tasks":{"build":{"dependsOn":["^build"]}}}"#,
            ),
        ],
        Some("apps/shop-docs"),
    );
    let hints = site.chosen.unwrap().workspace.unwrap();
    assert_eq!(
        hints.build.unwrap(),
        "npx --yes pnpm@10.1.0 install --frozen-lockfile && \
         npx --yes pnpm@10.1.0 exec turbo run build --filter=book --env-mode=loose"
    );
    assert_eq!(hints.output.as_deref(), Some("apps/shop-docs/dist"));
    assert_eq!(hints.run, None);

    // A program of another language, and its pages.
    let program = found(
        &[
            ("go.mod", "module shop\n"),
            ("main.go", "package main\nfunc main() {}\n"),
            (
                "package.json",
                &root.replace(
                    "\"private\"",
                    "\"scripts\":{\"start\":\"npm start -w book\"},\"private\"",
                ),
            ),
        ],
        None,
    );
    assert_eq!(
        program.chosen.as_ref().unwrap().finding.detection.stack,
        Stack::Go
    );
    assert!(!program.ambiguous);

    // Two applications: the one that the root starts.
    let other = r#"{"name":"admin","scripts":{"start":"node x.js"},"dependencies":{"next":"16"}}"#;
    let two = ("apps/admin/package.json", other);
    assert!(found(&[two], None).ambiguous);
    for start in ["npm start -w @shop/api", "node ./apps/api/dist/main.js"] {
        let said = root.replace(
            "\"private\"",
            &format!("\"scripts\":{{\"start\":\"{start}\"}},\"private\""),
        );
        check(&found(&[two, ("package.json", &said)], None));
    }
}
