use std::sync::atomic::{AtomicU16, Ordering};

use hostrix_core::id::InstanceId;

use super::*;

/// A place in memory: what it was sent, and what it answers.
#[derive(Debug, Default)]
struct Simulated {
    got: Mutex<Vec<(String, bool, Vec<u8>)>>,
    /// 0: it takes everything; else, what it answers.
    answers: AtomicU16,
}

impl Simulated {
    /// The lines received since the last time.
    fn lines(&self) -> Vec<String> {
        let got = std::mem::take(&mut *self.got.lock().unwrap());
        got.iter().flat_map(|(_, _, body)| texts(body)).collect()
    }
}

#[async_trait]
impl Sender for Simulated {
    async fn send(&self, place: &Place, outside: bool, body: Vec<u8>) -> Result<(), Refused> {
        match self.answers.load(Ordering::SeqCst) {
            0 => {
                let mut got = self.got.lock().unwrap();
                got.push((place.url.clone(), outside, body));
                Ok(())
            }
            400 => Err(Refused::Never("it answers 400".into())),
            other => Err(Refused::Later(format!("it answers {other}"))),
        }
    }
}

#[derive(Debug, Default)]
struct Names(Mutex<HashMap<AppId, String>>);

#[async_trait]
impl Named for Names {
    async fn names(&self) -> HostrixResult<HashMap<AppId, String>> {
        Ok(self.0.lock().unwrap().clone())
    }
}

/// The fields of a message: their number, and what they hold.
fn fields(mut bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    fn varint(bytes: &mut &[u8]) -> u64 {
        let (mut value, mut shift) = (0, 0);
        loop {
            let byte = bytes[0];
            *bytes = &bytes[1..];
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return value;
            }
            shift += 7;
        }
    }
    let mut found = Vec::new();
    while !bytes.is_empty() {
        let tag = varint(&mut bytes);
        let size = match tag & 7 {
            1 => 8,
            2 => varint(&mut bytes) as usize,
            other => panic!("wire type {other}"),
        };
        found.push(((tag >> 3) as u8, bytes[..size].to_vec()));
        bytes = &bytes[size..];
    }
    found
}

/// What the only `path` of `bytes` leads to, field by field.
fn at(bytes: &[u8], path: &[u8]) -> Vec<Vec<u8>> {
    let Some((first, rest)) = path.split_first() else {
        return vec![bytes.to_vec()];
    };
    let inner = fields(bytes)
        .into_iter()
        .filter(|(field, _)| field == first);
    inner.flat_map(|(_, value)| at(&value, rest)).collect()
}

/// The text of each line of a request.
fn texts(body: &[u8]) -> Vec<String> {
    at(body, &[1, 2, 2, 5, 1])
        .into_iter()
        .map(|text| String::from_utf8(text).unwrap())
        .collect()
}

struct World {
    dir: tempfile::TempDir,
    store: LogStore,
    names: Arc<Names>,
    sender: Arc<Simulated>,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        World {
            store: LogStore::new(dir.path().join("logs")),
            dir,
            names: Arc::default(),
            sender: Arc::default(),
        }
    }

    fn app(&self, name: &str) -> AppId {
        let app = AppId::new();
        self.names.0.lock().unwrap().insert(app, name.to_owned());
        app
    }

    fn open(&self) -> Elsewhere {
        let keys = self.dir.path().join("keys");
        let (names, sender) = (self.names.clone(), self.sender.clone());
        Elsewhere::open(self.store.clone(), &keys, names, sender).unwrap()
    }

    fn write(&self, app: AppId, lines: &[&str]) {
        let lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        self.store
            .append(app, Some(InstanceId::new()), &lines)
            .unwrap();
    }
}

fn place(url: &str) -> Place {
    let headers = [("Authorization".to_owned(), "Bearer hidden".to_owned())];
    Place::new(url, headers.into(), true).unwrap()
}

