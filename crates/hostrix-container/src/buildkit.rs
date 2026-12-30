//! The Dockerfiles that ask for BuildKit: `RUN --mount`, `COPY --chmod`,
//! here-documents, `# syntax=`, the arguments of the platforms…
//!
//! The API of the engine builds them without any limit: they go through the
//! client of Docker (`docker build`, its `buildx` plugin), which says in
//! which cgroup the commands of the build run. HOSTRIX makes that cgroup,
//! with the limits of `[builds]`, in the one it is delegated.
//!
//! What an application asks for stays its own: the folders of
//! `--mount=type=cache` are apart from those of the others, and the program
//! that reads the Dockerfile is that of the engine, never one that
//! `# syntax=` names.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use hostrix_build_isolation::{Cgroup, DEFAULT_PIDS, Limits};
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use crate::registries::Logins;
use crate::{BuildLimits, BuildSecrets};

/// The arguments only BuildKit gives to a Dockerfile.
const PLATFORMS: [&str; 8] = [
    "TARGETPLATFORM",
    "TARGETOS",
    "TARGETARCH",
    "TARGETVARIANT",
    "BUILDPLATFORM",
    "BUILDOS",
    "BUILDARCH",
    "BUILDVARIANT",
];

/// What says how this server reaches the others.
const NETWORK: [&str; 8] = [
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// What a tar is made of.
const BLOCK: usize = 512;

/// One of the `# name=value` lines a Dockerfile starts with.
fn directive(line: &str) -> Option<(String, &str)> {
    let (name, value) = line.strip_prefix('#')?.split_once('=')?;
    let name = name.trim().to_ascii_lowercase();
    let known = ["syntax", "escape", "check"].contains(&name.as_str());
    known.then(|| (name, value.trim()))
}

/// The instructions of `text`, each on one line, without the comments.
fn instructions(text: &str) -> Vec<String> {
    let escape = text
        .lines()
        .map_while(directive)
        .find(|(name, _)| name == "escape")
        .map_or("\\", |(_, value)| value);
    let mut all = Vec::new();
    let mut current = String::new();
    for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
        match line.trim_end().strip_suffix(escape) {
            Some(start) => {
                current.push_str(start);
                current.push(' ');
            }
            None => {
                current.push_str(line);
                all.push(std::mem::take(&mut current));
            }
        }
    }
    all.push(current);
    all
}

/// What of the Dockerfile `text` only BuildKit understands, if anything.
pub(crate) fn needs(text: &str) -> Option<String> {
    if let Some((_, value)) = text
        .lines()
        .map_while(directive)
        .find(|(name, _)| name == "syntax")
    {
        return Some(format!("# syntax={value}"));
    }
    for instruction in instructions(text) {
        let mut words = instruction.split_whitespace().peekable();
        words.next_if(|word| word.eq_ignore_ascii_case("ONBUILD"));
        let Some(name) = words.next().map(str::to_ascii_uppercase) else {
            continue;
        };
        let known: &[&str] = match name.as_str() {
            "RUN" => &[],
            "COPY" => &["--from", "--chown"],
            "ADD" => &["--chown"],
            _ => &["--platform"],
        };
        if ["RUN", "COPY", "ADD"].contains(&name.as_str()) {
            while let Some(flag) = words.next_if(|word| word.starts_with("--")) {
                let flag = flag.split('=').next().unwrap_or(flag);
                if !known.contains(&flag) {
                    return Some(format!("{name} {flag}"));
                }
            }
            let document = |word: &str| {
                let word = word.trim_start_matches(|c: char| c.is_ascii_digit());
                let Some(end) = word.strip_prefix("<<") else {
                    return false;
                };
                let end = end.trim_start_matches(['-', '"', '\'']);
                end.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            };
            if words.any(document) {
                return Some(format!("{name} <<"));
            }
        }
        // Declared, or used where nothing declares it (`FROM --platform`).
        if let Some(argument) = PLATFORMS.iter().find(|argument| {
            instruction
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|word| word == **argument)
        }) {
            return Some(format!("{name} {argument}"));
        }
    }
    None
}

