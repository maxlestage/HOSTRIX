//! What HOSTRIX itself says and hears in a private network: the connections
//! it opens to the machines, for who comes in from outside.
//!
//! No socket of the server reaches a private network. So there is a TCP of
//! our own here (smoltcp), which speaks from the address of the router; its
//! packets go through the same cards as the others.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::poll_fn;
use std::io::{Error, ErrorKind, Result};
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::{Duration as Wait, Instant as At};
use smoltcp::wire::{
    HardwareAddress, IpAddress, IpCidr, IpProtocol, Ipv4Packet, UdpPacket, UdpRepr,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Notify, mpsc};

use super::router::{MTU, ip_packet};
use super::vpn::NARROW;

/// The ports it speaks from.
const PORTS: std::ops::RangeInclusive<u16> = 20_000..=60_999;
/// What is kept of a connection each way.
const BUFFER: usize = 64 * 1024;
/// How many packets wait to be read, at most.
const WAITING: usize = 4096;
/// How long a machine that no longer answers is waited for.
const SILENCE: Wait = Wait::from_secs(120);

/// Gives a packet to the machine that has this address.
type Send = Box<dyn Fn(Ipv4Addr, &[u8]) + std::marker::Send + Sync>;

/// What HOSTRIX is in a network. It ends with its last clone, and that of
/// its last connection.
#[derive(Clone)]
pub(crate) struct Gate(Arc<Shared>);

struct Shared {
    address: Ipv4Addr,
    began: Instant,
    state: Mutex<State>,
    wake: Notify,
    send: Send,
}

struct State {
    all: Interface,
    sockets: SocketSet<'static>,
    line: Line,
    ports: HashSet<u16>,
    next: u16,
    /// The connections nobody holds any more, until they are over.
    left: Vec<(SocketHandle, u16)>,
    /// Who hears what comes to a port, in UDP.
    heard: HashMap<u16, mpsc::Sender<Vec<u8>>>,
}

/// The packets that wait, each way.
#[derive(Default)]
struct Line {
    read: VecDeque<Vec<u8>>,
    written: Vec<Vec<u8>>,
}

struct Read(Vec<u8>);

struct Written<'a>(&'a mut Vec<Vec<u8>>);

impl RxToken for Read {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Written<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, f: F) -> R {
        let mut packet = vec![0; length];
        let done = f(&mut packet);
        self.0.push(packet);
        done
    }
}

impl Device for Line {
    type RxToken<'a> = Read;
    type TxToken<'a> = Written<'a>;

    fn receive(&mut self, _: At) -> Option<(Read, Written<'_>)> {
        let packet = self.read.pop_front()?;
        Some((Read(packet), Written(&mut self.written)))
    }

    fn transmit(&mut self, _: At) -> Option<Written<'_>> {
        Some(Written(&mut self.written))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut about = DeviceCapabilities::default();
        about.medium = Medium::Ip;
        // What a device takes too.
        about.max_transmission_unit = NARROW;
        about
    }
}

impl Gate {
    /// What speaks from `address`, whose packets `send` carries.
    pub(crate) fn new(
        address: Ipv4Addr,
        send: impl Fn(Ipv4Addr, &[u8]) + std::marker::Send + Sync + 'static,
    ) -> Self {
        let mut line = Line::default();
        let mut about = Config::new(HardwareAddress::Ip);
        // Where the numbers of the connections begin is not to be guessed.
        about.random_seed = uuid::Uuid::now_v7().as_u64_pair().1;
        let mut all = Interface::new(about, &mut line, At::ZERO);
        all.update_ip_addrs(|addresses| {
            // Everyone is one step away.
            let _ = addresses.push(IpCidr::new(IpAddress::Ipv4(address), 0));
        });
        let seed = uuid::Uuid::now_v7().as_u64_pair().1;
        let many = u64::from(PORTS.end() - PORTS.start());
        let gate = Self(Arc::new(Shared {
            address,
            began: Instant::now(),
            state: Mutex::new(State {
                all,
                sockets: SocketSet::new(Vec::new()),
                line,
                ports: HashSet::new(),
                next: PORTS.start() + u16::try_from(seed % many).unwrap_or_default(),
                left: Vec::new(),
                heard: HashMap::new(),
            }),
            wake: Notify::new(),
            send: Box::new(send),
        }));
        tokio::spawn(carry(Arc::downgrade(&gate.0)));
        gate
    }