#[test]
fn a_place_is_an_address_and_what_opens_it() {
    let made = |url: &str, outside| Place::new(url, BTreeMap::new(), outside);
    for (typed, kept) in [
        (
            "https://otlp.example.com",
            "https://otlp.example.com/v1/logs",
        ),
        (
            "https://otlp.example.com/otlp/",
            "https://otlp.example.com/otlp/v1/logs",
        ),
        (
            " https://otlp.example.com/v1/logs ",
            "https://otlp.example.com/v1/logs",
        ),
        (
            "https://logs.example.com/a?b=c",
            "https://logs.example.com/a/v1/logs?b=c",
        ),
    ] {
        assert_eq!(made(typed, true).unwrap().url, kept);
    }
    assert!(made("http://127.0.0.1:4318", false).is_ok());
    for refused in [
        "http://otlp.example.com",
        "ftp://a.b",
        "otlp",
        "https://a:b@c.d",
    ] {
        assert!(made(refused, true).is_err(), "{refused}");
    }
    let header = |name: &str, value: &str| {
        let headers = [(name.to_owned(), value.to_owned())];
        Place::new("https://a.b", headers.into(), true)
    };
    let place = header(" DD-API-KEY ", " hidden ").unwrap();
    assert_eq!(place.headers["dd-api-key"], "hidden");
    assert!(!format!("{place:?}").contains("hidden"));
    for (name, value) in [
        ("a b", "c"),
        ("Host", "c"),
        ("x", ""),
        ("x", "a\nb"),
        ("", "c"),
    ] {
        assert!(header(name, value).is_err(), "{name}: {value}");
    }
}

