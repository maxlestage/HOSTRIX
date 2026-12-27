//! WireGuard, by which a phone, a computer or another network is in a
//! private network from anywhere.
//!
//! No card of the kernel, no privilege: one port in UDP for all the
//! networks. Each network has a key of its own, by which what comes is
//! known to be for it. A device is then a machine like the others for the
//! router: its packets come and go by a [`Wire`], and the rules apply.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use boringtun::noise::handshake::parse_handshake_anon;
use boringtun::noise::rate_limiter::RateLimiter;
use boringtun::noise::{Packet, Tunn, TunnResult};
use boringtun::x25519::{PublicKey, StaticSecret};
use hmac::{Hmac, KeyInit, Mac};
use hostrix_contracts::cloud::{Peer, ResourceId, VpnKey, Wire};
use hostrix_contracts::prelude::*;
use sha2::Sha256;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::router::{HEADER, MTU, ROUTER};

/// The longest packet of a device: what WireGuard adds holds with it in one
/// of the internet.
pub(crate) const NARROW: usize = 1420;
/// What WireGuard adds to a packet, at most; and its longest message.
const MORE: usize = 148;
/// How often the timers of WireGuard are looked at.
const TICK: Duration = Duration::from_millis(250);
/// How often one says to the other network that one is there.
const ALIVE: u16 = 25;
/// How often the address of another network is looked for again.
const AGAIN: Duration = Duration::from_secs(60);
/// How many handshakes a second a network answers before it asks who is there.
const HANDSHAKES: u64 = 100;
/// How many packets of a device wait to be read.
const WAITING: usize = 1024;

/// Where the devices come in.
#[derive(Debug, Clone)]
pub struct VpnSettings {
    /// What the keys of the networks are made of; kept, the devices know
    /// them again.
    pub secret: [u8; 32],
    /// Where the devices find this server (`cloud.example.com:51820`).
    pub address: String,
    /// Where it listens, in UDP.
    pub listen: SocketAddr,
}

/// The networks that have devices, and what comes to the port.
pub(crate) struct Vpn {
    settings: VpnSettings,
    networks: RwLock<HashMap<ResourceId, Network>>,
    /// The devices, by the number WireGuard says in each packet.
    numbers: RwLock<HashMap<u32, Arc<Device>>>,
    line: Arc<Line>,
    running: OnceLock<AbortHandle>,
}

/// The port, once it is open.
struct Line {
    socket: RwLock<Option<Arc<UdpSocket>>>,
    trouble: Mutex<Option<String>>,
}

impl Line {
    /// The same address, as the port sends to it; none: it does not.
    fn fits(&self, at: SocketAddr) -> Option<SocketAddr> {
        let socket = self.socket.read().unwrap_or_else(PoisonError::into_inner);
        let wide = socket.as_ref()?.local_addr().ok()?.is_ipv6();
        match (at.ip(), wide) {
            (IpAddr::V4(ip), true) => Some((ip.to_ipv6_mapped(), at.port()).into()),
            (IpAddr::V6(_), false) => None,
            _ => Some(at),
        }
    }
}

struct Network {
    key: StaticSecret,
    public: PublicKey,
    limiter: Arc<RateLimiter>,
    devices: HashMap<VpnKey, Arc<Device>>,
}

