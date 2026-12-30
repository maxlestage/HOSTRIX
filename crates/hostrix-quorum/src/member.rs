//! A member of the quorum: it votes, keeps the log, and leads when it is
//! elected.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use hostrix_artifacts::ArtifactStore;
use hostrix_contracts::prelude::*;
use hostrix_core::id::{AppId, BuildId};
use openraft::Instant as _;
use openraft::errors::{ClientWriteError, ForwardToLeader, RaftError};
use openraft::{ChangeMembers, Config, Raft, ReadPolicy, ServerState, SnapshotPolicy};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::channel::{Arrivals, Channel, Channels, Reply, Request};
use crate::copies::Shelf;
use crate::kinds::{Bytes, Command, Kinds, Outcome, PART, Peer};
use crate::store::Store;

/// The rhythm of the quorum. The servers may be far from one another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rhythm {
    /// Time between two signs of life of the leader.
    pub heartbeat: Duration,
    /// Time without a sign of life after which another asks to lead: the
    /// least and the most, each member drawing its own.
    pub silence: (Duration, Duration),
}

impl Default for Rhythm {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_millis(500),
            silence: (Duration::from_secs(3), Duration::from_secs(6)),
        }
    }
}

impl Rhythm {
    /// How long a leader leads without hearing from a majority: well before
    /// any other can be elected (no member votes for another before the
    /// longest silence), whatever the drift of the clocks and the time it
    /// takes to stop.
    pub fn lease(&self) -> Duration {
        self.silence.1 / 2
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// What a member is, now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// It leads.
    Leader,
    /// It keeps the log, and may lead.
    Standby,
    /// It asks to lead.
    Candidate,
    /// It receives the log, but does not vote yet.
    Learner,
}

/// A member, as another sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberView {
    /// Its number.
    pub id: u64,
    /// Its name.
    pub name: String,
    /// Where it listens.
    pub address: String,
    /// Whether it votes.
    pub votes: bool,
    /// How many entries it lacks, as the leader knows it; none: it never
    /// answered.
    pub behind: Option<u64>,
    /// Whether it answers, as the leader knows it.
    pub reached: Option<bool>,
}

/// Where a member is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    /// Its number.
    pub id: u64,
    /// What it is.
    pub role: Role,
    /// The number of the last election it knows.
    pub term: u64,
    /// Who leads, when it knows.
    pub leader: Option<u64>,
    /// The last entry its objects hold.
    pub applied: u64,
    /// The members.
    pub members: Vec<MemberView>,
}

fn on(shelf: &OnceLock<Shelf>) -> HostrixResult<&Shelf> {
    let shelf = shelf.get();
    shelf.ok_or_else(|| HostrixError::Unavailable("no artifact is shared here".into()))
}

/// A member of the quorum. A clone is the same one.
#[derive(Clone)]
pub struct Member {
    id: u64,
    raft: Raft<Kinds, Store>,
    store: Store,
    rhythm: Rhythm,
    arrivals: Arc<Arrivals>,
    /// The artifacts given to the others.
    shelf: Arc<OnceLock<Shelf>>,
    /// The files sent for the applications, given to them too.
    sent: Arc<OnceLock<Shelf>>,
    /// The last term this member stopped leading for.
    ended: Arc<AtomicU64>,
}

impl std::fmt::Debug for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Member")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

fn stopped(error: impl std::fmt::Display) -> HostrixError {
    HostrixError::Unavailable(format!("the quorum: {error}"))
}

fn not_leader(forward: &ForwardToLeader<Kinds>) -> HostrixError {
    HostrixError::Unavailable(match &forward.leader_node {
        Some(leader) => format!("{} leads, at {}", leader.name, leader.address),
        None => "no server leads for now".to_owned(),
    })
}

fn refused(error: &RaftError<Kinds, ClientWriteError<Kinds>>) -> HostrixError {
    match error {
        RaftError::APIError(ClientWriteError::ForwardToLeader(forward)) => not_leader(forward),
        error => stopped(error),
    }
}

