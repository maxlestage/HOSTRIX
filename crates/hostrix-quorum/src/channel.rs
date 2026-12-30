//! What the members say to each other, and through what.
//!
//! A [`Channel`] carries one [`Request`] to a member and brings its
//! [`Reply`] back: mutual TLS between servers, a simulated network in the
//! tests. Both carry the same words.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_artifacts::StoredArtifact;
use hostrix_contracts::prelude::*;
use hostrix_core::id::{AppId, BuildId};
use openraft::errors::{RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::{RPCOption, RaftNetworkFactory};
use openraft::raft::{
    AppendEntriesRequest, AppendResult, SnapshotResponse, StreamAppendResult,
    TransferLeaderRequest, TransferLeaderResponse, VoteRequest, VoteResponse,
};
use openraft::type_config::alias::SnapshotOf;
use openraft::{OptionalSend, RaftNetworkV2, Snapshot};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::kinds::{Bytes, Image, ImageMeta, Kinds, Object, Peer, Vote};

/// What a member asks another.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Entries to keep, or none: the leader is there.
    Append(AppendEntriesRequest<Kinds>),
    /// A vote.
    Vote(VoteRequest<Kinds>),
    /// Whether a vote would be given, without giving it.
    PreVote(VoteRequest<Kinds>),
    /// A piece of a copy of the objects.
    Piece {
        /// The copy it belongs to.
        copy: Uuid,
        /// Its number, from 0.
        number: u64,
        /// The piece.
        piece: Piece,
    },
    /// Every piece of a copy was sent: to be installed.
    Install {
        /// The leader's vote.
        vote: Vote,
        /// The copy.
        copy: Uuid,
        /// How many pieces it has.
        pieces: u64,
        /// What it holds.
        meta: ImageMeta,
    },
    /// The leader gives its place.
    Lead(TransferLeaderRequest<Kinds>),
    /// Which artifacts it has.
    Artifacts,
    /// One of them, packed, from the byte `at`.
    Bundle {
        /// Its application.
        app: AppId,
        /// Its build.
        build: BuildId,
        /// How much was received.
        at: u64,
    },
    /// Which files sent for the applications it has.
    Sent,
    /// One of them, as [`Request::Bundle`].
    SentBundle {
        /// Its application.
        app: AppId,
        /// Its number.
        build: BuildId,
        /// How much was received.
        at: u64,
    },
}

/// A piece of a copy of the objects.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Piece {
    /// An object begins.
    Object {
        /// Its name.
        name: String,
        /// The upload it came with.
        upload: String,
        /// Whether every part is there.
        whole: bool,
    },
    /// The next part of the object begun last.
    Part(Bytes),
}

/// What a member answers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// To [`Request::Append`].
    Append(StreamAppendResult<Kinds>),
    /// To [`Request::Vote`] and [`Request::PreVote`].
    Vote(VoteResponse<Kinds>),
    /// To [`Request::Piece`].
    Kept,
    /// To [`Request::Install`].
    Installed(SnapshotResponse<Kinds>),
    /// To [`Request::Lead`].
    Lead(TransferLeaderResponse<Kinds>),
    /// To [`Request::Artifacts`] and [`Request::Sent`].
    Artifacts(Vec<StoredArtifact>),
    /// To [`Request::Bundle`] and [`Request::SentBundle`].
    Bundle {
        /// What comes next.
        piece: Bytes,
        /// Whether it is the end.
        last: bool,
    },
    /// It could not be done.
    Failed(String),
}

/// What carries the words of a member to another.
#[async_trait]
pub trait Channel: Send + Sync + 'static {
    /// Gives `request` to the member `to`, at `peer`, and its answer back.
    async fn ask(&self, to: u64, peer: &Peer, request: Request) -> HostrixResult<Reply>;
}

/// Opens the channels to the others, for the log.
pub(crate) struct Channels(pub Arc<dyn Channel>);

impl RaftNetworkFactory<Kinds> for Channels {
    type Network = Line;

    async fn new_client(&mut self, target: u64, node: &Peer) -> Line {
        Line {
            channel: Arc::clone(&self.0),
            to: target,
            peer: node.clone(),
        }
    }
}

/// The line to a member.
pub(crate) struct Line {
    channel: Arc<dyn Channel>,
    to: u64,
    peer: Peer,
}

fn unreachable(error: &HostrixError) -> Unreachable<Kinds> {
    Unreachable::from_string(error.to_string())
}