    /// Where it speaks from.
    pub(crate) fn address(&self) -> Ipv4Addr {
        self.0.address
    }

    /// Whether a packet for this port may be for it.
    pub(crate) fn hears(port: u16) -> bool {
        PORTS.contains(&port)
    }

    /// A packet that a machine sent to it.
    pub(crate) fn receive(&self, packet: &[u8]) {
        let mut state = self.0.state();
        let Ok(read) = Ipv4Packet::new_checked(packet) else {
            return;
        };
        if read.next_header() == IpProtocol::Udp {
            let Ok(udp) = UdpPacket::new_checked(read.payload()) else {
                return;
            };
            if let Some(heard) = state.heard.get(&udp.dst_port()) {
                // Too much at once is lost, as on any network.
                let _ = heard.try_send(udp.payload().to_vec());
            }
            return;
        }
        if state.line.read.len() < WAITING {
            state.line.read.push_back(packet.to_vec());
            drop(state);
            self.0.wake.notify_one();
        }
    }

    /// Opens a connection to a machine.
    pub(crate) async fn connect(&self, to: (Ipv4Addr, u16)) -> Result<Stream> {
        let stream = {
            let mut state = self.0.state();
            let State {
                all,
                sockets,
                ports,
                next,
                ..
            } = &mut *state;
            let port = free(ports, next)?;
            let buffer = || tcp::SocketBuffer::new(vec![0; BUFFER]);
            let mut socket = tcp::Socket::new(buffer(), buffer());
            socket.set_nagle_enabled(false);
            socket.set_timeout(Some(SILENCE));
            socket.set_keep_alive(Some(SILENCE / 4));
            socket
                .connect(all.context(), (IpAddress::Ipv4(to.0), to.1), port)
                .map_err(|e| Error::other(e.to_string()))?;
            ports.insert(port);
            Stream {
                gate: self.clone(),
                port,
                handle: sockets.add(socket),
            }
        };
        self.0.wake.notify_one();
        poll_fn(|cx| {
            stream.with(|socket| match socket.state() {
                tcp::State::SynSent | tcp::State::SynReceived => {
                    socket.register_send_waker(cx.waker());
                    Poll::Pending
                }
                tcp::State::Closed => Poll::Ready(Err(Error::from(ErrorKind::ConnectionRefused))),
                _ => Poll::Ready(Ok(())),
            })
        })
        .await?;
        Ok(stream)
    }

    /// An end of an exchange of UDP, and what comes to it.
    pub(crate) fn exchange(&self) -> Result<Exchange> {
        let mut state = self.0.state();
        let State {
            ports, next, heard, ..
        } = &mut *state;
        let port = free(ports, next)?;
        let (sends, comes) = mpsc::channel(256);
        ports.insert(port);
        heard.insert(port, sends);
        Ok(Exchange {
            gate: self.clone(),
            port,
            comes,
        })
    }
}

/// A port that nothing of ours speaks from.
fn free(taken: &HashSet<u16>, next: &mut u16) -> Result<u16> {
    for _ in PORTS {
        let port = *next;
        *next = if port == *PORTS.end() {
            *PORTS.start()
        } else {
            port + 1
        };
        if !taken.contains(&port) {
            return Ok(port);
        }
    }
    Err(Error::other("too many connections at once"))
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads and writes what there is; when to come back.
    fn turn(&self) -> Option<Duration> {
        let (packets, wait) = {
            let mut state = self.state();
            let State {
                all,
                sockets,
                line,
                ports,
                left,
                ..
            } = &mut *state;
            let now = self.began.elapsed().as_micros();
            let now = At::from_micros(i64::try_from(now).unwrap_or(i64::MAX));
            all.poll(now, line, sockets);
            left.retain(|(handle, port)| {
                let over = matches!(
                    sockets.get::<tcp::Socket<'_>>(*handle).state(),
                    tcp::State::Closed | tcp::State::TimeWait
                );
                if over {
                    sockets.remove(*handle);
                    ports.remove(port);
                }
                !over
            });
            let wait = all.poll_delay(now, sockets);
            (std::mem::take(&mut line.written), wait)
        };
        for packet in packets {
            if let Ok(read) = Ipv4Packet::new_checked(packet.as_slice()) {
                (self.send)(read.dst_addr(), &packet);
            }
        }
        wait.map(|wait| Duration::from_micros(wait.total_micros()))
    }
}

