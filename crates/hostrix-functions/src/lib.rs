//! # HOSTRIX functions
//!
//! A function is a WebAssembly component that answers HTTP requests
//! (`wasi:http/incoming-handler`, WASI 0.2), whatever the language it was
//! written in. HOSTRIX deploys it like any application; what runs is a
//! [`Host`]: a small HTTP server on `$PORT`, that gives each request an
//! instance of the component of its own, and ends it with the answer.
//!
//! What a function can do is what it is given, nothing else:
//!
//! - no file, no socket, no other process: the component has no way to ask
//!   for them. It reads the time, random numbers, its variables; it writes
//!   to its logs;
//! - other servers over HTTP, those of `function.outbound` only;
//! - the memory and the time of its limits: past them the request fails, the
//!   others go on. A function that loops lets the others work meanwhile;
//! - nothing of the requests before: two requests share no memory.
//!
//! The whole runs besides as every native instance does, as a user of its
//! own, its files read-only, its CPU and memory counted.
//!
//! The same program serves the sites of plain files ([`Site`]), for no
//! server of the machine to be needed.
//!
//! The component is compiled to machine code when the host starts, and kept
//! so in its state folder: the next start takes a few milliseconds.

mod command;
mod guest;
mod outbound;
mod rules;
mod site;

pub use command::{asked, run};
pub use site::Site;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hostrix_contracts::function::FunctionSpec;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use http::{Request, Response, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt as _, Full};
use tokio::sync::Semaphore;
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, Trap};
use wasmtime_wasi_http::WasiHttpView as _;
use wasmtime_wasi_http::p2::bindings::ProxyPre;
use wasmtime_wasi_http::p2::bindings::http::types::{ErrorCode, Scheme};

use crate::guest::{Guest, Usage};
use crate::outbound::Outbound;

/// What went wrong with a body.
pub type BodyError = Box<dyn std::error::Error + Send + Sync>;

/// What a function answers.
pub type Answer = Response<UnsyncBoxBody<Bytes, BodyError>>;

/// A function that computes without waiting gives its place to the others
/// this often.
const TURN: Duration = Duration::from_millis(10);

/// Hosts one function.
pub struct Host {
    function: ProxyPre<Guest>,
    spec: FunctionSpec,
    variables: Vec<(String, String)>,
    outbound: Outbound,
    places: Arc<Semaphore>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not its variables: they hold its secrets.
        f.debug_struct("Host")
            .field("spec", &self.spec)
            .finish_non_exhaustive()
    }
}

/// What a request ended as, for its line in the logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Answered,
    TimedOut,
    OutOfMemory,
    Failed,
}

/// Stops the instance of a request nobody waits for any more.
struct StopWithMe(Option<tokio::task::AbortHandle>);

