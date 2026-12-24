//! The channel between the Control Plane and a node, over real sockets:
//! mutual TLS, the identity of the node bound to its messages, a revoked
//! node or a stranger refused.

#![allow(clippy::unwrap_used)]

use hostrix_agent_protocol::tls::{self, ClusterCa, Identity};
use hostrix_agent_protocol::{Message, Receiver, Sender, VERSIONS, frame, negotiate};
use hostrix_contracts::node::NodeInfo;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const KEY: [u8; 32] = [3; 32];

fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// A Control Plane that accepts one connection, reads one hello and says
/// who sent it, or why it refused.
async fn control(ca: &ClusterCa) -> (u16, tokio::task::JoinHandle<Result<String, String>>) {
    let identity = ca.control_identity().unwrap();
    let config = tls::server_config(&ca.cert_pem(), &identity, ca.crls().unwrap()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(config);
    let handle = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut stream = acceptor.accept(socket).await.map_err(|e| e.to_string())?;
        let node = {
            let (_, connection) = stream.get_ref();
            tls::peer_node(connection.peer_certificates().unwrap_or_default())
                .map_err(|e| e.to_string())?
        };
        let envelope = frame::read(&mut stream)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("closed")?;
        tls::bound(&envelope, &node).map_err(|e| e.to_string())?;
        let mut receiver = Receiver::new(KEY, &node);
        let Message::Hello { versions, .. } =
            receiver.open(&envelope, now()).map_err(|e| e.to_string())?
        else {
            return Err("not a hello".into());
        };
        let version = negotiate(VERSIONS, &versions).ok_or("no common version")?;
        let mut sender = Sender::new(KEY, "control", version).unwrap();
        let welcome = sender
            .seal(&Message::Welcome { version, fence: 0 }, now())
            .unwrap();
        frame::write(&mut stream, &welcome)
            .await
            .map_err(|e| e.to_string())?;
        Ok(node)
    });
    (port, handle)
}

/// A node `id` (it says `says` in its messages) that connects and says
/// hello; what the Control Plane answered.
async fn node(ca_pem: &str, identity: &Identity, port: u16, says: &str) -> Result<Message, String> {
    let connector = TlsConnector::from(tls::client_config(ca_pem, identity).unwrap());
    let socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut stream = connector
        .connect(tls::control_server_name(), socket)
        .await
        .map_err(|e| e.to_string())?;
    let mut sender = Sender::new(KEY, says, 1).unwrap();
    let hello = Message::Hello {
        node: NodeInfo {
            id: says.into(),
            name: says.into(),
        },
        versions: vec![1],
        software: "test".into(),
        arch: None,
        machine: None,
    };
    frame::write(&mut stream, &sender.seal(&hello, now()).unwrap())
        .await
        .map_err(|e| e.to_string())?;
    let answer = frame::read(&mut stream)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("closed")?;
    Receiver::new(KEY, "control")
        .open(&answer, now())
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn a_node_with_its_certificate_is_welcomed() {
    let dir = tempfile::tempdir().unwrap();
    let ca = ClusterCa::open(dir.path()).unwrap();
    let identity = ca.issue("node-1").unwrap();
    let (port, control) = control(&ca).await;
    let answer = node(&ca.cert_pem(), &identity, port, "node-1")
        .await
        .unwrap();
    assert_eq!(
        answer,
        Message::Welcome {
            version: 1,
            fence: 0
        }
    );
    assert_eq!(control.await.unwrap().unwrap(), "node-1");
}

#[tokio::test]
async fn a_node_cannot_speak_for_another() {
    let dir = tempfile::tempdir().unwrap();
    let ca = ClusterCa::open(dir.path()).unwrap();
    let identity = ca.issue("node-1").unwrap();
    let (port, control) = control(&ca).await;
    let _ = node(&ca.cert_pem(), &identity, port, "node-2").await;
    let refused = control.await.unwrap().unwrap_err();
    assert!(
        refused.contains("carries a message of \"node-2\""),
        "{refused}"
    );
}

#[tokio::test]
async fn a_revoked_node_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let ca = ClusterCa::open(dir.path()).unwrap();
    let identity = ca.issue("node-1").unwrap();
    assert_eq!(ca.revoke("node-1").unwrap(), 1);
    assert!(ca.is_revoked(identity.serial));
    assert_eq!(ca.revoke("node-1").unwrap(), 0, "once");
    let (port, refusing) = control(&ca).await;
    assert!(
        node(&ca.cert_pem(), &identity, port, "node-1")
            .await
            .is_err()
    );
    let refused = refusing.await.unwrap().unwrap_err();
    assert!(refused.to_lowercase().contains("revoked"), "{refused}");

    // The authority remembers it after a restart; a new certificate works.
    let again = ClusterCa::open(dir.path()).unwrap();
    assert!(again.is_revoked(identity.serial));
    let renewed = again.issue("node-1").unwrap();
    assert_ne!(renewed.serial, identity.serial);
    let (port, welcoming) = control(&again).await;
    node(&again.cert_pem(), &renewed, port, "node-1")
        .await
        .unwrap();
    welcoming.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_stranger_is_refused_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let ca = ClusterCa::open(&dir.path().join("ours")).unwrap();
    let other = ClusterCa::open(&dir.path().join("theirs")).unwrap();

    // A node of another cluster.
    let foreign = other.issue("node-1").unwrap();
    let (port, control_task) = control(&ca).await;
    assert!(
        node(&other.cert_pem(), &foreign, port, "node-1")
            .await
            .is_err()
    );
    assert!(control_task.await.unwrap().is_err());

    // A Control Plane of another cluster: our node does not talk to it.
    let ours = ca.issue("node-1").unwrap();
    let (port, control_task) = control(&other).await;
    let error = node(&ca.cert_pem(), &ours, port, "node-1")
        .await
        .unwrap_err();
    assert!(error.to_lowercase().contains("certificate"), "{error}");
    control_task.abort();

    // A node certificate cannot serve as the Control Plane.
    let impostor = ca.issue("control").unwrap();
    let crl = ca.crls().unwrap();
    let config = tls::server_config(&ca.cert_pem(), &impostor, crl).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(config);
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let _ = acceptor.accept(socket).await;
    });
    assert!(node(&ca.cert_pem(), &ours, port, "node-1").await.is_err());
    server.abort();
}

