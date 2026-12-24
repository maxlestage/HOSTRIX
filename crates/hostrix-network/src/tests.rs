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

/// Keeps what it was told; refuses when asked to.
#[derive(Debug, Default)]
struct Told {
    plans: Mutex<Vec<Vec<Reach>>>,
    refuse: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl Segmenter for Told {
    async fn segment(&self, apps: &[Reach]) -> HostrixResult<()> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(HostrixError::Unavailable(
                "hostrix-agent does not answer".into(),
            ));
        }
        self.plans.lock().unwrap().push(apps.to_vec());
        Ok(())
    }
}

/// Waits for what was asked without waiting ([`Network::enforce_soon`]).
async fn settled(told: &Told, plans: usize) {
    for _ in 0..200 {
        if told.plans.lock().unwrap().len() >= plans {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the agent was told {} times, not {plans}",
        told.plans.lock().unwrap().len()
    );
}

#[tokio::test]
async fn kept_apart_an_application_learns_and_reaches_only_what_it_was_given() {
    let told = Arc::new(Told::default());
    let ports = ServicePorts::in_memory(23600..=23609);
    let open = Network::new(
        ServicePorts::in_memory(23610..=23619),
        vec!["127.0.0.1".parse().unwrap()],
    );
    let network =
        Network::new(ports, vec!["127.0.0.1".parse().unwrap()]).restricted(Some(told.clone()));
    assert_eq!(network.between(), Between::Restricted);
    // Not said to hold before the agent took it once.
    assert!(!network.enforced() && !open.enforced());
    let (shop, api, blog) = (AppId::new(), AppId::new(), AppId::new());
    let shop_instance = server("shp").await;
    let api_instance = server("api").await;
    let shop_port = network
        .expose(shop, "shop", vec![shop_instance])
        .await
        .unwrap();
    let api_port = network
        .expose(api, "api", vec![api_instance])
        .await
        .unwrap();
    let blog_port = network
        .expose(blog, "blog", vec![refused().await])
        .await
        .unwrap();
    // Told without being asked, and the latest only (three changes may
    // be told at once).
    settled(&told, 1).await;
    network.enforce().await.unwrap();

    // Nothing was given: each learns where itself is, nothing else.
    assert_eq!(
        network.env_for(shop, false),
        BTreeMap::from([(
            "HOSTRIX_SERVICE_SHOP".to_owned(),
            format!("127.0.0.1:{shop_port}")
        )])
    );
    assert!(!network.reaches(shop, api));
    assert!(network.reaches(shop, shop));
    let plan = network.plan();
    let of = |plan: &[Reach], app: AppId| plan.iter().find(|r| r.app == app).cloned().unwrap();
    assert_eq!(of(&plan, shop).own, [shop_instance.port()].into());
    assert_eq!(of(&plan, shop).reach, [shop_port].into());

    // The shop is given the API: one way.
    assert!(network.allow(shop, api));
    assert!(!network.allow(shop, api), "already");
    network.enforce().await.unwrap();
    assert!(network.reaches(shop, api) && !network.reaches(api, shop));
    let env = network.env_for(shop, true);
    assert_eq!(env.len(), 2);
    assert_eq!(
        env["HOSTRIX_SERVICE_API"],
        format!("host.docker.internal:{api_port}")
    );
    assert!(
        !network
            .env_for(api, false)
            .contains_key("HOSTRIX_SERVICE_SHOP")
    );
    assert!(
        !network
            .env_for(blog, false)
            .contains_key("HOSTRIX_SERVICE_API")
    );
    let last = told.plans.lock().unwrap().last().cloned().unwrap();
    assert_eq!(of(&last, shop).reach, [shop_port, api_port].into());
    assert_eq!(of(&last, api).reach, [api_port].into());
    assert_eq!(of(&last, blog).reach, [blog_port].into());

    // Told only when something changed.
    let times = told.plans.lock().unwrap().len();
    network.enforce().await.unwrap();
    assert_eq!(told.plans.lock().unwrap().len(), times);

    // An agent that does not answer: said, and told again the next time.
    told.refuse.store(true, Ordering::SeqCst);
    assert!(network.deny(shop, api));
    assert!(!network.deny(shop, api), "already");
    let error = network.enforce().await.unwrap_err();
    assert!(error.to_string().contains("does not answer"), "{error}");
    assert!(!network.enforced(), "the rules do not follow");
    told.refuse.store(false, Ordering::SeqCst);
    network.enforce().await.unwrap();
    assert!(network.enforced());
    let last = told.plans.lock().unwrap().last().cloned().unwrap();
    assert_eq!(of(&last, shop).reach, [shop_port].into());
    assert!(
        !network
            .env_for(shop, false)
            .contains_key("HOSTRIX_SERVICE_API")
    );

    // The containers of an application are known by their addresses.
    let container: Ipv4Addr = "172.18.0.7".parse().unwrap();
    network.set_addresses(shop, BTreeSet::from([container]));
    network.enforce().await.unwrap();
    let last = told.plans.lock().unwrap().last().cloned().unwrap();
    assert_eq!(of(&last, shop).addresses, [container].into());
    assert!(of(&last, blog).addresses.is_empty());
    network.set_addresses(shop, BTreeSet::new());
    assert!(of(&network.plan(), shop).addresses.is_empty());

    // An application given something before its first release is in the
    // plan: its rules are there when its first instance starts.
    let soon = AppId::new();
    network.allow(soon, api);
    let plan = network.plan();
    assert_eq!(of(&plan, soon).reach, [api_port].into());
    assert!(of(&plan, soon).own.is_empty());

    // An application deleted takes what it was given, and what was given
    // it, with it.
    network.allow(shop, api);
    network.enforce().await.unwrap();
    network.forget(api).unwrap();
    network.enforce().await.unwrap();
    assert!(!network.reaches(shop, api));
    let last = told.plans.lock().unwrap().last().cloned().unwrap();
    assert!(
        last.iter().all(|r| r.app != api && r.app != soon),
        "{last:?}"
    );
    assert_eq!(of(&last, shop).reach, [shop_port].into());

    // Read from the database at the start.
    network.set_links(BTreeMap::from([(blog, BTreeSet::from([shop]))]));
    assert!(network.reaches(blog, shop) && !network.reaches(shop, blog));

    // Open: everything is learnt, as before, and nobody is told.
    let a = open
        .expose(shop, "shop", vec![shop_instance])
        .await
        .unwrap();
    let b = open.expose(api, "api", vec![api_instance]).await.unwrap();
    assert_eq!(open.between(), Between::Open);
    assert!(open.reaches(shop, api));
    assert_eq!(open.env_for(shop, false), open.env(false));
    assert_eq!(open.env(false).len(), 2);
    assert_ne!(a, b);
    open.enforce().await.unwrap();

    assert_eq!(Between::parse("restricted").unwrap(), Between::Restricted);
    assert_eq!(Between::parse("open").unwrap().as_str(), "open");
    assert!(Between::parse("closed").is_err());
}

#[tokio::test]
async fn a_database_is_reached_by_the_bridge_and_named_to_nobody() {
    let network = Network::new(ServicePorts::in_memory(23420..=23421), loopback());
    let (id, app) = (AppId::new(), AppId::new());
    let one = server("one").await;
    // On Linux, every 127.x.y.z is this computer: two bridges to try.
    let bridge = |last: u8| IpAddr::from([127, 0, 9, last]);
    let expose = async |besides| network.expose_apart(id, "store", vec![one], besides).await;
    let port = expose(None).await.unwrap();
    let answers = async |ip: IpAddr| TcpStream::connect((ip, port)).await.is_ok();
    assert!(!answers(bridge(1)).await);
    for besides in [Some(bridge(1)), Some(bridge(1)), None] {
        assert_eq!(expose(besides).await.unwrap(), port);
        assert!(answers(bridge(1)).await, "{besides:?}");
        assert_eq!(ask(port).await, "one");
    }
    // The bridge is another one from now on.
    expose(Some(bridge(2))).await.unwrap();
    assert!(answers(bridge(2)).await);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!answers(bridge(1)).await);
    assert!(network.env_for(app, false).is_empty());
    network.forget(id).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!answers(bridge(2)).await);
}
