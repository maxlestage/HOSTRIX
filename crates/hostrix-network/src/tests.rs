use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::*;

/// A TCP server answering its name, then echoing.
async fn server(name: &'static str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                stream.write_all(name.as_bytes()).await.unwrap();
                let mut buf = [0u8; 64];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

async fn refused() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
}

/// Connects to the service port: who answers, and the echo of `ping`.
async fn ask(port: u16) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut name = vec![0u8; 3];
    stream.read_exact(&mut name).await.unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    stream.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"ping");
    String::from_utf8(name).unwrap()
}

fn loopback() -> Vec<IpAddr> {
    vec![IpAddr::from([127, 0, 0, 1])]
}

#[test]
fn variables_are_named_after_the_applications() {
    assert_eq!(variable("api"), "HOSTRIX_SERVICE_API");
    assert_eq!(variable("my-db"), "HOSTRIX_SERVICE_MY_DB");
}

#[test]
fn service_ports_are_stable_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("network/services.json");
    let (a, b, c) = (AppId::new(), AppId::new(), AppId::new());
    let ports = ServicePorts::open(&file, 23300..=23301).unwrap();
    assert_eq!(ports.of(a).unwrap(), 23300);
    assert_eq!(ports.of(b).unwrap(), 23301);
    assert_eq!(ports.of(a).unwrap(), 23300, "the same again");
    assert_eq!(
        ports.of(c).unwrap_err().kind(),
        hostrix_core::ErrorKind::LimitExceeded
    );

    // After a restart: the same ports.
    let again = ServicePorts::open(&file, 23300..=23301).unwrap();
    assert_eq!(again.of(b).unwrap(), 23301);
    assert_eq!(again.release(a).unwrap(), Some(23300));
    assert_eq!(again.of(c).unwrap(), 23300, "given back, given again");
    assert_eq!(again.release(a).unwrap(), None);

    std::fs::write(&file, "{").unwrap();
    assert_eq!(
        ServicePorts::open(&file, 23300..=23301).unwrap_err().kind(),
        hostrix_core::ErrorKind::Config
    );
}

#[tokio::test]
async fn connections_go_to_the_instances_in_turn() {
    let one = server("one").await;
    let two = server("two").await;
    let down = refused().await;
    let network = Network::new(ServicePorts::in_memory(23310..=23319), loopback());
    let app = AppId::new();
    let port = network.expose(app, "api", vec![one, two]).await.unwrap();
    assert_eq!(network.port(app), Some(port));
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(ask(port).await);
    }
    assert_eq!(seen, ["one", "two", "one", "two"]);

    // An instance down is skipped.
    network.expose(app, "api", vec![down, two]).await.unwrap();
    for _ in 0..3 {
        assert_eq!(ask(port).await, "two");
    }

    // A connection open across a change keeps going.
    let mut open = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut name = [0u8; 3];
    open.read_exact(&mut name).await.unwrap();
    assert_eq!(
        network.expose(app, "api", vec![one]).await.unwrap(),
        port,
        "same port"
    );
    open.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    open.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"ping");
    assert_eq!(ask(port).await, "one");

    // Withdrawn: the port no longer answers, but stays the application's.
    assert!(network.withdraw(app));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    assert_eq!(network.expose(app, "api", vec![two]).await.unwrap(), port);
    assert_eq!(ask(port).await, "two");
    network.forget(app).unwrap();
    assert!(network.port(app).is_none());
}

#[tokio::test]
async fn instances_learn_where_the_others_are() {
    let one = server("one").await;
    let network = Network::new(ServicePorts::in_memory(23320..=23329), loopback());
    let api = network
        .expose(AppId::new(), "api", vec![one])
        .await
        .unwrap();
    let db = network
        .expose(AppId::new(), "my-db", vec![one])
        .await
        .unwrap();
    let native = network.env(false);
    assert_eq!(native["HOSTRIX_SERVICE_API"], format!("127.0.0.1:{api}"));
    assert_eq!(native["HOSTRIX_SERVICE_MY_DB"], format!("127.0.0.1:{db}"));
    let container = network.env(true);
    assert_eq!(
        container["HOSTRIX_SERVICE_API"],
        format!("host.docker.internal:{api}")
    );
}

#[tokio::test]
async fn a_taken_port_is_said() {
    let taken = TcpListener::bind("127.0.0.1:23330").await.unwrap();
    let network = Network::new(ServicePorts::in_memory(23330..=23330), loopback());
    let error = network
        .expose(AppId::new(), "api", Vec::new())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), hostrix_core::ErrorKind::Unavailable);
    drop(taken);
}
