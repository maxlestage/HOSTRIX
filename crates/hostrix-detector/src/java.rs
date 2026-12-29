//! Java (and Kotlin) projects on the JVM: `pom.xml` (Maven) or
//! `build.gradle(.kts)` (Gradle).
//!
//! The wrapper of the project (`mvnw`, `gradlew`) is used when it is
//! there. Spring Boot, Quarkus and Micronaut are recognized from the build
//! file, built to one runnable jar and told the port to listen on. In a
//! project of several modules, the one that makes the application is found. The
//! Java version comes from `.java-version`, `system.properties`, the
//! `java.version` or `maven.compiler.release` property, or the toolchain of
//! Gradle.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, procfile_web, read_text};

/// The text between `<tag>` and `</tag>`.
fn xml_value<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let end = xml[start..].find(&format!("</{tag}>"))? + start;
    Some(xml[start..end].trim())
}

/// The version in `JavaLanguageVersion.of(21)`, `jvmToolchain(21)`, or
/// `sourceCompatibility = '21'`, also written `JavaVersion.VERSION_1_8`.
fn gradle_java(gradle: &str) -> Option<String> {
    let given = ["JavaLanguageVersion.of(", "jvmToolchain("]
        .iter()
        .find_map(|call| {
            let (_, rest) = gradle.split_once(call)?;
            let version: String = rest.chars().take_while(char::is_ascii_digit).collect();
            (!version.is_empty()).then_some(version)
        });
    given.or_else(|| {
        gradle.lines().find_map(|line| {
            let rest = line.trim().strip_prefix("sourceCompatibility")?;
            let version: String = rest
                .replace('_', ".")
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            let version = version
                .trim_matches('.')
                .trim_start_matches("1.")
                .to_owned();
            (!version.is_empty()).then_some(version)
        })
    })
}