/// The secrets the commands of the Dockerfile `text` ask for
/// (`RUN --mount=type=secret`), by their identifier, each once.
fn secrets_of(text: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for instruction in instructions(text) {
        let mut words = instruction.split_whitespace().peekable();
        words.next_if(|word| word.eq_ignore_ascii_case("ONBUILD"));
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("RUN")) {
            continue;
        }
        while let Some(flag) = words.next_if(|word| word.starts_with("--")) {
            let Some(mount) = flag.strip_prefix("--mount=") else {
                continue;
            };
            let said = |name: &str| {
                let mut parts = mount.trim_matches(['"', '\'']).split(',');
                parts.find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
            };
            if said("type") != Some("secret") {
                continue;
            }
            let target = ["target", "dst", "destination"].into_iter().find_map(said);
            let id = said("id").or_else(|| target?.rsplit('/').next());
            // What the client would read otherwise than as a name.
            if let Some(id) = id.filter(|id| !id.is_empty() && !id.contains(['"', '=']))
                && !all.iter().any(|one| one == id)
            {
                all.push(id.to_owned());
            }
        }
    }
    all
}

/// The secret a Dockerfile calls `id`: the one of this name, or of this name
/// as those of HOSTRIX are written (`npm-token` is `NPM_TOKEN`).
fn value_of<'a>(id: &str, given: &'a BuildSecrets) -> Option<(&'a String, &'a String)> {
    let written = id.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    let written = written.to_ascii_uppercase();
    let of = |name: &str| given.0.get_key_value(name);
    of(id).or_else(|| of(&written))
}

/// What the build is given and the Dockerfile `text` asks for otherwise: an
/// argument stays in the image, whoever has it reads it.
pub(crate) fn unheard(text: &str, given: &BuildSecrets) -> Vec<String> {
    let asked = secrets_of(text);
    let asked: Vec<&String> = asked
        .iter()
        .filter_map(|id| Some(value_of(id, given)?.0))
        .collect();
    let declared = |name: &str| {
        instructions(text).iter().any(|instruction| {
            let mut words = instruction.split_whitespace();
            words.next().is_some_and(|w| w.eq_ignore_ascii_case("ARG"))
                && words.any(|word| word.split('=').next() == Some(name))
        })
    };
    let names = given.0.keys().filter(|name| !asked.contains(name));
    names
        .filter(|name| declared(name))
        .map(|name| {
            format!(
                "ARG {name} is given nothing: it would stay in the image. Have the command that \
                 needs it ask for it: RUN --mount=type=secret,id={name} (it is the file \
                 /run/secrets/{name})"
            )
        })
        .collect()
}

/// The same Dockerfile, read by the program of the engine whatever its
/// `# syntax=` says; one that asks for another language is refused.
pub(crate) fn read_by_the_engine(text: &str) -> HostrixResult<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().peekable();
    let (mut kept, mut left_out) = (Vec::new(), 0);
    if lines.next_if(|line| line.starts_with("#!")).is_some() {
        left_out += 1;
    }
    while let Some(line) = lines.next_if(|line| directive(line).is_some()) {
        match directive(line) {
            Some((name, value)) if name == "syntax" => {
                let image = value.split_whitespace().next().unwrap_or_default();
                let image = image.strip_prefix("docker.io/").unwrap_or(image);
                let name = image.split([':', '@']).next().unwrap_or(image);
                if !["docker/dockerfile", "docker/dockerfile-upstream"].contains(&name) {
                    return Err(HostrixError::invalid(format!(
                        "the Dockerfile asks to be read by {image} (# syntax=): only that of \
                         Docker (docker/dockerfile) is"
                    )));
                }
                left_out += 1;
            }
            _ => kept.push(line),
        }
    }
    // A comment ends what the engine looks for a syntax in, whatever the way
    // it is written; those left out are replaced, for the numbers of lines.
    let ends = vec!["#"; left_out.max(1)];
    let lines = kept.into_iter().chain(ends).chain(lines);
    Ok(lines.flat_map(|line| [line, "\n"]).collect())
}

