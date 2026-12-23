//! A fake GitHub, for the tests of HOSTRIX (feature `testing`): it answers
//! with a function and remembers every request.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use rsa::{Generate, PrivateKey};
use serde_json::{Value, json};

use crate::transport::Reply;
use crate::{ApiRequest, ApiResponse, AppKey, GitHubApp, Transport};

/// One RSA key for every test: making one takes a moment.
pub fn private_key() -> &'static PrivateKey {
    static KEY: OnceLock<PrivateKey> = OnceLock::new();
    KEY.get_or_init(|| PrivateKey::try_generate().expect("an RSA key"))
}

/// The key of the App of the tests.
pub fn app_key() -> AppKey {
    AppKey::from_key(private_key().clone())
}

/// The same key, as GitHub gives it.
pub fn pem() -> String {
    use rsa::pkcs1::EncodeRsaPrivateKey as _;
    private_key()
        .to_pkcs1_pem(rsa::pkcs8::LineEnding::LF)
        .expect("a PEM")
        .to_string()
}

type Handler = dyn Fn(&ApiRequest, usize) -> HostrixResult<ApiResponse> + Send + Sync;

/// A GitHub that answers with a function (the request and its number).
pub struct FakeGitHub {
    handler: Box<Handler>,
    calls: Mutex<Vec<ApiRequest>>,
    count: AtomicUsize,
    delay: Duration,
}

impl fmt::Debug for FakeGitHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FakeGitHub")
    }
}

impl FakeGitHub {
    /// A GitHub answering with `handler`, after 20 ms.
    pub fn new(
        handler: impl Fn(&ApiRequest, usize) -> HostrixResult<ApiResponse> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Box::new(handler),
            calls: Mutex::default(),
            count: AtomicUsize::new(0),
            delay: Duration::from_millis(20),
        })
    }

    /// What it answers to `request`, without counting it.
    pub fn answer_to(&self, request: &ApiRequest, n: usize) -> HostrixResult<ApiResponse> {
        (self.handler)(request, n)
    }

    /// Every request received, in order.
    pub fn calls(&self) -> Vec<ApiRequest> {
        self.calls.lock().unwrap().clone()
    }

    /// How many installation tokens were asked for.
    pub fn token_requests(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| c.path.ends_with("/access_tokens"))
            .count()
    }
}

impl Transport for FakeGitHub {
    fn send(&self, request: ApiRequest) -> Reply<'_> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            let n = self.count.fetch_add(1, Ordering::SeqCst);
            self.calls.lock().unwrap().push(request.clone());
            (self.handler)(&request, n)
        })
    }
}

/// An answer of GitHub.
pub fn answer(status: u16, body: Value) -> HostrixResult<ApiResponse> {
    Ok(ApiResponse {
        status,
        headers: Default::default(),
        body,
    })
}

/// A GitHub that hands out tokens valid for an hour (`ghs_<n>`), and answers
/// `200 {"ok": <bearer>}` to anything else.
pub fn issuing(clock: ManualClock) -> Arc<FakeGitHub> {
    FakeGitHub::new(move |req, n| {
        if req.path.ends_with("/access_tokens") {
            let expires = clock.now() + chrono::Duration::hours(1);
            answer(
                201,
                json!({ "token": format!("ghs_{n}"), "expires_at": expires }),
            )
        } else {
            answer(200, json!({ "ok": req.bearer.expose() }))
        }
    })
}

/// The App 42 of the tests, talking to `transport`.
pub fn app(transport: Arc<FakeGitHub>, clock: &ManualClock) -> GitHubApp {
    GitHubApp::new(42, app_key(), transport, Arc::new(clock.clone()))
}
