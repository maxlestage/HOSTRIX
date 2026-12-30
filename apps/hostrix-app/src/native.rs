//! What the dashboard needs of a machine that is not a browser: requests,
//! the live stream, what is kept.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt as _;
use hostrix_dashboard::files::{Choosing, Chosen};
use hostrix_dashboard::i18n::t;
use hostrix_dashboard::{Answer, Call, Done, Failure, Live, OnLive, Platform};
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use crate::kept::Kept;

/// Names of what is kept; the preferences have those the dashboard gives them.
pub(crate) const SERVER: &str = "server";
const SESSION: &str = "session";
const DEVICE: &str = "device";

/// What an answer may weigh, in bytes.
const HEAVIEST: usize = 64 * 1024 * 1024;

/// The machine: one runtime for the requests, and what it keeps.
pub struct Machine {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    tls: Arc<rustls::ClientConfig>,
    /// What is kept.
    pub kept: Kept,
    /// Where files are given.
    downloads: Option<PathBuf>,
    since: Instant,
    /// What it has to say: a file given, a page opened.
    pub said: Mutex<Option<String>>,
}

impl Machine {
    /// A machine that keeps its things in `folder`, gives files in
    /// `downloads`, and trusts `roots`.
    ///
    /// # Errors
    /// When the system gives no thread, or none of `roots` reads.
    pub fn new(
        folder: &Path,
        downloads: Option<PathBuf>,
        roots: rustls::RootCertStore,
    ) -> Result<Self, String> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(180))
            .user_agent(concat!("hostrix-app/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| why(&error))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Machine {
            runtime,
            client,
            tls: Arc::new(tls),
            kept: Kept::open(folder),
            downloads,
            since: Instant::now(),
            said: Mutex::new(None),
        })
    }

    /// Asks `server` who it is, then calls `done`.
    pub fn knock(&self, server: &str, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        let client = self.client.clone();
        let url = format!("{server}/v1/info");
        self.runtime.spawn(async move {
            let call = Call {
                method: "GET",
                path: String::new(),
                body: None,
                token: None,
            };
            let failed = "the network failed".to_owned();
            done(match ask(&client, url, call, failed).await {
                Ok(said) => match serde_json::from_str::<serde_json::Value>(&said) {
                    Ok(info) if info["version"].is_string() => Ok(()),
                    _ => Err("?".to_owned()),
                },
                Err(failure) if failure.status == 0 => Err(failure.message),
                Err(failure) => Err(failure.status.to_string()),
            });
        });
    }

    fn say(&self, text: String) {
        *self.said.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
    }
}

/// Why it failed, down to what caused it.
fn why(error: &dyn std::error::Error) -> String {
    let mut last = error;
    while let Some(cause) = last.source() {
        last = cause;
    }
    last.to_string()
}