/// The file `name` at the root of the tar `context`: its text, and the part
/// of the tar it takes.
fn find(
    context: &[u8],
    name: &str,
) -> HostrixResult<Option<(String, tar::Header, std::ops::Range<usize>)>> {
    let mut archive = tar::Archive::new(context);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()? != Path::new(name) || !entry.header().entry_type().is_file() {
            continue;
        }
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut text)?;
        let place = |at: u64| usize::try_from(at).map_err(|e| HostrixError::other(e.to_string()));
        let start = place(entry.raw_header_position())?;
        let end = place(entry.raw_file_position())? + text.len().next_multiple_of(BLOCK);
        let text = String::from_utf8_lossy(&text).into_owned();
        return Ok(Some((text, entry.header().clone(), start..end)));
    }
    Ok(None)
}

/// The text of the file `name` at the root of the tar `context`.
pub(crate) fn text_of(context: &[u8], name: &str) -> HostrixResult<Option<String>> {
    Ok(find(context, name)?.map(|(text, ..)| text))
}

/// The tar `context`, the text of its file `name` being `text`.
pub(crate) fn with_text(mut context: Vec<u8>, name: &str, text: &str) -> HostrixResult<Vec<u8>> {
    let Some((_, mut header, place)) = find(&context, name)? else {
        return Err(HostrixError::not_found("file of the context", name));
    };
    header.set_size(text.len() as u64);
    header.set_cksum();
    let mut entry = header.as_bytes().to_vec();
    entry.extend_from_slice(text.as_bytes());
    entry.resize(entry.len().next_multiple_of(BLOCK), 0);
    context.splice(place, entry);
    Ok(context)
}

/// The client of Docker.
#[derive(Debug, Clone)]
pub(crate) struct Program {
    /// The program.
    pub docker: PathBuf,
    /// The socket of the engine.
    pub socket: String,
}

/// The cgroup of one build, gone with it.
struct Held(Cgroup);

impl Drop for Held {
    fn drop(&mut self) {
        let cgroup = self.0.clone();
        cgroup.kill();
        // The engine takes a moment to leave it.
        let remove = move || {
            if let Err(error) = cgroup.remove() {
                tracing::warn!(%error, "the cgroup of an image build stays");
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(remove)),
            Err(_) => remove(),
        }
    }
}

/// Makes the cgroup of the build of `tag`; the log says it when the limits
/// do not hold.
fn hold(tag: &str, limits: &BuildLimits, logs: &dyn LogSink) -> Option<Held> {
    let none = |why: &str| {
        logs.line(&format!("the limits of the build do not apply: {why}"));
        None
    };
    let Some(root) = &limits.cgroups else {
        return none("hostrixd has no cgroup of its own (Delegate= in its unit)");
    };
    if !Cgroup::available(root) {
        return none("cgroups v2 are not available");
    }
    let name = tag.replace(['/', ':'], "-");
    let limits = Limits {
        cpu_millis: limits.cpu_millis,
        memory_mib: limits.memory_mib,
        pids: DEFAULT_PIDS,
        timeout: limits.timeout.unwrap_or_default(),
    };
    match Cgroup::create_in(root, "images", &name, &limits) {
        Ok(cgroup) => Some(Held(cgroup)),
        Err(error) => none(&error.to_string()),
    }
}

