//! The program of a node, replaced by the Control Plane, kept only if it
//! works.
//!
//! The node runs without any privilege: it does not write where its
//! program was installed. The one of an update goes in its own folder
//! (`<data-dir>/software`), and the installed program starts it in its
//! place ([`Software::chosen`]).
//!
//! 1. **offered**: the `RELEASE` of the update and its signature. One that
//!    no key of the node signed, not newer, or that this version does not
//!    go to directly, is refused before a byte of the program is taken;
//! 2. **sent** by parts, in order, hashed as they come;
//! 3. **switched**: the hash is that of `RELEASE`, the program runs and
//!    says its version; it is the one to run, on trial;
//! 4. **kept** once the Control Plane welcomes it ([`Software::confirm`]).
//!    One that does not get there in time ([`Software::refuse`]), or that
//!    does not start three times, is refused: the program before it, that
//!    of another update or the one installed, runs again.
//!
//! Each version has its folder, and one small file says which one runs,
//! replaced at once: stopped anywhere, the node starts on a whole program.
//! At each start the signature and the hash are checked again: what an
//! application of the node could have written there is not run.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use base64::Engine as _;
use hostrix_agent_protocol::{Command, Outcome};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_update::{Keys, MANIFEST, MAX_PROGRAM, NODE_PROGRAM, Release, SIGNATURE, Signed, hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How many times a program on trial is started before it is refused.
const TRIALS: u32 = 3;

/// The program being received.
const INCOMING: &str = "incoming";
/// The file that says which program runs.
const CHOICE: &str = "choice.json";

/// Which program runs in the place of the one installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Choice {
    /// Its version, that of its folder.
    version: String,
    /// The one to go back to, when it was not the one installed.
    before: Option<String>,
    /// On trial: how many times it was started. `None`: kept.
    trials: Option<u32>,
}

/// The program being received.
#[derive(Debug)]
struct Incoming {
    signed: Signed,
    release: Release,
    file: std::fs::File,
    hasher: Sha256,
    length: u64,
}

/// The program of this node, and the one that replaces it.
#[derive(Debug)]
pub struct Software {
    dir: PathBuf,
    keys: Keys,
    current: String,
    incoming: Mutex<Option<Incoming>>,
}

impl Software {
    /// That of a node now at `current`, whose updates go in `dir` when one
    /// of `keys` signed them.
    pub fn new(dir: &Path, keys: Keys, current: &str) -> Self {
        Software {
            dir: dir.to_path_buf(),
            keys,
            current: current.to_owned(),
            incoming: Mutex::default(),
        }
    }

    fn state(&self) -> Option<Choice> {
        let text = std::fs::read(self.dir.join(CHOICE)).ok()?;
        serde_json::from_slice(&text).ok()
    }

    /// Writes which program runs, at once: the one before, or this one.
    fn choose(&self, choice: &Choice) -> HostrixResult<()> {
        let text = serde_json::to_vec(choice).map_err(|e| HostrixError::other(e.to_string()))?;
        let new = self.dir.join("choice.new");
        let mut file = std::fs::File::create(&new)?;
        file.write_all(&text)?;
        file.sync_all()?;
        std::fs::rename(&new, self.dir.join(CHOICE))?;
        Ok(())
    }