impl Member {
    /// Starts the member `id` on what it keeps in `store`, the others
    /// reached through `channel`.
    pub async fn start(
        id: u64,
        store: Store,
        channel: Arc<dyn Channel>,
        rhythm: Rhythm,
    ) -> HostrixResult<Self> {
        let config = Config {
            cluster_name: "hostrix".to_owned(),
            heartbeat_interval: millis(rhythm.heartbeat),
            election_timeout_min: millis(rhythm.silence.0),
            election_timeout_max: millis(rhythm.silence.1),
            // A part is up to 256 KiB: some megabytes at a time.
            max_payload_entries: 16,
            snapshot_policy: SnapshotPolicy::LogsSinceLast(1000),
            max_in_snapshot_log_to_keep: 200,
            install_snapshot_timeout: 60_000,
            enable_pre_vote: Some(true),
            // One that led before it stopped follows, as any other: at once a
            // candidate, it would take the lead from the one that has it.
            enable_leader_restore: Some(false),
            ..Config::default()
        };
        let config = config
            .validate()
            .map_err(|e| HostrixError::Config(format!("the rhythm of the quorum: {e}")))?;
        let raft = Raft::new(
            id,
            Arc::new(config),
            Channels(channel),
            store.clone(),
            store.clone(),
        )
        .await
        .map_err(stopped)?;
        let member = Self {
            id,
            raft,
            store,
            rhythm,
            arrivals: Arc::default(),
            shelf: Arc::default(),
            sent: Arc::default(),
            ended: Arc::default(),
        };
        // Alone, it has nobody to wait for.
        if matches!(&member.standing().members[..], [one] if one.id == id && one.votes) {
            let asked = member.raft.trigger().elect(false).await;
            asked.map_err(stopped)?;
        }
        Ok(member)
    }

    /// Its number.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// What it keeps.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Whether it belongs to a quorum already.
    pub async fn is_founded(&self) -> HostrixResult<bool> {
        self.raft.is_initialized().await.map_err(stopped)
    }

    /// Makes a quorum of `me` alone, to which others are added: once only.
    pub async fn found(&self, me: Peer) -> HostrixResult<()> {
        let alone = BTreeMap::from([(self.id, me)]);
        self.raft.initialize(alone).await.map_err(stopped)
    }

    /// Adds the member `id` at `peer`: it receives the log, and does not
    /// vote yet.
    pub async fn invite(&self, id: u64, peer: Peer) -> HostrixResult<()> {
        let added = self.raft.add_learner(id, peer, false).await;
        added.map(drop).map_err(|e| refused(&e))
    }

    /// Gives a vote to the members `ids`, invited before.
    pub async fn give_votes(&self, ids: impl IntoIterator<Item = u64>) -> HostrixResult<()> {
        let change = ChangeMembers::AddVoterIds(ids.into_iter().collect());
        let given = self.raft.change_membership(change, false).await;
        given.map(drop).map_err(|e| refused(&e))
    }

    /// Adds the member `id` at `peer`, that votes once it has the whole log:
    /// it is waited for.
    pub async fn admit(&self, id: u64, peer: Peer) -> HostrixResult<()> {
        let added = self.raft.add_learner(id, peer, true).await;
        added.map_err(|e| refused(&e))?;
        self.give_votes([id]).await
    }

    /// Tells the others who this member is now, when it changed.
    pub async fn call_me(&self, me: Peer) -> HostrixResult<()> {
        let members = self.standing().members;
        let known = members.iter().find(|member| member.id == self.id);
        if known.is_some_and(|known| known.name == me.name && known.address == me.address) {
            return Ok(());
        }
        let change = ChangeMembers::SetNodes(BTreeMap::from([(self.id, me)]));
        let told = self.raft.change_membership(change, false).await;
        told.map(drop).map_err(|e| refused(&e))
    }

    /// Removes the member `id`. One that leads gives its place first.
    pub async fn dismiss(&self, id: u64) -> HostrixResult<()> {
        if id == self.id {
            return Err(HostrixError::Conflict(
                "this server leads: give its place to another first".into(),
            ));
        }
        let members = self.standing().members;
        let Some(member) = members.iter().find(|member| member.id == id) else {
            return Err(HostrixError::not_found("member", id.to_string()));
        };
        let gone = BTreeSet::from([id]);
        let change = if member.votes {
            ChangeMembers::RemoveVoters(gone)
        } else {
            ChangeMembers::RemoveNodes(gone)
        };
        self.raft
            .change_membership(change, false)
            .await
            .map(drop)
            .map_err(|e| refused(&e))
    }

    /// Gives its place to the member `to`, which has the whole log.
    pub async fn give_place(&self, to: u64) -> HostrixResult<()> {
        let standing = self.standing();
        if standing.role != Role::Leader {
            return Err(HostrixError::Unavailable(
                "this server does not lead".into(),
            ));
        }
        if to == self.id || !standing.members.iter().any(|m| m.id == to && m.votes) {
            return Err(HostrixError::invalid(format!(
                "{to} is not another member that votes"
            )));
        }
        self.raft
            .trigger()
            .transfer_leader(to)
            .await
            .map_err(stopped)
    }

    /// Leading no more, gives its place to the member that has the most of
    /// the log. When none takes it, there is an election.
    pub async fn step_aside(&self) -> HostrixResult<()> {
        let standing = self.standing();
        let others = standing.members.iter();
        let next = others
            .filter(|member| member.votes && member.id != self.id)
            .filter(|member| member.reached == Some(true))
            .min_by_key(|member| member.behind.unwrap_or(u64::MAX));
        match next {
            Some(next) if standing.role == Role::Leader => self.give_place(next.id).await,
            _ => Ok(()),
        }
    }

