//! # Hostrix hostrix-firewall
//!
//! The firewall of the server, written with nftables:
//!
//! - everything coming in is dropped but SSH, the ports of the proxy (80
//!   and 443) and what is asked for ([`Policy`]); the replies, the
//!   loopback, the containers' bridge and what IPv4 and IPv6 need (errors,
//!   neighbours, DHCP) pass;
//! - the rules live in a table of their own, `inet hostrix`, replaced as a
//!   whole in one transaction ([`Policy::ruleset`]): never half written,
//!   and Docker's tables or the administrator's are left alone;
//! - SSH is protected twice: each address may open a few connections a
//!   minute (in the kernel), and an address failing to come in too often
//!   (read in the journal of the SSH server) is banned, for longer each
//!   time ([`Guard`]); the bans outlive restarts, the trusted networks are
//!   never banned;
//! - a change of rules never leaves the server worse than it was
//!   ([`safe`]): checked before it is applied, applied in one transaction,
//!   proved to hold, and taken back when it does not, or when nobody
//!   confirms it in time;
//! - what applications may reach of each other is written in a second
//!   table, `inet hostrix_apps` ([`apps`]): an application reaches its own
//!   ports and the services it was given, nothing else;
//! - the rules are run by an [`Nft`]: the `nft` program, or a recorder in
//!   the tests. The real program is tested too, in a network namespace of
//!   its own when the system allows it.
//!
//! It runs in `hostrix-agent`, as root: `hostrixd` and the applications it
//! starts get no privilege over the network.

#![allow(clippy::missing_docs_in_private_items)]

pub mod apps;
mod cidr;
mod guard;
mod nft;
mod rules;
pub mod safe;

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::SharedClock;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

pub use apps::{APPS_TABLE, Segment, Segments};
pub use cidr::{Cidr, canonical};
pub use guard::{Guard, GuardPolicy, GuardState, failure};
pub use nft::{Nft, NftCommand, Recorder};
pub use rules::{Ban, Policy, TABLE, ban_script, unban_script, valid_interface};

/// The program reading the journal of the SSH server, as it is written
/// (`ssh.service` on Debian and Ubuntu, `sshd.service` elsewhere).
pub fn journal_command() -> tokio::process::Command {
    let mut command = tokio::process::Command::new("journalctl");
    command.args([
        "--follow",
        "--lines=0",
        "--output=cat",
        "--unit=ssh.service",
        "--unit=sshd.service",
    ]);
    command
}

/// The firewall: its policy applied, the bans of its guard.
#[derive(Debug)]
pub struct Firewall {
    policy: Policy,
    nft: Arc<dyn Nft>,
    clock: SharedClock,
    guard: Mutex<Guard>,
    state_file: Option<PathBuf>,
}

impl Firewall {
    /// A firewall applying `policy` through `nft`, banning by `guard`.
    pub fn new(
        policy: Policy,
        guard: GuardPolicy,
        nft: Arc<dyn Nft>,
        clock: SharedClock,
    ) -> HostrixResult<Self> {
        let problems = policy.problems();
        if !problems.is_empty() {
            return Err(HostrixError::Config(format!(
                "the firewall: {}",
                problems.join("; ")
            )));
        }
        let guard = Guard::new(guard, policy.trusted.clone());
        Ok(Firewall {
            policy,
            nft,
            clock,
            guard: Mutex::new(guard),
            state_file: None,
        })
    }

    /// Keeps the bans in `file` (JSON), read now if it exists.
    pub fn with_state_file(mut self, file: &Path) -> HostrixResult<Self> {
        let state = match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| {
                HostrixError::Config(format!("{} cannot be read: {e}", file.display()))
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => GuardState::default(),
            Err(error) => return Err(error.into()),
        };
        let guard = std::mem::replace(
            self.guard.get_mut().unwrap_or_else(PoisonError::into_inner),
            Guard::new(GuardPolicy::default(), Vec::new()),
        );
        *self.guard.get_mut().unwrap_or_else(PoisonError::into_inner) = guard.with_state(state);
        self.state_file = Some(file.to_path_buf());
        Ok(self)
    }

    /// What it lets in.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, Guard> {
        self.guard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The bans under way.
    pub fn bans(&self) -> Vec<Ban> {
        self.guard().bans(self.clock.now())
    }

    /// The whole table as it would be applied now.
    pub fn ruleset(&self) -> String {
        let now = self.clock.now();
        let bans = self.guard().bans(now);
        self.policy.ruleset(&bans, now)
    }

    /// Applies the whole table, the bans under way in it.
    pub async fn apply(&self) -> HostrixResult<()> {
        self.nft.run(&self.ruleset()).await
    }

    /// Applies the whole table without ever leaving the server worse than
    /// it was ([`safe::apply`]): checked first, applied in one transaction,
    /// read back (the SSH ports are let in, the rest is dropped), and put
    /// back as it was when that fails.
    pub async fn apply_safely(&self) -> HostrixResult<safe::Outcome> {
        let proof = safe::InPlace {
            nft: self.nft.as_ref(),
            table: TABLE,
            holding: self.policy.must_hold(),
        };
        safe::apply(self.nft.as_ref(), TABLE, &self.ruleset(), &proof).await
    }

    /// What runs the rules.
    pub fn nft(&self) -> &Arc<dyn Nft> {
        &self.nft
    }

    fn save(&self) -> HostrixResult<()> {
        let Some(file) = &self.state_file else {
            return Ok(());
        };
        let state = self.guard().state();
        let text =
            serde_json::to_string_pretty(&state).map_err(|e| HostrixError::other(e.to_string()))?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let new = file.with_extension("json.new");
        std::fs::write(&new, text)?;
        std::fs::rename(&new, file)?;
        Ok(())
    }

    /// Reads one line of the SSH server: the ban made, if any.
    pub async fn observe(&self, line: &str) -> HostrixResult<Option<Ban>> {
        let now = self.clock.now();
        let Some(ban) = self.guard().observe(line, now) else {
            return Ok(None);
        };
        self.save()?;
        if let Some(script) = ban_script(&ban, now) {
            self.nft.run(&script).await?;
        }
        Ok(Some(ban))
    }

    /// Lifts the ban of `address`: whether it had one.
    pub async fn unban(&self, address: IpAddr) -> HostrixResult<bool> {
        let had = self.guard().unban(address);
        self.save()?;
        self.nft.run(&unban_script(canonical(address))).await?;
        Ok(had)
    }

    /// Reads the lines of the SSH server until they end, banning as it
    /// goes; a ban `nft` refuses is logged, and the reading goes on.
    pub async fn follow<R: AsyncBufRead + Unpin>(&self, reader: R) -> HostrixResult<()> {
        let mut lines = reader.lines();
        while let Some(line) = lines.next_line().await? {
            match self.observe(&line).await {
                Ok(Some(ban)) => tracing::warn!(
                    address = %ban.address,
                    until = %ban.until,
                    offence = ban.offence,
                    "SSH: too many failures, address banned"
                ),
                Ok(None) => {}
                Err(error) => tracing::error!(%error, "SSH: the ban could not be applied"),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
