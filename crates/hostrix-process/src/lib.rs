//! # Hostrix hostrix-process
//!
//! Processes, their groups and their ports.
//!
//! - [`Signal`] and [`signal`] / [`signal_group`] send signals to a process
//!   or to a whole process group (an instance and every child it started);
//!   [`alive`] says whether a process still runs (a zombie waiting to be
//!   reaped does not);
//! - [`terminate_group`] stops a group gracefully: `SIGTERM`, a grace
//!   period, then `SIGKILL`;
//! - [`Ports`] hands out the ports of the applications, in the range of
//!   the configuration: never one already given, never one something else
//!   on the server listens on, and the same one again for an instance that
//!   restarts.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::ops::RangeInclusive;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId};
use serde::{Deserialize, Serialize};

/// The signals HOSTRIX sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Signal {
    /// Asks to stop.
    Term,
    /// Stops at once.
    Kill,
    /// Asks to reload.
    Hup,
    /// An interruption (Ctrl-C).
    Int,
    /// Asks to stop and dump.
    Quit,
    /// For the application.
    Usr1,
    /// For the application.
    Usr2,
}

impl Signal {
    /// Its name, as `kill` takes it.
    pub const fn name(self) -> &'static str {
        match self {
            Signal::Term => "TERM",
            Signal::Kill => "KILL",
            Signal::Hup => "HUP",
            Signal::Int => "INT",
            Signal::Quit => "QUIT",
            Signal::Usr1 => "USR1",
            Signal::Usr2 => "USR2",
        }
    }
}

impl std::str::FromStr for Signal {
    type Err = HostrixError;

    fn from_str(text: &str) -> HostrixResult<Self> {
        let name = text.trim().to_ascii_uppercase();
        let name = name.strip_prefix("SIG").unwrap_or(&name);
        Ok(match name {
            "TERM" => Signal::Term,
            "KILL" => Signal::Kill,
            "HUP" => Signal::Hup,
            "INT" => Signal::Int,
            "QUIT" => Signal::Quit,
            "USR1" => Signal::Usr1,
            "USR2" => Signal::Usr2,
            _ => {
                return Err(HostrixError::invalid(format!(
                    "{text:?} is not a signal HOSTRIX sends"
                )));
            }
        })
    }
}

fn kill(args: &[String]) -> bool {
    std::process::Command::new("kill")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn check_pid(pid: u32) -> HostrixResult<()> {
    // 0 and 1 would mean "every process of the group" and "init".
    if pid <= 1 {
        Err(HostrixError::invalid(format!(
            "{pid} is not a process HOSTRIX may signal"
        )))
    } else {
        Ok(())
    }
}

/// Sends `signal` to the process `pid`; answers whether it was delivered.
pub fn signal(pid: u32, signal: Signal) -> HostrixResult<bool> {
    check_pid(pid)?;
    Ok(kill(&[
        format!("-{}", signal.name()),
        "--".into(),
        pid.to_string(),
    ]))
}

/// Sends `signal` to every process of the group `pgid`.
pub fn signal_group(pgid: u32, signal: Signal) -> HostrixResult<bool> {
    check_pid(pgid)?;
    Ok(kill(&[
        format!("-{}", signal.name()),
        "--".into(),
        format!("-{pgid}"),
    ]))
}

/// The state letter of a process in `/proc` (`R`, `S`, `Z`…).
fn proc_state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")?.1.chars().next()
}

/// Whether the process `pid` still runs (a zombie does not).
pub fn alive(pid: u32) -> bool {
    if std::path::Path::new("/proc/self/stat").exists() {
        return proc_state(pid).is_some_and(|s| s != 'Z' && s != 'X');
    }
    kill(&["-0".into(), pid.to_string()])
}

/// The processes of the group `pgid` that still run (Linux).
pub fn group_members(pgid: u32) -> Vec<u32> {
    let mut found: Vec<u32> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| {
                    let rest = stat.rsplit_once(") ")?.1.to_owned();
                    let mut fields = rest.split_whitespace();
                    let state = fields.next()?;
                    let _ppid = fields.next()?;
                    let group: u32 = fields.next()?.parse().ok()?;
                    Some(group == pgid && state != "Z" && state != "X")
                })
                .unwrap_or(false)
        })
        .collect();
    found.sort_unstable();
    found
}

/// How a group ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Every process stopped within the grace period.
    Graceful,
    /// Some had to be killed.
    Killed,
}

