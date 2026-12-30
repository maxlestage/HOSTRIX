//! Servers that talk over mutual TLS on this machine, each with the
//! database of HOSTRIX: what one did is there when another takes over.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hostrix_agent_protocol::tls::ClusterCa;
use hostrix_artifacts::ArtifactStore;
use hostrix_core::clock::ManualClock;
use hostrix_database::stores::{NewApp, Stores};
use hostrix_database::{BackupSettings, Database, DatabaseOptions};
use hostrix_quorum::kinds::{Bytes, Peer};
use hostrix_quorum::member::{Lead, Member, Rhythm};
use hostrix_quorum::replica::{Files, Keeper, has_state, rebuild};
use hostrix_quorum::secure::{Credentials, Secure, Ticket, renew, revoke, serve};
use hostrix_quorum::store::Store;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// Quick, for a test: a failover takes a second or two.
const RHYTHM: Rhythm = Rhythm {
    heartbeat: Duration::from_millis(150),
    silence: (Duration::from_millis(900), Duration::from_millis(1800)),
};

struct Server {
    dir: tempfile::TempDir,
    ticket: Ticket,
    running: Option<(Member, JoinHandle<()>)>,
}

impl Server {
    async fn new(id: u64, authority: &ClusterCa) -> Self {
        let port = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = port.local_addr().unwrap().to_string();
        let mut server = Self {
            dir: tempfile::tempdir().unwrap(),
            ticket: Ticket {
                id,
                me: Peer {
                    name: format!("cloud-{id}"),
                    address,
                },
                identity: authority.issue_member(id).unwrap(),
                authority: authority.cert_pem(),
                revoked: Bytes(authority.crl().unwrap().as_ref().to_vec()),
            },
            running: None,
        };
        server.start_on(port).await;
        server
    }

    async fn start_on(&mut self, port: TcpListener) {
        let quorum = self.dir.path().join("quorum");
        let mut options = DatabaseOptions::new(quorum.join("db"), quorum.join("db.key"));
        options.sync = false;
        let store = Store::open(options).await.unwrap();
        let credentials = Credentials::new(self.ticket.clone(), store.clone());
        let channel = Arc::new(Secure::new(credentials.clone()));
        let member = Member::start(self.ticket.id, store, channel, RHYTHM)
            .await
            .unwrap();
        let answering = member.clone();
        let serving = tokio::spawn(async move {
            let _ = serve(port, answering, credentials).await;
        });
        self.running = Some((member, serving));
    }

    fn member(&self) -> &Member {
        &self.running.as_ref().unwrap().0
    }

    /// Stopped at once, as by a loss of power.
    async fn stop(&mut self) {
        let (member, serving) = self.running.take().unwrap();
        serving.abort();
        member.stop().await.unwrap();
    }
}

fn files(root: &Path) -> Files {
    Files::new(root, &["secrets", "cluster"])
}

/// What hostrixd does once it leads.
async fn open(server: &Server, lead: &Lead) -> (Keeper, Stores, bool) {
    let root = server.dir.path();
    let database = root.join("db");
    let rebuilt = rebuild(lead, &files(root), &database).await.unwrap();
    let mut options = DatabaseOptions::new(&database, root.join("secrets/database.key"));
    options.sync = false;
    options.replication = Some(Keeper::replication(lead));
    options.backup = Some(BackupSettings::new(root.join("backup")));
    let opening = tokio::task::spawn_blocking(move || Database::open(options).unwrap());
    let database = Arc::new(opening.await.unwrap());
    hostrix_database::migrations::migrate(&database)
        .await
        .unwrap();
    let stores = Stores::new(Arc::clone(&database), Arc::new(ManualClock::default()));
    let keeper = Keeper::new(lead.clone(), files(root), database)
        .await
        .unwrap();
    (keeper, stores, rebuilt)
}

async fn names(stores: &Stores) -> Vec<String> {
    let apps = stores.apps().list().await.unwrap();
    let mut names: Vec<String> = apps.into_iter().map(|app| app.name).collect();
    names.sort();
    names
}