    /// Where it is.
    pub fn standing(&self) -> Standing {
        use openraft::async_runtime::watch::WatchReceiver as _;
        let metrics = self.raft.metrics().borrow_watched().clone();
        let voters: BTreeSet<u64> = metrics.membership_config.voter_ids().collect();
        let last = metrics.last_log_index.unwrap_or(0);
        let members = metrics
            .membership_config
            .nodes()
            .map(|(id, peer)| MemberView {
                id: *id,
                name: peer.name.clone(),
                address: peer.address.clone(),
                votes: voters.contains(id),
                behind: metrics.replication.as_ref().and_then(|known| {
                    let has = known.get(id)?.as_ref()?.index();
                    Some(last.saturating_sub(has))
                }),
                reached: metrics.heartbeat.as_ref().map(|heard| {
                    let last = heard.get(id).and_then(Option::as_ref);
                    *id == self.id || last.is_some_and(|at| at.elapsed() < 2 * self.rhythm.lease())
                }),
            })
            .collect();
        Standing {
            id: self.id,
            role: match metrics.state {
                ServerState::Leader => Role::Leader,
                ServerState::Candidate => Role::Candidate,
                ServerState::Learner => Role::Learner,
                _ => Role::Standby,
            },
            term: metrics.current_term,
            leader: metrics.current_leader,
            applied: metrics.last_applied.map_or(0, |log| log.index()),
            members,
        }
    }

    /// Whether `id` is a member, as far as it knows.
    pub fn knows(&self, id: u64) -> bool {
        self.standing().members.iter().any(|member| member.id == id)
    }

    /// The term it leads for, a majority having answered it a moment ago.
    fn leads(&self) -> Option<u64> {
        use openraft::async_runtime::watch::WatchReceiver as _;
        let metrics = self.raft.metrics().borrow_watched().clone();
        if metrics.running_state.is_err()
            || metrics.state != ServerState::Leader
            || metrics.current_term <= self.ended.load(Ordering::SeqCst)
        {
            return None;
        }
        let mut voters = metrics.membership_config.voter_ids();
        let alone = voters.next() == Some(self.id) && voters.next().is_none();
        let heard = metrics
            .last_quorum_acked
            .is_some_and(|at| at.elapsed() < self.rhythm.lease());
        (alone || heard).then_some(metrics.current_term)
    }

    /// Waits until it leads, and has everything the leaders before it kept.
    pub async fn lead(&self) -> HostrixResult<Lead> {
        let mut metrics = self.raft.metrics();
        let mut aside: Option<tokio::time::Instant> = None;
        loop {
            if let Some(term) = self.leads() {
                // Every entry kept before is applied once this answers.
                let ready = self.raft.ensure_linearizable(ReadPolicy::ReadIndex).await;
                if ready.is_ok() && self.leads() == Some(term) {
                    return Ok(Lead {
                        member: self.clone(),
                        term,
                    });
                }
            }
            // Asked again only once the election it leads to is over.
            if self.ended.load(Ordering::SeqCst) >= self.standing().term
                && aside.is_none_or(|at| at.elapsed() > self.rhythm.silence.1 * 2)
            {
                self.step_aside().await?;
                aside = Some(tokio::time::Instant::now());
            }
            use openraft::async_runtime::watch::WatchReceiver as _;
            let changed = tokio::time::timeout(self.rhythm.heartbeat, metrics.changed());
            if let Ok(changed) = changed.await {
                changed.map_err(stopped)?;
            }
            if let Err(error) = &metrics.borrow_watched().running_state {
                return Err(stopped(error));
            }
        }
    }

    /// Gives the artifacts of `store` to the members that ask for them.
    pub fn share(&self, store: ArtifactStore) {
        let _ = self.shelf.set(Shelf::new(store));
    }

    /// Gives the files sent for the applications, those of `store`, to the
    /// members that ask for them.
    pub fn share_sent(&self, store: ArtifactStore) {
        let _ = self.sent.set(Shelf::new(store));
    }

    async fn shelf(of: &OnceLock<Shelf>) -> Reply {
        let listed = async { on(of)?.list().await };
        match listed.await {
            Ok(artifacts) => Reply::Artifacts(artifacts),
            Err(e) => Reply::Failed(e.to_string()),
        }
    }

    async fn piece(of: &OnceLock<Shelf>, to: u64, app: AppId, build: BuildId, at: u64) -> Reply {
        let packed = async { on(of)?.piece(to, app, build, at).await };
        match packed.await {
            Ok((piece, last)) => Reply::Bundle { piece, last },
            Err(e) => Reply::Failed(e.to_string()),
        }
    }