/// Stops the group `pgid` (whose leader is `pgid`): `SIGTERM`, then
/// `SIGKILL` after `grace` if anything still runs.
pub async fn terminate_group(pgid: u32, grace: Duration) -> HostrixResult<Ending> {
    let running = || alive(pgid) || !group_members(pgid).is_empty();
    signal_group(pgid, Signal::Term)?;
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if !running() {
            return Ok(Ending::Graceful);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if !running() {
        return Ok(Ending::Graceful);
    }
    signal_group(pgid, Signal::Kill)?;
    for _ in 0..250 {
        if !running() {
            return Ok(Ending::Killed);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(HostrixError::Unavailable(format!(
        "the process group {pgid} did not stop, even killed"
    )))
}

/// Whether nothing listens on `port` of the local address.
pub fn port_is_free(port: u16) -> bool {
    TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// A port given to an instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    /// The port.
    pub port: u16,
    /// The application.
    pub app: AppId,
    /// The instance.
    pub instance: InstanceId,
}

#[derive(Debug, Default)]
struct Book {
    leases: BTreeMap<u16, Lease>,
    /// The last port of each instance, given back when it restarts.
    previous: BTreeMap<InstanceId, u16>,
}

/// Hands out the ports of the applications.
#[derive(Clone)]
pub struct Ports {
    range: RangeInclusive<u16>,
    book: Arc<Mutex<Book>>,
    is_free: Arc<dyn Fn(u16) -> bool + Send + Sync>,
}

impl std::fmt::Debug for Ports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ports")
            .field("range", &self.range)
            .field("leases", &self.lock().leases.len())
            .finish()
    }
}

impl Ports {
    /// Ports in `range`, checked free on the server before they are given.
    pub fn new(range: RangeInclusive<u16>) -> HostrixResult<Self> {
        Self::with_probe(range, port_is_free)
    }

    /// The same, asking `is_free` whether something else uses a port.
    pub fn with_probe(
        range: RangeInclusive<u16>,
        is_free: impl Fn(u16) -> bool + Send + Sync + 'static,
    ) -> HostrixResult<Self> {
        if range.is_empty() || *range.start() == 0 {
            return Err(HostrixError::invalid(format!(
                "the ports of the applications go from {} to {}: not a range",
                range.start(),
                range.end()
            )));
        }
        Ok(Ports {
            range,
            book: Arc::default(),
            is_free: Arc::new(is_free),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A port for `instance` of `app`: the one it had before when it is
    /// still free, else the first free one of the range.
    pub fn lease(&self, app: AppId, instance: InstanceId) -> HostrixResult<u16> {
        let mut book = self.lock();
        if let Some(lease) = book.leases.values().find(|l| l.instance == instance) {
            return Ok(lease.port);
        }
        let usable =
            |book: &Book, port: u16| !book.leases.contains_key(&port) && (self.is_free)(port);
        let port = book
            .previous
            .get(&instance)
            .copied()
            .filter(|port| usable(&book, *port))
            .or_else(|| self.range.clone().find(|port| usable(&book, *port)))
            .ok_or_else(|| {
                HostrixError::LimitExceeded(format!(
                    "every port from {} to {} is taken",
                    self.range.start(),
                    self.range.end()
                ))
            })?;
        book.leases.insert(
            port,
            Lease {
                port,
                app,
                instance,
            },
        );
        book.previous.insert(instance, port);
        Ok(port)
    }

    /// Whether at least `wanted` ports of the range can be given now (it
    /// stops looking once it found them).
    pub fn free_at_least(&self, wanted: usize) -> bool {
        let book = self.lock();
        self.range
            .clone()
            .filter(|port| !book.leases.contains_key(port) && (self.is_free)(*port))
            .take(wanted)
            .count()
            >= wanted
    }

    /// The range the ports are given from.
    pub fn range(&self) -> &RangeInclusive<u16> {
        &self.range
    }

    /// Records a port given before (after a restart of HOSTRIX).
    pub fn restore(&self, lease: Lease) -> HostrixResult<()> {
        if !self.range.contains(&lease.port) {
            return Err(HostrixError::invalid(format!(
                "the port {} is outside the range",
                lease.port
            )));
        }
        let mut book = self.lock();
        match book.leases.get(&lease.port) {
            Some(other) if other.instance != lease.instance => {
                Err(HostrixError::Conflict(format!(
                    "the port {} is already given to {}",
                    lease.port, other.instance
                )))
            }
            _ => {
                book.leases.insert(lease.port, lease);
                book.previous.insert(lease.instance, lease.port);
                Ok(())
            }
        }
    }

    /// Gives back the port of `instance`; answers which it was.
    pub fn release(&self, instance: InstanceId) -> Option<u16> {
        let mut book = self.lock();
        let port = book.leases.values().find(|l| l.instance == instance)?.port;
        book.leases.remove(&port);
        Some(port)
    }

    /// Gives back every port of `app`.
    pub fn release_app(&self, app: AppId) -> Vec<u16> {
        let mut book = self.lock();
        let ports: Vec<u16> = book
            .leases
            .values()
            .filter(|l| l.app == app)
            .map(|l| l.port)
            .collect();
        for port in &ports {
            book.leases.remove(port);
        }
        ports
    }

    /// The ports given, in order.
    pub fn leases(&self) -> Vec<Lease> {
        self.lock().leases.values().copied().collect()
    }
}

#[cfg(test)]
mod tests;
