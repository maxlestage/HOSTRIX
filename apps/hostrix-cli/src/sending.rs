//! `hostrix send`: deploys a folder of this computer, without a repository.

use std::path::{Path, PathBuf};
use std::process::Command;

use hostrix_core::tree::left_out;
use hostrix_sdk::models::NewApp;
use hostrix_sdk::{Client, Error};

use crate::{Done, Failure, Out, deploy};

/// What `hostrix send` is asked.
#[derive(Debug, clap::Args)]
pub(crate) struct Sending {
    /// The application.
    app: String,
    /// The folder of the project, an archive of it (`.zip`, `.tar.gz`), or a
    /// page alone (`.html`).
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Makes the application first when there is none of this name.
    #[arg(long)]
    create: bool,
    /// The environment it is deployed to.
    #[arg(long, default_value = "production")]
    env: String,
    /// Sends the files without deploying them.
    #[arg(long, conflicts_with_all = ["env", "wait", "timeout"])]
    no_deploy: bool,
    /// Waits for the deployment to end; exits with 1 when it fails.
    #[arg(long)]
    wait: bool,
    /// With --wait: for how long, in seconds.
    #[arg(long, default_value_t = 1800, requires = "wait")]
    timeout: u64,
}

/// The files of the project in `dir`, as git sees them: neither those it is
/// told to ignore, nor its own. `None` when it does not follow this folder.
fn known_to_git(dir: &Path) -> Option<Vec<PathBuf>> {
    let said = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|said| said.status.success())?;
    let text = String::from_utf8(said.stdout).ok()?;
    let mut all: Vec<PathBuf> = text.split_terminator('\0').map(PathBuf::from).collect();
    all.sort();
    all.dedup();
    // A folder that is itself ignored, or empty for it.
    (!all.is_empty()).then_some(all)
}

fn walk(dir: &Path, inner: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir.join(inner))? {
        let entry = entry?;
        if left_out(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let inner = inner.join(entry.file_name());
        match entry.file_type()?.is_dir() {
            true => walk(dir, &inner, found)?,
            false => found.push(inner),
        }
    }
    Ok(())
}

/// The project in `dir`, packed.
fn packed(dir: &Path) -> std::io::Result<Vec<u8>> {
    let mut files = Vec::new();
    match known_to_git(dir) {
        Some(known) => {
            for one in known {
                let kept = !one.iter().any(|part| left_out(&part.to_string_lossy()));
                // One of its submodules is a folder; one deleted is not there.
                match std::fs::symlink_metadata(dir.join(&one)) {
                    Ok(about) if kept && about.is_dir() => walk(dir, &one, &mut files)?,
                    Ok(_) if kept => files.push(one),
                    _ => {}
                }
            }
        }
        None => walk(dir, Path::new(""), &mut files)?,
    }
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    tar.follow_symlinks(false);
    // Together in a folder: the only one of theirs is not taken off.
    for one in files {
        tar.append_path_with_name(dir.join(&one), Path::new("project").join(&one))?;
    }
    tar.into_inner()?.finish()
}

/// Sends the project, then deploys it.
pub(crate) async fn run(hostrix: &Client, out: &Out, asked: Sending) -> Done {
    let read = |error: std::io::Error| {
        Failure::usage(format!("{} does not read: {error}", asked.path.display()))
    };
    let about = std::fs::metadata(&asked.path).map_err(read)?;
    let (name, content) = if about.is_dir() {
        let whole = asked.path.canonicalize().map_err(read)?;
        let name = whole.file_name().unwrap_or_default().to_string_lossy();
        let name = format!("{name}.tar.gz");
        (name, packed(&whole).map_err(read)?)
    } else {
        let name = asked.path.file_name().unwrap_or_default();
        let content = std::fs::read(&asked.path).map_err(read)?;
        (name.to_string_lossy().into_owned(), content)
    };
    if asked.create
        && let Err(Error::Api(said)) = hostrix.app(&asked.app).await
        && said.status == 404
    {
        hostrix.create_app(&NewApp::named(&asked.app)).await?;
        eprintln!("hostrix: {} is made", asked.app);
    }
    let received = hostrix.send_files(&asked.app, &name, content).await?;
    if !received.left_out.is_empty() {
        eprintln!("hostrix: left out: {}", received.left_out.join(", "));
    }
    if asked.no_deploy {
        return out.show(&received, |it| {
            format!(
                "{} is deployed from these {} file(s) from now on; put them online with `hostrix deploy {0}`\n",
                asked.app, it.files.files
            )
        });
    }
    eprintln!("hostrix: sent, {} file(s)", received.files.files);
    deploy(
        hostrix,
        out,
        (&asked.app, &asked.env),
        Some(&received.files.commit),
        false,
        asked.wait.then_some(asked.timeout),
    )
    .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn names(content: &[u8]) -> Vec<String> {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(content));
        let entries = tar.entries().unwrap();
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().path().unwrap().display().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn what_is_of_the_computer_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (file, text) in [
            ("index.js", "1"),
            ("src/a.js", "2"),
            (".env", "KEY=1"),
            ("node_modules/a/index.js", "3"),
            ("out/large.log", "4"),
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let all = [
            "project/index.js",
            "project/out/large.log",
            "project/src/a.js",
        ];
        assert_eq!(names(&packed(root).unwrap()), all);

        // With git, what it ignores stays too.
        std::fs::write(root.join(".gitignore"), "out/\n").unwrap();
        let git = |args: &[&str]| {
            let done = Command::new("git").arg("-C").arg(root).args(args).output();
            assert!(done.unwrap().status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        git(&["add", "-f", ".env", "index.js"]);
        let all = ["project/.gitignore", "project/index.js", "project/src/a.js"];
        assert_eq!(names(&packed(root).unwrap()), all);
    }
}