/// A device: the end of its tunnel.
pub(crate) struct Device {
    peer: Peer,
    number: u32,
    mac: [u8; 6],
    tunnel: Mutex<Tunn>,
    /// Where it was heard from last.
    at: Mutex<Option<SocketAddr>>,
    asked: Mutex<Option<Instant>>,
    line: Arc<Line>,
    sends: mpsc::Sender<Vec<u8>>,
    comes: tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is to be sent.
fn packet(said: TunnResult<'_>) -> Option<Vec<u8>> {
    match said {
        TunnResult::WriteToNetwork(packet) => Some(packet.to_vec()),
        _ => None,
    }
}

/// A key of a device, and what it is known by.
pub(crate) fn pair() -> HostrixResult<(VpnKey, VpnKey)> {
    let mut key = [0; 32];
    getrandom::fill(&mut key)
        .map_err(|e| HostrixError::other(format!("no randomness for a key: {e}")))?;
    let key = StaticSecret::from(key);
    let public = PublicKey::from(&key);
    Ok((VpnKey(key.to_bytes()), VpnKey(public.to_bytes())))
}

impl Vpn {
    /// Listens for the devices, for as long as this is held.
    pub(crate) fn new(settings: VpnSettings) -> Arc<Self> {
        let line = Arc::new(Line {
            socket: RwLock::default(),
            trouble: Mutex::new(Some("it is being opened".into())),
        });
        let listen = settings.listen;
        let this = Arc::new(Self {
            settings,
            networks: RwLock::default(),
            numbers: RwLock::default(),
            line: Arc::clone(&line),
            running: OnceLock::new(),
        });
        // Once it is whole: what listens stops as soon as this is no more,
        // and would take one still being made for one that is gone.
        let running = tokio::spawn(run(Arc::downgrade(&this), line, listen));
        let _ = this.running.set(running.abort_handle());
        this
    }

    /// Where the devices find this server.
    pub(crate) fn address(&self) -> &str {
        &self.settings.address
    }

    /// Why nobody comes by there.
    pub(crate) fn trouble(&self) -> Option<String> {
        held(&self.line.trouble).clone()
    }

    fn key(&self, network: ResourceId) -> StaticSecret {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.settings.secret)
            .unwrap_or_else(|_| unreachable!());
        mac.update(b"hostrix private network\n");
        mac.update(network.as_uuid().as_bytes());
        let key: [u8; 32] = mac.finalize().into_bytes().into();
        StaticSecret::from(key)
    }

    /// What a network is known by.
    pub(crate) fn public(&self, network: ResourceId) -> VpnKey {
        VpnKey(PublicKey::from(&self.key(network)).to_bytes())
    }

    /// The end of the tunnel of a device; the one before, when it is the
    /// same.
    pub(crate) fn device(&self, network: ResourceId, peer: &Peer, mac: [u8; 6]) -> Arc<Device> {
        let mut networks = self
            .networks
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let of = networks.entry(network).or_insert_with(|| {
            let key = self.key(network);
            let public = PublicKey::from(&key);
            Network {
                limiter: Arc::new(RateLimiter::new(&public, HANDSHAKES)),
                key,
                public,
                devices: HashMap::new(),
            }
        });
        if let Some(device) = of.devices.get(&peer.key).filter(|d| d.peer == *peer) {
            return Arc::clone(device);
        }
        let mut numbers = self.numbers.write().unwrap_or_else(PoisonError::into_inner);
        // Of 24 bits: WireGuard keeps the rest to itself.
        let number = (1..1 << 24).find(|n| !numbers.contains_key(n));
        let number = number.unwrap_or_default();
        let alive = peer.endpoint.is_some().then_some(ALIVE);
        let (sends, comes) = mpsc::channel(WAITING);
        let device = Arc::new(Device {
            tunnel: Mutex::new(Tunn::new(
                of.key.clone(),
                PublicKey::from(peer.key.0),
                None,
                alive,
                number,
                Some(Arc::clone(&of.limiter)),
            )),
            peer: peer.clone(),
            number,
            mac,
            at: Mutex::new(None),
            asked: Mutex::new(None),
            line: Arc::clone(&self.line),
            sends,
            comes: tokio::sync::Mutex::new(comes),
        });
        if let Some(before) = of.devices.insert(peer.key, Arc::clone(&device)) {
            numbers.remove(&before.number);
        }
        numbers.insert(number, Arc::clone(&device));
        device
    }

    /// Forgets those that are no more.
    pub(crate) fn keep(&self, there: impl Fn(ResourceId, &Peer) -> bool) {
        let mut networks = self
            .networks
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let mut numbers = self.numbers.write().unwrap_or_else(PoisonError::into_inner);
        for (id, network) in networks.iter_mut() {
            network.devices.retain(|_, device| {
                let stays = there(*id, &device.peer);
                if !stays {
                    numbers.remove(&device.number);
                }
                stays
            });
        }
        networks.retain(|_, network| !network.devices.is_empty());
    }