#[tokio::test]
async fn what_is_written_from_now_on_goes_there_once() {
    let w = World::new();
    let (shop, api) = (w.app("shop"), w.app("api"));
    w.write(shop, &["before"]);
    let elsewhere = w.open();
    let to_all = elsewhere.set(None, place("https://all.example.com")).await;
    assert_eq!(to_all.unwrap().progress, Progress::default());
    elsewhere
        .set(Some(shop), place("https://shop.example.com"))
        .await
        .unwrap();
    assert_eq!(w.sender.lines().len(), 2, "each was tried");

    w.write(shop, &["GET / 200", "héhé"]);
    w.write(api, &["ready"]);
    assert_eq!(elsewhere.pass().await.unwrap(), 5);
    let got = w.sender.got.lock().unwrap().clone();
    let to = |host: &str| -> Vec<String> {
        let there = got.iter().filter(|(url, _, _)| url.contains(host));
        let mut lines: Vec<String> = there.flat_map(|(_, _, body)| texts(body)).collect();
        lines.sort();
        lines
    };
    assert_eq!(to("all."), ["GET / 200", "héhé", "ready"]);
    assert_eq!(to("shop."), ["GET / 200", "héhé"]);
    let outside = |host: &str| got.iter().find(|one| one.0.contains(host)).unwrap().1;
    assert!(outside("shop.") && !outside("all."));

    // Who wrote it, and when.
    let (_, _, body) = got.iter().find(|one| one.0.contains("shop.")).unwrap();
    let names = at(body, &[1, 1, 1, 2, 1]);
    assert_eq!(names[0], b"shop");
    assert_eq!(names[2], shop.to_string().as_bytes());
    let line = &w.store.search(shop, &Query::default()).unwrap()[1];
    let instance = at(body, &[1, 2, 2, 6, 2, 1]);
    assert_eq!(instance[0], line.instance.unwrap().to_string().as_bytes());
    let time = at(body, &[1, 2, 2, 1]);
    let time = u64::from_le_bytes(time[0].clone().try_into().unwrap());
    assert_eq!(time / 1000, line.at.timestamp_micros() as u64);

    // Nothing twice; an application made since goes from its first line.
    w.sender.lines();
    assert_eq!(elsewhere.pass().await.unwrap(), 0);
    let new = w.app("new");
    w.write(new, &["first"]);
    assert_eq!(elsewhere.pass().await.unwrap(), 1);
    assert_eq!(w.sender.lines(), ["first"]);
    assert_eq!(elsewhere.of(Some(shop)).unwrap().progress.sent, 2);

    // Another start goes on from there.
    elsewhere.keep();
    drop(elsewhere);
    w.write(shop, &["after"]);
    let elsewhere = w.open();
    assert_eq!(elsewhere.pass().await.unwrap(), 2);
    assert_eq!(w.sender.lines(), ["after", "after"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = w.dir.path().join("keys").join(PLACES_FILE);
        let mode = std::fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Deleted, or nowhere any more.
    w.names.0.lock().unwrap().remove(&shop);
    elsewhere.pass().await.unwrap();
    assert!(elsewhere.of(Some(shop)).is_none());
    assert!(elsewhere.remove(None).unwrap());
    assert!(!elsewhere.remove(None).unwrap());
    w.write(api, &["alone"]);
    assert_eq!(elsewhere.pass().await.unwrap(), 0);
}

#[tokio::test]
async fn what_a_place_does_not_take_waits_or_is_lost() {
    let w = World::new();
    let shop = w.app("shop");
    let elsewhere = w.open();
    // Not kept when it does not take the test.
    w.sender.answers.store(401, Ordering::SeqCst);
    let refused = elsewhere.set(None, place("https://a.example.com")).await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("401"), "{refused}");
    assert!(elsewhere.of(None).is_none());
    w.sender.answers.store(0, Ordering::SeqCst);
    elsewhere
        .set(None, place("https://a.example.com"))
        .await
        .unwrap();
    w.sender.lines();

    // It waits, and is not asked at each look.
    w.sender.answers.store(503, Ordering::SeqCst);
    w.write(shop, &["one", "two"]);
    assert_eq!(elsewhere.pass().await.unwrap(), 0);
    let progress = elsewhere.of(None).unwrap().progress;
    assert!(progress.failing_since.is_some());
    assert_eq!(progress.error.as_deref(), Some("it answers 503"));
    w.sender.answers.store(0, Ordering::SeqCst);
    assert_eq!(elsewhere.pass().await.unwrap(), 0, "later");
    // What opens it is changed: at once, from where it was.
    let mut other = place("https://a.example.com");
    other.headers.clear();
    elsewhere.set(None, other).await.unwrap();
    assert_eq!(elsewhere.pass().await.unwrap(), 2);
    assert_eq!(w.sender.lines()[1..], ["one", "two"]);

    // What it never takes keeps nothing else from going.
    w.sender.answers.store(400, Ordering::SeqCst);
    w.write(shop, &["bad"]);
    assert_eq!(elsewhere.pass().await.unwrap(), 0);
    w.sender.answers.store(0, Ordering::SeqCst);
    w.write(shop, &["good"]);
    assert_eq!(elsewhere.pass().await.unwrap(), 1);
    assert_eq!(w.sender.lines(), ["good"]);
    let progress = elsewhere.of(None).unwrap().progress;
    assert_eq!((progress.lost, progress.error), (1, None));

    // Many lines, long ones: in parts, in order.
    let long = "é".repeat(LINE_BYTES);
    let many: Vec<String> = (0..2500).map(|n| format!("line {n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).chain([&*long]).collect();
    w.write(shop, &many);
    assert_eq!(elsewhere.pass().await.unwrap(), 2501);
    assert_eq!(w.sender.got.lock().unwrap().len(), 3);
    let got = w.sender.lines();
    assert_eq!(got[..2500], many[..2500]);
    assert_eq!(got[2500].len(), LINE_BYTES);
}

#[tokio::test]
async fn an_application_does_not_reach_the_network_of_the_server() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let http = Http::new().unwrap();
    for host in [
        "127.0.0.1",
        "localhost",
        "[::1]",
        "169.254.169.254",
        "10.0.0.1",
    ] {
        let place = place(&format!("https://{host}:{port}"));
        let refused = http.send(&place, true, vec![1]).await.unwrap_err();
        assert!(matches!(refused, Refused::Later(_)), "{host}");
    }
    // The server itself may.
    let serving = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut asked = vec![0; 4096];
        let size = stream.read(&mut asked).await.unwrap();
        let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n";
        stream.write_all(answer).await.unwrap();
        String::from_utf8_lossy(&asked[..size]).to_lowercase()
    });
    let headers = [("Authorization".to_owned(), "Bearer it".to_owned())];
    let here = Place::new(&format!("http://127.0.0.1:{port}"), headers.into(), false);
    http.send(&here.unwrap(), false, vec![1]).await.unwrap();
    let asked = serving.await.unwrap();
    assert!(asked.starts_with("post /v1/logs http/1.1"), "{asked}");
    assert!(asked.contains("authorization: bearer it"), "{asked}");
    assert!(asked.contains("content-type: application/x-protobuf"));
}
