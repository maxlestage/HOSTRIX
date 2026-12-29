//! Java (and Kotlin) projects on the JVM: `pom.xml` (Maven) or
//! `build.gradle(.kts)` (Gradle).
//!
//! The wrapper of the project (`mvnw`, `gradlew`) is used when it is
//! there. Spring Boot, Quarkus and Micronaut are recognized from the build
//! file, built to one runnable jar and told the port to listen on. The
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

/// The version in `JavaLanguageVersion.of(21)` or `sourceCompatibility = '21'`.
fn gradle_java(gradle: &str) -> Option<String> {
    if let Some(i) = gradle.find("JavaLanguageVersion.of(") {
        let rest = &gradle[i + "JavaLanguageVersion.of(".len()..];
        let version: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if !version.is_empty() {
            return Some(version);
        }
    }
    gradle.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("sourceCompatibility")?;
        let version: String = rest
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let version = version.trim_start_matches("1.").to_owned();
        (!version.is_empty()).then_some(version)
    })
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let pom = read_text(dir, "pom.xml")?;
    let gradle = match read_text(dir, "build.gradle.kts")? {
        Some(text) => Some(text),
        None => read_text(dir, "build.gradle")?,
    };
    let (build_file, maven) = match (&pom, &gradle) {
        (Some(pom), _) => (pom.clone(), true),
        (None, Some(gradle)) => (gradle.clone(), false),
        (None, None) => return Ok(None),
    };
    let mut reasons = vec![if maven { "pom.xml" } else { "build.gradle" }.to_owned()];
    let framework = [
        ("org.springframework.boot", "spring-boot"),
        ("io.quarkus", "quarkus"),
        ("io.micronaut", "micronaut"),
        ("io.ktor", "ktor"),
        ("io.javalin", "javalin"),
    ]
    .into_iter()
    .find(|(marker, _)| build_file.contains(marker))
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
            "no wrapper: {tool} must be on the server (add mvnw or gradlew, it comes with the project)"
        ));
    }
    let mut hints = Hints::default();
    let (build, jar) = match (maven, framework) {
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
    hints.build = Some(build);
    // The jar of Quarkus is nothing without the folder it is in.
    let output = jar.strip_suffix("/quarkus-run.jar").unwrap_or(jar);
    hints.output = Some(output.to_owned());
    let port = match framework {
        Some("spring-boot") => " --server.port=$PORT",
        Some("micronaut") => " -Dmicronaut.server.port=$PORT",
        _ => "",
    };
    hints.run = Some(if let Some(web) = procfile_web(dir)? {
        reasons.push("the web process of the Procfile".to_owned());
        web
    } else if framework == Some("quarkus") {
        format!("java -Dquarkus.http.port=$PORT -jar {jar}")
    } else if framework == Some("micronaut") {
        format!("java{port} -jar {jar}")
    } else {
        format!("java -jar {jar}{port}")
    });

    let from_file = read_text(dir, ".java-version")?
        .map(|t| t.trim().to_owned())
        .filter(|v| !v.is_empty());
    let from_properties = read_text(dir, "system.properties")?.and_then(|text| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix("java.runtime.version="))
            .map(|v| v.trim().to_owned())
    });
    let from_build = if maven {
        xml_value(&build_file, "java.version")
            .or_else(|| xml_value(&build_file, "maven.compiler.release"))
            .map(str::to_owned)
    } else {
        gradle_java(&build_file)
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
