//! # HOSTRIX fuzzing
//!
//! What HOSTRIX takes from outside, given anything:
//!
//! - [`manifest`]: a `hostrix.toml` of a repository (whoever pushes writes
//!   it): read, checked, planned;
//! - [`webhook`]: a delivery of GitHub (whoever reaches the server sends
//!   one): its signature checked, then, signed, its payload read;
//! - [`needs`]: a file of a repository read for what the project needs
//!   (source code, an example file of variables, a Dockerfile);
//! - [`protocol`]: frames of the protocol between the Control Plane and
//!   its nodes (whoever reaches a node sends some): read, then opened, never
//!   accepted without the key, always with it;
//! - [`plugin`]: the package of a plugin (whoever offers one writes it),
//!   never accepted without its signature, and what a plugin says while it
//!   runs;
//! - [`Api::request`]: a request to the API (whoever reaches the server
//!   sends one), signed in or not, on any route, with any body.
//!
//! None may panic; the API never answers `500` (an internal error is a bug:
//! anything wrong in a request is the client's, `4xx`). The same functions
//! are run two ways: by `cargo test`, on the seeds of `seeds/` and
//! thousands of inputs derived from them (stable Rust, every push); by
//! cargo-fuzz (`fuzz/`, nightly), guided by what the code covers, in the CI.

use std::sync::{Arc, OnceLock};

use hostrix_database::{Database, DatabaseOptions, migrations, stores::Stores};
use hostrix_detector::Analysis;
use hostrix_manifest::Manifest;
use hostrix_webhooks::{Delivery, GitHubEvent};
use paquets::test::TestClient;
use paquets::vitesse::http::Method;

/// Reads an input piece by piece; what is missing reads as zeros.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn byte(&mut self) -> u8 {
        match self.0.split_first() {
            Some((first, rest)) => {
                self.0 = rest;
                *first
            }
            None => 0,
        }
    }

    /// Up to `max` bytes, as many as the next byte says.
    fn bytes(&mut self, max: usize) -> &'a [u8] {
        let n = usize::from(self.byte()).min(max).min(self.0.len());
        let (taken, rest) = self.0.split_at(n);
        self.0 = rest;
        taken
    }

    fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.0)
    }
}

/// A manifest: read; when it reads, checked and planned.
pub fn manifest(data: &[u8]) {
    let Ok(manifest) = Manifest::from_bytes(data) else {
        return;
    };
    let _ = manifest.problems();
    let nothing_recognized = Analysis {
        chosen: None,
        alternatives: Vec::new(),
        monorepo: false,
        ambiguous: false,
        confidence: 0,
        needs: Default::default(),
    };
    let _ = hostrix_manifest::plan::plan(Some(&manifest), &nothing_recognized);
}

/// Frames of the agent protocol, given anything: read one after the other,
/// each one refused, since nobody else has the key. Then `data` as the body
/// of a message sealed with the key: it opens, as what it says or as a
/// message unknown here.
pub fn protocol(data: &[u8]) {
    use hostrix_agent_protocol::{Receiver, Sender, frame};
    const KEY: [u8; 32] = [42; 32];
    const NOW: i64 = 1_800_000_000_000;
    let mut receiver = Receiver::new(KEY, "node-1");
    let mut rest = data;
    while let Ok(Some((envelope, used))) = frame::decode(rest) {
        assert!(
            receiver.open(&envelope, NOW).is_err(),
            "a frame nobody sealed was accepted"
        );
        rest = &rest[used..];
    }
    // What the other side wrote as its body, sealed properly: it opens.
    let Ok(mut sender) = Sender::new(KEY, "node-1", 1) else {
        return;
    };
    let sealed = sender.seal_body(String::from_utf8_lossy(data).into_owned(), NOW);
    let mut fresh = Receiver::new(KEY, "node-1");
    assert!(
        fresh.open(&sealed, NOW).is_ok(),
        "a sealed message was refused"
    );
}

/// Who makes the requests a plugin asks for: nobody.
struct Nobody {
    asked: usize,
}

#[async_trait::async_trait]
impl hostrix_plugin_protocol::Broker for Nobody {
    async fn https(
        &mut self,
        ask: hostrix_plugin_protocol::Ask,
    ) -> hostrix_core::HostrixResult<hostrix_plugin_protocol::Answer> {
        self.asked += 1;
        Err(hostrix_core::HostrixError::Unavailable(ask.host))
    }
}