/// Carries what is said and heard, for as long as someone holds the gate.
async fn carry(gate: std::sync::Weak<Shared>) {
    loop {
        let Some(gate) = gate.upgrade() else { return };
        let wait = gate.turn();
        // Looked at now and then: nobody says that the last one is gone.
        let wait = wait.map_or(Duration::from_secs(5), |w| w.min(Duration::from_secs(5)));
        let woken = tokio::time::timeout(wait, gate.wake.notified());
        let _ = woken.await;
    }
}

/// An end of an exchange of UDP.
pub(crate) struct Exchange {
    gate: Gate,
    port: u16,
    comes: mpsc::Receiver<Vec<u8>>,
}

impl Exchange {
    /// Sends to a machine; what does not hold in one packet is lost.
    pub(crate) fn send(&self, to: (Ipv4Addr, u16), payload: &[u8]) {
        if payload.len() > MTU - 28 {
            return;
        }
        let from = self.gate.0.address;
        let header = UdpRepr {
            src_port: self.port,
            dst_port: to.1,
        };
        let packet = ip_packet((from, to.0), header, payload);
        (self.gate.0.send)(to.0, &packet);
    }

    /// What comes back.
    pub(crate) async fn receive(&mut self) -> Option<Vec<u8>> {
        self.comes.recv().await
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        let mut state = self.gate.0.state();
        state.heard.remove(&self.port);
        state.ports.remove(&self.port);
    }
}

/// A connection to a machine.
pub(crate) struct Stream {
    gate: Gate,
    port: u16,
    handle: SocketHandle,
}

impl Stream {
    fn with<R>(&self, f: impl FnOnce(&mut tcp::Socket<'static>) -> R) -> R {
        f(self.gate.0.state().sockets.get_mut(self.handle))
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let read = self.with(|socket| {
            if socket.can_recv() {
                let read = socket.recv_slice(buffer.initialize_unfilled());
                return match read {
                    Ok(length) => Poll::Ready(Ok(length)),
                    Err(_) => Poll::Ready(Err(ErrorKind::ConnectionReset.into())),
                };
            }
            // It ended as it should, or it was cut.
            match socket.recv_slice(&mut []) {
                Err(tcp::RecvError::Finished) => return Poll::Ready(Ok(0)),
                Err(_) => return Poll::Ready(Err(ErrorKind::ConnectionReset.into())),
                Ok(_) => {}
            }
            socket.register_recv_waker(cx.waker());
            Poll::Pending
        });
        read.map_ok(|length| {
            buffer.advance(length);
            // There is room again: it is told.
            self.gate.0.wake.notify_one();
        })
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<Result<usize>> {
        let written = self.with(|socket| {
            if !socket.may_send() {
                return Poll::Ready(Err(ErrorKind::BrokenPipe.into()));
            }
            match socket.send_slice(data) {
                Ok(0) if !data.is_empty() => {
                    socket.register_send_waker(cx.waker());
                    Poll::Pending
                }
                Ok(length) => Poll::Ready(Ok(length)),
                Err(_) => Poll::Ready(Err(ErrorKind::BrokenPipe.into())),
            }
        });
        self.gate.0.wake.notify_one();
        written
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<()>> {
        self.with(tcp::Socket::close);
        self.gate.0.wake.notify_one();
        Poll::Ready(Ok(()))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let mut state = self.gate.0.state();
        let socket = state.sockets.get_mut::<tcp::Socket<'_>>(self.handle);
        // Not ended by both sides: the machine is told at once.
        if socket.may_send() || socket.may_recv() || socket.state() == tcp::State::SynSent {
            socket.abort();
        }
        state.left.push((self.handle, self.port));
        drop(state);
        self.gate.0.wake.notify_one();
    }
}
