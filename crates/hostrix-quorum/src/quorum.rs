//! A server of the quorum, whole: what it keeps in its folder, how it
//! joins, how it leads, and how one goes on alone once the others are lost
//! for good.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_agent_protocol::tls::ClusterCa;
use hostrix_artifacts::ArtifactStore;
use hostrix_contracts::prelude::*;
use hostrix_database::{Database, DatabaseOptions};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use crate::channel::{Channel, Reply, Request};
use crate::copies::{self, What};
use crate::kinds::{Bytes, Peer};
use crate::member::{Lead, Member, MemberView, Rhythm, Role, Standing};
use crate::replica::{Files, Keeper, has_state, rebuild};
use crate::secure::{Credentials, Secure, Ticket, renew, revoke, serve};
use crate::store::Store;

/// The object with the generation of the quorum: one more each time a
/// server went on alone.
const GENERATION: &str = "quorum/generation";
/// The object with the last number given to a member.
const LAST: &str = "quorum/last";

/// What a server of the quorum is told.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Its folder.
    pub dir: PathBuf,
    /// How the others know it.
    pub me: Peer,
    /// Where it listens to them.
    pub listen: SocketAddr,
    /// The file it was given to join; none for the first one.
    pub ticket: Option<PathBuf>,
    /// The rhythm.
    pub rhythm: Rhythm,
    /// The artifacts of the builds, copied from the server that leads.
    pub artifacts: Option<ArtifactStore>,
    /// The files sent for the applications without a repository, copied the
    /// same way.
    pub sent: Option<ArtifactStore>,
}

/// The ticket a server keeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    ticket: Ticket,
    /// The certificate of the one it was given, that this one comes from.
    given: Option<String>,
    /// Whether the quorum began with this server.
    founder: bool,
}

/// A server of the quorum. A clone is the same one.
#[derive(Debug, Clone)]
pub struct Quorum {
    member: Member,
    channel: Arc<Secure>,
    settings: Settings,
    founder: bool,
}

fn failed(error: impl std::fmt::Display) -> HostrixError {
    HostrixError::other(format!("the quorum: {error}"))
}

