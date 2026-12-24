//! Where one comes in a private network from outside: a port of the server,
//! and the machines behind it.
//!
//! A connection goes to the machine that answers and has the fewest; one
//! that no longer does is left out until it answers again. In UDP, who sends
//! keeps the same machine.

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Result};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hostrix_contracts::cloud::{Entrance, Protocol, ResourceId};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};

use super::gate::{Exchange, Gate, Stream};

/// How often the machines are asked whether they answer.
const ROUND: Duration = Duration::from_secs(5);
/// How long an answer is waited for.
const ANSWER: Duration = Duration::from_secs(3);
/// How many connections, or exchanges of UDP, an entrance has at once.
const AT_ONCE: usize = 2048;
/// After how long an exchange of UDP where nothing is said is over.
const QUIET: Duration = Duration::from_secs(180);

/// A machine behind an entrance.
#[derive(Debug)]
pub(crate) struct Target {
    pub(crate) id: ResourceId,
    pub(crate) address: Ipv4Addr,
    /// Whether it answered, the last time it was asked.
    up: AtomicBool,
    /// Whether it was asked at all.
    asked: AtomicBool,
    /// How many connections it has.
    has: AtomicUsize,
}

impl Target {
    /// It was asked: whether it answers.
    fn answers(&self, up: bool) {
        self.up.store(up, Ordering::Relaxed);
        self.asked.store(true, Ordering::Relaxed);
    }
}

/// One more connection of a machine, for as long as this is held.
struct One(Arc<Target>);

impl One {
    fn of(target: &Arc<Target>) -> Self {
        target.has.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(target))
    }
}

impl Drop for One {
    fn drop(&mut self) {
        self.0.has.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What an entrance is now, which may change without closing it.
struct Now {
    entrance: Entrance,
    gate: Gate,
    targets: Vec<Arc<Target>>,
}

struct Shared {
    now: Mutex<Now>,
    /// Why it is not open.
    trouble: Mutex<Option<String>>,
    /// Whose turn it is, among those that have as many.
    turn: AtomicUsize,
}

/// An entrance that is open, until this is dropped.
pub(crate) struct Door {
    shared: Arc<Shared>,
    running: AbortHandle,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.running.abort();
    }
}

impl Door {
    /// Opens it; `behind`: the machines, by their address.
    pub(crate) fn open(entrance: Entrance, gate: Gate, behind: &[(ResourceId, Ipv4Addr)]) -> Self {
        let shared = Arc::new(Shared {
            now: Mutex::new(Now {
                entrance,
                gate,
                targets: Vec::new(),
            }),
            trouble: Mutex::new(Some("it is being opened".into())),
            turn: AtomicUsize::new(0),
        });
        shared.lead(behind);
        let running = tokio::spawn(run(Arc::clone(&shared))).abort_handle();
        Self { shared, running }
    }

    /// Makes it this one, when that is where it is already.
    pub(crate) fn becomes(
        &self,
        entrance: &Entrance,
        gate: &Gate,
        behind: &[(ResourceId, Ipv4Addr)],
    ) -> bool {
        {
            let mut now = self.shared.now();
            let same = now.entrance.listen == entrance.listen
                && now.entrance.protocol == entrance.protocol
                && now.gate.address() == gate.address();
            if !same {
                return false;
            }
            now.entrance = entrance.clone();
        }
        self.shared.lead(behind);
        true
    }

    /// Why it is not open; and whether each machine answers (none: nobody
    /// knows, in UDP or before it is asked).
    pub(crate) fn is(&self) -> (Option<String>, Vec<(ResourceId, Option<bool>)>) {
        let trouble = self.shared.trouble.lock();
        let trouble = trouble.unwrap_or_else(PoisonError::into_inner).clone();
        let now = self.shared.now();
        let known = now.entrance.protocol == Protocol::Tcp;
        let targets = now.targets.iter();
        let targets = targets.map(|t| {
            let asked = known && t.asked.load(Ordering::Relaxed);
            (t.id, asked.then(|| t.up.load(Ordering::Relaxed)))
        });
        (trouble, targets.collect())
    }
}

impl Shared {
    fn now(&self) -> std::sync::MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Leads to these machines; those it led to already stay as they are.
    fn lead(&self, behind: &[(ResourceId, Ipv4Addr)]) {
        let mut now = self.now();
        let before = std::mem::take(&mut now.targets);
        let kept = |(id, address): &(ResourceId, Ipv4Addr)| {
            let same = before.iter().find(|t| t.id == *id && t.address == *address);
            same.cloned().unwrap_or_else(|| {
                Arc::new(Target {
                    id: *id,
                    address: *address,
                    // Tried, for as long as nobody knows.
                    up: AtomicBool::new(true),
                    asked: AtomicBool::new(false),
                    has: AtomicUsize::new(0),
                })
            })
        };
        now.targets = behind.iter().map(kept).collect();
    }

    fn says(&self, trouble: Option<String>) {
        let mut said = self.trouble.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(trouble), true) = (&trouble, *said != trouble) {
            let now = self.now();
            tracing::warn!(entrance = %now.entrance.name, listen = %now.entrance.listen, %trouble,
                "an entrance is not open");
        }
        *said = trouble;
    }

    /// Whether who comes from there may come in.
    fn lets(&self, who: SocketAddr) -> bool {
        self.now().entrance.lets(who.ip())
    }

    /// The machine whose turn it is, among those not tried yet: one that
    /// answers, with the fewest connections.
    fn choose(&self, tried: &HashSet<ResourceId>) -> Option<(Gate, Arc<Target>, u16)> {
        let now = self.now();
        let turn = self.turn.fetch_add(1, Ordering::Relaxed);
        let many = now.targets.len().max(1);
        let targets = now.targets.iter().enumerate();
        let left = targets.filter(|(_, target)| !tried.contains(&target.id));
        let (_, target) = left.min_by_key(|(i, target)| {
            let down = !target.up.load(Ordering::Relaxed);
            let has = target.has.load(Ordering::Relaxed);
            (down, has, (i + many - turn % many) % many)
        })?;
        Some((now.gate.clone(), Arc::clone(target), now.entrance.port))
    }