    /// How long ago a device said something, and from where.
    pub(crate) fn seen(&self, network: ResourceId, key: &VpnKey) -> Option<(Duration, SocketAddr)> {
        let networks = self.networks.read().unwrap_or_else(PoisonError::into_inner);
        let device = networks.get(&network)?.devices.get(key)?;
        let ago = held(&device.tunnel).time_since_last_handshake()?;
        let at = (*held(&device.at))?;
        Some((ago, (at.ip().to_canonical(), at.port()).into()))
    }

    /// What came to the port.
    fn receive(&self, socket: &UdpSocket, from: SocketAddr, came: &[u8], buffer: &mut [u8]) {
        let device = match Tunn::parse_incoming_packet(came) {
            Ok(Packet::HandshakeInit(_)) => self.greeted(socket, from, came, buffer),
            Ok(
                Packet::HandshakeResponse(_) | Packet::PacketCookieReply(_) | Packet::PacketData(_),
            ) => {
                // They all say the number in the same place, but the answer
                // to a handshake.
                let at = if came[0] == 2 { 8..12 } else { 4..8 };
                let number = came.get(at).and_then(|n| n.try_into().ok());
                let number = u32::from_le_bytes(number.unwrap_or_default()) >> 8;
                let numbers = self.numbers.read().unwrap_or_else(PoisonError::into_inner);
                numbers.get(&number).cloned()
            }
            Err(_) => None,
        };
        if let Some(device) = device {
            device.receive(socket, from, came, buffer);
        }
    }

    /// The device that says hello, by the network whose key it knows.
    fn greeted(
        &self,
        socket: &UdpSocket,
        from: SocketAddr,
        came: &[u8],
        buffer: &mut [u8],
    ) -> Option<Arc<Device>> {
        let networks = self.networks.read().unwrap_or_else(PoisonError::into_inner);
        for network in networks.values() {
            let verified = network.limiter.verify_packet(Some(from.ip()), came, buffer);
            match verified {
                Ok(Packet::HandshakeInit(hello)) => {
                    let who = parse_handshake_anon(&network.key, &network.public, &hello).ok()?;
                    let key = VpnKey(who.peer_static_public);
                    return network.devices.get(&key).cloned();
                }
                // Too many at once: it says again that it is there.
                Err(TunnResult::WriteToNetwork(cookie)) => {
                    let _ = socket.try_send_to(cookie, from);
                    return None;
                }
                // For another network.
                _ => {}
            }
        }
        None
    }

    fn tick(&self, socket: &UdpSocket, buffer: &mut [u8]) {
        let networks = self.networks.read().unwrap_or_else(PoisonError::into_inner);
        for network in networks.values() {
            for device in network.devices.values() {
                device.tick(socket, buffer);
            }
        }
    }

    fn reset(&self) {
        let networks = self.networks.read().unwrap_or_else(PoisonError::into_inner);
        networks.values().for_each(|n| n.limiter.reset_count());
    }
}

impl Drop for Vpn {
    fn drop(&mut self) {
        if let Some(running) = self.running.get() {
            running.abort();
        }
    }
}

async fn run(vpn: std::sync::Weak<Vpn>, line: Arc<Line>, listen: SocketAddr) {
    let socket = loop {
        match UdpSocket::bind(listen).await {
            Ok(socket) => break Arc::new(socket),
            Err(error) => {
                let trouble = format!("{listen}, in UDP: {error}");
                if held(&line.trouble).as_ref() != Some(&trouble) {
                    tracing::warn!(%trouble, "no VPN");
                }
                *held(&line.trouble) = Some(trouble);
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    };
    *line.socket.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&socket));
    *held(&line.trouble) = None;
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (mut came, mut buffer) = (vec![0; 65_536], vec![0; 65_536]);
    let mut ticks = 0u32;
    loop {
        tokio::select! {
            heard = socket.recv_from(&mut came) => {
                let Ok((length, from)) = heard else { continue };
                let Some(vpn) = vpn.upgrade() else { return };
                vpn.receive(&socket, from, &came[..length], &mut buffer);
            }
            _ = tick.tick() => {
                let Some(vpn) = vpn.upgrade() else { return };
                vpn.tick(&socket, &mut buffer);
                ticks = ticks.wrapping_add(1);
                if ticks.is_multiple_of(4) {
                    vpn.reset();
                }
            }
        }
    }
}

