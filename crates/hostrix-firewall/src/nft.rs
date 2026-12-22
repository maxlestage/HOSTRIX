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
    /// Checks `script` as the kernel would take it, changing nothing.
    async fn check(&self, script: &str) -> HostrixResult<()>;
    /// The table `name` as it is in place, written as a script that makes
    /// it again; `None` when it is not there.
    async fn table(&self, name: &str) -> HostrixResult<Option<String>>;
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

    async fn check(&self, script: &str) -> HostrixResult<()> {
        self.output(&["-c", "-f", "-"], script).await.map(drop)
    }

    async fn table(&self, name: &str) -> HostrixResult<Option<String>> {
        // Without the counters and the time left of each element: what
        // makes the table again, not what it has seen.
        match self
            .output(&["-s", "list", "table", "inet", name], "")
            .await
        {
            Ok(listed) => Ok(Some(listed)),
            Err(error) if error.to_string().contains("No such file or directory") => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Stands for the kernel in the tests: keeps the scripts instead of
/// running them, and what each table holds since it was last replaced as
/// a whole. Can be told to refuse scripts.
#[derive(Debug, Default)]
pub struct Recorder {
    scripts: Mutex<Vec<String>>,
    tables: Mutex<std::collections::BTreeMap<String, String>>,
    refuse: AtomicBool,
    refused: Mutex<Vec<String>>,
}

/// The tables `script` names (`inet <name>`), in order, once each.
fn tables_of(script: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut words = script.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if word == "inet"
            && let Some(name) = words.peek()
        {
            let name = name.trim_end_matches(['{', ';']).to_owned();
            if !name.is_empty() && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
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

    /// From now on, a script holding `text` is refused, checked or run
    /// (as a rule the kernel does not take).
    pub fn refuse_holding(&self, text: &str) {
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(text.to_owned());
    }

    fn refusal(&self, script: &str) -> Option<HostrixError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Some(HostrixError::other(
                "nft refused the rules: Operation not permitted",
            ));
        }
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|text| script.contains(text.as_str()))
            .map(|text| {
                HostrixError::other(format!("nft refused the rules: `{text}` is not taken"))
            })
    }
}

#[async_trait]
impl Nft for Recorder {
    async fn run(&self, script: &str) -> HostrixResult<()> {
        if let Some(refused) = self.refusal(script) {
            return Err(refused);
        }
        self.scripts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(script.to_owned());
        let mut tables = self
            .tables
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for name in tables_of(script) {
            // The table replaced as a whole: what it holds is what follows.
            let replaced = format!("table inet {name}\ndelete table inet {name}\n");
            match script.split_once(&replaced) {
                Some((_, rest)) if rest.trim().is_empty() => {
                    tables.remove(&name);
                }
                Some((_, rest)) => {
                    tables.insert(name, rest.to_owned());
                }
                None => {
                    let held = tables.entry(name).or_default();
                    held.push_str(script);
                }
            }
        }
        Ok(())
    }

    async fn check(&self, script: &str) -> HostrixResult<()> {
        self.refusal(script).map_or(Ok(()), Err)
    }

    async fn table(&self, name: &str) -> HostrixResult<Option<String>> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(HostrixError::other(
                "nft refused the rules: Operation not permitted",
            ));
        }
        Ok(self
            .tables
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned())
    }
}