#[test]
fn the_authority_keeps_its_key_to_itself_and_names_nodes_strictly() {
    let dir = tempfile::tempdir().unwrap();
    let ca = ClusterCa::open(dir.path()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir.path().join("ca.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    for bad in ["", "Node", "-a", "a-", "a.b", &"a".repeat(64)] {
        assert!(ca.issue(bad).is_err(), "{bad:?}");
    }
    // The same authority after a restart: the same certificate.
    let pem = ca.cert_pem();
    assert_eq!(ClusterCa::open(dir.path()).unwrap().cert_pem(), pem);
}

#[test]
fn an_authority_is_replaced_once_every_peer_has_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let ca = ClusterCa::open(dir.path()).unwrap();
    let names = ["node-1", "node-2"].map(tls::node_name);
    for id in ["node-1", "node-2"] {
        ca.issue(id).unwrap();
    }
    let first = ca.authorities().unwrap();
    let control = ca.control_identity().unwrap();
    assert!(ca.awaited(&names).is_empty(), "nothing is replaced");
    assert!(ca.up_to_date(&names[0], 3600));
    assert!(ca.serves(control.serial, 3600));

    ca.introduce().unwrap();
    assert!(ca.introduce().is_err(), "one at a time");
    assert_eq!(ca.awaited(&names), names);
    assert_eq!(ca.crls().unwrap().len(), 2);
    assert!(!ca.up_to_date(&names[0], 3600));
    assert!(ca.serves(control.serial, 3600), "the peers know this one");
    // Given, not kept yet; then kept, and it is remembered.
    let next = ca.renew(&names[0], false).unwrap();
    assert_eq!(ca.awaited(&names).len(), 2);
    ca.holds(&names[0], next.serial).unwrap();
    let ca = ClusterCa::open(dir.path()).unwrap();
    assert_eq!(ca.awaited(&names), [names[1].clone()]);
    // A peer too old for the authorities is still awaited; one registered
    // meanwhile is not.
    let alone = ca.renew(&names[1], true).unwrap();
    ca.holds(&names[1], alone.serial).unwrap();
    assert_eq!(ca.awaited(&names), [names[1].clone()]);
    ca.issue("node-3").unwrap();
    assert!(ca.awaited(&[tls::node_name("node-3")]).is_empty());

    ca.settle().unwrap();
    assert!(!ca.serves(control.serial, 3600));
    assert!(!dir.path().join("ca.key").exists(), "erased");
    let ca = ClusterCa::open(dir.path()).unwrap();
    let last = ca.authorities().unwrap();
    assert_eq!(last.len(), 1);
    assert_ne!(last[0].id, first[0].id);
    // It has the next one, and is told to trust it alone.
    assert!(!ca.up_to_date(&names[0], 3600));
    assert_eq!(ca.revoke("node-1").unwrap(), 2, "whoever signed them");
}
