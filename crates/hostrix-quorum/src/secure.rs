//! The members reach each other over mutual TLS 1.3.
//!
//! Each proves which member it is, both ways: the certificates are issued by
//! the authority of the quorum, named after the number of the member. What
//! changes of them (the identities renewed, the members revoked) is kept by
//! the quorum itself, so that every member has it.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_agent_protocol::tls::{self, Identity};
use hostrix_contracts::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::CertificateRevocationListDer;
use tokio_rustls::{TlsAcceptor, TlsConnector, client, server};

use crate::channel::{Channel, Reply, Request};
use crate::kinds::Peer;
use crate::member::Member;
use crate::store::Store;

/// The largest message: some parts of an object, in base64.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// How long a connection has to prove who it is.
const HANDSHAKE: Duration = Duration::from_secs(10);

/// The connections kept to a member, unused.
const SPARE: usize = 4;

/// The object with the members revoked.
const REVOKED: &str = "quorum/revoked";

/// The object with the identity of the member `id`.
fn identity_of(id: u64) -> String {
    format!("quorum/identity/{id}")
}

/// What a server needs to join a quorum: made by the one that leads, given
/// to that server alone. It holds its private key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ticket {
    /// Its number.
    pub id: u64,
    /// How the others know it.
    pub me: Peer,
    /// What proves who it is.
    pub identity: Identity,
    /// The certificate of the authority of the quorum.
    pub authority: String,
    /// The members revoked before (DER).
    pub revoked: crate::kinds::Bytes,
}

/// What a member proves itself with, the newest the quorum has.
#[derive(Debug, Clone)]
pub struct Credentials {
    ticket: Ticket,
    store: Store,
}

impl Credentials {
    /// Those of `ticket`, until `store` has newer ones.
    pub fn new(ticket: Ticket, store: Store) -> Self {
        Self { ticket, store }
    }

    async fn identity(&self) -> HostrixResult<Identity> {
        match self.store.object(&identity_of(self.ticket.id)).await? {
            Some(renewed) => serde_json::from_slice(&renewed)
                .map_err(|e| HostrixError::other(format!("the identity of this member: {e}"))),
            None => Ok(self.ticket.identity.clone()),
        }
    }

    async fn revoked(&self) -> HostrixResult<CertificateRevocationListDer<'static>> {
        let newest = self.store.object(REVOKED).await?;
        Ok(newest
            .unwrap_or_else(|| self.ticket.revoked.0.clone())
            .into())
    }
}

/// Renews what the members prove themselves with: a new identity for each,
/// and those revoked.
pub async fn renew(lead: &crate::member::Lead, authority: &tls::ClusterCa) -> HostrixResult<()> {
    lead.put(REVOKED, authority.crl()?.as_ref()).await?;
    for member in lead.member().standing().members {
        let identity = serde_json::to_vec(&authority.issue_member(member.id)?)
            .map_err(|e| HostrixError::other(e.to_string()))?;
        lead.put(&identity_of(member.id), &identity).await?;
    }
    Ok(())
}

/// Revokes the member `id`, already dismissed.
pub async fn revoke(
    lead: &crate::member::Lead,
    authority: &tls::ClusterCa,
    id: u64,
) -> HostrixResult<()> {
    authority.revoke_member(id)?;
    lead.put(REVOKED, authority.crl()?.as_ref()).await?;
    lead.delete(&identity_of(id)).await
}

async fn write<T: Serialize>(to: &mut (impl AsyncWrite + Unpin), message: &T) -> HostrixResult<()> {
    let json = serde_json::to_vec(message).map_err(|e| HostrixError::other(e.to_string()))?;
    let length = u32::try_from(json.len())
        .ok()
        .filter(|_| json.len() <= MAX_MESSAGE)
        .ok_or_else(|| HostrixError::LimitExceeded(format!("a message of {} bytes", json.len())))?;
    to.write_all(&length.to_be_bytes()).await?;
    to.write_all(&json).await?;
    to.flush().await?;
    Ok(())
}

