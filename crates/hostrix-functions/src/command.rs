//! The program of HOSTRIX, asked to host a function or to serve a site: what
//! their start command runs, inside the confinement of the instance.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::function::{FunctionSpec, HOST_MODE, HOST_VARIABLE};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_contracts::site::SITE_MODE;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::TcpListener;

use crate::{Answer, Host, Site};

/// How long the requests under way have to end once the host is stopped.
const LAST_ANSWERS: Duration = Duration::from_secs(8);

/// What the machine tells the host, and no function needs to know.
const OF_THE_HOST: &[&str] = &[
    HOST_VARIABLE,
    "HOME",
    "HOST",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LOGNAME",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "OLDPWD",
    "PATH",
    "PORT",
    "PWD",
    "SHELL",
    "SHLVL",
    "STATE_DIRECTORY",
    "SYSTEMD_EXEC_PID",
    "USER",
    "_",
];

/// Hosts a function, or serves a site, when this program is asked to by its
/// arguments, as [`FunctionSpec::command`] and [`hostrix_contracts::site::command`] do; `None`
/// when it was started for something else.
pub fn asked() -> Option<ExitCode> {
    let mut arguments = std::env::args().skip(1);
    match arguments.next().as_deref() {
        Some(HOST_MODE) => Some(run(arguments)),
        Some(SITE_MODE) => Some(ended(shown(&arguments.next().unwrap_or_default()))),
        _ => None,
    }
}

fn ended(end: HostrixResult<()>) -> ExitCode {
    match end {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Hosts the function that `arguments` describe
/// ([`FunctionSpec::command`]), found in the current folder, on `$HOST` and
/// `$PORT`, until it is asked to stop.
pub fn run(arguments: impl IntoIterator<Item = String>) -> ExitCode {
    ended(hosted(arguments))
}

/// Where the instance listens: `$HOST`, `$PORT`.
fn address() -> HostrixResult<SocketAddr> {
    let variable = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let port: u16 = variable("PORT")
        .and_then(|port| port.parse().ok())
        .ok_or_else(|| HostrixError::invalid("PORT says no port"))?;
    let address: IpAddr = match variable("HOST").as_deref() {
        None | Some("localhost") => IpAddr::from([127, 0, 0, 1]),
        Some(host) => host
            .parse()
            .map_err(|_| HostrixError::invalid(format!("HOST: {host:?} is no address")))?,
    };
    Ok(SocketAddr::new(address, port))
}

/// Serves the site of `folder` until it is asked to stop.
fn shown(folder: &str) -> HostrixResult<()> {
    let address = address()?;
    let site = Arc::new(Site::open(Path::new(folder), &std::env::current_dir()?)?);
    tokio::runtime::Builder::new_multi_thread()
        // It waits for the disk and the network, no more.
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async {
            let listener = TcpListener::bind(address).await?;
            println!("the site listens on port {}", address.port());
            site.says();
            let answer = move |request| Arc::clone(&site).answer(request);
            serve(listener, asked_to_stop(), answer).await;
            Ok(())
        })
}

fn hosted(arguments: impl IntoIterator<Item = String>) -> HostrixResult<()> {
    let spec = FunctionSpec::parse(arguments)?;
    let address = address()?;
    let variables = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| !OF_THE_HOST.contains(&name.as_str()))
        .collect();
    let host = Host::load(&std::env::current_dir()?, spec, variables)?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = TcpListener::bind(address).await?;
            println!("the function listens on port {}", address.port());
            Arc::new(host).serve(listener, asked_to_stop()).await;
            Ok(())
        })
}

async fn asked_to_stop() {
    let interrupted = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                () = interrupted => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    interrupted.await;
}

impl Host {
    /// Answers those who connect to `listener` until `stop`, then lets the
    /// requests under way end.
    pub async fn serve(self: Arc<Self>, listener: TcpListener, stop: impl Future<Output = ()>) {
        serve(listener, stop, move |request| {
            let host = Arc::clone(&self);
            async move { host.answer(request).await }
        })
        .await;
    }
}

/// Answers with `answer` those who connect to `listener` until `stop`, then
/// lets the requests under way end.
pub(crate) async fn serve<A, F>(listener: TcpListener, stop: impl Future<Output = ()>, answer: A)
where
    A: Fn(http::Request<hyper::body::Incoming>) -> F + Clone + Send + 'static,
    F: Future<Output = Answer> + Send + 'static,
{
    let connections = GracefulShutdown::new();
    let mut stop = std::pin::pin!(stop);
    loop {
        let accepted = tokio::select! {
            () = &mut stop => break,
            accepted = listener.accept() => accepted,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(error) => {
                // No descriptor left, for one: those that end give some
                // back.
                eprintln!("a connection was not accepted: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let answer = answer.clone();
        let service = service_fn(move |request| {
            let answer = answer(request);
            async move { Ok::<_, std::convert::Infallible>(answer.await) }
        });
        let connection = hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .serve_connection(TokioIo::new(stream), service);
        let connection = connections.watch(connection);
        tokio::spawn(async move {
            // The caller left, or spoke no HTTP.
            let _ = connection.await;
        });
    }
    drop(listener);
    let _ = tokio::time::timeout(LAST_ANSWERS, connections.shutdown()).await;
}
