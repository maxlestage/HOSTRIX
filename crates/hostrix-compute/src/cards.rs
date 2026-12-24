//! The private card of the machines: its frames pass by two sockets, in the
//! folder of the machine, one datagram each. Nothing is connected: hostrixd
//! or the machine starts again, the other goes on.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use hostrix_contracts::cloud::Wire;
use hostrix_contracts::prelude::*;
use serde_json::json;
use tokio::net::UnixDatagram;

use super::{QMP, forget, word};
use crate::qmp;

/// What QEMU calls the card.
pub(super) const CARD: &str = "private";
/// Where the machine receives.
pub(super) const HERE: &str = "card.sock";
/// Where it sends: the network receives there.
pub(super) const WIRE: &str = "wire.sock";
/// What it is plugged in; not there: it is not.
const PLUGGED: &str = "network";
/// The longest frame, and one byte that says it is too long.
const FRAME: usize = 1515;

/// The end of the card of a machine that the network has.
pub(super) struct Served {
    socket: UnixDatagram,
    wire: PathBuf,
    machine: PathBuf,
    /// Which file it is: another may take its name.
    file: Option<u64>,
}

fn file(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(path).ok().map(|about| about.ino())
}

impl Served {
    pub(super) fn new(folder: &Path) -> HostrixResult<Self> {
        forget(folder, WIRE)?;
        let wire = folder.join(WIRE);
        Ok(Self {
            socket: UnixDatagram::bind(&wire)?,
            file: file(&wire),
            wire,
            machine: folder.join(HERE),
        })
    }
}

#[async_trait]
impl Wire for Served {
    async fn receive(&self, frame: &mut Vec<u8>) -> std::io::Result<()> {
        frame.resize(FRAME, 0);
        let length = self.socket.recv(frame).await?;
        frame.truncate(length);
        Ok(())
    }

    fn send(&self, frame: &[u8]) {
        // It does not run, or does not follow: lost, as on a real wire.
        let _ = self.socket.try_send_to(frame, &self.machine);
    }

    fn is_there(&self) -> bool {
        self.file.is_some() && file(&self.wire) == self.file
    }
}

/// The cable of the card, in or out.
async fn cable(folder: &Path, plugged: bool) -> HostrixResult<()> {
    let what = json!({ "name": CARD, "up": plugged });
    qmp::ask(&folder.join(QMP), "set_link", what).await?;
    Ok(())
}

/// The cable of a machine that has just started, as it was left.
pub(super) async fn settle(folder: &Path) -> HostrixResult<()> {
    cable(folder, folder.join(PLUGGED).exists()).await
}

/// Plugs the card in `to`, or unplugs it. Plugged elsewhere, the cable is
/// pulled in between: the machine asks for its address again.
pub(super) async fn plug(folder: &Path, to: Option<&str>) -> HostrixResult<()> {
    let kept = folder.join(PLUGGED);
    let now = match std::fs::read_to_string(&kept) {
        Ok(now) => Some(now),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if now.as_deref() == to {
        return Ok(());
    }
    let runs = word(folder).await?.is_some();
    if runs {
        cable(folder, false).await?;
    }
    match to {
        Some(to) => {
            // Long enough to be seen from inside.
            if runs && now.is_some() {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            std::fs::write(kept, to)?;
            if runs {
                cable(folder, true).await?;
            }
            Ok(())
        }
        None => forget(folder, PLUGGED),
    }
}
