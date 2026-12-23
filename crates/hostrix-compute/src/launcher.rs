//! Who starts the programs of the machines.
//!
//! They must outlive hostrixd: an update of HOSTRIX stops no machine.
//! systemd stops with a service all that it started, so on a server they
//! are started by a service of their own, [`serve`], that hostrixd asks on a
//! socket ([`Served`]). It has the same user and no privilege: nothing more
//! can be asked of it than hostrixd could do. When the server stops, it has
//! every machine shut down properly first.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::sync::watch;

/// The programs of a machine, in its folder: each is started once the one
/// before is ready.
pub(crate) const PROGRAMS: &str = "programs.json";

/// A program of a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Program {
    /// Its name and its arguments.
    pub command: Vec<String>,
    /// What says that it is ready.
    pub ready: Ready,
    /// The file its number is written in.
    pub pid: String,
    /// The file it says what it has to say in.
    pub log: String,
}

/// What says that a program is ready: a socket, by its whole path or in the
/// folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Ready {
    /// It is there. It is not tried: it takes one connection only.
    Exists(PathBuf),
    /// It answers.
    Listens(PathBuf),
}

/// How long a program has to be ready.
const READY: Duration = Duration::from_secs(60);

/// Starts the programs of a machine.
#[async_trait]
pub trait Launcher: Send + Sync {
    /// Starts those written in `folder`; done once they are ready.
    async fn launch(&self, folder: &Path) -> HostrixResult<()>;
}

/// Starts them itself: they end with the service it is in.
#[derive(Debug, Clone, Copy, Default)]
pub struct Direct;

#[async_trait]
impl Launcher for Direct {
    async fn launch(&self, folder: &Path) -> HostrixResult<()> {
        let programs = tokio::fs::read(folder.join(PROGRAMS)).await?;
        let programs: Vec<Program> = serde_json::from_slice(&programs)
            .map_err(|e| HostrixError::other(format!("the programs of a machine: {e}")))?;
        for program in &programs {
            run(folder, program).await?;
        }
        Ok(())
    }
}

async fn run(folder: &Path, program: &Program) -> HostrixResult<()> {
    let [name, args @ ..] = program.command.as_slice() else {
        return Err(HostrixError::invalid("a program without a name"));
    };
    if let Ready::Exists(socket) = &program.ready {
        // Left by one that was killed, it would say "ready" too early.
        let _ = std::fs::remove_file(folder.join(socket));
    }
    let said = folder.join(&program.log);
    let log = std::fs::File::create(&said)?;
    let mut child = Command::new(name)
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        // A signal to the service is not one to the machines.
        .process_group(0)
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                HostrixError::Unavailable(format!("{name} is not on this server: install it"))
            }
            _ => e.into(),
        })?;
    let pid = child.id().map(|pid| pid.to_string()).unwrap_or_default();
    std::fs::write(folder.join(&program.pid), pid)?;
    let ready = async {
        loop {
            if let Some(ended) = child.try_wait()? {
                return HostrixResult::Ok(Some(ended));
            }
            let ready = match &program.ready {
                Ready::Exists(socket) => folder.join(socket).exists(),
                Ready::Listens(socket) => crate::qmp::listens(&folder.join(socket)).await,
            };
            if ready {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let Ok(ready) = tokio::time::timeout(READY, ready).await else {
        let _ = child.kill().await;
        return Err(HostrixError::Timeout(format!("{name} was not ready")));
    };
    match ready? {
        None => {
            // Its end is taken note of, whenever it comes.
            tokio::spawn(async move { child.wait().await });
            Ok(())
        }
        Some(ended) => {
            let said = std::fs::read_to_string(&said).unwrap_or_default();
            let last: Vec<&str> = said.lines().rev().take(3).collect();
            let last: Vec<&str> = last.into_iter().rev().collect();
            Err(HostrixError::Unavailable(format!(
                "{name} did not start ({ended}): {}",
                last.join("; ")
            )))
        }
    }
}

/// Asks the service of the machines, on its socket.
#[derive(Debug, Clone)]
pub struct Served(pub PathBuf);

#[async_trait]
impl Launcher for Served {
    async fn launch(&self, folder: &Path) -> HostrixResult<()> {
        let mut stream = UnixStream::connect(&self.0).await.map_err(|e| {
            HostrixError::Unavailable(format!(
                "hostrix-machines does not answer on {}: {e}",
                self.0.display()
            ))
        })?;
        let name = folder.file_name().and_then(|n| n.to_str());
        stream
            .write_all(name.unwrap_or_default().as_bytes())
            .await?;
        stream.shutdown().await?;
        let mut error = String::new();
        stream.take(4096).read_to_string(&mut error).await?;
        match error.strip_prefix("done") {
            Some(_) => Ok(()),
            None if error.is_empty() => {
                Err(HostrixError::Unavailable("hostrix-machines ended".into()))
            }
            None => Err(HostrixError::Unavailable(error)),
        }
    }
}

/// The service: starts the machines of `folder` asked on `socket`, until
/// `stop`; then has them all shut down.
pub async fn serve(
    folder: PathBuf,
    socket: PathBuf,
    mut stop: watch::Receiver<bool>,
) -> HostrixResult<()> {
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    }
    loop {
        let stream = tokio::select! {
            accepted = listener.accept() => accepted?.0,
            _ = stop.wait_for(|stop| *stop) => break,
        };
        let folder = folder.clone();
        tokio::spawn(async move {
            if let Err(error) = attend(stream, &folder).await {
                tracing::debug!(%error, "a request to start a machine ended");
            }
        });
    }
    let _ = std::fs::remove_file(&socket);
    crate::qemu::stop_all(&folder, Duration::from_secs(80)).await;
    Ok(())
}

async fn attend(mut stream: UnixStream, folder: &Path) -> HostrixResult<()> {
    let mut name = String::new();
    (&mut stream).take(128).read_to_string(&mut name).await?;
    let started = match name.parse::<InstanceId>() {
        Ok(id) => Direct.launch(&folder.join(id.to_string())).await,
        Err(error) => Err(error),
    };
    let answer = match started {
        Ok(()) => "done".to_owned(),
        Err(error) => error.to_string(),
    };
    stream.write_all(answer.as_bytes()).await?;
    Ok(())
}
