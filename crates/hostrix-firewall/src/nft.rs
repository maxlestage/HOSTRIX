//! What runs the scripts: the `nft` program ([`NftCommand`]), or a
//! recorder for the tests ([`Recorder`]).

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use tokio::io::AsyncWriteExt;

/// Runs nftables scripts, each in one transaction: all of it or nothing.
#[async_trait]
pub trait Nft: Send + Sync + std::fmt::Debug {
    /// Runs `script`.
    async fn run(&self, script: &str) -> HostrixResult<()>;
}

/// The `nft` program: `nft -f -` (needs `CAP_NET_ADMIN`).
#[derive(Debug, Clone)]
pub struct NftCommand {
    program: PathBuf,
    prefix: Vec<String>,
    check: bool,
}

impl NftCommand {
    /// `program` (`nft`, looked for in the `PATH`).
    pub fn new(program: impl Into<PathBuf>) -> Self {
        NftCommand {
            program: program.into(),
            prefix: Vec::new(),
            check: false,
        }
    }

    /// Runs `program` through `wrapper` (`unshare -n`, for the tests).
    pub fn wrapped(mut self, wrapper: &[&str]) -> Self {
        self.prefix = wrapper.iter().map(|word| (*word).to_owned()).collect();
        self
    }

    /// Only checks the scripts (`nft -c`): nothing is changed.
    pub fn check_only(mut self) -> Self {
        self.check = true;
        self
    }

    /// Runs `nft` with `args`, `input` given on its standard input: what it
    /// printed.
    pub async fn output(&self, args: &[&str], input: &str) -> HostrixResult<String> {
        let (program, before) = match self.prefix.split_first() {
            Some((first, rest)) => (PathBuf::from(first), {
                let mut words: Vec<String> = rest.to_vec();
                words.push(self.program.display().to_string());
                words
            }),
            None => (self.program.clone(), Vec::new()),
        };
        let mut child = tokio::process::Command::new(&program)
            .args(&before)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| HostrixError::other(format!("{} cannot run: {e}", program.display())))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(input.as_bytes()).await?;
        }
        let output = child.wait_with_output().await?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(HostrixError::other(format!(
                "nft refused the rules: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    }
}

#[async_trait]
impl Nft for NftCommand {
    async fn run(&self, script: &str) -> HostrixResult<()> {
        let args: &[&str] = if self.check {
            &["-c", "-f", "-"]
        } else {
            &["-f", "-"]
        };
        self.output(args, script).await.map(drop)
    }
}

/// Keeps the scripts instead of running them; can be told to refuse them.
#[derive(Debug, Default)]
pub struct Recorder {
    scripts: Mutex<Vec<String>>,
    refuse: AtomicBool,
}

impl Recorder {
    /// The scripts run, in order.
    pub fn scripts(&self) -> Vec<String> {
        self.scripts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether the next scripts fail (as `nft` without the privilege).
    pub fn refuse(&self, refuse: bool) {
        self.refuse.store(refuse, Ordering::SeqCst);
    }
}

#[async_trait]
impl Nft for Recorder {
    async fn run(&self, script: &str) -> HostrixResult<()> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(HostrixError::other(
                "nft refused the rules: Operation not permitted",
            ));
        }
        self.scripts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(script.to_owned());
        Ok(())
    }
}
