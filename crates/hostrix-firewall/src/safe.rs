//! A change of rules that cannot leave the server worse than it found it.
//!
//! [`apply`] changes one table in four steps:
//!
//! 1. the new rules are **checked** by the kernel without being applied: a
//!    script it would refuse changes nothing;
//! 2. the table in place is **kept**, as a script that makes it again;
//! 3. the new rules are applied in **one transaction**: all of them, or
//!    none;
//! 4. a [`Proof`] says whether the server still works with them. When it
//!    does not, the table kept is **put back**, in one transaction too.
//!
//! What is kept can also be put back later ([`Undo`]): rules wait for
//! someone to confirm them ([`Confirmation`]), and return to what they were
//! when nobody does.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};

use crate::nft::Nft;

/// What says whether the server still works, new rules in place.
#[async_trait]
pub trait Proof: Send + Sync {
    /// `Err` says what no longer works.
    async fn holds(&self) -> Result<(), String>;
}

/// Nothing to prove: the rules are kept as soon as the kernel took them.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unproved;

#[async_trait]
impl Proof for Unproved {
    async fn holds(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The table read back holds what it must (the port of SSH, the chain that
/// drops): a script the kernel took but that says something else than
/// meant is caught.
#[derive(Debug)]
pub struct InPlace<'a> {
    /// What reads the table.
    pub nft: &'a dyn Nft,
    /// The table.
    pub table: &'a str,
    /// What its listing must hold.
    pub holding: Vec<String>,
}

#[async_trait]
impl Proof for InPlace<'_> {
    async fn holds(&self) -> Result<(), String> {
        let listed = self
            .nft
            .table(self.table)
            .await
            .map_err(|e| format!("the table {} cannot be read back: {e}", self.table))?
            .ok_or_else(|| format!("the table {} is not there", self.table))?;
        match self
            .holding
            .iter()
            .find(|text| !listed.contains(text.as_str()))
        {
            Some(missing) => Err(format!(
                "the table {} does not hold `{missing}`",
                self.table
            )),
            None => Ok(()),
        }
    }
}

/// Opens connections as the server itself would.
#[async_trait]
pub trait Dialer: Send + Sync + std::fmt::Debug {
    /// The addresses of `to` that take a connection.
    async fn answering(&self, to: &[SocketAddr]) -> HostrixResult<Vec<SocketAddr>>;
}

/// Opens TCP connections from this process, each given `timeout`.
#[derive(Debug, Clone, Copy)]
pub struct TcpDialer {
    /// How long a connection may take.
    pub timeout: Duration,
}

#[async_trait]
impl Dialer for TcpDialer {
    async fn answering(&self, to: &[SocketAddr]) -> HostrixResult<Vec<SocketAddr>> {
        let mut answering = Vec::new();
        for address in to {
            let connecting = tokio::net::TcpStream::connect(address);
            if matches!(
                tokio::time::timeout(self.timeout, connecting).await,
                Ok(Ok(_))
            ) {
                answering.push(*address);
            }
        }
        Ok(answering)
    }
}

/// What answered before the change still answers after it: each address of
/// `answered` takes a connection again.
#[derive(Debug)]
pub struct StillReached<'a> {
    /// Who connects.
    pub dialer: &'a dyn Dialer,
    /// What answered before the change ([`Dialer::answering`]).
    pub answered: Vec<SocketAddr>,
}

#[async_trait]
impl Proof for StillReached<'_> {
    async fn holds(&self) -> Result<(), String> {
        if self.answered.is_empty() {
            return Ok(());
        }
        let now = self
            .dialer
            .answering(&self.answered)
            .await
            .map_err(|e| format!("what answered before could not be tried again: {e}"))?;
        let lost: Vec<String> = self
            .answered
            .iter()
            .filter(|address| !now.contains(address))
            .map(SocketAddr::to_string)
            .collect();
        if lost.is_empty() {
            Ok(())
        } else {
            Err(format!("{} no longer answers", lost.join(", ")))
        }
    }
}

/// Each of them holds.
pub struct All<'a>(pub Vec<&'a dyn Proof>);

