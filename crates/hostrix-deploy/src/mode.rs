//! Native or container, for each application, and why.
//!
//! The first that speaks decides:
//!
//! 1. the **dashboard** (the `mode` of the application, set by a person);
//! 2. **`hostrix.toml`** (`app.mode`);
//! 3. the **project**: a Dockerfile asks for a container;
//! 4. the **server**: native when every runtime is there or can be
//!    installed, a container from the official image of the runtime
//!    otherwise ([`hostrix_dependency::choose`]); a container too when the
//!    server lacks a program or a library of the system that it needs.
//!
//! A choice the server cannot honor is refused with what is missing; the
//! reasons go into the release, so the dashboard can always say why an
//! application runs the way it does.

use hostrix_contracts::model::{ExecutionMode, Stack};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_dependency::{Capabilities, Decision, Runtime, RuntimeRequest, choose, image_of};
use hostrix_manifest::{Origin, Plan};
use serde::{Deserialize, Serialize};

/// Who decided the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decider {
    /// A person, in the dashboard.
    Dashboard,
    /// `hostrix.toml`.
    Manifest,
    /// The project brings a Dockerfile.
    Project,
    /// What the server can do.
    Server,
}

/// The mode of a deployment, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    /// Native process or container.
    pub mode: ExecutionMode,
    /// Who decided.
    pub decided_by: Decider,
    /// The official image to build from, when HOSTRIX writes the Dockerfile.
    pub base_image: Option<String>,
    /// The runtimes HOSTRIX installs first (native).
    pub to_install: Vec<RuntimeRequest>,
    /// Why, in plain words.
    pub reasons: Vec<String>,
}

/// Whether what `plan` starts needs `runtime` once it is built. A program
/// compiled from Rust or Go does not: the other servers it runs on are spared
/// hundreds of megabytes.
pub(crate) fn runs_with(plan: &Plan, runtime: Runtime) -> bool {
    let (made, tool) = match runtime {
        Runtime::Rust => ("target/", "cargo"),
        Runtime::Go => ("bin/", "go"),
        _ => return true,
    };
    if plan.function.is_some() {
        return false;
    }
    let words: Vec<&str> = plan.run.iter().flat_map(|r| r.split_whitespace()).collect();
    words.contains(&tool)
        || !words
            .iter()
            .any(|word| word.trim_start_matches("./").starts_with(made))
}

/// Chooses the mode of a deployment; `lacking`: the packages of the system it
/// needs and the server does not have.
pub fn select(
    dashboard: Option<ExecutionMode>,
    plan: &Plan,
    dockerfile: bool,
    requests: &[RuntimeRequest],
    capabilities: &Capabilities,
    lacking: &[String],
    installable: impl Fn(&RuntimeRequest) -> Result<(), Option<String>>,
) -> HostrixResult<Selection> {
    if plan.function.is_some() {
        if dashboard == Some(ExecutionMode::Container) {
            return Err(HostrixError::invalid(
                "a function needs no container, HOSTRIX hosts it itself: choose native, or let \
                 HOSTRIX choose",
            ));
        }
        // What compiles it has to be on the server.
        let decision = choose(
            requests,
            capabilities,
            Some(ExecutionMode::Native),
            false,
            installable,
        )
        .map_err(|error| error.context("a function is compiled on the server"))?;
        return Ok(Selection {
            mode: ExecutionMode::Native,
            decided_by: Decider::Project,
            base_image: None,
            to_install: decision.to_install,
            reasons: vec!["a function: HOSTRIX hosts it itself".to_owned()],
        });
    }
    let manifest = (plan.origins.get("mode") == Some(&Origin::Manifest)).then_some(plan.mode);
    let (asked, decided_by, why) = match (dashboard, manifest) {
        (Some(mode), _) => (
            Some(mode),
            Decider::Dashboard,
            Some("chosen in the dashboard"),
        ),
        (None, Some(mode)) => (Some(mode), Decider::Manifest, Some("asked by hostrix.toml")),
        (None, None) if dockerfile || plan.stack == Stack::Docker => (None, Decider::Project, None),
        (None, None) => (None, Decider::Server, None),
    };
    // A Dockerfile only matters when nothing above chose native.
    let dockerfile = dockerfile && asked != Some(ExecutionMode::Native);
    let mut decision = choose(requests, capabilities, asked, dockerfile, installable)?;
    if decision.mode == ExecutionMode::Native && !lacking.is_empty() {
        let open = asked.is_none() && !plan.placement.nodes && capabilities.engine.is_some();
        with_packages(&mut decision, plan, lacking, requests, open)?;
    }
    let mut reasons = Vec::new();
    if let Some(why) = why {
        reasons.push(format!(
            "{} {why}",
            match decision.mode {
                ExecutionMode::Native => "native",
                ExecutionMode::Container => "container",
            }
        ));
    }
    reasons.extend(decision.reasons);
    Ok(Selection {
        mode: decision.mode,
        decided_by,
        base_image: decision.image,
        to_install: decision.to_install,
        reasons,
    })
}