impl Program {
    /// Builds `context` as `tag` from its file `dockerfile`, of this `text`:
    /// it needs BuildKit for `why`.
    pub async fn build(
        &self,
        context: Vec<u8>,
        (dockerfile, text): (&str, &str),
        why: &str,
        tag: &str,
        (limits, given, logins): (&BuildLimits, &BuildSecrets, &Logins),
        logs: &dyn LogSink,
    ) -> HostrixResult<()> {
        logs.line(&format!("built with BuildKit, for {why}"));
        let context = with_text(context, dockerfile, &read_by_the_engine(text)?)?;
        let held = hold(tag, limits, logs);
        let owner = tag.split(':').next().unwrap_or(tag);
        // Its settings: nobody's, and gone with it.
        let home = tempfile::tempdir()?;
        if !logins.is_empty() {
            // In a folder that is hostrixd's alone, and gone with it.
            std::fs::write(home.path().join("config.json"), logins.config())?;
        }
        let mut command = tokio::process::Command::new(&self.docker);
        command
            .args(["build", "--progress=plain", "--pull", "--file", dockerfile])
            .args(["--tag", tag])
            .arg(format!("--build-arg=BUILDKIT_CACHE_MOUNT_NS={owner}"));
        if limits.offline {
            command.arg("--network=none");
        }
        if limits.fresh {
            command.arg("--no-cache");
        }
        if let Some(Held(cgroup)) = &held {
            // As the engine names it: from the root of the tree.
            let mount = Path::new(hostrix_build_isolation::CGROUP_MOUNT);
            let path = cgroup.path().strip_prefix(mount).unwrap_or(cgroup.path());
            command.arg(format!(
                "--cgroup-parent={}",
                Path::new("/").join(path).display()
            ));
        }
        // Each by a variable of the client, which the engine asks for.
        let mut variables = Vec::new();
        for id in secrets_of(text) {
            match value_of(&id, given) {
                Some((name, value)) => {
                    let variable = format!("HOSTRIX_GIVEN_{}", variables.len());
                    command.arg(format!("--secret=id={id},env={variable}"));
                    variables.push((variable, value));
                    logs.line(&format!("given while a command runs: the secret {name}"));
                }
                None => logs.line(&format!(
                    "the Dockerfile asks for the secret {id}: none of this name is given to the \
                     builds"
                )),
            }
        }
        command
            .arg("-")
            .env_clear()
            .envs(variables)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", home.path())
            .env("DOCKER_CONFIG", home.path())
            .env("DOCKER_HOST", format!("unix://{}", self.socket))
            .env("DOCKER_BUILDKIT", "1")
            .env("BUILDX_NO_DEFAULT_ATTESTATIONS", "1")
            // It signs in to the registries itself, as hostrixd reaches them.
            .envs(
                NETWORK
                    .iter()
                    .filter_map(|name| Some((name, std::env::var_os(name)?))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let missing = || {
            HostrixError::Unavailable(format!(
                "this Dockerfile needs BuildKit ({why}): install the client of Docker and its \
                 buildx plugin on this server (docker-buildx, or docker-buildx-plugin)"
            ))
        };
        let mut child = match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing()),
            child => child?,
        };
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stderr.take()) else {
            return Err(HostrixError::other("docker build has no input or output"));
        };
        let sent = async move {
            // It says itself why it no longer reads.
            let _ = input.write_all(&context).await;
        };
        let read = async {
            let (mut lines, mut error, mut absent) =
                (BufReader::new(output).split(b'\n'), String::new(), false);
            while let Some(line) = lines.next_segment().await? {
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end();
                absent |= line.contains("buildx component is missing");
                if let Some(said) = line.strip_prefix("ERROR: ") {
                    error = said.to_owned();
                }
                if !line.is_empty() {
                    logs.line(line);
                }
            }
            let status = child.wait().await?;
            Ok::<_, HostrixError>((status, error, absent))
        };
        let both = async { tokio::join!(sent, read).1 };
        let timeout = limits.timeout.unwrap_or(std::time::Duration::MAX);
        // Left there, the client is killed, and the engine stops the build.
        let (status, error, absent) =
            tokio::time::timeout(timeout, both).await.map_err(|_| {
                HostrixError::Timeout(format!(
                    "the image was not built in {} s",
                    timeout.as_secs()
                ))
            })??;
        if status.success() {
            return Ok(());
        }
        if absent {
            return Err(missing());
        }
        if let (Some(Held(cgroup)), Some(mib)) = (&held, limits.memory_mib)
            && cgroup.out_of_memory()
        {
            return Err(HostrixError::invalid(format!(
                "the image build failed: it needs more than its {mib} MiB of memory ([builds] \
                 memory_mib)"
            )));
        }
        let error = match error.is_empty() {
            true => status.to_string(),
            false => error,
        };
        Err(HostrixError::invalid(format!(
            "the image build failed: {error}"
        )))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;