async fn leader<'a>(servers: &[&'a Server]) -> (&'a Server, Lead) {
    let leads = servers
        .iter()
        .map(|server| Box::pin(server.member().lead()));
    let first = futures_util::future::select_all(leads);
    let (lead, at, _) = tokio::time::timeout(Duration::from_secs(60), first)
        .await
        .unwrap();
    (servers[at], lead.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn another_server_goes_on_with_what_the_first_did() {
    let keys = tempfile::tempdir().unwrap();
    let authority = ClusterCa::open(keys.path()).unwrap();
    let mut one = Server::new(1, &authority).await;
    let two = Server::new(2, &authority).await;
    let three = Server::new(3, &authority).await;

    // The first was alone, with a database of its own: it gives it.
    let root = one.dir.path().to_owned();
    std::fs::create_dir_all(root.join("cluster/nodes")).unwrap();
    std::fs::write(root.join("cluster/nodes/ca.key"), b"a key").unwrap();
    one.member().found(one.ticket.me.clone()).await.unwrap();
    let lead = one.member().lead().await.unwrap();
    let (keeper, stores, rebuilt) = open(&one, &lead).await;
    assert!(!rebuilt);
    stores.apps().create(NewApp::new("before")).await.unwrap();
    keeper.keep().await.unwrap();
    for other in [&two, &three] {
        lead.member()
            .admit(other.ticket.id, other.ticket.me.clone())
            .await
            .unwrap();
    }
    renew(&lead, &authority).await.unwrap();
    stores.apps().create(NewApp::new("shop")).await.unwrap();
    std::fs::write(root.join("cluster/new"), b"new").unwrap();
    std::fs::remove_file(root.join("cluster/new")).unwrap();
    std::fs::write(root.join("cluster/last"), b"last").unwrap();
    // Two at once: both kept.
    let (a, b) = tokio::join!(keeper.keep(), keeper.keep());
    a.unwrap();
    b.unwrap();
    // As long as before, and at once: noticed all the same.
    std::fs::write(root.join("cluster/last"), b"LAST").unwrap();
    keeper.keep().await.unwrap();
    // Never told kept: the others may not have it.
    stores.apps().create(NewApp::new("doubt")).await.unwrap();

    drop((keeper, stores));
    let term = lead.term();
    drop(lead);
    one.stop().await;
    let (second, lead) = leader(&[&two, &three]).await;
    assert!(lead.term() > term);
    assert!(has_state(lead.member().store()).await.unwrap());
    let (keeper, stores, rebuilt) = open(second, &lead).await;
    assert!(rebuilt);
    assert_eq!(names(&stores).await, ["before", "shop"]);
    let root = second.dir.path();
    assert_eq!(
        std::fs::read(root.join("cluster/nodes/ca.key")).unwrap(),
        b"a key"
    );
    assert_eq!(std::fs::read(root.join("cluster/last")).unwrap(), b"LAST");
    assert!(!root.join("cluster/new").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for (path, mode) in [
            ("secrets", 0o700),
            ("secrets/database.key", 0o600),
            ("cluster/nodes", 0o700),
        ] {
            let found = std::fs::metadata(root.join(path)).unwrap().permissions();
            assert_eq!(found.mode() & 0o777, mode, "{path}");
        }
    }
    stores.apps().create(NewApp::new("second")).await.unwrap();
    keeper.keep().await.unwrap();

    // The first is back. It takes its place again, and what it had alone
    // does not come back with it.
    let port = TcpListener::bind(&one.ticket.me.address).await.unwrap();
    one.start_on(port).await;
    let applied = || lead.member().standing().applied;
    while one.member().standing().applied < applied() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    lead.member().give_place(1).await.unwrap();
    let third = one.member().lead().await.unwrap();
    assert!(!lead.holds());
    assert!(keeper.keep().await.is_err());
    let (keeper, stores, rebuilt) = open(&one, &third).await;
    assert!(rebuilt);
    assert_eq!(names(&stores).await, ["before", "second", "shop"]);
    keeper.keep().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_members_are_answered() {
    use hostrix_quorum::channel::{Channel as _, Request};
    let keys = tempfile::tempdir().unwrap();
    let authority = ClusterCa::open(keys.path()).unwrap();
    let one = Server::new(1, &authority).await;
    let two = Server::new(2, &authority).await;
    one.member().found(one.ticket.me.clone()).await.unwrap();
    let lead = one.member().lead().await.unwrap();
    lead.member().admit(2, two.ticket.me.clone()).await.unwrap();
    let hello = || Request::Piece {
        copy: uuid::Uuid::now_v7(),
        number: 0,
        piece: hostrix_quorum::channel::Piece::Object {
            name: "a".into(),
            upload: "a".into(),
            whole: true,
        },
    };
    let way = |ticket: &Ticket| {
        Secure::new(Credentials::new(
            ticket.clone(),
            two.member().store().clone(),
        ))
    };
    let known = way(&two.ticket);
    known.ask(1, &one.ticket.me, hello()).await.unwrap();
    // The one asked must be the one expected.
    assert!(known.ask(3, &one.ticket.me, hello()).await.is_err());

    // Of another authority, a node of the same one, and a member revoked.
    let elsewhere = tempfile::tempdir().unwrap();
    let mut other = two.ticket.clone();
    other.identity = ClusterCa::open(elsewhere.path())
        .unwrap()
        .issue_member(2)
        .unwrap();
    assert!(way(&other).ask(1, &one.ticket.me, hello()).await.is_err());
    other.identity = authority.issue("lyon-1").unwrap();
    assert!(way(&other).ask(1, &one.ticket.me, hello()).await.is_err());

    lead.member().dismiss(2).await.unwrap();
    revoke(&lead, &authority, 2).await.unwrap();
    assert!(known.ask(1, &one.ticket.me, hello()).await.is_err());
    assert!(
        way(&two.ticket)
            .ask(1, &one.ticket.me, hello())
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_is_invited_joins_and_is_sent_away() {
    use hostrix_quorum::quorum::{Leading, Quorum, Settings};
    let free = async || {
        let port = TcpListener::bind("127.0.0.1:0").await.unwrap();
        port.local_addr().unwrap()
    };
    let settings = async |dir: &Path, name: &str, ticket: Option<&Path>| {
        let listen = free().await;
        Settings {
            dir: dir.join("quorum"),
            me: Peer {
                name: name.into(),
                address: listen.to_string(),
            },
            listen,
            ticket: ticket.map(Path::to_owned),
            rhythm: RHYTHM,
            artifacts: Some(ArtifactStore::new(
                dir.join("artifacts"),
                Arc::new(ManualClock::default()),
            )),
            sent: Some(ArtifactStore::new(
                dir.join("sent"),
                Arc::new(ManualClock::default()),
            )),
        }
    };
    let dirs: Vec<_> = (0..2).map(|_| tempfile::tempdir().unwrap()).collect();
    let root = dirs[0].path();
    let one = settings(root, "cloud-1", None).await;
    let quorum = Quorum::open(one.clone()).await.unwrap();
    let lead = quorum.lead().await.unwrap();
    let mut options = DatabaseOptions::new(root.join("db"), root.join("secrets/database.key"));
    options.sync = false;
    options.replication = Some(Keeper::replication(&lead));
    let opening = tokio::task::spawn_blocking(move || Database::open(options).unwrap());
    let database = Arc::new(opening.await.unwrap());
    let leading = Leading::open(&quorum, lead, files(root), database).await;
    let leading = Arc::new(leading.unwrap());
    let tending = Arc::clone(&leading);
    tokio::spawn(async move { tending.tend().await });

    let given = root.join("cloud-2.json");
    let two = settings(dirs[1].path(), "cloud-2", Some(&given)).await;
    let ticket = leading.invite(two.me.clone()).await.unwrap();
    assert_eq!(ticket.id, 2);
    assert!(leading.invite(two.me.clone()).await.is_err(), "twice");
    let mut bad = two.me.clone();
    bad.name = "Cloud 2".into();
    assert!(leading.invite(bad).await.is_err());
    std::fs::write(&given, serde_json::to_vec(&ticket).unwrap()).unwrap();

    let there = |name: &'static str| {
        let status = leading.status();
        let found = status.standing.members.into_iter();
        found.into_iter().find(|member| member.name == name)
    };
    let until = async |what: &str, is: &dyn Fn() -> bool| {
        let looking = async {
            while !is() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let within = tokio::time::timeout(Duration::from_secs(20), looking);
        within.await.unwrap_or_else(|_| panic!("{what}"));
    };
    // Not started yet: it counts for nothing, and stops nothing.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(leading.lead().holds());
    let absent = there("cloud-2").unwrap();
    assert!(!absent.votes && absent.reached == Some(false), "{absent:?}");
    assert!(leading.status().missing().unwrap().contains("cloud-2"));

    let second = Quorum::open(two.clone()).await.unwrap();
    until("it has everything", &|| {
        leading.status().missing().is_none()
    })
    .await;
    // Two votes would stand no loss, and stop at the loss of either one.
    assert!(!there("cloud-2").unwrap().votes);
    assert!(leading.may_lead("cloud-2").is_err());
    until("it knows who leads", &|| {
        second
            .leader()
            .is_some_and(|leader| leader.name == "cloud-1")
    })
    .await;

    // What is built here is copied there, in several pieces, then goes with
    // what replaced it.
    let (mine, copy) = (one.artifacts.unwrap(), two.artifacts.clone().unwrap());
    let following = second.clone();
    let following = tokio::spawn(async move { following.follow_artifacts().await });
    let app = hostrix_core::id::AppId::new();
    let build = async |fill: u8| {
        let packaged = root.join("packaged");
        std::fs::create_dir_all(&packaged).unwrap();
        // Nothing gzip can make small.
        let mut noise = vec![0u8; 9 * 1024 * 1024];
        let mut state = u64::from(fill) + 1;
        for byte in &mut noise {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            *byte = (state >> 40) as u8;
        }
        std::fs::write(packaged.join("server"), noise).unwrap();
        let id = hostrix_core::id::BuildId::new();
        let mode = hostrix_contracts::model::ExecutionMode::Native;
        mine.adopt(app, id, &packaged, mode, None).await.unwrap()
    };
    let arrives = async |artifact: &hostrix_artifacts::StoredArtifact| {
        for _ in 0..400 {
            if let Ok(found) = copy.get(app, artifact.build).await {
                assert_eq!(&found, artifact);
                return copy.verify(&found).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{} was not copied", artifact.build);
    };
    let first = build(1).await;
    arrives(&first).await;
    let next = build(2).await;
    arrives(&next).await;
    // One that a newer one replaced goes; the last stays, whatever happens.
    for gone in [&first, &next] {
        mine.remove(app, gone.build).await.unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(copy.every().await.unwrap(), std::slice::from_ref(&next));
    }
    // So are the files sent for the applications.
    let (mine, copy) = (one.sent.unwrap(), two.sent.clone().unwrap());
    let packaged = root.join("packed");
    std::fs::create_dir_all(&packaged).unwrap();
    std::fs::write(packaged.join("files.tar.gz"), "sent").unwrap();
    let id = hostrix_core::id::BuildId::new();
    let mode = hostrix_contracts::model::ExecutionMode::Native;
    let sent = mine.adopt(app, id, &packaged, mode, None).await.unwrap();
    for _ in 0..400 {
        if copy.get(app, id).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(copy.every().await.unwrap(), [sent]);
    following.abort();

    assert!(leading.dismiss("cloud-1").await.is_err(), "it leads");
    leading.dismiss("cloud-2").await.unwrap();
    assert!(there("cloud-2").is_none());
    second.stop().await.unwrap();
    // The number of the one that left is not given again.
    let next = leading.invite(two.me).await.unwrap();
    assert_eq!(next.id, 3);
}