/// What becomes of `decision`, a native process, when the server is `lacking`
/// packages it needs: a container has them, when it is `open` to one.
fn with_packages(
    decision: &mut Decision,
    plan: &Plan,
    lacking: &[String],
    requests: &[RuntimeRequest],
    open: bool,
) -> HostrixResult<()> {
    let needs = || plan.packages.iter().filter(|p| lacking.contains(&p.name));
    let named: Vec<String> = needs()
        .map(|p| format!("{} ({})", p.name, p.reason))
        .collect();
    let named = named.join(", ");
    if let Some(image) = requests.first().and_then(image_of).filter(|_| open) {
        decision.mode = ExecutionMode::Container;
        decision.image = Some(image);
        decision.to_install.clear();
        decision.reasons.push(format!(
            "the server does not have {named}: a container, that has them"
        ));
        return Ok(());
    }
    let command = format!("`apt-get install {}`", lacking.join(" "));
    if needs().any(|p| p.asked) {
        return Err(HostrixError::Unavailable(format!(
            "the application needs {named}, that the server does not have: {command} on it, or \
             let it run in a container"
        )));
    }
    decision.reasons.push(format!(
        "the server does not have {named}: {command} on it if something is missing"
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_function_runs_without_a_container() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.wasm"), b"\0asm\x0d\0\x01\0").unwrap();
        // Of no use to a function.
        std::fs::write(dir.path().join("Dockerfile"), "FROM scratch\n").unwrap();
        std::fs::write(
            dir.path().join("hostrix.toml"),
            "[function]\nfile = \"app.wasm\"\n",
        )
        .unwrap();
        let plan = hostrix_manifest::plan_for(dir.path()).unwrap();
        let select = |mode, requests: &[RuntimeRequest]| {
            select(
                mode,
                &plan,
                true,
                requests,
                &Capabilities::default(),
                &[],
                |_| Err(None),
            )
        };
        let chosen = select(None, &[]).unwrap();
        assert_eq!(chosen.mode, ExecutionMode::Native);
        assert_eq!(chosen.decided_by, Decider::Project);
        assert!(select(Some(ExecutionMode::Container), &[]).is_err());
        // What compiles it has to be there.
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        let rust = hostrix_dependency::requests(dir.path(), Stack::Rust).unwrap();
        let error = select(None, &rust).unwrap_err().to_string();
        assert!(error.contains("compiled on the server"), "{error}");
        assert!(!runs_with(&plan, Runtime::Rust), "HOSTRIX runs it");
    }

    #[test]
    fn a_compiled_program_needs_no_compiler_to_run() {
        let dir = tempfile::tempdir().unwrap();
        let with = |command: &str| {
            let text = format!("[app]\nstack = \"rust\"\n[run]\ncommand = \"{command}\"\n");
            std::fs::write(dir.path().join("hostrix.toml"), text).unwrap();
            hostrix_manifest::plan_for(dir.path()).unwrap()
        };
        let shop = with("./target/release/shop --port $PORT");
        assert!(!runs_with(&shop, Runtime::Rust));
        assert!(!runs_with(&with("./bin/shop"), Runtime::Go));
        for command in ["cargo run --release", "./start.sh", "cargo x target/"] {
            assert!(runs_with(&with(command), Runtime::Rust), "{command}");
        }
        assert!(runs_with(&with("go run ."), Runtime::Go));
        // The others are read by their runtime.
        assert!(runs_with(&with("bin/www"), Runtime::Node));
    }
}