/// The package of a plugin, given anything: refused, since nobody signed
/// it. Then signed as it is: what opens holds what it says, and nothing that
/// leaves its folder. Then `data` as all that a plugin writes in a run.
/// Whether the package opened, once signed.
pub fn plugin(data: &[u8]) -> bool {
    use hostrix_plugin_protocol::{Call, MAX_REQUESTS, Manifest, Package, talk};
    use hostrix_update::{Keys, ReleaseKey, sha256};
    /// Where the length of the manifest is: after the first line.
    const LENGTH: usize = 17;
    static KEY: OnceLock<Option<(ReleaseKey, Keys)>> = OnceLock::new();
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        let (key, _) = ReleaseKey::generate().ok()?;
        let keys = Keys::parse(&[key.public()]).ok()?;
        Some((key, keys))
    });
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .ok()
    });
    let (Some((key, keys)), Some(runtime)) = (key, runtime) else {
        return false;
    };

    assert!(
        Package::open(data, keys).is_err(),
        "a package nobody signed was accepted"
    );
    let _ = Manifest::read(data);

    // The same, its manifest signed, wherever it says it ends.
    let mut opened = false;
    let mut signed = data.to_vec();
    let length = data
        .get(LENGTH..LENGTH + 4)
        .and_then(|length| length.try_into().ok())
        .and_then(|length| usize::try_from(u32::from_be_bytes(length)).ok());
    let end = length.and_then(|length| (LENGTH + 4).checked_add(length));
    if let Some(end) = end
        && let Some(manifest) = data.get(LENGTH + 4..end)
        && data.len() >= end + 64
    {
        let signature = key.sign_for(b"hostrix plugin\n", manifest);
        signed[end..end + 64].copy_from_slice(&signature);
        if let Ok(package) = Package::open(&signed, keys) {
            opened = true;
            assert_eq!(package.digest, sha256(manifest));
            assert_eq!(package.files.len(), package.manifest.files.len());
            for ((path, contents), file) in package.files.iter().zip(&package.manifest.files) {
                assert!(*path == file.path && sha256(contents) == file.sha256);
                assert!(
                    path.split('/').all(|part| !["", ".", ".."].contains(&part)),
                    "{path:?} leaves the folder of the plugin"
                );
            }
            let given = [("server".to_owned(), "ntfy.example.org".to_owned())].into();
            for permission in package.manifest.permissions(&given).unwrap_or_default() {
                assert!(
                    permission.bytes().all(|b| b.is_ascii_graphic()),
                    "{permission:?} is not what it looks like"
                );
            }
        }
    }

    let mut broker = Nobody { asked: 0 };
    let call = Call::Trial {
        settings: Default::default(),
    };
    let mut said = data;
    let ended = runtime.block_on(talk(&mut tokio::io::sink(), &mut said, &call, &mut broker));
    assert!(broker.asked <= MAX_REQUESTS, "too many requests were made");
    if let Err(error) = ended {
        assert!(
            !error.to_string().contains(char::is_control),
            "{error:?} is shown as the plugin wrote it"
        );
    }
    opened
}

/// The files read for the needs of a project, the first byte choosing which.
const NEED_FILES: [&str; 10] = [
    "server.js",
    "app.py",
    "main.rs",
    "main.go",
    "index.php",
    "app.rb",
    "App.java",
    "Program.cs",
    ".env.example",
    "Dockerfile",
];

/// A file of a repository, read for what its project needs: what comes out
/// is a variable name found in the file, or an absolute path.
pub fn needs(data: &[u8]) {
    let mut input = Input(data);
    let file = NEED_FILES[usize::from(input.byte()) % NEED_FILES.len()];
    let text = String::from_utf8_lossy(input.rest());
    // The same text as a migration: read to its end, whatever it holds.
    for name in ["1.sql", "1.py", "1.js", "1.rb"] {
        let _ = hostrix_detector::migrations::read(name, &text);
    }
    let (variables, volumes) = hostrix_detector::needs::read_file(file, &text);
    for (name, _) in &variables {
        assert!(
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && text.contains(name.as_str()),
            "{name:?} read in {file}"
        );
    }
    for path in &volumes {
        assert!(
            path.starts_with('/') && path != "/" && !path.contains(".."),
            "{path:?} read in {file}"
        );
    }
}

/// A delivery of GitHub: a secret, headers and a body taken from `data`.
/// With the signature it came with, it is accepted only if that signature
/// is the right one; signed, it is read, whatever its payload; with another
/// secret, it is refused.
pub fn webhook(data: &[u8]) {
    let mut input = Input(data);
    let secret = input.bytes(64).to_vec();
    let event = String::from_utf8_lossy(input.bytes(32)).into_owned();
    let id = String::from_utf8_lossy(input.bytes(80)).into_owned();
    let given = String::from_utf8_lossy(input.bytes(80)).into_owned();
    let body = input.rest();
    let right = hostrix_webhooks::sign(&secret, body);
    let deliver = |secret: &[u8], signature: &str| {
        let headers = [
            (hostrix_webhooks::SIGNATURE_HEADER, signature),
            (hostrix_webhooks::EVENT_HEADER, event.as_str()),
            (hostrix_webhooks::DELIVERY_HEADER, id.as_str()),
        ];
        let header = |name: &str| headers.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
        Delivery::from_github(secret, header, body)
    };
    if let Ok(delivery) = deliver(&secret, &given) {
        assert_eq!(
            given.trim().to_ascii_lowercase(),
            right,
            "a delivery was accepted with a signature that is not its own"
        );
        let _ = GitHubEvent::from_delivery(&delivery);
    }
    if let Ok(delivery) = deliver(&secret, &right) {
        let _ = GitHubEvent::from_delivery(&delivery);
    }
    let mut other = secret.clone();
    other.push(b'!');
    assert!(
        deliver(&other, &right).is_err(),
        "a delivery was accepted with another secret"
    );
}

