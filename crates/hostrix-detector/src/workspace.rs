//! The workspaces of npm, pnpm, Yarn and Bun: several packages in one
//! repository, that use one another and are installed together.
//!
//! An application that is one of them is not built from its own folder: its
//! packages are where the whole is installed, and those it uses are made
//! before it. [`Workspace::hints`] says how, from the root of the repository:
//! with Turborepo when it is there, else one package after the other.

use std::collections::BTreeSet;
use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::{Hints, node, read_text};

/// How deep members are looked for, and how many folders are.
const MAX_DEPTH: usize = 4;
const MAX_FOLDERS: usize = 3_000;

/// Members that show or test the others: not what the public visits first.
const ASIDE: &[&str] = &[
    "docs",
    "doc",
    "documentation",
    "storybook",
    "example",
    "examples",
    "demo",
    "playground",
    "sandbox",
    "e2e",
];

/// A package of the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    /// Its folder, from the root.
    path: String,
    /// Its name, as the others call it.
    name: String,
    /// The names of what it depends on.
    depends: BTreeSet<String>,
    /// Whether it has something to build.
    builds: bool,
}

/// A repository whose packages are installed together.
#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    /// The `package.json` of its root.
    package: Value,
    members: Vec<Member>,
    /// Whether Turborepo builds it.
    turbo: bool,
}

/// Reads the workspace whose root is `dir`, when it is one.
pub fn read(dir: &Path) -> HostrixResult<Option<Workspace>> {
    let Some(package) = json(dir, "package.json")? else {
        return Ok(None);
    };
    let texts = |list: Option<&Value>| -> Vec<String> {
        (list.and_then(Value::as_array).into_iter().flatten())
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    let mut patterns = match package.get("workspaces") {
        Some(said) if said.is_object() => texts(said.get("packages")),
        said => texts(said),
    };
    if let Some(text) = read_text(dir, "pnpm-workspace.yaml")?
        && let Ok(said) = serde_saphyr::from_str::<Value>(&text)
    {
        patterns.extend(texts(said.get("packages")));
    }
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut members = Vec::new();
    let mut left = vec![(String::new(), 0)];
    let mut seen = 0;
    while let Some((folder, depth)) = left.pop() {
        for name in folders(&dir.join(&folder)) {
            seen += 1;
            if seen > MAX_FOLDERS {
                break;
            }
            let path = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if chosen(&patterns, &path)
                && let Some(package) = json(dir, &format!("{path}/package.json"))?
            {
                members.push(member(path.clone(), &package));
            }
            if depth + 1 < MAX_DEPTH {
                left.push((path, depth + 1));
            }
        }
    }
    members.sort_by(|a, b| a.path.cmp(&b.path));
    let turbo = node::has_dependency(&package, "turbo")
        && json(dir, "turbo.json")?.is_some_and(|turbo| {
            ["tasks", "pipeline"]
                .iter()
                .any(|key| turbo.get(key).and_then(|t| t.get("build")).is_some())
        });
    Ok(Some(Workspace {
        package,
        members,
        turbo,
    }))
}

pub(crate) fn json(dir: &Path, file: &str) -> HostrixResult<Option<Value>> {
    Ok(read_text(dir, file)?
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object))
}

/// The folders of `dir` that can hold a package, sorted.
pub(crate) fn folders(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.') && name != "node_modules" && plain(name))
        .collect();
    found.sort();
    found
}

/// Whether `text` can be written in a command as it is.
pub(crate) fn plain(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./@".contains(c))
}

fn member(path: String, package: &Value) -> Member {
    let name = package.get("name").and_then(Value::as_str);
    let depends = ["dependencies", "devDependencies"]
        .iter()
        .filter_map(|key| package.get(key)?.as_object())
        .flat_map(|list| list.keys().cloned())
        .collect();
    Member {
        name: name.unwrap_or(&path).to_owned(),
        depends,
        builds: node::script(package, "build").is_some(),
        path,
    }
}