    /// The release kept for `version`, signed as it must be.
    fn kept(&self, version: &str) -> Option<Release> {
        if !hostrix_update::is_version(version) {
            return None;
        }
        let read = |name: &str| std::fs::read_to_string(self.dir.join(version).join(name)).ok();
        let signed = Signed {
            manifest: read(MANIFEST)?,
            signature: read(SIGNATURE)?,
        };
        match signed.verify(&self.keys) {
            Ok(release) if release.version == version => Some(release),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%version, %error, "the program of the update is not run");
                None
            }
        }
    }

    /// The program to run in the place of this one: that of an update, if
    /// it is newer and still what was signed.
    pub fn chosen(&self) -> Option<PathBuf> {
        let mut choice = self.state()?;
        if choice.trials.is_some_and(|started| started >= TRIALS) {
            self.refuse();
            choice = self.state()?;
        }
        if !hostrix_update::is_newer(&choice.version, &self.current) {
            return None;
        }
        let release = self.kept(&choice.version)?;
        let program = self.dir.join(&choice.version).join(NODE_PROGRAM);
        let bytes = std::fs::read(&program).ok()?;
        if hostrix_update::sha256(&bytes) != release.here().ok()?.node_sha256 {
            tracing::error!(version = %release.version, "the program of the update was changed: not run");
            return None;
        }
        if let Some(started) = &mut choice.trials {
            *started += 1;
            self.choose(&choice).ok()?;
        }
        Some(program)
    }

    /// Whether this program is that of an update nobody welcomed yet.
    pub fn on_trial(&self) -> bool {
        self.state()
            .is_some_and(|choice| choice.trials.is_some() && choice.version == self.current)
    }

    /// The program that runs was welcomed: it stays, those before go.
    pub fn confirm(&self) {
        if !self.on_trial() {
            return;
        }
        let kept = Choice {
            version: self.current.clone(),
            before: None,
            trials: None,
        };
        if let Err(error) = self.choose(&kept) {
            tracing::error!(%error, "the update cannot be kept");
            return;
        }
        tracing::info!(version = %self.current, "the update is kept");
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() && entry.file_name() != self.current.as_str() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// The program on trial is not to be run again: the one before is.
    pub fn refuse(&self) {
        let Some(choice) = self.state().filter(|choice| choice.trials.is_some()) else {
            return;
        };
        tracing::error!(version = %choice.version, "the update is refused: the program before runs again");
        let back = match choice.before {
            Some(version) => self.choose(&Choice {
                version,
                before: None,
                trials: None,
            }),
            None => std::fs::remove_file(self.dir.join(CHOICE)).map_err(Into::into),
        };
        if let Err(error) = back {
            tracing::error!(%error, "the program before cannot be put back");
        }
    }

    /// Does what the Control Plane asks of the program.
    pub async fn take(&self, command: Command) -> Outcome {
        let done = match command {
            Command::UpdateOffer {
                manifest,
                signature,
            } => self.offer(Signed {
                manifest,
                signature,
            }),
            Command::UpdateChunk { offset, data } => self.chunk(offset, &data),
            Command::UpdateSwitch => self.switch().await,
            _ => Err(HostrixError::invalid("not about the program of the node")),
        };
        match done {
            Ok(()) => Outcome::Ok,
            Err(error) => {
                // Nothing half received is ever used.
                self.incoming
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                Outcome::Failed {
                    error: error.to_string(),
                }
            }
        }
    }

    fn offer(&self, signed: Signed) -> HostrixResult<()> {
        if self.keys.is_empty() {
            return Err(HostrixError::Config(
                "this node knows no key of the releases (--release-keys)".into(),
            ));
        }
        let release = signed.verify(&self.keys)?;
        if let Some(why) = release.refuses(&self.current) {
            return Err(HostrixError::Conflict(why));
        }
        std::fs::create_dir_all(&self.dir)?;
        let file = std::fs::File::create(self.dir.join(INCOMING))?;
        tracing::info!(from = %self.current, to = %release.version, "an update is offered, signed");
        *self.incoming.lock().unwrap_or_else(PoisonError::into_inner) = Some(Incoming {
            signed,
            release,
            file,
            hasher: Sha256::new(),
            length: 0,
        });
        Ok(())
    }

    fn chunk(&self, offset: u64, data: &str) -> HostrixResult<()> {
        let mut incoming = self.incoming.lock().unwrap_or_else(PoisonError::into_inner);
        let incoming = incoming
            .as_mut()
            .ok_or_else(|| HostrixError::Conflict("no update was offered".into()))?;
        if offset != incoming.length {
            return Err(HostrixError::Conflict(format!(
                "a part at {offset}, {} was awaited",
                incoming.length
            )));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| HostrixError::invalid("the part is not base64"))?;
        incoming.length += bytes.len() as u64;
        if incoming.length > MAX_PROGRAM {
            return Err(HostrixError::LimitExceeded(
                "the program is too large".into(),
            ));
        }
        incoming.hasher.update(&bytes);
        incoming.file.write_all(&bytes)?;
        Ok(())
    }

    async fn switch(&self) -> HostrixResult<()> {
        let incoming = self
            .incoming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or_else(|| HostrixError::Conflict("no update was offered".into()))?;
        let Incoming {
            signed,
            release,
            file,
            hasher,
            ..
        } = incoming;
        if hex(&hasher.finalize()) != release.here()?.node_sha256 {
            return Err(HostrixError::invalid(format!(
                "{NODE_PROGRAM} does not match its {MANIFEST}: not installed"
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all()?;
        drop(file);
        let received = self.dir.join(INCOMING);
        hostrix_update::tried(&received, NODE_PROGRAM, &release.version).await?;
        let folder = self.dir.join(&release.version);
        std::fs::create_dir_all(&folder)?;
        std::fs::rename(&received, folder.join(NODE_PROGRAM))?;
        std::fs::write(folder.join(SIGNATURE), &signed.signature)?;
        std::fs::write(folder.join(MANIFEST), &signed.manifest)?;
        self.choose(&Choice {
            version: release.version.clone(),
            // This program, when it is itself that of an update.
            before: self
                .state()
                .map(|choice| choice.version)
                .filter(|version| *version == self.current),
            trials: Some(0),
        })?;
        tracing::info!(to = %release.version, "the update is in place, on trial");
        Ok(())
    }
}