/// Percent-encodes `bytes` but what may stay as is in a path segment.
fn encode(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(b) {
                char::from(*b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// Values a path parameter often takes, and how they go wrong.
const PARAMETERS: &[&str] = &[
    "app_01a295291b12721aaac8ead9b18b16d2",
    "usr_01a2952909c270c4a93b6442285f623b",
    "dep_01a295291b3174efbbeb2e89f16bdce3",
    "shop.example.com",
    "DATABASE_URL",
    "0",
    "-1",
    "%2e%2e",
    "%00",
    "app_",
];

/// The API of a HOSTRIX of its own (an empty database, its owner signed
/// in), to send anything to.
pub struct Api {
    runtime: tokio::runtime::Runtime,
    client: TestClient,
    token: String,
    _dir: tempfile::TempDir,
}

/// The owner of the API under test.
const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";

impl Api {
    /// A new one.
    ///
    /// # Panics
    ///
    /// When it cannot be made (no temporary folder, no runtime): there is
    /// nothing to test then.
    #[allow(clippy::expect_used)]
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let (client, token) = runtime.block_on(async {
            let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
            options.sync = false;
            let db = Database::open(options).expect("a database");
            migrations::migrate(&db).await.expect("its tables");
            let stores = Stores::new(Arc::new(db), Arc::new(hostrix_core::clock::SystemClock));
            hostrix_auth_owner(&stores).await;
            let mut state = hostrix_api::ApiState::new(stores);
            state.rate_limit = (1_000_000, 1_000_000);
            let client = TestClient::new(hostrix_api::app(state));
            let res = client
                .post("/v1/auth/sign-in")
                .json(&serde_json::json!({ "email": EMAIL, "password": PASSWORD }))
                .send()
                .await;
            let token = res.json::<serde_json::Value>()["token"]
                .as_str()
                .expect("signed in")
                .to_owned();
            (client, token)
        });
        Api {
            runtime,
            client,
            token,
            _dir: dir,
        }
    }

    /// Sends the request `data` describes: method, route (its parameters
    /// filled), query, signed in or not, content type, body. Its status.
    ///
    /// # Panics
    ///
    /// When the API answers `500`: an internal error, a bug.
    pub fn request(&self, data: &[u8]) -> u16 {
        let mut input = Input(data);
        let methods = [
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::HEAD,
            Method::OPTIONS,
        ];
        let method = methods[usize::from(input.byte()) % methods.len()].clone();
        let choice = input.byte();
        let mut path = if choice == 255 {
            // Anywhere.
            format!("/{}", encode(input.bytes(64)).replace("%2F", "/"))
        } else {
            let route = &hostrix_api::ROUTES[usize::from(choice) % hostrix_api::ROUTES.len()];
            route
                .path
                .split('/')
                .map(|segment| {
                    if segment.starts_with(':') {
                        let pick = input.byte();
                        match PARAMETERS.get(usize::from(pick)) {
                            Some(value) => (*value).to_owned(),
                            None => encode(input.bytes(40)),
                        }
                    } else {
                        segment.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("/")
        };
        let query = input.bytes(48);
        if !query.is_empty() {
            let query = encode(query).replace("%3D", "=").replace("%26", "&");
            path = format!("{path}?{query}");
        }
        let flags = input.byte();
        let mut request = self.client.request(method.clone(), &path);
        match flags % 3 {
            0 => request = request.bearer(&self.token),
            1 => request = request.bearer("hx_not_a_token"),
            _ => {}
        }
        if flags & 4 != 0 {
            request = request.header("content-type", "application/json");
        }
        let body = input.rest().to_vec();
        let response = self.runtime.block_on(request.body(body.clone()).send());
        let status = response.status().as_u16();
        assert_ne!(
            status,
            500,
            "{method} {path}: an internal error, for a body of {} bytes: {:?}\n{}",
            body.len(),
            String::from_utf8_lossy(&body),
            response.text()
        );
        status
    }
}

impl Default for Api {
    fn default() -> Self {
        Self::new()
    }
}

/// The owner of a fresh HOSTRIX.
#[allow(clippy::expect_used)]
async fn hostrix_auth_owner(stores: &Stores) {
    hostrix_auth::Auth::new(stores.clone())
        .bootstrap_owner(EMAIL, "Owner", PASSWORD)
        .await
        .expect("the owner");
}

#[cfg(test)]
mod tests;