/// The name of the file at `path`.
fn named(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Sends `call` to `url`; `failed` is what is said when the network fails.
async fn ask(client: &reqwest::Client, url: String, call: Call, failed: String) -> Answer {
    ask_with(client, url, call, &[], failed).await
}

/// The same, with `files` as its body when there are any.
async fn ask_with(
    client: &reqwest::Client,
    url: String,
    call: Call,
    files: &[PathBuf],
    failed: String,
) -> Answer {
    let method = reqwest::Method::from_bytes(call.method.as_bytes())
        .map_err(|error| Failure::network(error.to_string()))?;
    let lost = |error: reqwest::Error| Failure::network(format!("{failed} ({})", why(&error)));
    let mut request = client
        .request(method, url)
        .header("accept", "application/json");
    if let Some(token) = &call.token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = call.body {
        request = request
            .header("content-type", "application/json")
            .body(body);
    }
    if !files.is_empty() {
        let mut form = reqwest::multipart::Form::new();
        for file in files {
            let content = tokio::fs::read(file).await;
            let content = content.map_err(|error| Failure::network(error.to_string()))?;
            let part = reqwest::multipart::Part::bytes(content).file_name(named(file));
            form = form.part("file", part);
        }
        // A slow line has the time it needs.
        request = request.timeout(Duration::from_secs(3600)).multipart(form);
    }
    let mut response = request.send().await.map_err(lost)?;
    let status = response.status();
    let mut said = Vec::new();
    while let Some(part) = response.chunk().await.map_err(lost)? {
        if said.len() + part.len() > HEAVIEST {
            return Err(Failure::network(failed.clone()));
        }
        said.extend_from_slice(&part);
    }
    let said = String::from_utf8_lossy(&said).into_owned();
    if status.is_success() {
        return Ok(said);
    }
    Err(Failure {
        status: status.as_u16(),
        message: if said.is_empty() {
            status.to_string()
        } else {
            said
        },
    })
}

/// The live stream of `server` at `path`, told to `on` until it ends.
async fn follow(
    server: &str,
    path: &str,
    tls: Arc<rustls::ClientConfig>,
    on: &(dyn Fn(Live) + Send + Sync),
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (scheme, host) = server.split_once("://").ok_or("no scheme")?;
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.contains(']') => (name, port.parse()?),
        _ => (host, if scheme == "https" { 443 } else { 80 }),
    };
    let name = name
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let patience = Duration::from_secs(15);
    let tcp = tokio::time::timeout(patience, TcpStream::connect((name.as_str(), port))).await??;
    tcp.set_nodelay(true)?;
    if scheme == "https" {
        let connector = tokio_rustls::TlsConnector::from(tls);
        let shaken = connector.connect(ServerName::try_from(name)?, tcp);
        let secured = tokio::time::timeout(patience, shaken).await??;
        listen(format!("wss://{host}{path}"), secured, on).await
    } else {
        listen(format!("ws://{host}{path}"), tcp, on).await
    }
}

async fn listen<S>(
    url: String,
    link: S,
    on: &(dyn Fn(Live) + Send + Sync),
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let opening = tokio_tungstenite::client_async(url, link);
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(15), opening).await??;
    on(Live::Opened);
    // A ping is answered while the next message is awaited.
    while let Some(message) = socket.next().await {
        match message? {
            Message::Text(text) => on(Live::Message(text.as_str().to_owned())),
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

/// A machine and the server it talks to, for one dashboard.
pub struct Native {
    /// The machine.
    pub machine: Arc<Machine>,
    /// The address of the server, without what follows.
    pub server: String,
    /// The window.
    pub ctx: egui::Context,
    /// The live stream, stopped with the dashboard or for another.
    stream: Mutex<Option<tokio::task::AbortHandle>>,
    /// The files dropped on the window.
    files: Mutex<Vec<PathBuf>>,
}

impl Drop for Native {
    fn drop(&mut self) {
        self.stream_is(None);
    }
}

impl Platform for Native {
    fn call(&self, call: Call, done: Done) {
        let (client, ctx) = (self.machine.client.clone(), self.ctx.clone());
        let url = format!("{}{}", self.server, call.path);
        // The language spoken is that of this thread.
        let failed = t("the network failed").to_owned();
        self.machine.runtime.spawn(async move {
            done(ask(&client, url, call, failed).await);
            ctx.request_repaint();
        });
    }

    fn choosing(&self) -> Choosing {
        Choosing::Drop
    }

    fn dropped(&self, files: Vec<egui::DroppedFileHandle>) {
        // A folder is not an archive.
        let files = files.into_iter().map(|file| file.path().to_owned());
        *self.held() = files.filter(|path| path.is_file()).collect();
    }

    fn chosen(&self) -> Option<Chosen> {
        let files = self.held();
        let chosen = Chosen {
            names: files.iter().map(|path| named(path)).collect(),
            bytes: files
                .iter()
                .filter_map(|path| Some(path.metadata().ok()?.len()))
                .sum(),
        };
        (!files.is_empty()).then_some(chosen)
    }

    fn forget_chosen(&self) {
        self.held().clear();
    }

    fn send_chosen(&self, call: Call, done: Done) {
        let (client, ctx) = (self.machine.client.clone(), self.ctx.clone());
        let url = format!("{}{}", self.server, call.path);
        let failed = t("the network failed").to_owned();
        let files = self.held().clone();
        self.machine.runtime.spawn(async move {
            done(ask_with(&client, url, call, &files, failed).await);
            ctx.request_repaint();
        });
    }

    fn live(&self, path: &str, on: OnLive) {
        let (server, path, ctx) = (self.server.clone(), path.to_owned(), self.ctx.clone());
        let tls = Arc::clone(&self.machine.tls);
        let stream = self.machine.runtime.spawn(async move {
            let tell = |live: Live| {
                on(live);
                ctx.request_repaint();
            };
            // The dashboard opens it again, whatever ended it.
            let _ = follow(&server, &path, tls, &tell).await;
            tell(Live::Closed);
        });
        self.stream_is(Some(stream.abort_handle()));
    }

    fn remember(&self, token: Option<&str>) {
        self.machine.kept.set(SESSION, token);
    }

    fn recall(&self) -> Option<String> {
        self.machine.kept.get(SESSION)
    }

    fn keep_device(&self, token: &str) {
        self.machine.kept.set(DEVICE, Some(token));
    }

    fn device(&self) -> Option<String> {
        self.machine.kept.get(DEVICE)
    }

    fn now(&self) -> f64 {
        self.machine.since.elapsed().as_secs_f64()
    }

    fn clock(&self) -> i64 {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        since.map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0))
    }

    fn address(&self) -> Option<String> {
        Some(self.server.clone())
    }

    fn keep(&self, key: &str, value: Option<&str>) {
        self.machine.kept.set(&preference(key), value);
    }

    fn kept(&self, key: &str) -> Option<String> {
        self.machine.kept.get(&preference(key))
    }

    fn language(&self) -> Option<String> {
        crate::language()
    }

    fn save(&self, name: &str, text: &str) {
        let written = self
            .machine
            .downloads
            .as_deref()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
            .and_then(|folder| give(folder, name, text));
        self.machine.say(match written {
            Ok(path) => t("Saved in {}").replace("{}", &path.display().to_string()),
            Err(_) => {
                self.ctx.copy_text(text.to_owned());
                t("Copied: paste it where you keep it.").to_owned()
            }
        });
    }

    fn leave(&self, _url: &str, _ticket: &str) {
        self.in_the_browser();
    }

    fn post_away(&self, _url: &str, _name: &str, _value: &str, _ticket: &str) {
        self.in_the_browser();
    }
}

