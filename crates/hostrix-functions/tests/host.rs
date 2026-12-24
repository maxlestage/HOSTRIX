//! The host, with a real function compiled to WebAssembly: what it answers,
//! what it cannot do, and what it costs the others.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use hostrix_contracts::function::FunctionSpec;
use hostrix_functions::Host;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// The folder of the function of `tests/guest`, compiled once.
fn guest() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guest");
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("guest");
        let built = Command::new(env!("CARGO"))
            .args([
                "build",
                "--release",
                "--locked",
                "--target",
                "wasm32-wasip2",
            ])
            .arg("--target-dir")
            .arg(&target)
            .current_dir(project)
            // Those are for the tests, not for WebAssembly.
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(built.success(), "the function did not compile");
        target.join("wasm32-wasip2/release")
    })
}

fn spec() -> FunctionSpec {
    FunctionSpec::new("guest.wasm")
}

/// A function that answers on a port of its own.
async fn hosted(spec: FunctionSpec, variables: &[(&str, &str)]) -> String {
    let variables = variables
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let host = Host::load(guest(), spec, variables).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(Arc::new(host).serve(listener, std::future::pending()));
    url
}

async fn get(url: String) -> (u16, String) {
    let answer = reqwest::get(url).await.unwrap();
    (answer.status().as_u16(), answer.text().await.unwrap())
}

/// A server that answers `200 there` to everything, until the test ends.
async fn neighbour() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut asked = [0; 4096];
                let _ = stream.read(&mut asked).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nthere",
                    )
                    .await;
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn it_answers_each_request_in_an_instance_of_its_own() {
    let url = hosted(spec(), &[("GREETING", "hello"), ("KEY", "s3cret")]).await;
    assert_eq!(get(format!("{url}/")).await, (200, "hello".into()));
    assert_eq!(get(format!("{url}/nowhere")).await.0, 404);
    // Its variables, and those only.
    assert_eq!(
        get(format!("{url}/env")).await.1,
        "GREETING=hello\nKEY=s3cret\n"
    );
    // Nothing stays of a request.
    for _ in 0..3 {
        assert_eq!(get(format!("{url}/count")).await.1, "1");
    }
    // A body, both ways.
    let large = "0123456789abcdef".repeat(64 * 1024);
    let echoed = reqwest::Client::new()
        .post(format!("{url}/echo"))
        .body(large.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(echoed.text().await.unwrap(), large);
}

#[tokio::test(flavor = "multi_thread")]
async fn it_reaches_nothing_it_was_not_given() {
    let port = neighbour().await;
    let url = hosted(spec(), &[]).await;
    for path in ["/file?/etc/passwd", "/file?guest.wasm", "/write"] {
        let (status, said) = get(format!("{url}{path}")).await;
        assert_eq!(status, 200);
        assert!(said.starts_with("refused"), "{path}: {said}");
    }
    let (_, said) = get(format!("{url}/connect?127.0.0.1:{port}")).await;
    assert!(said.starts_with("refused"), "{said}");
    let (_, said) = get(format!("{url}/call?http://127.0.0.1:{port}/")).await;
    assert!(said.starts_with("refused"), "{said}");

    // Written in the manifest, it is called; the rest still is not.
    let mut allowed = spec();
    allowed.outbound = vec![format!("127.0.0.1:{port}")];
    let url = hosted(allowed, &[]).await;
    let (_, said) = get(format!("{url}/call?http://127.0.0.1:{port}/")).await;
    assert_eq!(said, "200: there");
    let (_, said) = get(format!("{url}/call?http://localhost:{port}/")).await;
    assert!(said.starts_with("refused"), "{said}");
    // Not by a socket: only what is asked over HTTP can be checked.
    let (_, said) = get(format!("{url}/connect?127.0.0.1:{port}")).await;
    assert!(said.starts_with("refused"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_past_its_limits_fails_alone() {
    let mut small = spec();
    small.memory_mib = 32;
    small.timeout_secs = 1;
    let url = hosted(small, &[]).await;

    assert_eq!(get(format!("{url}/eat?8")).await, (200, "8 MiB".into()));
    let (status, said) = get(format!("{url}/eat?200")).await;
    assert_eq!(status, 500);
    assert!(said.contains("more memory"), "{said}");

    let (status, said) = get(format!("{url}/panic")).await;
    assert_eq!((status, said.trim()), (500, "The function failed."));

    let began = Instant::now();
    assert_eq!(get(format!("{url}/sleep?60000")).await.0, 504);
    assert!(began.elapsed() < Duration::from_secs(5));

    // More loops than there are workers: the others are answered meanwhile.
    let loops: Vec<_> = (0..12)
        .map(|_| tokio::spawn(get(format!("{url}/loop"))))
        .collect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(get(format!("{url}/")).await, (200, "hello".into()));
    for looping in loops {
        assert_eq!(looping.await.unwrap().0, 504);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_wait_for_a_place() {
    let mut one = spec();
    one.concurrency = 1;
    one.timeout_secs = 2;
    let url = hosted(one, &[]).await;
    let began = Instant::now();
    let (first, second) = tokio::join!(
        get(format!("{url}/sleep?300")),
        get(format!("{url}/sleep?300"))
    );
    assert_eq!((first.0, second.0), (200, 200));
    assert!(began.elapsed() >= Duration::from_millis(600));
    // One that waited its whole time is told so.
    let mut waiting = Vec::new();
    for _ in 0..3 {
        waiting.push(tokio::spawn(get(format!("{url}/sleep?60000"))));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut said = Vec::new();
    for asked in waiting {
        said.push(asked.await.unwrap().0);
    }
    assert_eq!(said, [504, 504, 503]);
}

#[test]
fn what_is_no_function_is_said() {
    let folder = tempfile::tempdir().unwrap();
    let load = |name: &str, bytes: &[u8]| {
        std::fs::write(folder.path().join(name), bytes).unwrap();
        Host::load(folder.path(), FunctionSpec::new(name), Vec::new())
            .unwrap_err()
            .to_string()
    };
    assert!(load("module.wasm", b"\0asm\x01\0\0\0").contains("not a component"));
    // A component that exports nothing.
    assert!(load("empty.wasm", b"\0asm\x0d\0\x01\0").contains("incoming-handler"));
    assert!(load("text.wasm", b"hello").contains("text.wasm"));
    let missing = Host::load(folder.path(), FunctionSpec::new("no.wasm"), Vec::new());
    assert!(missing.unwrap_err().to_string().contains("no.wasm"));
}