    /// Answers what the member `from` asks.
    pub async fn answer(&self, from: u64, request: Request) -> Reply {
        let failed = |e: &dyn std::fmt::Display| Reply::Failed(e.to_string());
        match request {
            Request::Append(entries) => match self.raft.append_entries(entries).await {
                Ok(answer) => Reply::Append(answer.map_err(Into::into)),
                Err(e) => failed(&e),
            },
            Request::Vote(vote) => match self.raft.vote(vote).await {
                Ok(answer) => Reply::Vote(answer),
                Err(e) => failed(&e),
            },
            Request::PreVote(vote) => match self.raft.pre_vote(vote).await {
                Ok(answer) => Reply::Vote(answer),
                Err(e) => failed(&e),
            },
            Request::Piece {
                copy,
                number,
                piece,
            } => match self.arrivals.keep(from, copy, number, piece) {
                Ok(()) => Reply::Kept,
                Err(e) => failed(&e),
            },
            Request::Install {
                vote,
                copy,
                pieces,
                meta,
            } => {
                let snapshot = match self.arrivals.take(from, copy, pieces) {
                    Ok(snapshot) => openraft::Snapshot { meta, snapshot },
                    Err(e) => return failed(&e),
                };
                match self.raft.install_full_snapshot(vote, snapshot).await {
                    Ok(answer) => Reply::Installed(answer),
                    Err(e) => failed(&e),
                }
            }
            Request::Lead(transfer) => match self.raft.handle_transfer_leader(transfer).await {
                Ok(answer) => Reply::Lead(answer),
                Err(e) => failed(&e),
            },
            Request::Artifacts => Self::shelf(&self.shelf).await,
            Request::Sent => Self::shelf(&self.sent).await,
            Request::Bundle { app, build, at } => {
                Self::piece(&self.shelf, from, app, build, at).await
            }
            Request::SentBundle { app, build, at } => {
                Self::piece(&self.sent, from, app, build, at).await
            }
        }
    }

    /// Stops it, everything on the disk.
    pub async fn stop(&self) -> HostrixResult<()> {
        self.raft.shutdown().await.map_err(stopped)?;
        self.store.close()
    }
}

/// The time a member leads: from an election to the next. It ends once,
/// and never comes back: elected again, a member leads anew.
#[derive(Debug, Clone)]
pub struct Lead {
    member: Member,
    term: u64,
}

/// How often a leader looks whether it still leads.
const LOOK: Duration = Duration::from_millis(100);

impl Lead {
    /// The number of its election: greater than every one before. What a
    /// leader orders carries it, and an order of a lesser one is refused.
    pub fn term(&self) -> u64 {
        self.term
    }

    /// The member that leads.
    pub fn member(&self) -> &Member {
        &self.member
    }

    /// Whether it still leads: a majority answered it a moment ago. Once it
    /// does not, it never will again.
    pub fn holds(&self) -> bool {
        let holds = self.member.leads() == Some(self.term);
        if !holds {
            self.member.ended.fetch_max(self.term, Ordering::SeqCst);
        }
        holds
    }

    /// Waits until it does not lead any more.
    pub async fn lost(&self) {
        while self.holds() {
            tokio::time::sleep(LOOK).await;
        }
    }

    async fn order(&self, command: Command) -> HostrixResult<()> {
        if !self.holds() {
            return Err(HostrixError::Unavailable(
                "this server does not lead any more".into(),
            ));
        }
        let written = self.member.raft.client_write(command);
        let written = tokio::time::timeout(self.member.rhythm.silence.1, written)
            .await
            .map_err(|_| HostrixError::Unavailable("no majority answers".into()))?;
        match written.map_err(|e| refused(&e))?.data {
            Outcome::Done => Ok(()),
            Outcome::Refused => Err(HostrixError::Unavailable(
                "another server led meanwhile".into(),
            )),
        }
    }

    /// Keeps the object `name` on a majority, in place of the one it had.
    pub async fn put(&self, name: &str, data: &[u8]) -> HostrixResult<()> {
        let upload = Uuid::now_v7().to_string();
        let parts: Vec<&[u8]> = if data.is_empty() {
            vec![data]
        } else {
            data.chunks(PART).collect()
        };
        let count = parts.len();
        for (at, part) in parts.into_iter().enumerate() {
            self.order(Command::Put {
                term: self.term,
                name: name.to_owned(),
                upload: upload.clone(),
                part: u32::try_from(at)
                    .map_err(|_| HostrixError::LimitExceeded(format!("{name} is too large")))?,
                last: at + 1 == count,
                data: Bytes(part.to_vec()),
            })
            .await?;
        }
        Ok(())
    }

    /// Removes the object `name` of a majority.
    pub async fn delete(&self, name: &str) -> HostrixResult<()> {
        let name = name.to_owned();
        self.order(Command::Delete {
            term: self.term,
            name,
        })
        .await
    }
}