impl Device {
    fn receive(&self, socket: &UdpSocket, from: SocketAddr, came: &[u8], buffer: &mut [u8]) {
        let mut tunnel = held(&self.tunnel);
        let mut said = tunnel.decapsulate(Some(from.ip()), came, buffer);
        if !matches!(said, TunnResult::Err(_)) {
            // It moves, from one network of the phone to another.
            *held(&self.at) = Some(from);
        }
        loop {
            match said {
                TunnResult::WriteToNetwork(packet) => {
                    let _ = socket.try_send_to(packet, from);
                }
                TunnResult::WriteToTunnelV4(packet, _) => {
                    // Too much at once is lost, as on any network.
                    let _ = self.sends.try_send(packet.to_vec());
                    return;
                }
                _ => return,
            }
            // What waited for the tunnel.
            said = tunnel.decapsulate(None, &[], buffer);
        }
    }

    fn tick(self: &Arc<Self>, socket: &UdpSocket, buffer: &mut [u8]) {
        let at = *held(&self.at);
        if let TunnResult::WriteToNetwork(packet) = held(&self.tunnel).update_timers(buffer)
            && let Some(at) = at
        {
            let _ = socket.try_send_to(packet, at);
        }
        let quiet = held(&self.tunnel)
            .time_since_last_handshake()
            .is_none_or(|ago| ago > Duration::from_secs(180));
        if quiet {
            self.look();
        }
    }

    /// Looks for the address of another network, and says that one is there.
    fn look(self: &Arc<Self>) {
        let Some(endpoint) = self.peer.endpoint.clone() else {
            return;
        };
        {
            let mut asked = held(&self.asked);
            if asked.is_some_and(|asked| asked.elapsed() < AGAIN) && held(&self.at).is_some() {
                return;
            }
            if asked.is_some_and(|asked| asked.elapsed() < Duration::from_secs(5)) {
                return;
            }
            *asked = Some(Instant::now());
        }
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let Ok(mut found) = tokio::net::lookup_host(&endpoint).await else {
                return;
            };
            let Some(at) = found.find_map(|at| this.line.fits(at)) else {
                return;
            };
            *held(&this.at) = Some(at);
            let mut buffer = [0; MORE];
            let mut tunnel = held(&this.tunnel);
            let hello = packet(tunnel.format_handshake_initiation(&mut buffer, false));
            drop(tunnel);
            this.write(hello);
        });
    }

    fn write(&self, packet: Option<Vec<u8>>) {
        let socket = self.line.socket.read();
        let socket = socket.unwrap_or_else(PoisonError::into_inner);
        if let (Some(socket), Some(at), Some(packet)) = (&*socket, *held(&self.at), packet) {
            let _ = socket.try_send_to(&packet, at);
        }
    }
}

#[async_trait]
impl Wire for Device {
    async fn receive(&self, frame: &mut Vec<u8>) -> std::io::Result<()> {
        let packet = self.comes.lock().await.recv().await;
        let packet = packet.ok_or(std::io::ErrorKind::BrokenPipe)?;
        frame.clear();
        frame.extend(ROUTER.0);
        frame.extend(self.mac);
        frame.extend([0x08, 0x00]);
        frame.extend(packet);
        Ok(())
    }

    fn send(&self, frame: &[u8]) {
        let (Some([0x08, 0x00]), Some(packet)) = (frame.get(12..HEADER), frame.get(HEADER..))
        else {
            return;
        };
        let mut buffer = [0; MTU + MORE];
        let said = self::packet(held(&self.tunnel).encapsulate(packet, &mut buffer));
        self.write(said);
    }
}