#[async_trait]
impl Proof for All<'_> {
    async fn holds(&self) -> Result<(), String> {
        for proof in &self.0 {
            proof.holds().await?;
        }
        Ok(())
    }
}

/// The script that puts `table` back as `previous` listed it (removed, when
/// it was not there), in one transaction.
pub fn restore_script(table: &str, previous: Option<&str>) -> String {
    // Declared first, so that deleting it never fails.
    let mut script = format!("table inet {table}\ndelete table inet {table}\n");
    if let Some(previous) = previous {
        script.push_str(previous);
        if !previous.ends_with('\n') {
            script.push('\n');
        }
    }
    script
}

/// What puts a table back as it was before a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undo {
    table: String,
    previous: Option<String>,
}

impl Undo {
    /// The table it puts back.
    pub fn table(&self) -> &str {
        &self.table
    }

    /// Whether there was a table before (else undoing removes it).
    pub fn had_rules(&self) -> bool {
        self.previous.is_some()
    }

    /// Puts the table back as it was.
    pub async fn run(&self, nft: &dyn Nft) -> HostrixResult<()> {
        nft.run(&restore_script(&self.table, self.previous.as_deref()))
            .await
    }
}

/// How a change ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The new rules are in place; [`Undo`] puts back the ones before.
    Applied(Undo),
    /// The new rules did not hold: the ones before are back in place.
    RolledBack {
        /// What no longer worked.
        why: String,
    },
}

/// Applies `script` to `table` (see the module): checked, applied in one
/// transaction, proved, and taken back when the proof fails.
///
/// An error means the rules in place are the ones before, untouched (the
/// kernel refused the new ones), except [`HostrixError::Unavailable`]: the
/// new rules do not hold *and* the ones before could not be put back.
pub async fn apply(
    nft: &dyn Nft,
    table: &str,
    script: &str,
    proof: &dyn Proof,
) -> HostrixResult<Outcome> {
    nft.check(script).await.map_err(|error| {
        HostrixError::invalid(format!(
            "the rules of {table} were refused before anything changed: {error}"
        ))
    })?;
    let previous = nft.table(table).await?;
    nft.run(script).await?;
    let undo = Undo {
        table: table.to_owned(),
        previous,
    };
    let Err(why) = proof.holds().await else {
        return Ok(Outcome::Applied(undo));
    };
    match undo.run(nft).await {
        Ok(()) => Ok(Outcome::RolledBack { why }),
        Err(error) => Err(HostrixError::Unavailable(format!(
            "the new rules of {table} do not hold ({why}) and the ones before could not be put \
             back: {error}"
        ))),
    }
}

/// Rules that wait to be confirmed: a file someone writes
/// (`hostrix-agent --confirm-firewall`) within a time. Without it, they are
/// taken back: whoever locked themselves out gets the server back by
/// waiting.
#[derive(Debug, Clone)]
pub struct Confirmation {
    file: PathBuf,
    within: Duration,
}

impl Confirmation {
    /// Confirmed by writing `file` within `within`.
    pub fn new(file: impl Into<PathBuf>, within: Duration) -> Self {
        Confirmation {
            file: file.into(),
            within,
        }
    }

    /// The file that confirms.
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// How long the rules wait.
    pub fn within(&self) -> Duration {
        self.within
    }

    /// Starts waiting: a confirmation given before is forgotten.
    pub fn open(&self) -> HostrixResult<()> {
        match std::fs::remove_file(&self.file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Confirms the rules in place.
    pub fn confirm(&self) -> HostrixResult<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.file, b"confirmed\n")?;
        Ok(())
    }

    /// Whether the rules were confirmed.
    pub fn given(&self) -> bool {
        self.file.exists()
    }

    /// Waits for the confirmation; without it in time, `undo` puts the
    /// rules back as they were. Answers whether they were kept.
    pub async fn wait(&self, nft: &dyn Nft, undo: &Undo) -> HostrixResult<bool> {
        let until = tokio::time::Instant::now() + self.within;
        while tokio::time::Instant::now() < until {
            if self.given() {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(250).min(self.within)).await;
        }
        if self.given() {
            return Ok(true);
        }
        undo.run(nft).await?;
        Ok(false)
    }
}