fn write_json(path: &Path, value: &impl Serialize) -> HostrixResult<()> {
    use std::io::Write as _;
    let json = serde_json::to_vec_pretty(value).map_err(failed)?;
    let partial = path.with_extension("partial");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&partial)?;
    file.write_all(&json)?;
    file.sync_all()?;
    std::fs::rename(partial, path)?;
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> HostrixResult<Option<T>> {
    match std::fs::read(path) {
        Ok(json) => serde_json::from_slice(&json)
            .map(Some)
            .map_err(|e| HostrixError::Config(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(HostrixError::from(e).context(format!("reading {}", path.display()))),
    }
}

/// Keeps the folder `path` beside itself (`.before`), in place of the one
/// kept before.
pub(crate) fn set_aside(path: &Path) -> HostrixResult<()> {
    let before = path.with_extension("before");
    if path.is_dir() {
        if before.is_dir() {
            std::fs::remove_dir_all(&before)?;
        }
        std::fs::rename(path, &before)?;
    }
    Ok(())
}

fn authority_dir(dir: &Path) -> PathBuf {
    dir.join("ca")
}

fn found_ticket(settings: &Settings) -> HostrixResult<Ticket> {
    let authority = ClusterCa::open(&authority_dir(&settings.dir))?;
    ticket(&authority, 1, settings.me.clone())
}

fn ticket(authority: &ClusterCa, id: u64, me: Peer) -> HostrixResult<Ticket> {
    Ok(Ticket {
        id,
        me,
        identity: authority.issue_member(id)?,
        authority: authority.cert_pem(),
        revoked: Bytes(authority.crl()?.as_ref().to_vec()),
    })
}

fn kept_ticket(settings: &Settings) -> HostrixResult<Kept> {
    let path = settings.dir.join("ticket.json");
    let kept: Option<Kept> = read_json(&path)?;
    let given: Option<Ticket> = match &settings.ticket {
        Some(given) => Some(read_json(given)?.ok_or_else(|| {
            HostrixError::Config(format!("quorum.ticket: {} is not there", given.display()))
        })?),
        None => None,
    };
    let from = given.as_ref().map(|given| given.identity.cert_pem.clone());
    if let Some(kept) = kept
        && (from.is_none() || kept.given == from)
    {
        return Ok(kept);
    }
    // Another ticket than before: it joins as another member.
    set_aside(&settings.dir.join("db"))?;
    let kept = match given {
        Some(ticket) => Kept {
            ticket,
            given: from,
            founder: false,
        },
        None => Kept {
            ticket: found_ticket(settings)?,
            given: None,
            founder: true,
        },
    };
    write_json(&path, &kept)?;
    Ok(kept)
}

fn store_options(dir: &Path) -> DatabaseOptions {
    let mut options = DatabaseOptions::new(dir.join("db"), dir.join("db.key"));
    options.cache_mb = 16;
    options
}

impl Quorum {
    /// Starts this server of the quorum. The first one founds it; the others
    /// join with their ticket.
    pub async fn open(settings: Settings) -> HostrixResult<Self> {
        std::fs::create_dir_all(&settings.dir)?;
        #[cfg(unix)]
        std::fs::set_permissions(
            &settings.dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
        let kept = kept_ticket(&settings)?;
        let store = Store::open(store_options(&settings.dir)).await?;
        let credentials = Credentials::new(kept.ticket.clone(), store.clone());
        let channel = Arc::new(Secure::new(credentials.clone()));
        let listener = TcpListener::bind(settings.listen).await.map_err(|e| {
            HostrixError::from(e).context(format!("listening on {}", settings.listen))
        })?;
        let member = Member::start(
            kept.ticket.id,
            store,
            Arc::clone(&channel) as Arc<dyn Channel>,
            settings.rhythm,
        )
        .await?;
        if let Some(artifacts) = &settings.artifacts {
            member.share(artifacts.clone());
        }
        if let Some(sent) = &settings.sent {
            member.share_sent(sent.clone());
        }
        let answering = member.clone();
        tokio::spawn(serve(listener, answering, credentials));
        if kept.founder && !member.is_founded().await? {
            member.found(settings.me.clone()).await?;
            tracing::info!(name = %settings.me.name, "the quorum begins with this server");
        }
        Ok(Self {
            member,
            channel,
            settings,
            founder: kept.founder,
        })
    }

    /// Where it is.
    pub fn standing(&self) -> Standing {
        self.member.standing()
    }

    /// The server that leads, when it knows.
    pub fn leader(&self) -> Option<MemberView> {
        let standing = self.standing();
        let leader = standing.leader?;
        standing.members.into_iter().find(|m| m.id == leader)
    }

    /// Waits until this server leads. One that has no state yet does not,
    /// unless the quorum begins with it.
    pub async fn lead(&self) -> HostrixResult<Lead> {
        loop {
            let lead = self.member.lead().await?;
            if self.founder || has_state(self.member.store()).await? {
                return Ok(lead);
            }
            self.member.step_aside().await?;
            lead.lost().await;
        }
    }

    /// The number the orders of `lead` carry: greater than the one of every
    /// leader before.
    pub async fn fence(&self, lead: &Lead) -> HostrixResult<u64> {
        let generation = generation(self.member.store()).await?;
        Ok(fence(generation, lead.term()))
    }

    /// Copies the artifacts of the server that leads and the files sent for the
    /// applications, for as long as this one waits.
    pub async fn follow_artifacts(&self) {
        tokio::join!(
            self.follow(What::Artifacts, self.settings.artifacts.as_ref()),
            self.follow(What::Sent, self.settings.sent.as_ref()),
        );
    }

    async fn follow(&self, what: What, store: Option<&ArtifactStore>) {
        let Some(store) = store else {
            return;
        };
        let mut said = false;
        loop {
            tokio::time::sleep(copies::EVERY).await;
            let me = self.standing().id;
            let Some(leader) = self.leader().filter(|leader| leader.id != me) else {
                continue;
            };
            let peer = Peer {
                name: leader.name,
                address: leader.address,
            };
            let channel = Arc::clone(&self.channel) as Arc<dyn Channel>;
            match copies::follow((what, store), channel, leader.id, peer).await {
                Ok(came) => {
                    said = false;
                    if came > 0 {
                        tracing::info!(came, ?what, "artifacts copied from the server that leads");
                    }
                }
                Err(error) if !said => {
                    said = true;
                    tracing::warn!(%error, ?what, "the artifacts of the server that leads are not copied");
                }
                Err(_) => {}
            }
        }
    }

    /// Stops it.
    pub async fn stop(&self) -> HostrixResult<()> {
        self.member.stop().await
    }

    /// Puts what the quorum has in place of what this server had.
    pub async fn rebuild(
        &self,
        lead: &Lead,
        files: &Files,
        database: &Path,
    ) -> HostrixResult<bool> {
        rebuild(lead, files, database).await
    }

    /// Makes of this server, stopped, a quorum of its own that goes on from
    /// what it has: when the others are lost for good. What only they had is
    /// lost, and none of them may start again: each is to be emptied, then
    /// joined anew.
    ///
    /// Answers how many objects it goes on with.
    pub async fn go_on_alone(settings: &Settings) -> HostrixResult<usize> {
        let path = settings.dir.join("ticket.json");
        let kept: Kept = read_json(&path)?
            .ok_or_else(|| HostrixError::Conflict("this server is in no quorum".into()))?;
        let store = Store::open(store_options(&settings.dir)).await?;
        if !has_state(&store).await? {
            return Err(HostrixError::Conflict(
                "this server has nothing of the state of HOSTRIX: restore a backup instead".into(),
            ));
        }
        let mut objects = store.objects().await?;
        let generation = generation(&store).await?;
        store.close()?;
        drop(store);
        // The proofs of the others are worth nothing any more.
        let authority = format!("files/{}/", folder_of_authority(&settings.dir)?);
        objects.retain(|name, _| !name.starts_with("quorum/") && !name.starts_with(&authority));

        set_aside(&settings.dir.join("db"))?;
        set_aside(&authority_dir(&settings.dir))?;
        let new = Kept {
            ticket: found_ticket(settings)?,
            given: kept.given,
            founder: true,
        };
        let store = Store::open(store_options(&settings.dir)).await?;
        let member = Member::start(new.ticket.id, store, Arc::new(Nobody), settings.rhythm).await?;
        member.found(settings.me.clone()).await?;
        let lead = member.lead().await?;
        for (name, data) in &objects {
            lead.put(name, data).await?;
        }
        lead.put(GENERATION, (generation + 1).to_string().as_bytes())
            .await?;
        member.stop().await?;
        write_json(&path, &new)?;
        Ok(objects.len())
    }
}

/// The folder of the authority, from the data directory.
fn folder_of_authority(dir: &Path) -> HostrixResult<String> {
    let name = dir.file_name().and_then(|name| name.to_str());
    name.map(|name| format!("{name}/ca"))
        .ok_or_else(|| HostrixError::Config(format!("{} names no folder", dir.display())))
}

async fn generation(store: &Store) -> HostrixResult<u64> {
    let kept = store.object(GENERATION).await?;
    Ok(kept
        .and_then(|text| String::from_utf8(text).ok()?.parse().ok())
        .unwrap_or(1))
}

/// Reaches nobody.
struct Nobody;

#[async_trait]
impl Channel for Nobody {
    async fn ask(&self, _: u64, peer: &Peer, _: Request) -> HostrixResult<Reply> {
        Err(HostrixError::Unavailable(format!(
            "{} is not reached",
            peer.name
        )))
    }
}

/// How the quorum is, as the server that leads sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Where the server that leads is.
    #[serde(flatten)]
    pub standing: Standing,
    /// The number its orders carry.
    pub fence: u64,
    /// How many more servers may be lost without stopping, those that do not
    /// answer now being lost already.
    pub spare: usize,
}

/// The server that leads, with the state open.
#[derive(Debug)]
pub struct Leading {
    keeper: Keeper,
    authority: ClusterCa,
    generation: u64,
    changing: Mutex<()>,
}

/// How far behind a member may be to be given a vote.
const CLOSE: u64 = 64;

/// How often the proofs of the members are renewed.
const RENEWED: Duration = Duration::from_secs(24 * 3600);

impl Leading {
    /// With the `database` opened as [`Keeper::replication`] says. The first
    /// copy is with the others once this answers.
    pub async fn open(
        quorum: &Quorum,
        lead: Lead,
        files: Files,
        database: Arc<Database>,
    ) -> HostrixResult<Self> {
        let authority = ClusterCa::open(&authority_dir(&quorum.settings.dir))?;
        let store = lead.member().store();
        let generation = generation(store).await?;
        if store.object(GENERATION).await?.is_none() {
            lead.put(GENERATION, generation.to_string().as_bytes())
                .await?;
        }
        lead.member().call_me(quorum.settings.me.clone()).await?;
        let keeper = Keeper::new(lead, files, database).await?;
        keeper.keep().await?;
        Ok(Self {
            keeper,
            authority,
            generation,
            changing: Mutex::default(),
        })
    }

    /// The lead.
    pub fn lead(&self) -> &Lead {
        self.keeper.lead()
    }

    /// The number the orders of this leader carry: greater than the one of
    /// every leader before.
    pub fn fence(&self) -> u64 {
        fence(self.generation, self.lead().term())
    }

    /// Everything done before this call is on a majority when it answers.
    pub async fn keep(&self) -> HostrixResult<()> {
        self.keeper.keep().await
    }

    /// How the quorum is.
    pub fn status(&self) -> Status {
        let standing = self.lead().member().standing();
        let voters = standing.members.iter().filter(|m| m.votes);
        let there = voters.clone().filter(|m| m.reached == Some(true)).count();
        let majority = voters.count() / 2 + 1;
        Status {
            fence: self.fence(),
            spare: there.saturating_sub(majority),
            standing,
        }
    }

    fn named(&self, name: &str) -> HostrixResult<u64> {
        let members = self.lead().member().standing().members;
        let found = members.iter().find(|member| member.name == name);
        found
            .map(|member| member.id)
            .ok_or_else(|| HostrixError::not_found("server of the quorum", name))
    }

    /// Adds a server, and gives what it needs to join, once. It receives
    /// everything as soon as it starts, then votes ([`Leading::tend`]).
    pub async fn invite(&self, me: Peer) -> HostrixResult<Ticket> {
        check(&me)?;
        let _one = self.changing.lock().await;
        let member = self.lead().member();
        let members = member.standing().members;
        if members
            .iter()
            .any(|m| m.name == me.name || m.address == me.address)
        {
            return Err(HostrixError::Conflict(format!(
                "{} or {} is a server of the quorum already",
                me.name, me.address
            )));
        }
        // A number is given once, whatever became of the one that had it.
        let last = member.store().object(LAST).await?;
        let last: u64 = last
            .and_then(|text| String::from_utf8(text).ok()?.parse().ok())
            .unwrap_or(0);
        let highest = members.iter().map(|m| m.id).max().unwrap_or(0);
        let id = last.max(highest) + 1;
        self.lead().put(LAST, id.to_string().as_bytes()).await?;
        let ticket = ticket(&self.authority, id, me.clone())?;
        member.invite(id, me).await?;
        self.keep().await?;
        Ok(ticket)
    }

    /// Removes the server `name`, whose proof is worth nothing from now on.
    pub async fn dismiss(&self, name: &str) -> HostrixResult<()> {
        let _one = self.changing.lock().await;
        let id = self.named(name)?;
        self.lead().member().dismiss(id).await?;
        revoke(self.lead(), &self.authority, id).await?;
        self.keep().await
    }

    /// Whether the server `name` may take the lead.
    pub fn may_lead(&self, name: &str) -> HostrixResult<()> {
        let id = self.named(name)?;
        let standing = self.lead().member().standing();
        let ready = standing
            .members
            .iter()
            .any(|m| m.id == id && m.votes && follows(m));
        if id == standing.id {
            Err(HostrixError::Conflict(format!("{name} leads already")))
        } else if ready {
            Ok(())
        } else {
            Err(HostrixError::Conflict(format!(
                "{name} does not vote, does not answer, or does not have everything yet"
            )))
        }
    }

    /// Gives its place to the server `name`, which has everything.
    pub async fn give_place(&self, name: &str) -> HostrixResult<()> {
        let _one = self.changing.lock().await;
        let id = self.named(name)?;
        self.keep().await?;
        self.lead().member().give_place(id).await
    }

    /// Gives a vote to those that have everything, when it helps: an even
    /// number of votes stands the loss of no more servers than one less.
    async fn give_votes(&self) -> HostrixResult<()> {
        let _one = self.changing.lock().await;
        let member = self.lead().member();
        let members = member.standing().members;
        let votes = members.iter().filter(|m| m.votes).count();
        let mut ready: Vec<u64> = members
            .iter()
            .filter(|m| !m.votes && follows(m))
            .map(|m| m.id)
            .collect();
        if (votes + ready.len()).is_multiple_of(2) {
            ready.pop();
        }
        if ready.is_empty() {
            return Ok(());
        }
        tracing::info!(members = ?ready, "they have everything: they vote from now on");
        member.give_votes(ready).await
    }

    /// Keeps the quorum going, until this server does not lead any more:
    /// what changes is sent each second, whoever made it, the servers that
    /// joined are given a vote, and the proofs are renewed each day.
    pub async fn tend(&self) {
        let mut renewed: Option<tokio::time::Instant> = None;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut well = true;
        while self.lead().holds() {
            tick.tick().await;
            let tended = async {
                self.keep().await?;
                self.give_votes().await?;
                if renewed.is_none_or(|at| at.elapsed() > RENEWED) {
                    renew(self.lead(), &self.authority).await?;
                    renewed = Some(tokio::time::Instant::now());
                }
                Ok::<_, HostrixError>(())
            };
            match tended.await {
                Ok(()) if !well => {
                    well = true;
                    tracing::info!("the quorum has everything again");
                }
                Err(error) if well => {
                    well = false;
                    tracing::warn!(%error, "the quorum does not have what was done last");
                }
                _ => {}
            }
        }
    }
}

/// Whether a member answers, and has everything or nearly.
fn follows(member: &MemberView) -> bool {
    member.reached == Some(true) && member.behind.is_some_and(|behind| behind <= CLOSE)
}

/// The number of a leader: elections count within a generation.
fn fence(generation: u64, term: u64) -> u64 {
    (generation << 32) | (term & 0xFFFF_FFFF)
}

/// Whether `peer` can be reached under its name and address.
pub fn check(peer: &Peer) -> HostrixResult<()> {
    let name = (1..=63).contains(&peer.name.len())
        && peer
            .name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !peer.name.starts_with('-')
        && !peer.name.ends_with('-');
    if !name {
        return Err(HostrixError::invalid(format!(
            "{:?} cannot name a server (lower-case letters, digits and dashes)",
            peer.name
        )));
    }
    let address = peer.address.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty()
            && !host.contains(char::is_whitespace)
            && port.parse::<u16>().is_ok_and(|port| port > 0)
    });
    if !address {
        return Err(HostrixError::invalid(format!(
            "{:?} is not a name and a port, as cloud-2.example.com:7444",
            peer.address
        )));
    }
    Ok(())
}

impl Status {
    /// What is to be known of the quorum, in one line, when something is
    /// missing.
    pub fn missing(&self) -> Option<String> {
        let away: Vec<&str> = self
            .standing
            .members
            .iter()
            .filter(|m| m.id != self.standing.id && !follows(m))
            .map(|m| m.name.as_str())
            .collect();
        (!away.is_empty()).then(|| format!("{} do not follow", away.join(", ")))
    }

    /// Whether this server leads.
    pub fn leads(&self) -> bool {
        self.standing.role == Role::Leader
    }
}