/// A module as a path below the project, when it is one: `./service/api`.
fn module_path(said: &str) -> Option<String> {
    let path = said.trim().trim_start_matches("./").trim_end_matches('/');
    let plain = |part: &str| {
        !part.is_empty()
            && !part.starts_with(['.', '-'])
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    path.split('/').all(plain).then(|| path.to_owned())
}

/// The modules of a Maven project, those of its modules included.
fn maven_modules(dir: &Path, pom: &str) -> HostrixResult<Vec<(String, String)>> {
    let mut found: Vec<(String, String)> = Vec::new();
    let mut left = vec![(String::new(), pom.to_owned())];
    while let Some((parent, pom)) = left.pop() {
        for said in pom.split("<module>").skip(1) {
            let Some(name) = said.split('<').next().and_then(module_path) else {
                continue;
            };
            let path = if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            };
            if found.len() == 100 || found.iter().any(|(known, _)| *known == path) {
                continue;
            }
            if let Some(text) = read_text(dir, &format!("{path}/pom.xml"))? {
                left.push((path.clone(), text.clone()));
                found.push((path, text));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The modules that `settings.gradle` includes: `include(":app", "lib:core")`.
fn gradle_modules(dir: &Path) -> HostrixResult<Vec<(String, String)>> {
    let settings = match read_text(dir, "settings.gradle.kts")? {
        Some(text) => Some(text),
        None => read_text(dir, "settings.gradle")?,
    };
    let mut found = Vec::new();
    let mut listing = false;
    for line in settings.unwrap_or_default().lines() {
        let line = line.trim();
        // The list goes on as long as its lines end with a comma.
        if !listing && !line.starts_with("include(") && !line.starts_with("include ") {
            continue;
        }
        listing = line.ends_with([',', '(']);
        for name in line.split(['"', '\'']).skip(1).step_by(2) {
            let Some(path) = module_path(&name.trim_start_matches(':').replace(':', "/")) else {
                continue;
            };
            if found.len() < 100
                && let Some(text) = gradle_file(dir, &format!("{path}/"))?
            {
                found.push((path, text));
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// `build.gradle.kts`, or `build.gradle`, in the folder `at`.
fn gradle_file(dir: &Path, at: &str) -> HostrixResult<Option<String>> {
    match read_text(dir, &format!("{at}build.gradle.kts"))? {
        Some(text) => Ok(Some(text)),
        None => read_text(dir, &format!("{at}build.gradle")),
    }
}

/// Whether `build` makes an application, and not a library that uses the same
/// framework.
fn makes_application(build: &str, maven: bool) -> bool {
    if maven {
        return [
            "spring-boot-maven-plugin",
            "quarkus-maven-plugin",
            "micronaut-maven-plugin",
        ]
        .iter()
        .any(|plugin| build.contains(plugin));
    }
    build
        .lines()
        // Named in the project, for its modules to use.
        .filter(|line| !line.contains("apply false") && !line.contains("apply(false)"))
        .any(|line| {
            let line = line.trim();
            let plugin = line.starts_with("id") || line.contains("alias(");
            plugin
                && [
                    "org.springframework.boot",
                    "spring.boot",
                    "springboot",
                    "springBoot",
                    "io.quarkus",
                    "quarkus",
                    "io.micronaut.application",
                    "micronaut.application",
                    "io.ktor.plugin",
                    "ktor",
                ]
                .iter()
                .any(|name| line.contains(name))
        })
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let pom = read_text(dir, "pom.xml")?;
    let mut gradle = gradle_file(dir, "")?;
    // A project of modules alone needs no build file of its own.
    if pom.is_none() && gradle.is_none() && !gradle_modules(dir)?.is_empty() {
        gradle = Some(String::new());
    }
    let (build_file, maven) = match (&pom, &gradle) {
        (Some(pom), _) => (pom.clone(), true),
        (None, Some(gradle)) => (gradle.clone(), false),
        (None, None) => return Ok(None),
    };
    let mut reasons = vec![if maven { "pom.xml" } else { "build.gradle" }.to_owned()];
    let modules = match &pom {
        Some(pom) => maven_modules(dir, pom)?,
        None if makes_application(&build_file, false) => Vec::new(),
        None => gradle_modules(dir)?,
    };
    let applications: Vec<&(String, String)> = modules
        .iter()
        .filter(|(_, build)| makes_application(build, maven))
        .collect();
    let module = match applications.as_slice() {
        [(path, _)] => Some(path.as_str()),
        _ => None,
    };
    // What the application uses is said in its module, or for all of them.
    let whole = match applications.as_slice() {
        [(_, build)] => format!("{build}\n{build_file}"),
        _ => build_file.clone(),
    };
    let framework = [
        ("org.springframework.boot", "spring-boot"),
        ("io.quarkus", "quarkus"),
        ("io.micronaut", "micronaut"),
        ("io.ktor", "ktor"),
        ("io.javalin", "javalin"),
    ]
    .into_iter()
    .find(|(marker, name)| {
        whole.contains(marker) || (!maven && module.is_some() && whole.contains(name))
    })
    .map(|(marker, name)| {
        reasons.push(format!("uses {marker}"));
        name
    });

    let tool = if maven {
        if dir.join("mvnw").is_file() {
            "./mvnw"
        } else {
            "mvn"
        }
    } else if dir.join("gradlew").is_file() {
        "./gradlew"
    } else {
        "gradle"
    };
    if tool.starts_with("./") {
        reasons.push(format!("the wrapper {tool}"));
    } else {
        reasons.push(format!(
            "no wrapper: the {tool} of the server, or one that HOSTRIX installs"
        ));
    }
    let mut hints = Hints::default();
    let (mut build, jar) = match (maven, framework) {
        (true, Some("quarkus")) => (
            format!("{tool} -B -DskipTests package"),
            "target/quarkus-app/quarkus-run.jar",
        ),
        (true, _) => (format!("{tool} -B -DskipTests package"), "target/*.jar"),
        (false, Some("spring-boot")) => (format!("{tool} --no-daemon bootJar"), "build/libs/*.jar"),
        (false, Some("quarkus")) => (
            format!("{tool} --no-daemon build -x test"),
            "build/quarkus-app/quarkus-run.jar",
        ),
        (false, Some("ktor")) => (
            format!("{tool} --no-daemon buildFatJar"),
            "build/libs/*-all.jar",
        ),
        (false, _) => (
            format!("{tool} --no-daemon build -x test"),
            "build/libs/*.jar",
        ),
    };
    let mut jar = jar.to_owned();
    if let Some(module) = module {
        reasons.push(format!("the application is the module {module}"));
        jar = format!("{module}/{jar}");
        build = if maven {
            // With the modules it uses.
            format!("{tool} -B -DskipTests -pl {module} -am package")
        } else {
            let task = build
                .rsplit(' ')
                .find(|word| !matches!(*word, "-x" | "test"));
            let task = task.unwrap_or("build");
            let tests = if task == "build" { " -x test" } else { "" };
            let project = module.replace('/', ":");
            format!("{tool} --no-daemon :{project}:{task}{tests}")
        };
    }
    hints.build = Some(build);
    // The jar of Quarkus is nothing without the folder it is in.
    let output = jar.strip_suffix("/quarkus-run.jar").unwrap_or(&jar);
    hints.output = Some(output.to_owned());
    let port = match framework {
        Some("spring-boot") => " --server.port=$PORT",
        Some("micronaut") => " -Dmicronaut.server.port=$PORT",
        _ => "",
    };
    hints.run = Some(if let Some(web) = procfile_web(dir)? {
        reasons.push("the web process of the Procfile".to_owned());
        web
    } else if module.is_none() && (applications.len() > 1 || build_file.contains("<module>")) {
        let names: Vec<&str> = applications.iter().map(|(path, _)| path.as_str()).collect();
        reasons.push(if names.is_empty() {
            "several modules, none known to be the application: set run.command in hostrix.toml"
                .to_owned()
        } else {
            format!(
                "several applications ({}): set build.command and run.command in hostrix.toml",
                names.join(", ")
            )
        });
        String::new()
    } else if framework == Some("quarkus") {
        format!("java -Dquarkus.http.port=$PORT -jar {jar}")
    } else if framework == Some("micronaut") {
        format!("java{port} -jar {jar}")
    } else {
        format!("java -jar {jar}{port}")
    })
    .filter(|run| !run.is_empty());
    if hints.run.is_none() {
        // Nothing is made at a place that is known.
        hints.output = None;
    }

    let from_file = read_text(dir, ".java-version")?
        .map(|t| t.trim().to_owned())
        .filter(|v| !v.is_empty());
    let from_properties = read_text(dir, "system.properties")?.and_then(|text| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix("java.runtime.version="))
            .map(|v| v.trim().to_owned())
    });
    let from_build = if maven {
        xml_value(&whole, "java.version")
            .or_else(|| xml_value(&whole, "maven.compiler.release"))
            .map(str::to_owned)
    } else {
        gradle_java(&whole)
    };
    hints.runtime_version = from_file
        .or(from_properties)
        .or(from_build)
        .inspect(|version| reasons.push(format!("Java {version}")));

    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Java,
            framework: framework.map(str::to_owned),
            confidence: if framework.is_some() { 90 } else { 70 },
            reasons,
        },
        hints,
    }))
}

#[cfg(test)]
mod tests {
    use super::gradle_java;

    #[test]
    fn the_version_is_written_in_many_ways() {
        for (gradle, version) in [
            ("languageVersion = JavaLanguageVersion.of(21)", "21"),
            ("kotlin {\n    jvmToolchain(17)\n}", "17"),
            ("sourceCompatibility = '11'", "11"),
            ("  sourceCompatibility = 1.8", "8"),
            ("sourceCompatibility = JavaVersion.VERSION_1_8", "8"),
            ("sourceCompatibility = JavaVersion.VERSION_17", "17"),
        ] {
            assert_eq!(gradle_java(gradle).as_deref(), Some(version), "{gradle}");
        }
        assert_eq!(gradle_java("plugins { id 'java' }"), None);
    }
}