impl Native {
    /// What a dashboard drawn in `ctx` needs to talk to `server`.
    pub fn new(machine: Arc<Machine>, server: String, ctx: egui::Context) -> Self {
        Native {
            machine,
            server,
            ctx,
            stream: Mutex::new(None),
            files: Mutex::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Vec<PathBuf>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stream_is(&self, new: Option<tokio::task::AbortHandle>) {
        let mut stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = std::mem::replace(&mut *stream, new) {
            old.abort();
        }
    }

    /// What another site gives back comes to a page of the server, not here:
    /// it is done there.
    fn in_the_browser(&self) {
        self.ctx.open_url(egui::OpenUrl::new_tab(&self.server));
        let text = t("This is done in the browser: the dashboard opens there.");
        self.machine.say(text.to_owned());
    }
}

/// Never the name of a credential.
pub(crate) fn preference(key: &str) -> String {
    format!("preference:{key}")
}

/// Writes `text` in `folder` under `name`, beside what has this name already.
fn give(folder: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
    let name = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("hostrix.txt");
    let (stem, end) = match name.rsplit_once('.') {
        Some((stem, end)) if !stem.is_empty() => (stem, format!(".{end}")),
        _ => (name, String::new()),
    };
    for turn in 0..1000 {
        let path = folder.join(match turn {
            0 => name.to_owned(),
            turn => format!("{stem} ({turn}){end}"),
        });
        match crate::kept::private(&path) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_file_is_given_beside_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let named = |path: PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
        let give = |name: &str| named(give(dir.path(), name, "text").unwrap());
        assert_eq!(give("bill.csv"), "bill.csv");
        assert_eq!(give("bill.csv"), "bill (1).csv");
        assert_eq!(give("../../.env"), ".env");
        assert_eq!(give(".."), "hostrix.txt");
    }
}