/// Whether `patterns` take the folder `path`: the last that speaks of it
/// says, those that start with `!` leaving it out.
fn chosen(patterns: &[String], path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    patterns.iter().fold(false, |taken, pattern| {
        let (out, pattern) = match pattern.strip_prefix('!') {
            Some(pattern) => (true, pattern),
            None => (false, pattern.as_str()),
        };
        let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
        let pattern: Vec<&str> = pattern.split('/').collect();
        if matches(&pattern, &parts) {
            !out
        } else {
            taken
        }
    })
}

fn matches(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.split_first(), path.split_first()) {
        (None, None) => true,
        (Some((&"**", rest)), _) => {
            matches(rest, path) || (!path.is_empty() && matches(pattern, &path[1..]))
        }
        (Some((first, rest)), Some((name, path))) => {
            let fits = match first.split_once('*') {
                None => first == name,
                Some((start, end)) => {
                    name.len() >= start.len() + end.len()
                        && name.starts_with(start)
                        && name.ends_with(end)
                }
            };
            fits && matches(rest, path)
        }
        _ => false,
    }
}

/// The folder `output` of the member in `path`, from the root: some make it
/// beside theirs (`../build/web`).
pub(crate) fn from_root(path: &str, output: &str) -> String {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.retain(|part| !part.is_empty() && *part != ".");
    for part in output.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.pop().is_some() => {}
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// `command`, that starts an application, in the folder `path`: in the place
/// of the shell when it is one program, so that it is told when to stop.
pub fn start_in(path: &str, command: &str) -> String {
    if command.contains(|c| "&|;<>()`\n".contains(c)) || command.starts_with("exec ") {
        return format!("cd {path} && {command}");
    }
    let set = (command.split_whitespace().next()).is_some_and(|word| word.contains('='));
    let env = if set { "env " } else { "" };
    format!("cd {path} && exec {env}{command}")
}

/// Next.js does not go up to what its workspace has installed when that is the
/// home of who builds, as the folder of the project is on a server. What is
/// downloaded with the dependencies stays there, for the application to find.
pub(crate) const ANOTHER_HOME: &str = r#"{ [ "$HOME" != "$PWD" ] || export HOME="$(mktemp -d)"; }"#;

/// What runs a program that the project has installed, for the package manager
/// `called` so.
pub(crate) fn within_shell(called: &str) -> String {
    match called {
        "npm" => "npx".to_owned(),
        "bun" => "bun x".to_owned(),
        called => format!("{called} exec"),
    }
}

impl Workspace {
    fn member(&self, path: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.path == path)
    }

    /// Its folders.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.members.iter().map(|member| member.path.as_str())
    }

    /// Whether another member uses the one in `path`: a library then.
    pub fn is_used(&self, path: &str) -> bool {
        self.member(path).is_some_and(|used| {
            (self.members.iter())
                .any(|other| other.path != path && other.depends.contains(&used.name))
        })
    }

    /// Whether the one in `path` shows or tests the others.
    pub fn is_aside(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        ASIDE.contains(&name) || name.ends_with("-e2e") || name.ends_with("-docs")
    }

    /// The member that the `start` script of the root starts:
    /// `yarn workspace @shop/api start`, `node apps/api/dist/main.js`.
    pub fn started(&self) -> Option<&str> {
        let start = node::script(&self.package, "start")?;
        let mut named = self.members.iter().filter(|member| {
            start
                .split(|c: char| c.is_whitespace() || "=\"';&|()".contains(c))
                .map(|word| word.trim_start_matches("./"))
                .any(|word| {
                    word == member.name
                        || word
                            .strip_prefix(member.path.as_str())
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
        });
        match (named.next(), named.next()) {
            (Some(one), None) => Some(&one.path),
            _ => None,
        }
    }

    /// The members that the one in `path` uses and that have something to
    /// build, each after those it uses itself.
    fn before(&self, path: &str) -> Vec<&Member> {
        fn visit<'a>(
            all: &'a [Member],
            member: &'a Member,
            seen: &mut BTreeSet<&'a str>,
            found: &mut Vec<&'a Member>,
        ) {
            if !seen.insert(&member.path) {
                return;
            }
            for used in all.iter().filter(|m| member.depends.contains(&m.name)) {
                visit(all, used, seen, found);
            }
            found.push(member);
        }
        let mut found = Vec::new();
        if let Some(member) = self.member(path) {
            visit(&self.members, member, &mut BTreeSet::new(), &mut found);
            found.pop();
        }
        found.retain(|member| member.builds);
        found
    }

    /// How the member in `path` is built and started from the root `dir`:
    /// `None` when it is no member, or no project of Node.js.
    pub fn hints(&self, dir: &Path, path: &str) -> HostrixResult<Option<Hints>> {
        let Some(member) = self.member(path) else {
            return Ok(None);
        };
        let Some(finding) = node::detect_in(&dir.join(path), Some(dir))? else {
            return Ok(None);
        };
        let mut hints = finding.hints;
        let (called, install) = node::installed(dir, &self.package);
        let mut commands = vec![install];
        if finding.detection.framework.as_deref() == Some("next") {
            commands.push(ANOTHER_HOME.to_owned());
        }
        let within = |path: &str, command: &str| format!("(cd {path} && {command})");
        if self.turbo && member.builds && plain(&member.name) {
            // It builds what the member uses first, and what they say must be
            // made before; what is set for the application is seen by all.
            let run = within_shell(&called);
            let told = if hints
                .build
                .as_deref()
                .is_some_and(|b| b.starts_with("GCP_"))
            {
                "GCP_BUILDPACKS=1 "
            } else {
                ""
            };
            commands.push(format!(
                "{told}{run} turbo run build --filter={} --env-mode=loose",
                member.name
            ));
        } else {
            for used in self.before(path) {
                commands.push(within(&used.path, &format!("{called} run build")));
            }
            if let Some(build) = &hints.build {
                commands.push(within(path, build));
            }
        }
        hints.build = Some(commands.join(" && "));
        hints.run = hints.run.map(|run| start_in(path, &run));
        hints.output = hints.output.map(|output| from_root(path, &output));
        Ok(Some(hints))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_beside_the_member_is_said_from_the_root() {
        assert_eq!(from_root("apps/web", "dist/"), "apps/web/dist");
        assert_eq!(from_root("web", "../build/web"), "build/web");
        assert_eq!(from_root("web", "../../x"), "../x");
    }

    #[test]
    fn one_program_takes_the_place_of_its_shell() {
        for (command, expected) in [
            ("npm run start", "cd a/b && exec npm run start"),
            (
                "HOST=0 npx nuxt start",
                "cd a/b && exec env HOST=0 npx nuxt start",
            ),
            ("exec node x.js --a=b", "cd a/b && exec node x.js --a=b"),
            ("node a.js & node b.js", "cd a/b && node a.js & node b.js"),
        ] {
            assert_eq!(start_in("a/b", command), expected);
        }
    }

    #[test]
    fn the_folders_of_a_workspace_are_told_from_the_others() {
        let said = [
            "apps/*",
            "./packages/**",
            "tool-*",
            "!packages/old",
            "!**/dist",
        ];
        let said: Vec<String> = said.iter().map(|p| (*p).to_owned()).collect();
        for (path, member) in [
            ("apps/web", true),
            ("apps/web/deep", false),
            ("packages/ui", true),
            ("packages/ui/icons", true),
            ("packages/ui/dist", false),
            ("packages/old", false),
            ("tool-lint", true),
            ("tools", false),
            ("other", false),
        ] {
            assert_eq!(chosen(&said, path), member, "{path}");
        }
    }
}
