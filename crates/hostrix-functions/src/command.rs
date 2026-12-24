//! The program of HOSTRIX, asked to host a function: what the start command
//! of a function runs, inside the confinement of its instance.

use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::function::{FunctionSpec, HOST_MODE, HOST_VARIABLE};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::TcpListener;

use crate::Host;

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

/// Hosts a function when this program is asked to by its arguments, as
/// [`FunctionSpec::command`] does; `None` when it was started for something
/// else.
pub fn asked() -> Option<ExitCode> {
    let mut arguments = std::env::args().skip(1);
    (arguments.next().as_deref() == Some(HOST_MODE)).then(|| run(arguments))
}

/// Hosts the function that `arguments` describe
/// ([`FunctionSpec::command`]), found in the current folder, on `$HOST` and
/// `$PORT`, until it is asked to stop.
pub fn run(arguments: impl IntoIterator<Item = String>) -> ExitCode {
    match hosted(arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn hosted(arguments: impl IntoIterator<Item = String>) -> HostrixResult<()> {
    let spec = FunctionSpec::parse(arguments)?;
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
    let variables = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| !OF_THE_HOST.contains(&name.as_str()))
        .collect();
    let host = Host::load(&std::env::current_dir()?, spec, variables)?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = TcpListener::bind(SocketAddr::new(address, port)).await?;
            println!("the function listens on port {port}");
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
            let host = Arc::clone(&self);
            let service = service_fn(move |request| {
                let host = Arc::clone(&host);
                async move { Ok::<_, std::convert::Infallible>(host.answer(request).await) }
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
}