/// The next message; `None` once the other has closed.
async fn read<T: DeserializeOwned>(
    from: &mut (impl AsyncRead + Unpin),
) -> HostrixResult<Option<T>> {
    let length = match from.read_u32().await {
        Ok(length) => usize::try_from(length).unwrap_or(usize::MAX),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if length > MAX_MESSAGE {
        return Err(HostrixError::LimitExceeded(format!(
            "a message of {length} bytes"
        )));
    }
    let mut json = vec![0; length];
    from.read_exact(&mut json).await?;
    serde_json::from_slice(&json)
        .map(Some)
        .map_err(|e| HostrixError::invalid(format!("a message of the quorum: {e}")))
}

type Outgoing = client::TlsStream<TcpStream>;

/// The way to the other members.
#[derive(Debug)]
pub struct Secure {
    credentials: Credentials,
    spare: Mutex<HashMap<(u64, String), Vec<Outgoing>>>,
}

impl Secure {
    /// The way of the member that has `credentials`.
    pub fn new(credentials: Credentials) -> Self {
        Self {
            credentials,
            spare: Mutex::default(),
        }
    }

    fn spare(&self, key: &(u64, String)) -> Option<Outgoing> {
        let mut spare = self.spare.lock().unwrap_or_else(PoisonError::into_inner);
        spare.get_mut(key)?.pop()
    }

    async fn connect(&self, to: u64, peer: &Peer) -> HostrixResult<Outgoing> {
        let identity = self.credentials.identity().await?;
        let config = tls::client_config(&self.credentials.ticket.authority, &identity)?;
        let socket = TcpStream::connect(&peer.address)
            .await
            .map_err(|e| HostrixError::Unavailable(format!("{}: {e}", peer.address)))?;
        socket.set_nodelay(true)?;
        TlsConnector::from(config)
            .connect(tls::member_server_name(to)?, socket)
            .await
            .map_err(|e| HostrixError::Unavailable(format!("{}: {e}", peer.address)))
    }
}

#[async_trait]
impl Channel for Secure {
    async fn ask(&self, to: u64, peer: &Peer, request: Request) -> HostrixResult<Reply> {
        let key = (to, peer.address.clone());
        let mut kept = self.spare(&key);
        loop {
            let old = kept.is_some();
            let mut stream = match kept.take() {
                Some(stream) => stream,
                None => self.connect(to, peer).await?,
            };
            let asked = async {
                write(&mut stream, &request).await?;
                read::<Reply>(&mut stream)
                    .await?
                    .ok_or_else(|| HostrixError::Unavailable(format!("{} closed", peer.address)))
            };
            match asked.await {
                Ok(reply) => {
                    let mut spare = self.spare.lock().unwrap_or_else(PoisonError::into_inner);
                    let spare = spare.entry(key).or_default();
                    if spare.len() < SPARE {
                        spare.push(stream);
                    }
                    return Ok(reply);
                }
                // One kept may have been closed since (the other started
                // again): asked again on the next. Every request may be.
                Err(_) if old => kept = self.spare(&key),
                Err(error) => return Err(error),
            }
        }
    }
}

/// Answers the other members on `listener`, until the end of the process or
/// of the task.
pub async fn serve(listener: TcpListener, member: Member, credentials: Credentials) {
    loop {
        let (socket, address) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of files for a moment, most often.
                tracing::warn!(%error, "the connection of a member was not accepted");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (member, credentials) = (member.clone(), credentials.clone());
        tokio::spawn(async move {
            if let Err(error) = attend(socket, &member, &credentials).await {
                tracing::debug!(%address, %error, "a connection to the quorum ended");
            }
        });
    }
}

async fn attend(
    socket: TcpStream,
    member: &Member,
    credentials: &Credentials,
) -> HostrixResult<()> {
    socket.set_nodelay(true)?;
    let identity = credentials.identity().await?;
    let revoked = credentials.revoked().await?;
    let config = tls::server_config(&credentials.ticket.authority, &identity, [revoked])?;
    let accepted = TlsAcceptor::from(config).accept(socket);
    let mut stream: server::TlsStream<TcpStream> = tokio::time::timeout(HANDSHAKE, accepted)
        .await
        .map_err(|_| HostrixError::Unauthenticated("no proof in time".into()))?
        .map_err(|e| HostrixError::Unauthenticated(e.to_string()))?;
    let from = match tls::peer(stream.get_ref().1.peer_certificates().unwrap_or_default())? {
        tls::Peer::Member(id) => id,
        _ => {
            return Err(HostrixError::Unauthenticated(
                "not a member of the quorum".into(),
            ));
        }
    };
    let mut known = credentials.revoked().await?;
    while let Some(request) = read::<Request>(&mut stream).await? {
        // Revoked since it connected.
        let now = credentials.revoked().await?;
        if now != known {
            known = now;
            if !member.knows(from) {
                return Err(HostrixError::Unauthenticated(format!(
                    "{from} is not a member any more"
                )));
            }
        }
        write(&mut stream, &member.answer(from, request).await).await?;
    }
    Ok(())
}