impl Drop for StopWithMe {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

fn plain(status: StatusCode, text: &'static str) -> Answer {
    let mut answer = Response::new(
        Full::new(Bytes::from_static(text.as_bytes()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *answer.status_mut() = status;
    answer.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    answer
}

impl Host {
    /// Compiles the component of `spec`, found in `folder`. `variables` are
    /// what the function reads as its environment.
    pub fn load(
        folder: &Path,
        spec: FunctionSpec,
        variables: Vec<(String, String)>,
    ) -> HostrixResult<Self> {
        spec.check()?;
        let file = folder.join(&spec.file);
        let bytes = std::fs::read(&file).map_err(|error| {
            HostrixError::invalid(format!("the function {}: {error}", file.display()))
        })?;
        let wrong = |error: wasmtime::Error| {
            HostrixError::invalid(format!("the function {}: {error:#}", spec.file))
        };
        // `\0asm`, then the kind: 1 for a module, 0x1000d for a component.
        if bytes.starts_with(b"\0asm\x01\0\0\0") {
            return Err(HostrixError::invalid(format!(
                "the function {} is a WebAssembly module, not a component: compile it for WASI \
                 0.2 (in Rust, `--target wasm32-wasip2`)",
                spec.file
            )));
        }

        let mut config = Config::new();
        config.epoch_interruption(true);
        let engine = Engine::new(&config).map_err(wrong)?;
        let component = Component::new(&engine, &bytes).map_err(wrong)?;
        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(wrong)?;
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker).map_err(wrong)?;
        let function = linker.instantiate_pre(&component).map_err(wrong)?;
        let function = ProxyPre::new(function).map_err(|error| {
            HostrixError::invalid(format!(
                "the function {} does not answer HTTP requests: it must export \
                 wasi:http/incoming-handler ({error:#})",
                spec.file
            ))
        })?;

        // A thread, not a task: a function that loops may hold every worker.
        let ticking = engine.weak();
        std::thread::Builder::new()
            .name("turns".to_owned())
            .spawn(move || {
                while let Some(engine) = ticking.upgrade() {
                    engine.increment_epoch();
                    drop(engine);
                    std::thread::sleep(TURN);
                }
            })?;

        Ok(Host {
            outbound: Outbound::new(spec.clone())?,
            places: Arc::new(Semaphore::new(usize::from(spec.concurrency))),
            function,
            spec,
            variables,
        })
    }

    /// The answer of the function to `request`, in an instance of its own.
    pub async fn answer<B>(&self, request: Request<B>) -> Answer
    where
        B: hyper::body::Body<Data = Bytes> + Send + 'static,
        B::Error: Into<BodyError>,
    {
        let began = Instant::now();
        let said = format!("{} {}", request.method(), request.uri().path());
        let limit = Duration::from_secs(self.spec.timeout_secs.into());
        let waiting = Arc::clone(&self.places).acquire_owned();
        let Ok(Ok(place)) = tokio::time::timeout(limit, waiting).await else {
            println!("{said} 503, no place in {} s", limit.as_secs());
            return plain(StatusCode::SERVICE_UNAVAILABLE, "The function is busy.\n");
        };
        // Its time is its own, whatever it waited for its place.
        let deadline = tokio::time::Instant::now() + limit;

        let usage = Arc::new(Usage::new(self.spec.memory_mib));
        let guest = Guest::new(&self.variables, &usage, self.outbound.clone());
        let mut store = Store::new(self.function.engine(), guest);
        store.limiter(|guest| &mut guest.limits);
        store.set_epoch_deadline(1);
        store.epoch_deadline_async_yield_and_update(1);

        let scheme = match request.headers().get("x-forwarded-proto") {
            Some(proto) if proto == "https" => Scheme::Https,
            _ => Scheme::Http,
        };
        let request = request.map(|body| {
            body.map_err(|error| {
                wasmtime_wasi_http::Error::InternalError(Some(error.into().to_string()))
            })
        });
        let (sender, head) = tokio::sync::oneshot::channel();
        let given = store
            .data_mut()
            .http()
            .new_incoming_request(scheme, request)
            .and_then(|request| {
                let answer = store.data_mut().http().new_response_outparam(sender)?;
                Ok((request, answer))
            });
        let (request, answer) = match given {
            Ok(given) => given,
            Err(error) => {
                println!("{said} 400, {error:#}");
                return plain(StatusCode::BAD_REQUEST, "The request cannot be read.\n");
            }
        };

        // On its own: it may write its body, then work, after its head.
        let function = self.function.clone();
        let task = tokio::spawn(async move {
            let _place = place;
            let work = async {
                let function = function.instantiate_async(&mut store).await?;
                function
                    .wasi_http_incoming_handler()
                    .call_handle(&mut store, request, answer)
                    .await
            };
            let (end, why) = match tokio::time::timeout_at(deadline, work).await {
                Ok(Ok(())) => (End::Answered, String::new()),
                Err(_) => (
                    End::TimedOut,
                    format!(", stopped after {} s", limit.as_secs()),
                ),
                Ok(Err(_)) if usage.refused.load(Ordering::Relaxed) => (
                    End::OutOfMemory,
                    format!(", more than its {} MiB of memory", usage.most_mib),
                ),
                Ok(Err(error)) => match error.downcast_ref::<Trap>() {
                    Some(trap) => (End::Failed, format!(", it stopped: {trap}")),
                    None => (End::Failed, format!(", it failed: {error:#}")),
                },
            };
            let used = usage.memory.load(Ordering::Relaxed).div_ceil(1024 * 1024);
            (end, format!("{used} MiB{why}"))
        });

        let mut waiting = StopWithMe(Some(task.abort_handle()));
        let head = head.await;
        waiting.0 = None;
        let in_time = move || format!("{} ms", began.elapsed().as_millis());
        match head {
            Ok(Ok(answer)) => {
                let status = answer.status().as_u16();
                tokio::spawn(async move {
                    if let Ok((_, used)) = task.await {
                        println!("{said} {status} in {}, {used}", in_time());
                    }
                });
                answer.map(|body| {
                    body.map_err(|code| BodyError::from(format!("{code:?}")))
                        .boxed_unsync()
                })
            }
            Ok(Err(code)) => {
                println!(
                    "{said} 502 in {}, it answered an error: {code:?}",
                    in_time()
                );
                plain(status_of(&code), "The function answered an error.\n")
            }
            // It ended without a word: why is what the task says.
            Err(_) => {
                let (end, why) = task
                    .await
                    .unwrap_or_else(|error| (End::Failed, format!("the host failed: {error}")));
                let (status, text) = match end {
                    End::TimedOut => (StatusCode::GATEWAY_TIMEOUT, "The function took too long.\n"),
                    End::OutOfMemory => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "The function needs more memory than it has.\n",
                    ),
                    End::Answered | End::Failed => {
                        (StatusCode::INTERNAL_SERVER_ERROR, "The function failed.\n")
                    }
                };
                println!("{said} {} in {}, {why}", status.as_u16(), in_time());
                plain(status, text)
            }
        }
    }
}

fn status_of(code: &ErrorCode) -> StatusCode {
    match code {
        ErrorCode::HttpRequestBodySize(_) => StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::HttpResponseTimeout => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::BAD_GATEWAY,
    }
}