    #[derive(Default)]
    struct Lines(Mutex<Vec<String>>);

    impl LogSink for Lines {
        fn line(&self, text: &str) {
            self.0.lock().unwrap().push(text.to_owned());
        }
    }

    #[test]
    fn what_only_buildkit_understands_is_seen() {
        let asked = [
            (
                "# syntax=docker/dockerfile:1\nFROM a\n",
                "# syntax=docker/dockerfile:1",
            ),
            (
                "FROM a\nRUN --mount=type=cache,target=/c make\n",
                "RUN --mount",
            ),
            (
                "FROM a\nRUN make \\\n  && true\nrun --network=none true\n",
                "RUN --network",
            ),
            ("FROM a\nCOPY --from=b --chmod=755 x /x\n", "COPY --chmod"),
            (
                "FROM a\nADD --checksum=sha256:0 http://b/c /c\n",
                "ADD --checksum",
            ),
            ("FROM a\nONBUILD COPY --link x /x\n", "COPY --link"),
            ("FROM a\nCOPY <<-\"END\" /x\nhello\nEND\n", "COPY <<"),
            (
                "FROM --platform=$BUILDPLATFORM golang AS b\n",
                "FROM BUILDPLATFORM",
            ),
            (
                "FROM a\nARG TARGETARCH\nRUN GOARCH=${TARGETARCH} go build\n",
                "ARG TARGETARCH",
            ),
        ];
        for (text, why) in asked {
            assert_eq!(needs(text).as_deref(), Some(why), "{text}");
        }
        for text in [
            "FROM a AS b\nCOPY --from=b --chown=1:1 x /x\nADD --chown=1 y /y\nRUN make --mount=x\n",
            "# RUN --mount=type=cache true\nFROM a\nRUN echo $((1<<N)) \\\n  # COPY --link\n  -- <<\n",
            "FROM --platform=linux/amd64 a\nHEALTHCHECK --interval=5s CMD true\nENV MY_TARGETARCH=1\n",
            "# escape=`\nFROM a\nRUN true `\n  --mount=here\n",
            "",
        ] {
            assert_eq!(needs(text), None, "{text}");
        }
    }

    #[test]
    fn the_engine_reads_it_itself() {
        let read = |text: &str| read_by_the_engine(text).unwrap();
        assert_eq!(
            read("# syntax=docker/dockerfile:1.7-labs\n# escape=`\nFROM a\n"),
            "# escape=`\n#\nFROM a\n"
        );
        assert_eq!(
            read(
                "\u{feff}#!/usr/bin/env x\n#Syntax = docker.io/docker/dockerfile@sha256:0\nFROM a"
            ),
            "#\n#\nFROM a\n"
        );
        // However it is written, no other program is named to the engine.
        for text in ["// syntax=evil/one\n", "\n{\"syntax\": \"evil/one\"}"] {
            assert!(read(text).starts_with("#\n"), "{text}");
        }
        for text in [
            "# syntax=evil/one\nFROM a\n",
            "# escape=`\n# syntax = docker/dockerfile.evil/one:1\nFROM a\n",
        ] {
            let error = read_by_the_engine(text).unwrap_err().to_string();
            assert!(error.contains("only that of Docker"), "{error}");
        }
    }