impl Line {
    async fn ask(&self, request: Request, within: Duration) -> Result<Reply, Unreachable<Kinds>> {
        let asked = self.channel.ask(self.to, &self.peer, request);
        match tokio::time::timeout(within, asked).await {
            Ok(Ok(Reply::Failed(said))) => Err(Unreachable::from_string(said)),
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(error)) => Err(unreachable(&error)),
            Err(_) => Err(Unreachable::from_string(format!(
                "{} did not answer within {within:?}",
                self.peer.name
            ))),
        }
    }

    fn astray(&self) -> Unreachable<Kinds> {
        Unreachable::from_string(format!("{} answered something else", self.peer.name))
    }

    async fn send_copy(
        &self,
        vote: Vote,
        snapshot: SnapshotOf<Kinds, Image>,
        within: Duration,
    ) -> Result<SnapshotResponse<Kinds>, Unreachable<Kinds>> {
        let Snapshot { meta, snapshot } = snapshot;
        let (copy, mut number) = (Uuid::now_v7(), 0);
        for object in snapshot.0 {
            let begin = Piece::Object {
                name: object.name,
                upload: object.upload,
                whole: object.whole,
            };
            let parts = object.parts.into_iter().map(Piece::Part);
            for piece in std::iter::once(begin).chain(parts) {
                let request = Request::Piece {
                    copy,
                    number,
                    piece,
                };
                match self.ask(request, within).await? {
                    Reply::Kept => number += 1,
                    _ => return Err(self.astray()),
                }
            }
        }
        let request = Request::Install {
            vote,
            copy,
            pieces: number,
            meta,
        };
        match self.ask(request, within).await? {
            Reply::Installed(answer) => Ok(answer),
            _ => Err(self.astray()),
        }
    }
}

impl RaftNetworkV2<Kinds> for Line {
    type SnapshotData = Image;

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<Kinds>,
        option: RPCOption,
    ) -> Result<AppendResult<Kinds>, RPCError<Kinds>> {
        match self.ask(Request::Append(rpc), option.soft_ttl()).await? {
            Reply::Append(answer) => Ok(answer.map_err(Into::into)),
            _ => Err(self.astray().into()),
        }
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<Kinds>,
        option: RPCOption,
    ) -> Result<VoteResponse<Kinds>, RPCError<Kinds>> {
        match self.ask(Request::Vote(rpc), option.soft_ttl()).await? {
            Reply::Vote(answer) => Ok(answer),
            _ => Err(self.astray().into()),
        }
    }

    async fn pre_vote(
        &mut self,
        rpc: VoteRequest<Kinds>,
        option: RPCOption,
    ) -> Result<VoteResponse<Kinds>, RPCError<Kinds>> {
        match self.ask(Request::PreVote(rpc), option.soft_ttl()).await? {
            Reply::Vote(answer) => Ok(answer),
            _ => Err(self.astray().into()),
        }
    }

    async fn full_snapshot(
        &mut self,
        vote: Vote,
        snapshot: SnapshotOf<Kinds, Image>,
        cancel: impl Future<Output = ReplicationClosed> + OptionalSend + 'static,
        option: RPCOption,
    ) -> Result<SnapshotResponse<Kinds>, StreamingError<Kinds>> {
        // The limit is for a piece: a copy takes the time it needs.
        tokio::select! {
            closed = cancel => Err(StreamingError::Closed(closed)),
            sent = self.send_copy(vote, snapshot, option.soft_ttl()) => Ok(sent?),
        }
    }

    async fn transfer_leader(
        &mut self,
        rpc: TransferLeaderRequest<Kinds>,
        option: RPCOption,
    ) -> Result<TransferLeaderResponse<Kinds>, RPCError<Kinds>> {
        match self.ask(Request::Lead(rpc), option.soft_ttl()).await? {
            Reply::Lead(answer) => Ok(answer),
            _ => Err(self.astray().into()),
        }
    }
}

/// The copies on their way to this member: one from each other.
#[derive(Debug, Default)]
pub(crate) struct Arrivals(Mutex<HashMap<u64, Arrival>>);

#[derive(Debug)]
struct Arrival {
    copy: Uuid,
    next: u64,
    image: Image,
}

impl Arrivals {
    /// Keeps a piece `from` a member, the first of a copy in place of the
    /// one begun before.
    pub fn keep(&self, from: u64, copy: Uuid, number: u64, piece: Piece) -> HostrixResult<()> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if number == 0 {
            let arrival = Arrival {
                copy,
                next: 0,
                image: Image::default(),
            };
            all.insert(from, arrival);
        }
        let arrival = all
            .get_mut(&from)
            .filter(|arrival| arrival.copy == copy && arrival.next == number)
            .ok_or_else(|| HostrixError::Conflict("a piece of a copy is missing".into()))?;
        match piece {
            Piece::Object {
                name,
                upload,
                whole,
            } => arrival.image.0.push(Object {
                name,
                upload,
                whole,
                parts: Vec::new(),
            }),
            Piece::Part(part) => match arrival.image.0.last_mut() {
                Some(object) => object.parts.push(part),
                None => return Err(HostrixError::invalid("a part of no object")),
            },
        }
        arrival.next += 1;
        Ok(())
    }

    /// The copy `from` a member, once its `pieces` are all there.
    pub fn take(&self, from: u64, copy: Uuid, pieces: u64) -> HostrixResult<Image> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if pieces == 0 {
            return Ok(Image::default());
        }
        match all.remove(&from) {
            Some(arrival) if arrival.copy == copy && arrival.next == pieces => Ok(arrival.image),
            _ => Err(HostrixError::Conflict(
                "a piece of a copy is missing".into(),
            )),
        }
    }
}