    /// A connection to one of the machines.
    async fn reach(&self) -> Option<(Stream, One)> {
        let mut tried = HashSet::new();
        while let Some((gate, target, port)) = self.choose(&tried) {
            tried.insert(target.id);
            let one = One::of(&target);
            let opened = gate.connect((target.address, port));
            if let Ok(Ok(stream)) = tokio::time::timeout(ANSWER, opened).await {
                target.answers(true);
                return Some((stream, one));
            }
            target.answers(false);
        }
        None
    }
}

async fn run(shared: Arc<Shared>) {
    let (listen, protocol) = {
        let now = shared.now();
        (now.entrance.listen, now.entrance.protocol)
    };
    let mut wait = Duration::from_millis(200);
    loop {
        let ended = match protocol {
            Protocol::Udp => exchanges(&shared, listen).await,
            _ => connections(&shared, listen).await,
        };
        // The one it takes the place of may not have ended yet.
        if let (Err(error), true) = (ended, wait > Duration::from_millis(200)) {
            shared.says(Some(match error.kind() {
                ErrorKind::AddrInUse => format!("something else is at {listen} already"),
                ErrorKind::AddrNotAvailable => format!("this server does not have {}", listen.ip()),
                ErrorKind::PermissionDenied => format!("hostrixd may not listen on {listen}"),
                _ => error.to_string(),
            }));
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(ROUND);
    }
}

async fn connections(shared: &Arc<Shared>, listen: SocketAddr) -> Result<()> {
    let listener = TcpListener::bind(listen).await?;
    shared.says(None);
    // They end with the entrance.
    let mut all = JoinSet::new();
    let mut asking = JoinSet::new();
    let mut round = tokio::time::interval(ROUND);
    loop {
        tokio::select! {
            came = listener.accept() => match came {
                Ok((client, who)) if all.len() < AT_ONCE && shared.lets(who) => {
                    let shared = Arc::clone(shared);
                    all.spawn(async move { pass(&shared, client).await });
                }
                Ok(_) => {}
                // No more files, for a moment.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some(_) = all.join_next() => {}
            Some(_) = asking.join_next() => {}
            _ = round.tick(), if asking.is_empty() => {
                let shared = Arc::clone(shared);
                asking.spawn(async move { ask(&shared).await });
            }
        }
    }
}

/// Carries one connection.
async fn pass(shared: &Shared, mut client: TcpStream) {
    let Some((mut machine, _one)) = shared.reach().await else {
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = copy_bidirectional(&mut client, &mut machine).await;
}

/// Asks each machine whether it answers.
async fn ask(shared: &Shared) {
    let (gate, port, targets) = {
        let now = shared.now();
        (now.gate.clone(), now.entrance.port, now.targets.clone())
    };
    let mut all = JoinSet::new();
    for target in targets {
        let gate = gate.clone();
        all.spawn(async move {
            let opened = tokio::time::timeout(ANSWER, gate.connect((target.address, port)));
            let up = matches!(opened.await, Ok(Ok(_)));
            target.answers(up);
        });
    }
    while all.join_next().await.is_some() {}
}

async fn exchanges(shared: &Arc<Shared>, listen: SocketAddr) -> Result<()> {
    let socket = Arc::new(UdpSocket::bind(listen).await?);
    shared.says(None);
    let mut all = JoinSet::new();
    let mut known: HashMap<SocketAddr, mpsc::Sender<Vec<u8>>> = HashMap::new();
    let mut buffer = vec![0; 65_536];
    loop {
        tokio::select! {
            came = socket.recv_from(&mut buffer) => {
                // Who sent it no longer listens: said here, about another.
                let Ok((length, who)) = came else { continue };
                if !shared.lets(who) {
                    continue;
                }
                let said = buffer[..length].to_vec();
                let said = match known.get(&who) {
                    Some(one) => match one.try_send(said) {
                        Err(mpsc::error::TrySendError::Closed(said)) => said,
                        _ => continue,
                    },
                    None => said,
                };
                if all.len() >= AT_ONCE {
                    continue;
                }
                let Some((gate, target, port)) = shared.choose(&HashSet::new()) else {
                    continue;
                };
                let Ok(machine) = gate.exchange() else { continue };
                let (sends, comes) = mpsc::channel(64);
                let _ = sends.try_send(said);
                known.insert(who, sends);
                let (socket, one) = (Arc::clone(&socket), One::of(&target));
                all.spawn(async move {
                    talk(&socket, who, machine, (target.address, port), comes).await;
                    drop(one);
                    who
                });
            }
            Some(over) = all.join_next() => {
                if let Ok(who) = over && known.get(&who).is_some_and(mpsc::Sender::is_closed) {
                    known.remove(&who);
                }
            }
        }
    }
}

/// Carries what `who` and a machine say to each other, until they are quiet.
async fn talk(
    socket: &UdpSocket,
    who: SocketAddr,
    mut machine: Exchange,
    at: (Ipv4Addr, u16),
    mut comes: mpsc::Receiver<Vec<u8>>,
) {
    let mut last = Instant::now();
    loop {
        tokio::select! {
            Some(said) = comes.recv() => machine.send(at, &said),
            Some(answer) = machine.receive() => {
                let _ = socket.send_to(&answer, who).await;
            }
            () = tokio::time::sleep_until((last + QUIET).into()) => return,
        }
        last = Instant::now();
    }
}