    fn tar_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (name, text) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(text.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, name, text.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap()
    }

    #[test]
    fn a_file_of_the_context_changes_alone() {
        let long = "x".repeat(1500);
        let tar = tar_of(&[
            ("a/Dockerfile", "no"),
            ("Dockerfile", &long),
            ("b", "after"),
        ]);
        for text in ["", "FROM a\n", &"y".repeat(512), &"z".repeat(4000)] {
            let changed = with_text(tar.clone(), "Dockerfile", text).unwrap();
            assert_eq!(text_of(&changed, "Dockerfile").unwrap().unwrap(), text);
            assert_eq!(text_of(&changed, "a/Dockerfile").unwrap().unwrap(), "no");
            assert_eq!(text_of(&changed, "b").unwrap().unwrap(), "after");
        }
        assert_eq!(text_of(&tar, "c").unwrap(), None);
        assert!(with_text(tar, "c", "").is_err());
    }

    /// A client of Docker that does what `script` says.
    fn program(dir: &Path, script: &str) -> Program {
        let docker = dir.join("docker");
        std::fs::write(&docker, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        Program {
            docker,
            socket: "/run/d.sock".into(),
        }
    }

    const FILE: (&str, &str) = ("Dockerfile", "# syntax=docker/dockerfile:1\nFROM a\n");

    fn given() -> BuildSecrets {
        let pairs = [("NPM_TOKEN", "npm_of_the_shop"), ("OTHER", "unasked")];
        let pairs = pairs.map(|(name, value)| (name.to_owned(), value.to_owned()));
        BuildSecrets(pairs.into())
    }

    #[test]
    fn a_dockerfile_asks_for_the_secrets_it_needs() {
        let text = "FROM node AS build\nARG OTHER=none\n\
                    RUN --mount=type=cache,target=/root/.npm --mount=type=secret,id=npm-token,required=true \\\n\
                    \x20 --mount=type=secret,target=/root/.netrc npm ci\n\
                    run --mount=type=secret,id=npm-token make\nCOPY --chown=1:1 . .\n\
                    RUN echo --mount=type=secret,id=said\n";
        assert_eq!(secrets_of(text), ["npm-token", ".netrc"]);
        let given = given();
        let found = value_of("npm-token", &given).unwrap();
        assert_eq!(found.1, "npm_of_the_shop");
        assert_eq!(value_of(".netrc", &given), None);
        let said = unheard(text, &given);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("ARG OTHER") && said[0].contains("--mount=type=secret,id=OTHER"));
        assert!(unheard("FROM a\n", &given).is_empty());
        assert_eq!(format!("{given:?}"), r#"{"NPM_TOKEN", "OTHER"}"#);
    }

    #[tokio::test]
    async fn a_secret_goes_by_the_environment_of_the_client() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().display();
        let docker = program(
            dir.path(),
            &format!("echo \"$@\" > {at}/args; env > {at}/env; cat > {at}/tar"),
        );
        let text =
            "FROM a\nRUN --mount=type=secret,id=NPM_TOKEN --mount=type=secret,id=nothing make\n";
        let logs = Lines::default();
        let with = (&BuildLimits::default(), &given(), &Logins::default());
        let tar = tar_of(&[("Dockerfile", text)]);
        let done = docker.build(tar, ("Dockerfile", text), "RUN --mount", "a:1", with, &logs);
        done.await.unwrap();
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        let (args, env) = (read("args"), read("env"));
        assert!(
            args.contains(" --secret=id=NPM_TOKEN,env=HOSTRIX_GIVEN_0 "),
            "{args}"
        );
        assert!(
            !args.contains("npm_of_the_shop"),
            "anybody reads it: {args}"
        );
        assert!(env.contains("HOSTRIX_GIVEN_0=npm_of_the_shop"), "{env}");
        assert!(!env.contains("unasked"), "{env}");
        let said = logs.0.into_inner().unwrap().join("\n");
        assert!(said.contains("the secret NPM_TOKEN") && said.contains("the secret nothing: none"));
    }

    async fn built(program: &Program, limits: &BuildLimits) -> (HostrixResult<()>, Vec<String>) {
        let logs = Lines::default();
        let tar = tar_of(&[FILE]);
        let tag = "hostrix/app_1:bld_2";
        let with = (limits, &given(), &Logins::default());
        let done = program.build(tar, FILE, "RUN --mount", tag, with, &logs);
        let done = done.await;
        (done, logs.0.into_inner().unwrap())
    }

    #[tokio::test]
    async fn the_client_of_docker_builds_it_apart_and_within_limits() {
        let dir = tempfile::tempdir().unwrap();
        // A tree of cgroups of ordinary files.
        let root = dir.path().join("cgroup");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("cgroup.controllers"), "cpu memory pids").unwrap();
        let at = dir.path().display();
        let docker = program(
            dir.path(),
            &format!(
                "echo \"$@\" > {at}/args; env > {at}/env; cat > {at}/tar\n\
                 cat {at}/cgroup/images/*/memory.max > {at}/memory\n\
                 echo '#5 RUN make' >&2"
            ),
        );
        let limits = BuildLimits {
            memory_mib: Some(64),
            cgroups: Some(root.clone()),
            offline: true,
            ..BuildLimits::default()
        };
        let (done, lines) = built(&docker, &limits).await;
        done.unwrap();
        assert_eq!(
            lines,
            ["built with BuildKit, for RUN --mount", "#5 RUN make"]
        );
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        let args = read("args");
        for wanted in [
            "build --progress=plain --pull --file Dockerfile --tag hostrix/app_1:bld_2 ",
            "--build-arg=BUILDKIT_CACHE_MOUNT_NS=hostrix/app_1 ",
            " --network=none ",
            "/cgroup/images/hostrix-app_1-bld_2 -",
        ] {
            assert!(args.contains(wanted), "{wanted}: {args}");
        }
        let env = read("env");
        assert!(env.contains("DOCKER_HOST=unix:///run/d.sock"), "{env}");
        assert!(!env.contains("CARGO"), "nothing of hostrixd: {env}");
        assert_eq!(read("memory"), (64 * 1024 * 1024).to_string());
        let tar = std::fs::read(dir.path().join("tar")).unwrap();
        let sent = text_of(&tar, "Dockerfile").unwrap().unwrap();
        assert_eq!(sent, "#\nFROM a\n");
        for _ in 0..100 {
            if std::fs::read_dir(root.join("images")).unwrap().count() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the cgroup of the build stays");
    }

    #[tokio::test]
    async fn a_failed_build_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let limits = BuildLimits::default();
        let docker = program(dir.path(), "echo 'ERROR: no such file' >&2; exit 1");
        let (done, lines) = built(&docker, &limits).await;
        let error = done.unwrap_err().to_string();
        assert!(
            error.contains("the image build failed: no such file"),
            "{error}"
        );
        assert!(
            lines[1].contains("limits of the build do not apply"),
            "{lines:?}"
        );

        let without = "echo 'ERROR: BuildKit is enabled but the buildx component is missing or broken.' >&2; exit 1";
        let absent = Program {
            docker: dir.path().join("none"),
            socket: String::new(),
        };
        for docker in [program(dir.path(), without), absent] {
            let error = built(&docker, &limits).await.0.unwrap_err().to_string();
            assert!(error.contains("install the client of Docker"), "{error}");
        }

        let docker = program(dir.path(), "exec sleep 60");
        let limits = BuildLimits {
            timeout: Some(Duration::from_millis(200)),
            ..limits
        };
        let (done, _) = built(&docker, &limits).await;
        assert!(matches!(done, Err(HostrixError::Timeout(_))), "{done:?}");
    }
}
